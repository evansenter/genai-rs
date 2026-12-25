//! A stand-in harness for unit tests: a shell script for the process, and
//! a WebSocket peer the test plays by hand.

// The stand-in harness is a shell script.
#![cfg(unix)]

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::protocol::{Message, WebSocketConfig};

use super::agent::Opening;
use super::session::SinkHandle;
use super::{AgentBuilder, AntigravityAgent};

/// The line the stand-in harness writes to its stderr as it starts, which
/// an error carrying the stderr tail shows.
pub(super) const STAND_IN_STDERR: &str = "stand-in harness: listening";

/// The conversation id the stand-in gives.
pub(super) const MAIN: &str = "stand-in";

/// Longer than any bound under test: a call still pending after it hangs.
pub(super) const GUARD: Duration = Duration::from_secs(900);

/// How long the peer waits, on the real clock, for something the client
/// sends at once.
const PROMPTLY: Duration = Duration::from_secs(10);

/// A stand-in harness in `dir`: a script that writes [`STAND_IN_STDERR`]
/// to its stderr, answers the stdio handshake with `port`, where the test's
/// own WebSocket peer listens, then reads stdin until its EOF, as the real
/// harness does.
pub(super) fn fake_harness(dir: &std::path::Path, port: u16) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    // The OutputConfig: field 1, the port (a varint); field 2, the token.
    let mut payload = vec![0x08];
    let mut port = u32::from(port);
    while port >= 0x80 {
        payload.push(u8::try_from(port & 0x7f).unwrap() | 0x80);
        port >>= 7;
    }
    payload.push(u8::try_from(port).unwrap());
    payload.extend_from_slice(&[0x12, 5]);
    payload.extend_from_slice(b"token");
    let mut frame = u32::try_from(payload.len()).unwrap().to_le_bytes().to_vec();
    frame.extend_from_slice(&payload);
    let frame_path = dir.join("output_config.bin");
    std::fs::write(&frame_path, frame).unwrap();

    let script = dir.join("localharness");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho '{STAND_IN_STDERR}' >&2\ncat '{}'\nexec cat >/dev/null\n",
            frame_path.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

/// Holds the sink, as a send stuck on the harness does, for `hold`.
pub(super) async fn hold_the_sink(
    sink: &SinkHandle,
    hold: Duration,
) -> tokio::task::JoinHandle<()> {
    let held = sink.hold().await;
    tokio::spawn(async move {
        tokio::time::sleep(hold).await;
        drop(held);
    })
}

/// The harness's side of a session, played by the test.
pub(super) struct StandIn {
    ws: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    /// The client's write half, for [`hold_the_sink`].
    pub(super) sink: SinkHandle,
    next_step: u32,
    _dir: tempfile::TempDir,
}

impl StandIn {
    /// Opens `builder`'s conversation against a stand-in.
    pub(super) async fn open(builder: &mut AgentBuilder) -> (Opening, Self) {
        Self::open_with(builder, json!({"cascadeId": MAIN})).await
    }

