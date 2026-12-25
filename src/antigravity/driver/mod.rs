//! The task that owns an agent's connection to the harness.
//!
//! One [`Driver`] per agent reads the socket, writes every message, and
//! keeps the turns' state. It never waits on the caller: tools and hooks run
//! on tasks of their own, each turn's events go into an unbounded queue, and
//! a write in progress does not hold up a read. A socket nobody reads makes
//! the harness end the session after about five seconds (0.1.24), so
//! nothing here may stop the reading.
//!
//! Which turn a message belongs to is decided in `segments.rs`, which asks
//! for [`Effect`]s; this file carries them out.

use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{oneshot, watch};
use tokio::task::{AbortHandle, JoinError, JoinSet};
use tokio::time::Instant;

use self::segments::{Effect, Segments, Sender};
use super::harness_stderr::{StderrRing, lock_ring};
use super::protocol::{InputEvent, LifecycleHook, OutputEvent, OutputPayload, StepState};
use super::session::{SEND_TIMEOUT, Session};
use super::turn_requests::{ClientCode, Note, Request, Running};
use super::usage::UsageLedger;
use super::{AgentEvent, AgentTurn, AntigravityError, ChatResponse, TurnOrigin};
use crate::errors::ErrorChain;

mod echo;
mod segments;

/// Names a turn for the agent's lifetime.
pub(super) type TurnId = u64;

/// How long shutdown gives the session-end hooks, sending the request to
/// run them included.
pub(super) const SESSION_END_TIMEOUT: Duration = Duration::from_secs(30);

/// How long after a failed write the reader may still find out why: a
/// harness that ended its run can have left its last words, and a close, in
/// the socket.
const LAST_WORDS: Duration = Duration::from_millis(500);

/// What the agent's handles ask of the driver.
pub(super) enum Command {
    /// Run a turn on `input`.
    Start {
        id: TurnId,
        input: Box<InputEvent>,
        deadline: Option<Instant>,
        reader: UnboundedSender<TurnMessage>,
    },
    /// Send a trigger's message, and say when it is out.
    Trigger {
        message: String,
        written: oneshot::Sender<Result<(), AntigravityError>>,
    },
    /// Cancel a turn: asked for, or its handle was dropped.
    Cancel(TurnId),
    /// Hand the turns the agent starts itself to this subscriber.
    Subscribe(UnboundedSender<AgentTurn>),
    /// End the session and stop, then say so.
    Shutdown(oneshot::Sender<()>),
}

/// What a turn's reader gets.
pub(super) enum TurnMessage {
    Event(AgentEvent),
    End(Result<Box<ChatResponse>, AntigravityError>),
}

/// Whose message is being written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Writer {
    /// An input.
    Input(Sender),
    /// An answer to a request in this turn, when it has one.
    Answer(Option<TurnId>),
    Halt,
}

impl Writer {
    const fn turn(self) -> Option<TurnId> {
        match self {
            Self::Input(Sender::Turn(id)) => Some(id),
            Self::Answer(turn) => turn,
            Self::Input(Sender::Trigger(_)) | Self::Halt => None,
        }
    }
}

/// A message for the harness, and what to call it.
struct Outgoing {
    event: InputEvent,
    what: &'static str,
    writer: Writer,
}

struct Writing {
    done: Pin<Box<dyn Future<Output = Result<(), AntigravityError>> + Send>>,
    what: &'static str,
    writer: Writer,
}

/// A request being answered.
struct Job {
    turn: Option<TurnId>,
    what: &'static str,
    running: Running,
    task: AbortHandle,
    /// The answer if the task breaks: the harness waits for one.
    refusal: InputEvent,
}

/// What the driver is built from, once the conversation is open.
pub(super) struct Connection {
    pub(super) session: Session,
    pub(super) client: ClientCode,
    pub(super) conversation_id: Option<String>,
    pub(super) stderr: Arc<Mutex<StderrRing>>,
    pub(super) harness_version: Option<String>,
    pub(super) turn_timeout: Option<Duration>,
}

