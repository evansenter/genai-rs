//! WebSocket transport to the harness: connect (with retry), proto-JSON
//! send/receive, and wire inspection.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite;
use tokio_tungstenite::tungstenite::client::ClientRequestBuilder;
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::http::Uri;
use tokio_tungstenite::tungstenite::protocol::{Message, WebSocketConfig};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::AntigravityError;
use super::protocol::OutputEvent;
use super::tools::panic_message;
use crate::wire::{WireEvent, WireInspector};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Connection retry schedule: 5 attempts with 0.1s * 2^n backoff (mirrors
/// the reference SDK — the harness may need a moment to start listening
/// after writing its `OutputConfig`).
const CONNECT_ATTEMPTS: u32 = 5;
const CONNECT_BASE_DELAY: Duration = Duration::from_millis(100);

/// How long one connect attempt (the TCP connect and the WebSocket upgrade)
/// may take before it counts as failed. Both go to a harness on localhost
/// that has already written its port, so a healthy one answers in
/// milliseconds; 5 s leaves room for a loaded CI runner. A harness that
/// accepts the connection but never answers the upgrade then fails
/// `spawn()` after about 26.5 s (5 attempts and the backoff between them)
/// instead of holding it forever.
const CONNECT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);

/// How long to wait for the WebSocket close handshake during shutdown (the
/// harness does not reply with a close frame), the wait for the sink
/// included.
const CLOSE_TIMEOUT: Duration = Duration::from_millis(500);

/// How long one message to the harness may take to go out, the wait for
/// the sink included. A harness that reads takes even a large frame (a
/// prompt carrying inline media) over loopback in well under a second, so
/// a send still pending after this means the harness has stopped reading.
/// A message of a turn with a deadline is bounded by the deadline instead,
/// and the initialization and session-end exchanges by budgets of their own.
pub(super) const SEND_TIMEOUT: Duration = Duration::from_secs(30);

/// Session-scoped wire-inspection context.
///
/// All events of one harness session (spawn, WS traffic, stderr) share a
/// correlation id drawn from a process-global counter.
#[derive(Clone)]
pub(crate) struct WireContext {
    inspectors: Arc<[Arc<dyn WireInspector>]>,
    session_id: u64,
}

impl std::fmt::Debug for WireContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WireContext")
            .field("inspectors", &self.inspectors.len())
            .field("session_id", &self.session_id)
            .finish()
    }
}

static SESSION_COUNTER: AtomicU64 = AtomicU64::new(1);