    /// Opens it with `response` as the harness's answer.
    pub(super) async fn open_with(builder: &mut AgentBuilder, response: Value) -> (Opening, Self) {
        let dir = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("localhost:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let peer = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let unlimited = WebSocketConfig::default()
                .max_frame_size(None)
                .max_message_size(None);
            let mut ws = tokio_tungstenite::accept_async_with_config(socket, Some(unlimited))
                .await
                .unwrap();
            ws.next().await.unwrap().unwrap();
            let answer = json!({"initializeConversationResponse": response});
            ws.send(Message::Text(answer.to_string().into()))
                .await
                .unwrap();
            ws
        });
        *builder = std::mem::take(builder).with_harness_path(fake_harness(dir.path(), port));
        let opening = builder.open().await.expect("open");
        // The stand-in's stderr line is in, so an error's tail shows it.
        for _ in 0..100 {
            if opening
                .harness
                .stderr_tail()
                .await
                .contains(STAND_IN_STDERR)
            {
                break;
            }
        }
        let stand_in = Self {
            ws: peer.await.unwrap(),
            sink: opening.session.sink_handle(),
            next_step: 0,
            _dir: dir,
        };
        (opening, stand_in)
    }

    /// Spawns `builder`'s agent against a stand-in.
    pub(super) async fn spawn(mut builder: AgentBuilder) -> (AntigravityAgent, Self) {
        let (opening, stand_in) = Self::open(&mut builder).await;
        (builder.run(opening), stand_in)
    }

    /// The client's next message.
    pub(super) async fn receive(&mut self) -> Value {
        let message = tokio::time::timeout(PROMPTLY, self.ws.next())
            .await
            .expect("the client sends a message")
            .expect("the connection is open")
            .expect("a frame");
        serde_json::from_str(message.to_text().expect("text")).expect("JSON")
    }

    /// The client's next message, which must be of `kind`.
    pub(super) async fn expect(&mut self, kind: &str) -> Value {
        let message = self.receive().await;
        message
            .get(kind)
            .unwrap_or_else(|| panic!("expected {kind}: {message}"))
            .clone()
    }

    /// The client's next message, which must refuse the tool call `id` as its
    /// turn is over.
    pub(super) async fn expect_refusal(&mut self, id: &str) {
        let refused = self.expect("toolResponse").await;
        assert_eq!(refused["id"], id, "{refused}");
        assert!(refused.to_string().contains("cancelled"), "{refused}");
    }

    /// Asserts that the client has nothing to say for a while.
    pub(super) async fn expect_silence(&mut self) {
        let quiet = tokio::time::timeout(Duration::from_millis(200), self.ws.next()).await;
        assert!(quiet.is_err(), "the client sent {quiet:?}");
    }

    /// Asserts that the client closes the connection without another message.
    pub(super) async fn expect_closed(&mut self) {
        let next = tokio::time::timeout(PROMPTLY, self.ws.next()).await;
        assert!(
            matches!(next, Ok(None | Some(Ok(Message::Close(_)) | Err(_)))),
            "the client sent {next:?}"
        );
    }

    pub(super) async fn send(&mut self, event: Value) {
        self.ws
            .send(Message::Text(event.to_string().into()))
            .await
            .unwrap();
    }

    /// Closes the connection, as a harness that ended its run does.
    pub(super) async fn hang_up(&mut self) {
        let _ = self.ws.close(None).await;
    }

    pub(super) async fn state(&mut self, state: &str) {
        self.send(json!({"trajectoryStateUpdate": {"trajectoryId": MAIN, "state": state}}))
            .await;
    }

    async fn step(&mut self, mut step: Value) {
        step["trajectoryId"] = json!(MAIN);
        step["stepIndex"] = json!(self.next_step);
        self.next_step += 1;
        self.send(json!({"stepUpdate": step})).await;
    }

    /// Starts a run on the message the client sent.
    pub(super) async fn echo_user(&mut self) {
        self.state("STATE_RUNNING").await;
        self.step(json!({
            "state": "STATE_DONE", "source": "SOURCE_USER", "target": "TARGET_MODEL",
            "text": "echo"
        }))
        .await;
    }

    /// Starts a run on a message from `sender`.
    pub(super) async fn wake(&mut self, sender: &str) {
        self.state("STATE_RUNNING").await;
        self.step(json!({
            "state": "STATE_DONE", "source": "SOURCE_SYSTEM", "target": "TARGET_MODEL",
            "text": format!("[Message] timestamp=t sender={sender} priority=p content=c")
        }))
        .await;
    }

    pub(super) async fn say(&mut self, text: &str) {
        self.step(json!({
            "state": "STATE_DONE", "source": "SOURCE_MODEL", "target": "TARGET_USER",
            "text": text, "textDelta": text
        }))
        .await;
    }

    /// Answers the run and ends it.
    pub(super) async fn finish(&mut self, text: &str) {
        self.say(text).await;
        self.state("STATE_FULLY_IDLE").await;
    }

    /// Takes the client's message and answers it with `text`.
    pub(super) async fn answer(&mut self, text: &str) {
        self.expect("userInput").await;
        self.echo_user().await;
        self.finish(text).await;
    }

    /// Fails the run as harness 0.1.23 does when the model backend answers
    /// `status`: the error step, the idle state with the error, the close.
    pub(super) async fn fail_backend(&mut self, status: u32) {
        self.step(json!({
            "state": "STATE_ERROR", "source": "SOURCE_SYSTEM", "target": "TARGET_USER",
            "error": {
                "errorMessage": "Agent execution terminated due to error.", "httpCode": status
            }
        }))
        .await;
        self.send(json!({"trajectoryStateUpdate": {
            "trajectoryId": MAIN, "state": "STATE_FULLY_IDLE", "error": "Error 400"
        }}))
        .await;
        self.hang_up().await;
    }

    /// Reports the session's usage so far, and the main trajectory's.
    pub(super) async fn report_usage(&mut self, total: Value, main: Value) {
        self.send(json!({"usageUpdate": {
            "total": total, "agents": [{"trajectoryId": MAIN, "usage": main}]
        }}))
        .await;
    }

    pub(super) async fn call_tool(&mut self, id: &str, name: &str) {
        self.send(json!({"toolCall": {
            "id": id, "name": name, "argumentsJson": "{}", "trajectoryId": MAIN
        }}))
        .await;
    }

    /// Asks for a post-tool callback, answered with an empty result.
    pub(super) async fn call_post_tool(&mut self, id: &str) {
        self.send(json!({"callHookRequest": {
            "requestId": id, "postToolArgs": {"toolName": "view_file", "trajectoryId": MAIN}
        }}))
        .await;
    }
}

/// Runs `test` on a runtime of its own under a recording subscriber, and
/// returns its output and the messages it logged.
pub(super) fn logged<T>(test: impl std::future::Future<Output = T>) -> (T, Vec<String>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut output = None;
    let messages = crate::test_subscriber::capture_messages(|| {
        output = Some(runtime.block_on(test));
    });
    (output.expect("the test ran"), messages)
}

/// Whether one of `messages` contains `text`.
pub(super) fn logs(messages: &[String], text: &str) -> bool {
    messages.iter().any(|m| m.contains(text))
}
