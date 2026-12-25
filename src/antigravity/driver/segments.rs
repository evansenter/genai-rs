//! Which turn each harness message belongs to.
//!
//! The harness reports one conversation: its trajectory states say when its
//! run starts and rests, not where one input's work ends and the next one's
//! begins. What marks that is the input's echo, a step the harness adds to
//! the main trajectory as it hands the input to the model. [`Segments`]
//! cuts the conversation into turns at those echoes. It does no I/O: the
//! driver feeds it what arrived and carries out the [`Effect`]s it asks for.
//! What each harness message does to the turns is in `segments/receive.rs`,
//! and how a turn is stopped before its end in `segments/stop.rs`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::time::Duration;

use tokio::time::Instant;

use super::TurnId;
use crate::antigravity::protocol::{CallHookRequest, InputEvent, TrajectoryState};
use crate::antigravity::turn::{StepKey, TurnState, non_blank, step_key};
use crate::antigravity::turn_requests::{Note, Request};
use crate::antigravity::{
    AgentEvent, AntigravityError, ChatResponse, TrajectoryRef, TurnFailure, TurnOrigin,
};

mod receive;
mod stop;

/// How long the harness gets to act on something it always answers at once:
/// a halt, or a denied message. Past it the client goes on without the
/// answer.
pub(super) const SETTLE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a harness that is not working may leave a message without its
/// echo, once the message's turn is over. The client cannot go on without
/// that echo, which it would take for the next message's, so the session
/// ends: hence longer than [`SETTLE_TIMEOUT`].
pub(super) const ECHO_TIMEOUT: Duration = Duration::from_secs(30);

/// Whose message is on its way to the harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sender {
    /// The message of a turn the caller started.
    Turn(TurnId),
    /// A trigger's, by the driver's number for it. Its turn has no id
    /// until its echo opens one.
    Trigger(u64),
}

/// An input to write now.
#[derive(Debug)]
pub(super) struct Input {
    pub(super) sender: Sender,
    pub(super) event: InputEvent,
    /// For the write to set as the message goes into the socket: from then
    /// on the harness may get it.
    pub(super) handed: Arc<AtomicBool>,
}

/// What the driver has to do.
#[derive(Debug)]
pub(super) enum Effect {
    /// Hand the turn's reader an event.
    Event(TurnId, AgentEvent),
    /// The turn is over.
    End(TurnId, Result<ChatResponse, AntigravityError>),
    /// The agent started this turn itself.
    Background(TurnId, TurnOrigin),
    /// Drop the write of this input, none of which is in the socket yet.
    Withdraw(Sender),
    /// Halt the harness, to stop this turn.
    Halt(TurnId),
    /// Stop the client's own work (tools, hooks) for the turn.
    AbortWork(TurnId),
    /// Answer a harness request, or refuse it for the reason given.
    Answer {
        turn: Option<TurnId>,
        request: Request,
        refused: Option<&'static str>,
    },
    /// The harness ends the session after this failure.
    SessionOver(TurnFailure),
    /// The harness never echoed a message whose turn is over, so the next
    /// echo could be that message's or a later one's.
    EchoLost,
}

/// What the harness's run is doing, from the main trajectory's states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Run {
    Idle,
    Running,
    /// At rest until a subagent, timer or background command wakes it.
    Waiting,
}

/// How a turn that must not go on was ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dead {
    /// Its response is due once the harness has stopped.
    Cancelled,
    /// Its reader has the outcome already.
    Ended,
}

#[derive(Debug)]
struct Turn {
    origin: TurnOrigin,
    state: TurnState,
    deadline: Option<Instant>,
    /// The step of its latest completed answer, unless the model has gone
    /// on since.
    answer_at: Option<u32>,
    /// The harness's run came to rest while it was open.
    at_rest: bool,
    shared_with: Vec<TurnOrigin>,
    /// A halt stopped it before it was done.
    cut_short: bool,
    dead: Option<Dead>,
}

impl Turn {
    fn new(origin: TurnOrigin, deadline: Option<Instant>) -> Self {
        Self {
            origin,
            state: TurnState::default(),
            deadline,
            answer_at: None,
            at_rest: false,
            shared_with: Vec::new(),
            cut_short: false,
            dead: None,
        }
    }

    /// Whether it was stopped: itself, or by another turn's halt.
    const fn is_stopped(&self) -> bool {
        self.cut_short || self.dead.is_some()
    }
}

/// An input being written, or written and not echoed.
#[derive(Debug)]
struct Awaiting {
    sender: Sender,
    /// Whether any of it is in the socket (see [`Input::handed`]).
    handed: Arc<AtomicBool>,
    /// Whether all of it is.
    written: bool,
    /// When to stop waiting for the echo.
    give_up: Option<Instant>,
    /// The pre-turn hook request it is held at.
    pre_turn: Option<Box<CallHookRequest>>,
}