impl WireContext {
    pub(crate) fn new(inspectors: Vec<Arc<dyn WireInspector>>) -> Self {
        Self {
            inspectors: inspectors.into(),
            session_id: SESSION_COUNTER.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// The correlation id shared by all events of this session.
    pub(crate) fn id(&self) -> u64 {
        self.session_id
    }

    /// Fans an event out to the inspectors. The closure is only invoked
    /// when at least one inspector is installed, so event construction is
    /// free in the default configuration.
    ///
    /// An inspector is the caller's code, run on the task that reads the
    /// connection: one that panics is logged, and ends nothing.
    pub(crate) fn emit(&self, make: impl FnOnce() -> WireEvent) {
        if self.inspectors.is_empty() {
            return;
        }
        let event = make();
        for inspector in self.inspectors.iter() {
            if let Err(panic) = catch_unwind(AssertUnwindSafe(|| inspector.on_event(&event))) {
                tracing::warn!("A wire inspector panicked: {}", panic_message(&*panic));
            }
        }
    }
}

/// A live WebSocket session with the harness.
///
/// The sink half is shared behind a mutex so that a write in progress can
/// be a future of its own, which the driver polls beside its reads.
pub(crate) struct Session {
    sink: Arc<tokio::sync::Mutex<SplitSink<WsStream, Message>>>,
    stream: SplitStream<WsStream>,
    wire: WireContext,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("wire", &self.wire)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Connects to `ws://localhost:{port}/` with the per-process token in
    /// the `x-goog-api-key` header, retrying with exponential backoff. An
    /// attempt that takes over [`CONNECT_ATTEMPT_TIMEOUT`] counts as failed.
    pub(crate) async fn connect(
        port: i32,
        api_key: &str,
        wire: WireContext,
    ) -> Result<Self, AntigravityError> {
        let url = format!("ws://localhost:{port}/");
        let uri: Uri = url.parse().map_err(|e| AntigravityError::WebSocket {
            message: format!("invalid harness URL {url}"),
            source: Box::new(e),
        })?;
        let request = ClientRequestBuilder::new(uri).with_header("x-goog-api-key", api_key);
        // No size limits, which guard against a peer that is not trusted:
        // a resumed conversation arrives whole, in one frame, and the
        // default limit of 16 MiB made a large one impossible to resume.
        let config = WebSocketConfig::default()
            .max_frame_size(None)
            .max_message_size(None);

        let mut attempt = 0;
        loop {
            let connected = tokio::time::timeout(
                CONNECT_ATTEMPT_TIMEOUT,
                tokio_tungstenite::connect_async_with_config(request.clone(), Some(config), false),
            )
            .await
            .unwrap_or_else(|_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("no WebSocket upgrade within {CONNECT_ATTEMPT_TIMEOUT:?}"),
                )
                .into())
            });
            match connected {
                Ok((ws, _response)) => {
                    let (sink, stream) = ws.split();
                    return Ok(Self {
                        sink: Arc::new(tokio::sync::Mutex::new(sink)),
                        stream,
                        wire,
                    });
                }
                Err(e) if attempt + 1 < CONNECT_ATTEMPTS => {
                    tracing::debug!(
                        "harness WebSocket connect attempt {} failed: {}",
                        attempt + 1,
                        crate::errors::ErrorChain(&e)
                    );
                    tokio::time::sleep(CONNECT_BASE_DELAY * 2u32.pow(attempt)).await;
                    attempt += 1;
                }
                Err(e) => {
                    return Err(AntigravityError::WebSocket {
                        message: format!(
                            "failed to connect to harness WebSocket on port {port} after \
                             {CONNECT_ATTEMPTS} attempts"
                        ),
                        source: Box::new(e),
                    });
                }
            }
        }
    }

    /// A handle to the sink half, whose sends do not borrow the session.
    pub(crate) fn sink_handle(&self) -> SinkHandle {
        SinkHandle {
            sink: Arc::clone(&self.sink),
            wire: self.wire.clone(),
        }
    }

    /// Sends `message` as proto-JSON text (an
    /// [`InputEvent`](super::protocol::InputEvent), or the
    /// `InitializeConversationEvent`, which is not one), bounded by
    /// `deadline`: for a caller whose error names that budget. `Err` when
    /// the deadline passes first, as `tokio::time::timeout_at` reports it.
    pub(crate) async fn send_before(
        &self,
        message: &impl serde::Serialize,
        deadline: tokio::time::Instant,
    ) -> Result<Result<(), AntigravityError>, tokio::time::error::Elapsed> {
        let value = match encode(message) {
            Ok(value) => value,
            Err(e) => return Ok(Err(e)),
        };
        tokio::time::timeout_at(
            deadline,
            write_json(&self.sink, &self.wire, value, &AtomicBool::new(false)),
        )
        .await
    }

    /// Reads the next [`OutputEvent`]. Returns `Ok(None)` when the harness
    /// closes the connection: with a close frame, or without one, as a
    /// harness that crashed or was killed does (see [`ended_by_peer`]).
    ///
    /// Non-text frames are skipped (tungstenite answers pings internally);
    /// an unparsable text frame is an [`AntigravityError::Protocol`] error
    /// with the parse error as its source, since every harness message is
    /// proto-JSON.
    pub(crate) async fn next_event(&mut self) -> Result<Option<OutputEvent>, AntigravityError> {
        loop {
            let Some(message) = self.stream.next().await else {
                return Ok(None);
            };
            let message = match message {
                Ok(message) => message,
                Err(e) if ended_by_peer(&e) => return Ok(None),
                Err(e) => {
                    return Err(AntigravityError::WebSocket {
                        message: "read failed".to_string(),
                        source: Box::new(e),
                    });
                }
            };
            match message {
                Message::Text(text) => {
                    self.wire.emit(|| WireEvent::WsReceive {
                        id: self.wire.id(),
                        payload: serde_json::from_str(&text)
                            .unwrap_or_else(|_| serde_json::Value::String(text.to_string())),
                    });
                    return serde_json::from_str(&text).map(Some).map_err(|e| {
                        AntigravityError::protocol_from(
                            "could not parse a message from the harness",
                            e,
                        )
                    });
                }
                Message::Close(_) => return Ok(None),
                _ => {
                    // Ping/pong/binary frames carry no protocol events.
                }
            }
        }
    }

    /// Initiates the close handshake, bounded by [`CLOSE_TIMEOUT`]: the
    /// wait for the sink counts, so a send stuck on a harness that stopped
    /// reading cannot hold the close for its own, longer bound.
    pub(crate) async fn close(&self) {
        let close = async {
            let mut sink = self.sink.lock().await;
            if sink.send(Message::Close(None)).await.is_ok() {
                let _ = sink.flush().await;
            }
        };
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, close).await;
    }
}