/// The driver's side of what the agent's handle shares with it.
pub(super) struct Shared {
    pub(super) commands: UnboundedSender<Command>,
    pub(super) ids: Arc<AtomicU64>,
    /// Cleared once the session is over.
    pub(super) alive: Arc<AtomicBool>,
    /// Whether the agent has nothing to do, for the file watch.
    pub(super) idle: watch::Sender<bool>,
    pub(super) usage: UsageLedger,
}

pub(super) struct Driver {
    session: Session,
    client: Arc<ClientCode>,
    stderr: Arc<Mutex<StderrRing>>,
    harness_version: Option<String>,
    turn_timeout: Option<Duration>,
    commands: UnboundedReceiver<Command>,
    shared: Shared,
    segments: Segments,
    readers: HashMap<TurnId, UnboundedSender<TurnMessage>>,
    subscriber: Option<UnboundedSender<AgentTurn>>,
    /// Trigger messages not written yet, by number.
    triggers: HashMap<u64, oneshot::Sender<Result<(), AntigravityError>>>,
    triggers_seen: u64,
    work: JoinSet<(InputEvent, Note)>,
    jobs: HashMap<tokio::task::Id, Job>,
    outbox: VecDeque<Outgoing>,
    writing: Option<Writing>,
    /// The first write that failed, and when to stop reading for its cause.
    write_failure: Option<(AntigravityError, Instant)>,
    /// The harness still has the connection open.
    connected: bool,
    /// Why the session is over, for the calls made after it.
    over: Option<String>,
}

/// A finished task's answer, and what it showed.
type Worked = Result<(tokio::task::Id, (InputEvent, Note)), JoinError>;

/// What woke the driver.
enum Wake {
    Command(Option<Command>),
    Read(Box<Result<Option<OutputEvent>, AntigravityError>>),
    Worked(Box<Worked>),
    Written(Result<(), AntigravityError>),
    Time,
}

impl Driver {
    pub(super) fn new(
        connection: Connection,
        commands: UnboundedReceiver<Command>,
        shared: Shared,
    ) -> Self {
        let segments = Segments::new(
            connection.conversation_id,
            Arc::clone(&shared.ids),
            connection.turn_timeout,
        );
        Self {
            session: connection.session,
            client: Arc::new(connection.client),
            stderr: connection.stderr,
            harness_version: connection.harness_version,
            turn_timeout: connection.turn_timeout,
            commands,
            shared,
            segments,
            readers: HashMap::new(),
            subscriber: None,
            triggers: HashMap::new(),
            triggers_seen: 0,
            work: JoinSet::new(),
            jobs: HashMap::new(),
            outbox: VecDeque::new(),
            writing: None,
            write_failure: None,
            connected: true,
            over: None,
        }
    }

    /// Runs until the agent is shut down or dropped (which aborts it).
    pub(super) async fn run(mut self) {
        loop {
            self.carry_out().await;
            let due = self
                .segments
                .next_deadline()
                .into_iter()
                .chain(self.write_failure.as_ref().map(|(_, until)| *until))
                .min();
            let wake = tokio::select! {
                command = self.commands.recv() => Wake::Command(command),
                read = self.session.next_event(), if self.connected => Wake::Read(Box::new(read)),
                Some(done) = self.work.join_next_with_id() => Wake::Worked(Box::new(done)),
                Some(written) = finish_write(&mut self.writing) => Wake::Written(written),
                () = sleep_until(due) => Wake::Time,
            };
            match wake {
                Wake::Command(None) => return,
                Wake::Command(Some(Command::Shutdown(done))) => {
                    self.shut_down().await;
                    let _ = done.send(());
                    return;
                }
                Wake::Command(Some(command)) => self.command(command),
                Wake::Read(read) => self.read(*read).await,
                Wake::Worked(done) => self.worked(*done),
                Wake::Written(written) => self.written(written),
                Wake::Time => self.time_passed().await,
            }
        }
    }

    // ---------------------------------------------------------------------
    // What wakes the driver
    // ---------------------------------------------------------------------