#[derive(Debug)]
struct Subagent {
    owner: Option<TurnId>,
    state: Option<TrajectoryState>,
}

impl Subagent {
    fn is_live(&self) -> bool {
        !matches!(
            self.state,
            Some(TrajectoryState::Idle | TrajectoryState::Cancelled)
        )
    }
}

/// A halted run that has not been seen to end.
#[derive(Debug)]
struct Abandoned {
    /// The turn it was stopped for.
    turn: TurnId,
    /// A new input has reached the model since, so the main trajectory works
    /// for that one now. A subagent may still work for the old run.
    resumed: bool,
}

/// The turns of one session, and the harness state that decides them.
#[derive(Debug)]
pub(super) struct Segments {
    /// The main trajectory: the conversation's id, or else the first one
    /// seen with no parent.
    main: Option<String>,
    run: Run,
    turns: BTreeMap<TurnId, Turn>,
    /// The turn the main trajectory is working for.
    current: Option<TurnId>,
    /// Which turn owns the main trajectory's steps from an index on.
    cuts: Vec<(u32, TurnId)>,
    last_echo: Option<u32>,
    queue: VecDeque<(Sender, InputEvent)>,
    awaiting: Option<Awaiting>,
    subagents: HashMap<String, Subagent>,
    /// Set while a halt is out: when to stop waiting for the harness.
    halting: Option<Instant>,
    /// Set from a halt until the main trajectory is idle, however long that
    /// takes.
    abandoned: Option<Abandoned>,
    /// Every turn stopped before its end. Kept after the turns are gone: the
    /// harness may still ask something for one, its subagents above all.
    stopped: HashSet<TurnId>,
    /// Set while the harness still has to report a denied message's end.
    denying: Option<Instant>,
    /// The latest pre-turn denial's reason, which the harness repeats as
    /// the error the run ends with.
    denial: Option<String>,
    /// Requests answered while a step waits: the harness repeats them.
    handled_waits: HashSet<(StepKey, &'static str)>,
    ids: Arc<AtomicU64>,
    background_timeout: Option<Duration>,
    /// How long a trigger's message may go without an echo.
    trigger_patience: Duration,
    effects: Vec<Effect>,
}

/// Why a request of a turn that is over is refused.
pub(super) const REFUSED: &str = "the turn was cancelled";

impl Segments {
    pub(super) fn new(
        main: Option<String>,
        ids: Arc<AtomicU64>,
        background_timeout: Option<Duration>,
    ) -> Self {
        Self {
            main,
            run: Run::Idle,
            turns: BTreeMap::new(),
            current: None,
            cuts: Vec::new(),
            last_echo: None,
            queue: VecDeque::new(),
            awaiting: None,
            subagents: HashMap::new(),
            halting: None,
            abandoned: None,
            stopped: HashSet::new(),
            denying: None,
            denial: None,
            handled_waits: HashSet::new(),
            ids,
            background_timeout,
            trigger_patience: background_timeout
                .unwrap_or(crate::antigravity::DEFAULT_TURN_TIMEOUT),
            effects: Vec::new(),
        }
    }

    /// Takes what the driver has to do, in order.
    pub(super) fn take_effects(&mut self) -> Vec<Effect> {
        self.flush_events();
        std::mem::take(&mut self.effects)
    }

    // ---------------------------------------------------------------------
    // What the caller asks for
    // ---------------------------------------------------------------------

    /// Queues a turn's message.
    pub(super) fn start(&mut self, id: TurnId, input: InputEvent, deadline: Option<Instant>) {
        self.turns.insert(id, Turn::new(TurnOrigin::User, deadline));
        self.queue.push_back((Sender::Turn(id), input));
    }

    /// Queues a trigger's message.
    pub(super) fn trigger(&mut self, number: u64, message: String) {
        self.queue.push_back((
            Sender::Trigger(number),
            InputEvent::AutomatedTrigger(message),
        ));
    }

    /// Drops a trigger's message that has not gone out.
    pub(super) fn forget_trigger(&mut self, number: u64) {
        self.queue
            .retain(|(sender, _)| *sender != Sender::Trigger(number));
    }

    /// The next input to write, when the harness is ready for one. From
    /// here on it is on its way, and no other follows until its echo.
    ///
    /// One at a time, each only once the last was echoed and the run is at
    /// rest: harness 0.1.24 can end the session on an input that arrives as
    /// another starts a run, or just after a halt.
    pub(super) fn next_input(&mut self, now: Instant) -> Option<Input> {
        if self.run == Run::Running
            || self.awaiting.is_some()
            || self.halting.is_some()
            || self.denying.is_some()
        {
            return None;
        }
        let (sender, event) = self.queue.pop_front()?;
        let handed = Arc::new(AtomicBool::new(false));
        self.awaiting = Some(Awaiting {
            sender,
            handed: Arc::clone(&handed),
            written: false,
            give_up: match sender {
                Sender::Turn(_) => None,
                Sender::Trigger(_) => now.checked_add(self.trigger_patience),
            },
            pre_turn: None,
        });
        Some(Input {
            sender,
            event,
            handed,
        })
    }