/// Whether a read error means the harness went away rather than that the
/// transport failed: the connection ended without a close frame (a harness
/// that crashed or was killed), or the peer reset or aborted it.
fn ended_by_peer(error: &tungstenite::Error) -> bool {
    match error {
        tungstenite::Error::Protocol(ProtocolError::ResetWithoutClosingHandshake) => true,
        tungstenite::Error::Io(e) => matches!(
            e.kind(),
            std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::UnexpectedEof
        ),
        _ => false,
    }
}

/// A message for the harness as a JSON value.
fn encode(message: &impl serde::Serialize) -> Result<serde_json::Value, AntigravityError> {
    serde_json::to_value(message).map_err(|e| {
        AntigravityError::protocol_from("could not encode a message for the harness", e)
    })
}

/// Writes `value` as one text frame, the wait for the sink included. It
/// has no bound of its own: every caller puts one around it.
///
/// `handed` is set as the frame goes into the sink. A write abandoned before
/// that has sent nothing. One abandoned after it leaves the rest of its
/// frame in the sink, ahead of whatever is written next, so the harness may
/// still get the message.
async fn write_json(
    sink: &tokio::sync::Mutex<SplitSink<WsStream, Message>>,
    wire: &WireContext,
    value: serde_json::Value,
    handed: &AtomicBool,
) -> Result<(), AntigravityError> {
    let failed = |e| AntigravityError::WebSocket {
        message: "send failed".to_string(),
        source: Box::new(e),
    };
    let text = value.to_string();
    let mut sink = sink.lock().await;
    std::future::poll_fn(|cx| sink.poll_ready_unpin(cx))
        .await
        .map_err(failed)?;
    // The inspection copy is redacted by the wire's own walk (the harness
    // receives the original): the Gemini `apiKey` in a model endpoint, and
    // the values of an MCP server's `env` and `headers` and an endpoint's
    // `httpHeaders`, which are API keys and `Authorization` tokens by design.
    wire.emit(|| WireEvent::WsSend {
        id: wire.id(),
        payload: crate::redact::json(&value),
    });
    handed.store(true, Ordering::Release);
    sink.start_send_unpin(Message::Text(text.into()))
        .map_err(failed)?;
    sink.flush().await.map_err(failed)
}

/// The write half of a [`Session`].
pub(crate) struct SinkHandle {
    sink: Arc<tokio::sync::Mutex<SplitSink<WsStream, Message>>>,
    wire: WireContext,
}

impl std::fmt::Debug for SinkHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SinkHandle").finish_non_exhaustive()
    }
}

impl SinkHandle {
    /// Takes the sink, as a send in progress does, until the guard drops.
    /// Its tests are Unix-only.
    #[cfg(all(test, unix))]
    pub(crate) async fn hold(&self) -> tokio::sync::OwnedMutexGuard<SplitSink<WsStream, Message>> {
        Arc::clone(&self.sink).lock_owned().await
    }

    /// Sends one [`InputEvent`](super::protocol::InputEvent) as proto-JSON
    /// text, and fails with a `Timeout` when the harness has not taken it by
    /// `deadline`.
    pub(crate) async fn send_before(
        &self,
        event: &impl serde::Serialize,
        deadline: tokio::time::Instant,
    ) -> Result<(), AntigravityError> {
        self.hand_over(event, deadline, &AtomicBool::new(false))
            .await
    }