    fn command(&mut self, command: Command) {
        match command {
            Command::Start {
                id,
                input,
                deadline,
                reader,
            } => {
                if let Some(why) = &self.over {
                    let _ = reader.send(TurnMessage::End(Err(self.connection_closed(why))));
                    return;
                }
                self.readers.insert(id, reader);
                self.segments.start(id, *input, deadline);
            }
            Command::Trigger { message, written } => {
                if let Some(why) = &self.over {
                    let _ = written.send(Err(self.connection_closed(why)));
                    return;
                }
                self.triggers_seen += 1;
                self.triggers.insert(self.triggers_seen, written);
                self.segments.trigger(self.triggers_seen, message);
            }
            Command::Cancel(id) => self.segments.cancel(id, Instant::now()),
            Command::Subscribe(subscriber) => {
                // Dropping it at once ends the stream of a session that is
                // over.
                self.subscriber = self.over.is_none().then_some(subscriber);
            }
            // Handled by `run`, which it ends.
            Command::Shutdown(_) => {}
        }
    }

    async fn read(&mut self, read: Result<Option<OutputEvent>, AntigravityError>) {
        match read {
            Ok(Some(event)) => {
                if self.over.is_some() {
                    return;
                }
                if let Some(growth) = self.shared.usage.record(&event) {
                    self.segments.usage(growth);
                }
                if let Some(payload) = event.payload {
                    self.segments.receive(payload, Instant::now());
                }
            }
            Ok(None) => {
                self.connected = false;
                self.end_session(
                    "harness closed the WebSocket mid-turn",
                    "the harness ended the session; spawn a new agent",
                    None,
                )
                .await;
            }
            Err(error @ AntigravityError::Protocol { .. }) => {
                // One bad message: the turn it was part of cannot be
                // trusted, but the connection is whole.
                tracing::warn!("{}", ErrorChain(&error));
                if let Some(id) = self.segments.current() {
                    self.segments.fail(id, error, Instant::now());
                }
            }
            Err(error) => {
                self.connected = false;
                self.end_session(
                    "the connection to the harness failed",
                    "the connection to the harness failed; spawn a new agent",
                    Some(error),
                )
                .await;
            }
        }
    }

    fn worked(&mut self, done: Worked) {
        let (id, answer) = match done {
            Ok((id, answer)) => (id, Some(answer)),
            Err(error) => {
                if error.is_panic() {
                    tracing::warn!("Answering a harness request failed: {}", ErrorChain(&error));
                }
                (error.id(), None)
            }
        };
        // Gone when its turn was stopped, and then nothing waits for it.
        let Some(job) = self.jobs.remove(&id) else {
            return;
        };
        let event = match answer {
            Some((event, note)) => {
                self.segments.note(job.turn, note, Instant::now());
                event
            }
            None => job.refusal,
        };
        self.outbox.push_back(Outgoing {
            event,
            what: job.what,
            writer: Writer::Answer(job.turn),
        });
    }

    fn written(&mut self, written: Result<(), AntigravityError>) {
        let Some(Writing { writer, .. }) = self.writing.take() else {
            return;
        };
        let error = match written {
            Ok(()) => {
                if let Writer::Input(Sender::Trigger(number)) = writer
                    && let Some(written) = self.triggers.remove(&number)
                {
                    let _ = written.send(Ok(()));
                }
                return;
            }
            Err(error) => error,
        };
        if !matches!(error, AntigravityError::Timeout { .. }) {
            // The connection is broken. The reader may still learn why.
            if self.write_failure.is_none() {
                self.write_failure = Some((error, Instant::now() + LAST_WORDS));
            }
            return;
        }
        // The harness has stopped reading. Only this message is given up
        // on: a turn's deadline, or the next write's bound, ends the rest.
        tracing::warn!("{}", ErrorChain(&error));
        match writer {
            Writer::Input(Sender::Trigger(number)) => {
                if let Some(written) = self.triggers.remove(&number) {
                    let _ = written.send(Err(error));
                }
            }
            Writer::Input(Sender::Turn(_)) | Writer::Answer(_) | Writer::Halt => {
                if let Some(id) = writer.turn() {
                    self.segments.fail(id, error, Instant::now());
                }
            }
        }
        if let Writer::Input(sender) = writer {
            self.segments.not_sent(sender);
        }
    }