    /// The whole of this input is in the socket.
    pub(super) fn written(&mut self, sender: Sender, now: Instant) {
        if let Some(awaiting) = &mut self.awaiting
            && awaiting.sender == sender
        {
            awaiting.written = true;
            self.expect_echo(now);
        }
    }

    // ---------------------------------------------------------------------
    // What the client's own code answered
    // ---------------------------------------------------------------------

    /// Records what answering a request showed, before the answer goes out.
    pub(super) fn note(&mut self, turn: Option<TurnId>, note: Note, now: Instant) {
        match note {
            Note::None => {}
            Note::PreTurn { denied } => {
                // Only a request held for the message on its way decides
                // that message: a subagent's turn has a pre-turn hook too.
                let held = self
                    .awaiting
                    .as_mut()
                    .and_then(|awaiting| awaiting.pre_turn.take())
                    .is_some();
                let (true, Some(reason), Some(id)) = (held, denied, turn) else {
                    return;
                };
                if let Some(turn) = self.turns.get_mut(&id) {
                    turn.dead = Some(Dead::Cancelled);
                    let error = AntigravityError::turn(TurnFailure::Denied, reason.clone());
                    self.end_with(id, Some(error));
                    self.message_denied(&reason, now);
                }
            }
            Note::Dispatched {
                name,
                id,
                trajectory_id,
            } => {
                let trajectory = self.reference(trajectory_id.as_deref(), None);
                if let Some(turn) = turn.and_then(|id| self.turns.get_mut(&id)) {
                    turn.state.events.push(AgentEvent::ToolCallDispatched {
                        name,
                        id,
                        trajectory,
                    });
                }
            }
            Note::Denied(denial) => {
                if let Some(turn) = turn.and_then(|id| self.turns.get_mut(&id)) {
                    turn.state.hook_denials.push(denial);
                }
            }
            Note::ConfirmationDenied {
                step,
                action,
                decision,
            } => {
                let trajectory = self.reference(
                    step.trajectory_id.as_deref(),
                    step.parent_trajectory_id.as_deref(),
                );
                if let Some(turn) = turn.and_then(|id| self.turns.get_mut(&id)) {
                    turn.state.announce_tool_action(
                        &step_key(&step),
                        *action,
                        decision,
                        trajectory,
                    );
                }
            }
        }
    }

    // ---------------------------------------------------------------------
    // Time
    // ---------------------------------------------------------------------

    /// The turns past their deadline, for the driver to
    /// [`fail`](Self::fail).
    pub(super) fn expired(&self, now: Instant) -> Vec<TurnId> {
        self.turns
            .iter()
            .filter(|(_, turn)| turn.dead != Some(Dead::Ended))
            .filter(|(_, turn)| turn.deadline.is_some_and(|deadline| deadline <= now))
            .map(|(id, _)| *id)
            .collect()
    }

    /// When [`expired`](Self::expired) or [`tick`](Self::tick) is next due.
    pub(super) fn next_deadline(&self) -> Option<Instant> {
        self.turns
            .values()
            .filter(|turn| turn.dead != Some(Dead::Ended))
            .filter_map(|turn| turn.deadline)
            .chain(self.halting)
            .chain(self.denying)
            .chain(self.awaiting.as_ref().and_then(|a| a.give_up))
            .min()
    }

    // ---------------------------------------------------------------------
    // What the driver asks about
    // ---------------------------------------------------------------------

    /// Whether the agent has nothing to do: no turn, and none on its way.
    pub(super) fn is_quiet(&self) -> bool {
        self.run != Run::Running
            && self.turns.is_empty()
            && self.queue.is_empty()
            && self.awaiting.is_none()
    }

    /// Whether the harness's run is under way, or waits to be woken.
    pub(super) fn is_active(&self) -> bool {
        self.run != Run::Idle
    }

    /// Whether the turn's message is still queued here.
    pub(super) fn is_queued(&self, id: TurnId) -> bool {
        self.queue.iter().any(|(who, _)| *who == Sender::Turn(id))
    }

    /// The turn's deadline, while anyone waits for it.
    pub(super) fn deadline(&self, id: TurnId) -> Option<Instant> {
        self.turns
            .get(&id)
            .filter(|turn| turn.dead.is_none())
            .and_then(|turn| turn.deadline)
    }