    /// [`send_before`](Self::send_before), setting `handed` once the harness
    /// may get the message, whatever becomes of this call.
    pub(crate) async fn hand_over(
        &self,
        event: &impl serde::Serialize,
        deadline: tokio::time::Instant,
        handed: &AtomicBool,
    ) -> Result<(), AntigravityError> {
        let started = tokio::time::Instant::now();
        let write = write_json(&self.sink, &self.wire, encode(event)?, handed);
        tokio::time::timeout_at(deadline, write)
            .await
            .unwrap_or_else(|_| {
                Err(AntigravityError::Timeout {
                    operation: "sending a message to the harness (it stopped reading)".to_string(),
                    timeout: deadline.saturating_duration_since(started),
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test(start_paused = true)]
    async fn test_failed_connect_keeps_the_transport_error_as_its_source() {
        // A port nothing listens on: bind one, then free it.
        let listener = std::net::TcpListener::bind("localhost:0").expect("bind a local port");
        let port = i32::from(listener.local_addr().expect("local address").port());
        drop(listener);

        let error = Session::connect(port, "token", WireContext::new(Vec::new()))
            .await
            .expect_err("nothing listens on the port");
        let AntigravityError::WebSocket { message, source } = &error else {
            panic!("expected a WebSocket error: {error:?}");
        };
        assert!(message.contains(&format!("port {port}")), "{message}");
        assert!(
            source
                .downcast_ref::<tokio_tungstenite::tungstenite::Error>()
                .is_some(),
            "{source:?}"
        );
        let chained = std::error::Error::source(&error).expect("source() is the transport error");
        assert_eq!(chained.to_string(), source.to_string());
        assert!(!error.to_string().contains(&source.to_string()), "{error}");
    }

    #[tokio::test(start_paused = true)]
    async fn test_a_connect_the_harness_never_answers_times_out_each_attempt() {
        // Accepts TCP (the kernel completes the handshake) but never answers
        // the WebSocket upgrade: each attempt used to wait forever.
        let listener = std::net::TcpListener::bind("localhost:0").expect("bind a local port");
        let port = i32::from(listener.local_addr().expect("local address").port());

        let started = tokio::time::Instant::now();
        let connect = Session::connect(port, "token", WireContext::new(Vec::new()));
        let error = tokio::time::timeout(Duration::from_secs(120), connect)
            .await
            .expect("connect gives up rather than hanging")
            .expect_err("nothing answers the upgrade");
        let AntigravityError::WebSocket { message, source } = &error else {
            panic!("expected a WebSocket error: {error:?}");
        };
        assert!(
            message.contains(&format!("after {CONNECT_ATTEMPTS} attempts")),
            "{message}"
        );
        let Some(tokio_tungstenite::tungstenite::Error::Io(io)) = source.downcast_ref() else {
            panic!("the last attempt's timeout is the source: {source:?}");
        };
        assert_eq!(io.kind(), std::io::ErrorKind::TimedOut, "{io}");
        // Every attempt waited its timeout, then the backoff.
        let backoff: Duration = (0..CONNECT_ATTEMPTS - 1)
            .map(|n| CONNECT_BASE_DELAY * 2u32.pow(n))
            .sum();
        let elapsed = started.elapsed();
        assert!(
            elapsed >= CONNECT_ATTEMPT_TIMEOUT * CONNECT_ATTEMPTS + backoff,
            "gave up after {elapsed:?}"
        );
        assert!(
            elapsed < CONNECT_ATTEMPT_TIMEOUT * (CONNECT_ATTEMPTS + 1) + backoff,
            "{elapsed:?}"
        );
        drop(listener);
    }

    #[tokio::test]
    async fn test_an_unparsable_harness_frame_is_a_protocol_error_with_its_cause() {
        let listener = tokio::net::TcpListener::bind("localhost:0")
            .await
            .expect("bind a local port");
        let port = i32::from(listener.local_addr().expect("local address").port());
        let harness = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.expect("accept");
            let mut ws = tokio_tungstenite::accept_async(socket)
                .await
                .expect("upgrade");
            ws.send(Message::Text("not proto-json".into()))
                .await
                .expect("send");
            ws
        });
        let mut session = Session::connect(port, "token", WireContext::new(Vec::new()))
            .await
            .expect("connect");
        let error = session
            .next_event()
            .await
            .expect_err("the frame is not JSON");
        let AntigravityError::Protocol { message, source } = &error else {
            panic!("expected a protocol error: {error:?}");
        };
        assert!(message.contains("could not parse"), "{message}");
        let cause = source.as_ref().expect("the parse error is the source");
        assert!(
            cause.downcast_ref::<serde_json::Error>().is_some(),
            "{cause:?}"
        );
        let chained = std::error::Error::source(&error).expect("source() is the parse error");
        assert_eq!(chained.to_string(), cause.to_string());
        drop(harness.await);
    }

    /// Connects to a peer that completes the WebSocket upgrade and then
    /// never reads, as a wedged harness does. The peer holds the connection
    /// until the returned sender is used or dropped.
    async fn connect_to_a_peer_that_never_reads() -> (Session, tokio::sync::oneshot::Sender<()>) {
        let listener = tokio::net::TcpListener::bind("localhost:0")
            .await
            .expect("bind a local port");
        let port = i32::from(listener.local_addr().expect("local address").port());
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.expect("accept");
            let ws = tokio_tungstenite::accept_async(socket)
                .await
                .expect("upgrade");
            let _ = released.await;
            drop(ws);
        });
        let session = Session::connect(port, "token", WireContext::new(Vec::new()))
            .await
            .expect("connect");
        (session, release)
    }