    async fn time_passed(&mut self) {
        let now = Instant::now();
        for id in self.segments.expired(now) {
            let error = AntigravityError::Timeout {
                operation: self.why_unfinished(id),
                timeout: self.turn_timeout.unwrap_or_default(),
            };
            self.segments.fail(id, error, now);
            // A message the harness did not take goes no further.
            let input = Writer::Input(Sender::Turn(id));
            if self.writing.as_ref().is_some_and(|w| w.writer == input) {
                self.writing = None;
                self.segments.not_sent(Sender::Turn(id));
            } else if self.outbox.iter().any(|out| out.writer == input) {
                self.outbox.retain(|out| out.writer != input);
                self.segments.not_sent(Sender::Turn(id));
            }
        }
        self.segments.tick(now);
        if self
            .write_failure
            .as_ref()
            .is_some_and(|(_, until)| *until <= now)
        {
            let error = self.write_failure.take().map(|(error, _)| error);
            self.connected = false;
            self.end_session(
                "the connection to the harness failed",
                "the connection to the harness failed; spawn a new agent",
                error,
            )
            .await;
        }
    }

    /// What a turn was held up by, for its timeout.
    fn why_unfinished(&self, id: TurnId) -> String {
        if self.segments.is_queued(id) {
            return "agent turn (the deadline passed before the message was sent)".to_string();
        }
        let unwritten = self
            .writing
            .iter()
            .map(|w| (w.writer, w.what))
            .chain(self.outbox.iter().map(|out| (out.writer, out.what)))
            .find(|(writer, _)| writer.turn() == Some(id));
        if let Some((_, what)) = unwritten {
            return format!("agent turn (the harness did not take {what})");
        }
        let mut running: Vec<String> = self
            .jobs
            .values()
            .filter(|job| job.turn == Some(id))
            .filter_map(|job| job.running.get())
            .collect();
        running.sort_unstable();
        if !running.is_empty() {
            return format!(
                "agent turn ({} was still running at the deadline)",
                running.join(" and ")
            );
        }
        let stderr = lock_ring(&self.stderr).tail();
        self.segments.state(id).map_or_else(
            || "agent turn".to_string(),
            |state| state.stall_diagnosis(&stderr, self.harness_version.as_deref()),
        )
    }

    // ---------------------------------------------------------------------
    // Carrying out effects
    // ---------------------------------------------------------------------

    async fn carry_out(&mut self) {
        let given_up: Vec<u64> = self
            .triggers
            .iter()
            .filter(|(_, written)| written.is_closed())
            .map(|(number, _)| *number)
            .collect();
        for number in given_up {
            self.triggers.remove(&number);
            self.segments.forget_trigger(number);
        }
        loop {
            let effects = self.segments.take_effects(Instant::now());
            if effects.is_empty() {
                break;
            }
            for effect in effects {
                self.apply(effect).await;
            }
        }
        self.start_write();
        let quiet = self.segments.is_quiet();
        self.shared.idle.send_if_modified(|idle| {
            let changed = *idle != quiet;
            *idle = quiet;
            changed
        });
    }

    async fn apply(&mut self, effect: Effect) {
        match effect {
            Effect::Event(id, event) => {
                if let Some(reader) = self.readers.get(&id) {
                    // Nobody reads a detached turn.
                    let _ = reader.send(TurnMessage::Event(event));
                }
            }
            Effect::End(id, outcome) => {
                if let Err(error) = &outcome {
                    tracing::debug!("Agent turn {id} failed: {}", ErrorChain(error));
                }
                if let Some(reader) = self.readers.remove(&id) {
                    let _ = reader.send(TurnMessage::End(outcome.map(Box::new)));
                }
            }
            Effect::Background(id, origin) => self.deliver(id, origin),
            Effect::Send(sender, event) => self.outbox.push_back(Outgoing {
                event,
                what: match sender {
                    Sender::Turn(_) => "the message",
                    Sender::Trigger(_) => "a trigger's message",
                },
                writer: Writer::Input(sender),
            }),
            Effect::Halt(id) => {
                // tests/antigravity_scripted/cancel.rs counts halts by this
                // line.
                tracing::debug!("Halting the harness to stop agent turn {id}.");
                self.outbox.push_back(Outgoing {
                    event: InputEvent::HaltRequest(true),
                    what: "a halt",
                    writer: Writer::Halt,
                });
            }
            Effect::AbortWork(id) => self.jobs.retain(|_, job| {
                let stopped = job.turn == Some(id);
                if stopped {
                    job.task.abort();
                }
                !stopped
            }),
            Effect::Answer {
                turn,
                request,
                refused,
            } => self.answer(turn, request, refused),
            Effect::SessionOver(kind) => {
                let why = format!("an earlier turn ended the session ({kind}); spawn a new agent");
                self.end_session(&why, &why, None).await;
            }
        }
    }