    /// The turn's state, for a diagnosis.
    pub(super) fn state(&self, id: TurnId) -> Option<&TurnState> {
        self.turns.get(&id).map(|turn| &turn.state)
    }

    /// The turn a failure of the connection is about: the one at work, or
    /// else the one whose message is on its way.
    pub(super) fn current(&self) -> Option<TurnId> {
        self.current.or_else(|| self.awaited())
    }

    fn awaited(&self) -> Option<TurnId> {
        match self.awaiting.as_ref()?.sender {
            Sender::Turn(id) => Some(id),
            Sender::Trigger(_) => None,
        }
    }

    /// Forgets everything, as the session is over. Returns the turns whose
    /// readers still wait, the one at work first.
    pub(super) fn close(&mut self) -> Vec<TurnId> {
        self.flush_events();
        let first = self.current();
        let mut waiting: Vec<TurnId> = std::mem::take(&mut self.turns)
            .into_iter()
            .filter(|(_, turn)| turn.dead != Some(Dead::Ended))
            .map(|(id, _)| id)
            .collect();
        waiting.sort_by_key(|id| Some(*id) != first);
        self.queue.clear();
        self.awaiting = None;
        self.current = None;
        self.cuts.clear();
        self.subagents.clear();
        self.halting = None;
        self.abandoned = None;
        self.denying = None;
        self.run = Run::Idle;
        waiting
    }

    // ---------------------------------------------------------------------
    // Bookkeeping
    // ---------------------------------------------------------------------

    /// Learns the trajectories: the first with no parent is the main one if
    /// the harness did not name it, and one with a parent is a subagent's.
    fn observe(&mut self, id: Option<&str>, parent: Option<&str>) {
        let Some(id) = id else { return };
        match parent {
            None if self.main.is_none() => self.main = Some(id.to_string()),
            Some(parent) if !self.subagents.contains_key(id) => {
                let owner = self.owner(Some(parent), None);
                self.subagents
                    .insert(id.to_string(), Subagent { owner, state: None });
            }
            None | Some(_) => {}
        }
    }

    /// The turn a trajectory works for now. What a halted run still does is
    /// the stopped turn's, until a new input takes the main trajectory over;
    /// a trajectory nobody announced counts as the old run's until that run
    /// is seen to end.
    fn owner(&self, id: Option<&str>, parent: Option<&str>) -> Option<TurnId> {
        let (id, parent) = (non_blank(id), non_blank(parent));
        if let Some(subagent) = id
            .and_then(|id| self.subagents.get(id))
            .or_else(|| parent.and_then(|parent| self.subagents.get(parent)))
        {
            return subagent.owner;
        }
        let unannounced =
            self.main.is_some() && id.is_some_and(|id| self.main.as_deref() != Some(id));
        match &self.abandoned {
            Some(old) if unannounced || (self.current.is_none() && !old.resumed) => Some(old.turn),
            _ => self.current,
        }
    }

    /// The turn a main-trajectory step belongs to, which for a late update
    /// of an older step is not the one at work.
    fn owner_of_step(&self, index: u32) -> Option<TurnId> {
        self.cuts
            .iter()
            .rev()
            .find(|(start, _)| *start <= index)
            .map(|(_, id)| *id)
            .or_else(|| self.abandoned.as_ref().map(|old| old.turn))
    }

    /// Says whose trajectory `id` is, as far as is known.
    fn reference(&self, id: Option<&str>, parent: Option<&str>) -> TrajectoryRef {
        let id = non_blank(id);
        let is_subagent = if non_blank(parent).is_some()
            || id.is_some_and(|id| self.subagents.contains_key(id))
        {
            Some(true)
        } else if id.is_some() && id == self.main.as_deref() {
            Some(false)
        } else {
            None
        };
        TrajectoryRef {
            id: id.map(str::to_owned),
            is_subagent,
        }
    }

    fn has_live_subagents(&self, id: TurnId) -> bool {
        self.subagents
            .values()
            .any(|subagent| subagent.owner == Some(id) && subagent.is_live())
    }

    /// The turns whose input the model has seen.
    fn open_turns(&self) -> impl Iterator<Item = (&TurnId, &Turn)> {
        let awaited = self.awaited();
        self.turns
            .iter()
            .filter(move |(id, _)| Some(**id) != awaited && !self.is_queued(**id))
    }

    /// Hands out the events the turns have gathered; a turn that is over
    /// for its reader has none to give.
    fn flush_events(&mut self) {
        for (id, turn) in &mut self.turns {
            let events = std::mem::take(&mut turn.state.events);
            if turn.dead != Some(Dead::Ended) {
                self.effects
                    .extend(events.into_iter().map(|event| Effect::Event(*id, event)));
            }
        }
    }
}

#[cfg(test)]
#[path = "segments_tests.rs"]
mod tests;