    /// A message larger than loopback's socket buffers on Linux and macOS,
    /// so a send of it to a peer that does not read cannot complete.
    fn oversized_message() -> serde_json::Value {
        json!({"userInput": {"text": "x".repeat(32 << 20)}})
    }

    #[tokio::test]
    async fn test_a_send_the_harness_never_reads_times_out() {
        let (session, _release) = connect_to_a_peer_that_never_reads().await;
        // Paused once connected: the stuck write then waits on the clock
        // alone.
        tokio::time::pause();
        let started = tokio::time::Instant::now();
        let (sink, message) = (session.sink_handle(), oversized_message());
        let send = sink.send_before(&message, started + SEND_TIMEOUT);
        let error = tokio::time::timeout(SEND_TIMEOUT * 4, send)
            .await
            .expect("the send gives up rather than hanging")
            .expect_err("the peer never reads");
        let AntigravityError::Timeout { operation, timeout } = &error else {
            panic!("expected a timeout: {error:?}");
        };
        assert_eq!(*timeout, SEND_TIMEOUT);
        assert!(operation.contains("stopped reading"), "{operation}");
        let elapsed = started.elapsed();
        assert!(
            elapsed >= SEND_TIMEOUT && elapsed < SEND_TIMEOUT + Duration::from_secs(1),
            "{elapsed:?}"
        );
    }

    #[tokio::test]
    async fn test_a_send_before_a_deadline_waits_for_that_deadline_alone() {
        // A turn whose timeout is longer than SEND_TIMEOUT (the default
        // turn timeout is) gives up at its own deadline, not at 30 s.
        let (session, _release) = connect_to_a_peer_that_never_reads().await;
        tokio::time::pause();
        let started = tokio::time::Instant::now();
        let deadline = started + SEND_TIMEOUT * 3;
        let sent = tokio::time::timeout(
            SEND_TIMEOUT * 6,
            session.send_before(&oversized_message(), deadline),
        )
        .await
        .expect("the send gives up rather than hanging");
        assert!(sent.is_err(), "the deadline passes first: {sent:?}");
        let elapsed = started.elapsed();
        assert!(
            elapsed >= SEND_TIMEOUT * 3 && elapsed < SEND_TIMEOUT * 3 + Duration::from_secs(1),
            "{elapsed:?}"
        );
    }

    #[tokio::test]
    async fn test_close_gives_up_on_a_sink_another_send_holds() {
        let (session, _release) = connect_to_a_peer_that_never_reads().await;
        tokio::time::pause();
        // A send stuck on the harness holds the sink for its own bound.
        let held = session.sink.lock().await;
        let started = tokio::time::Instant::now();
        tokio::time::timeout(SEND_TIMEOUT, session.close())
            .await
            .expect("close waits for the sink only within its own bound");
        let elapsed = started.elapsed();
        assert!(elapsed < CLOSE_TIMEOUT * 2, "{elapsed:?}");
        drop(held);
    }

    #[tokio::test]
    async fn test_a_harness_that_drops_the_connection_reads_as_closed() {
        // A harness that crashes or is killed ends the TCP connection with
        // no close frame.
        let listener = tokio::net::TcpListener::bind("localhost:0")
            .await
            .expect("bind a local port");
        let port = i32::from(listener.local_addr().expect("local address").port());
        let harness = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.expect("accept");
            let ws = tokio_tungstenite::accept_async(socket)
                .await
                .expect("upgrade");
            drop(ws);
        });
        let mut session = Session::connect(port, "token", WireContext::new(Vec::new()))
            .await
            .expect("connect");
        harness.await.expect("the peer drops the connection");
        let next = session.next_event().await;
        assert!(
            matches!(next, Ok(None)),
            "a dropped connection reads as closed: {next:?}"
        );
    }
}