    /// Hands a turn the agent started to the subscriber, if there is one.
    fn deliver(&mut self, id: TurnId, origin: TurnOrigin) {
        let Some(subscriber) = &self.subscriber else {
            return;
        };
        let (reader, messages) = unbounded_channel();
        let turn = AgentTurn::new(id, origin, self.shared.commands.clone(), messages);
        match subscriber.send(turn) {
            Ok(()) => {
                self.readers.insert(id, reader);
            }
            Err(unread) => {
                unread.0.detach();
                self.subscriber = None;
            }
        }
    }

    fn answer(&mut self, turn: Option<TurnId>, request: Request, refused: Option<&'static str>) {
        let what = request.answer_name();
        let refusal = ClientCode::refuse(&request, refused.unwrap_or("its hook or tool broke"));
        if refused.is_some() {
            self.outbox.push_back(Outgoing {
                event: refusal,
                what,
                writer: Writer::Answer(turn),
            });
            return;
        }
        let running = Running::default();
        let (client, label) = (Arc::clone(&self.client), running.clone());
        let task = self
            .work
            .spawn(async move { client.answer(request, &label).await });
        self.jobs.insert(
            task.id(),
            Job {
                turn,
                what,
                running,
                task,
                refusal,
            },
        );
    }

    /// Starts writing the next message, one at a time.
    ///
    /// A message of a turn with a deadline is bounded by that deadline alone:
    /// `time_passed` drops it, and says what held the turn. Its own bound
    /// comes later, for a turn that ends first. Any other message has
    /// [`SEND_TIMEOUT`].
    fn start_write(&mut self) {
        if self.writing.is_some() || self.write_failure.is_some() {
            return;
        }
        let Some(Outgoing {
            event,
            what,
            writer,
        }) = self.outbox.pop_front()
        else {
            return;
        };
        let deadline = writer.turn().and_then(|id| self.segments.deadline(id));
        let bound = Instant::now() + SEND_TIMEOUT;
        let bound = deadline.map_or(bound, |deadline| deadline.max(bound) + LAST_WORDS);
        let sink = self.session.sink_handle();
        self.writing = Some(Writing {
            done: Box::pin(async move { sink.send_before(&event, bound).await }),
            what,
            writer,
        });
    }

    // ---------------------------------------------------------------------
    // The session's end
    // ---------------------------------------------------------------------

    fn connection_closed(&self, why: &str) -> AntigravityError {
        AntigravityError::ConnectionClosed {
            message: why.to_string(),
            stderr: lock_ring(&self.stderr).tail(),
        }
    }

    /// Fails everything that is pending because of `why`, the turn at work
    /// with `error` itself if there is one, and refuses what comes later
    /// because of `afterwards`.
    async fn end_session(
        &mut self,
        why: &str,
        afterwards: &str,
        mut error: Option<AntigravityError>,
    ) {
        if self.over.is_some() {
            return;
        }
        self.over = Some(afterwards.to_string());
        self.shared.alive.store(false, Ordering::Release);
        // What the harness printed as it went is a moment behind.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let waiting = self.segments.close();
        for effect in self.segments.take_effects(Instant::now()) {
            if let Effect::Event(id, event) = effect
                && let Some(reader) = self.readers.get(&id)
            {
                let _ = reader.send(TurnMessage::Event(event));
            }
        }
        for id in waiting {
            let error = error.take().unwrap_or_else(|| self.connection_closed(why));
            if let Some(reader) = self.readers.remove(&id) {
                let _ = reader.send(TurnMessage::End(Err(error)));
            }
        }
        for (_, written) in std::mem::take(&mut self.triggers) {
            let _ = written.send(Err(self.connection_closed(why)));
        }
        self.readers.clear();
        self.subscriber = None;
        self.work.abort_all();
        self.jobs.clear();
        self.outbox.clear();
        self.writing = None;
    }

