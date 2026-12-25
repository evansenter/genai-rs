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
//! for [`Effect`]s; this file carries them out. The post-turn hook is run in
//! `post_turn.rs`, and how a session ends is in `ending.rs`.

use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{oneshot, watch};
use tokio::task::{AbortHandle, JoinError, JoinSet};
use tokio::time::Instant;

use self::ending::Life;
use self::post_turn::PostTurns;
use self::segments::{Effect, Input, REFUSED, Segments, Sender};
use super::harness_stderr::{StderrRing, lock_ring};
use super::protocol::{InputEvent, OutputEvent};
use super::session::{SEND_TIMEOUT, Session};
use super::turn_requests::{ClientCode, Note, Request, Running};
use super::usage::UsageLedger;
use super::{AgentEvent, AgentTurn, AntigravityError, ChatResponse, TurnOrigin};
use crate::errors::ErrorChain;

mod echo;
pub(super) mod ending;
mod post_turn;
mod segments;

/// Names a turn for the agent's lifetime.
pub(super) type TurnId = u64;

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
    /// Break the driver, as a bug in it would.
    // Two attributes, here and on the two arms: Clippy takes only a plain
    // `cfg(test)` for test code, where a panic is allowed.
    #[cfg(test)]
    #[cfg(unix)]
    Panic,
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
    /// The answer if its turn is stopped: the harness waits for one.
    refusal: InputEvent,
    /// The answer if the task breaks.
    broken: InputEvent,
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
    /// Whether the session can still run a turn, and why it cannot.
    pub(super) life: Arc<Life>,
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
    post_turns: PostTurns,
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
    PostTurnHook,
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
            post_turns: PostTurns::default(),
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
                .chain(self.post_turns.next_deadline())
                .min();
            let wake = tokio::select! {
                command = self.commands.recv() => Wake::Command(command),
                read = self.session.next_event(), if self.connected => Wake::Read(Box::new(read)),
                Some(done) = self.work.join_next_with_id() => Wake::Worked(Box::new(done)),
                Some(written) = finish_write(&mut self.writing) => Wake::Written(written),
                Some(()) = self.post_turns.hook_returned() => Wake::PostTurnHook,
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
                Wake::Written(written) => self.written(written).await,
                Wake::PostTurnHook => self.post_turn_hook_returned(),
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
            Command::Cancel(id) => {
                if !self.cancel_post_turn(id) {
                    self.segments.cancel(id, Instant::now());
                }
            }
            Command::Subscribe(subscriber) => {
                // Dropping it at once ends the stream of a session that is
                // over.
                self.subscriber = self.over.is_none().then_some(subscriber);
            }
            // Handled by `run`, which it ends.
            Command::Shutdown(_) => {}
            #[cfg(test)]
            #[cfg(unix)]
            Command::Panic => panic!("the driver was told to break"),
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
        // Gone when its turn was stopped, which refused the request.
        let Some(job) = self.jobs.remove(&id) else {
            return;
        };
        let event = match answer {
            Some((event, note)) => {
                self.segments.note(job.turn, note, Instant::now());
                event
            }
            None => job.broken,
        };
        self.outbox.push_back(Outgoing {
            event,
            what: job.what,
            writer: Writer::Answer(job.turn),
        });
    }

    async fn written(&mut self, written: Result<(), AntigravityError>) {
        let Some(Writing { writer, what, .. }) = self.writing.take() else {
            return;
        };
        let error = match written {
            Ok(()) => {
                if let Writer::Input(sender) = writer {
                    self.segments.written(sender, Instant::now());
                    if let Sender::Trigger(number) = sender
                        && let Some(written) = self.triggers.remove(&number)
                    {
                        let _ = written.send(Ok(()));
                    }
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
        // The harness has stopped reading, part-way through a message that
        // it may yet get. Nothing can follow that message, so this is the
        // session's end.
        tracing::warn!("{}", ErrorChain(&error));
        if let Writer::Input(Sender::Trigger(number)) = writer {
            if let Some(written) = self.triggers.remove(&number) {
                let _ = written.send(Err(error));
            }
        } else if let Some(id) = writer.turn() {
            self.segments.fail(id, error, Instant::now());
        }
        let why = format!("the harness stopped reading: it did not take {what}; spawn a new agent");
        self.end_session(&why, &why, None).await;
    }

    async fn time_passed(&mut self) {
        let now = Instant::now();
        for id in self.segments.expired(now) {
            let error = AntigravityError::Timeout {
                operation: self.why_unfinished(id),
                timeout: self.turn_timeout.unwrap_or_default(),
            };
            self.segments.fail(id, error, now);
        }
        self.expire_post_turns(now);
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
            let effects = self.segments.take_effects();
            if effects.is_empty() {
                break;
            }
            for effect in effects {
                self.apply(effect).await;
            }
        }
        self.start_write();
        let quiet = self.segments.is_quiet() && self.post_turns.is_empty();
        self.shared.idle.send_if_modified(|idle| {
            let changed = *idle != quiet;
            *idle = quiet;
            changed
        });
    }

    async fn apply(&mut self, effect: Effect) {
        if self.over.is_some() {
            // The rest of a batch that ended the session: every turn has
            // failed, no more of the caller's code runs, and nothing more
            // goes to the harness.
            return;
        }
        match effect {
            Effect::Event(id, event) => self.event(id, event),
            Effect::Reply {
                turn,
                response,
                deadline,
            } => self.turn_replied(turn, response, deadline),
            Effect::End(id, outcome) => self.end_turn(id, outcome),
            Effect::Background(id, origin) => self.deliver(id, origin),
            Effect::Withdraw(sender) => {
                // Nothing of it is in the socket, so dropping the write is
                // enough.
                self.writing
                    .take_if(|writing| writing.writer == Writer::Input(sender));
            }
            Effect::Halt(id) => {
                // tests/antigravity_scripted/cancel.rs counts halts by this
                // line.
                tracing::debug!("Halting the harness to stop agent turn {id}.");
                // It acts on nothing else while it waits at a stop hook, and
                // what another turn's hook would answer has no effect now.
                self.refuse_jobs(|_| true);
                self.outbox.push_back(Outgoing {
                    event: InputEvent::HaltRequest(true),
                    what: "a halt",
                    writer: Writer::Halt,
                });
            }
            Effect::AbortWork(id) => self.refuse_jobs(|job| job.turn == Some(id)),
            Effect::Answer {
                turn,
                request,
                refused,
            } => self.answer(turn, request, refused),
            Effect::SessionOver(kind) => {
                let why = format!("an earlier turn ended the session ({kind}); spawn a new agent");
                self.end_session(&why, &why, None).await;
            }
            Effect::GiveUp(why) => self.end_session(why, why, None).await,
        }
    }

    fn event(&self, id: TurnId, event: AgentEvent) {
        if let Some(reader) = self.readers.get(&id) {
            // Nobody reads a detached turn.
            let _ = reader.send(TurnMessage::Event(event));
        }
    }

    /// Tells the turn's reader how it ended. A failure nobody reads, a
    /// detached turn's say, is logged.
    fn end_turn(&mut self, id: TurnId, outcome: Result<ChatResponse, AntigravityError>) {
        let end = TurnMessage::End(outcome.map(Box::new));
        let unread = match self.readers.remove(&id) {
            Some(reader) => reader.send(end).err().map(|unread| unread.0),
            None => Some(end),
        };
        if let Some(TurnMessage::End(Err(error))) = unread {
            tracing::warn!(
                "Agent turn {id}, which nobody reads, failed: {}",
                ErrorChain(&error)
            );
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

    /// Stops the jobs picked, and refuses the requests they were to answer.
    fn refuse_jobs(&mut self, is_stopped: impl Fn(&Job) -> bool) {
        for (_, job) in self.jobs.extract_if(|_, job| is_stopped(job)) {
            job.task.abort();
            self.outbox.push_back(Outgoing {
                event: job.refusal,
                what: job.what,
                writer: Writer::Answer(job.turn),
            });
        }
    }

    fn answer(&mut self, turn: Option<TurnId>, request: Request, refused: Option<&'static str>) {
        let what = request.answer_name();
        let refusal = ClientCode::refuse(&request, refused.unwrap_or(REFUSED));
        if refused.is_some() {
            self.outbox.push_back(Outgoing {
                event: refusal,
                what,
                writer: Writer::Answer(turn),
            });
            return;
        }
        let broken = ClientCode::refuse(&request, "its hook or tool broke");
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
                broken,
            },
        );
    }

    /// Starts writing the next message, one at a time: what the outbox
    /// holds, then the next input. An input stays in its queue until then,
    /// so one that is stopped before is never sent. None goes out while an
    /// ended turn's post-turn hook runs.
    ///
    /// A message once in the socket cannot be taken back, so its write goes
    /// on whatever happens to its turn. Its bound is the point where the
    /// harness counts as gone (`written`): [`SEND_TIMEOUT`], or the turn's
    /// deadline if that is later, which then says what held the turn.
    fn start_write(&mut self) {
        if self.writing.is_some() || self.write_failure.is_some() {
            return;
        }
        let (outgoing, handed) = if let Some(outgoing) = self.outbox.pop_front() {
            (outgoing, Arc::default())
        } else if self.post_turns.is_empty()
            && let Some(input) = self.segments.next_input(Instant::now())
        {
            let Input {
                sender,
                event,
                handed,
            } = input;
            let what = match sender {
                Sender::Turn(_) => "the message",
                Sender::Trigger(_) => "a trigger's message",
            };
            let writer = Writer::Input(sender);
            (
                Outgoing {
                    event,
                    what,
                    writer,
                },
                handed,
            )
        } else {
            return;
        };
        let Outgoing {
            event,
            what,
            writer,
        } = outgoing;
        let deadline = writer.turn().and_then(|id| self.segments.deadline(id));
        let bound = Instant::now() + SEND_TIMEOUT;
        let bound = deadline.map_or(bound, |deadline| deadline.max(bound) + LAST_WORDS);
        let sink = self.session.sink_handle();
        self.writing = Some(Writing {
            done: Box::pin(async move { sink.hand_over(&event, bound, &handed).await }),
            what,
            writer,
        });
    }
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