    async fn shut_down(&mut self) {
        let active = self.segments.is_active();
        self.end_session("the agent was shut down", "the agent was shut down", None)
            .await;
        if self.connected && self.client.lifecycle.session_end.is_some() {
            self.run_session_end_hooks(active).await;
        }
        self.session.close().await;
    }

    /// Asks the harness to end the session and answers its hook calls until
    /// it confirms. Best-effort and bounded by [`SESSION_END_TIMEOUT`]:
    /// shutdown proceeds either way. A run under way (`active`) is halted
    /// first, as nobody waits for it.
    async fn run_session_end_hooks(&mut self, active: bool) {
        let deadline = Instant::now() + SESSION_END_TIMEOUT;
        let halt = active.then_some(InputEvent::HaltRequest(true));
        for request in halt
            .into_iter()
            .chain([InputEvent::SessionEndRequest(true)])
        {
            if let Err(e) = self
                .session
                .sink_handle()
                .send_before(&request, deadline)
                .await
            {
                tracing::warn!(
                    "Could not ask the harness to end the session: {}",
                    ErrorChain(&e)
                );
                return;
            }
        }
        let answered = tokio::time::timeout_at(deadline, async {
            loop {
                let payload = match self.session.next_event().await {
                    Ok(Some(event)) => event.payload,
                    Ok(None) => return,
                    Err(e) => {
                        tracing::debug!(
                            "Reading the harness's last messages failed: {}",
                            ErrorChain(&e)
                        );
                        return;
                    }
                };
                let Some(payload) = payload else { continue };
                if payload.is_session_end_response() {
                    return;
                }
                let Some(request) = request_in(payload) else {
                    continue;
                };
                let answer = if is_hook(&request, &LifecycleHook::OnSessionEnd) {
                    self.client.answer(request, &Running::default()).await.0
                } else {
                    ClientCode::refuse(&request, "the agent is shutting down")
                };
                if let Err(e) = self
                    .session
                    .sink_handle()
                    .send_before(&answer, deadline)
                    .await
                {
                    tracing::debug!("Could not answer during session end: {}", ErrorChain(&e));
                }
            }
        })
        .await;
        if answered.is_err() {
            tracing::warn!("The session-end hooks did not finish within {SESSION_END_TIMEOUT:?}.");
        }
    }
}

/// The request in a harness message that waits for an answer, for the
/// exchanges before the first turn and after the last.
pub(super) fn request_in(payload: OutputPayload) -> Option<Request> {
    match payload {
        OutputPayload::CallHookRequest(request) => Some(Request::Hook(request)),
        OutputPayload::ToolCall(call) => Some(Request::Tool(call)),
        OutputPayload::PolicyDecisionRequest(request) => Some(Request::Policy(request)),
        OutputPayload::StepUpdate(step) if step.state == Some(StepState::WaitingForUser) => {
            if step.tool_confirmation_request.is_some() {
                Some(Request::Confirmation(step))
            } else {
                step.questions_request
                    .is_some()
                    .then_some(Request::Questions(step))
            }
        }
        OutputPayload::StepUpdate(_)
        | OutputPayload::TrajectoryStateUpdate(_)
        | OutputPayload::InitializeConversationResponse(_)
        | OutputPayload::SessionEndResponse(_)
        | OutputPayload::Unknown { .. } => None,
    }
}

/// Whether the harness is calling this lifecycle hook.
pub(super) fn is_hook(request: &Request, hook: &LifecycleHook) -> bool {
    matches!(request, Request::Hook(request) if request.hook_type.as_ref() == Some(hook))
}

/// The end of the write in progress; `None` when there is none.
async fn finish_write(writing: &mut Option<Writing>) -> Option<Result<(), AntigravityError>> {
    match writing {
        Some(writing) => Some(writing.done.as_mut().await),
        None => None,
    }
}

/// Waits until `due`, or for ever.
async fn sleep_until(due: Option<Instant>) {
    match due {
        Some(due) => tokio::time::sleep_until(due).await,
        None => std::future::pending().await,
    }
}
