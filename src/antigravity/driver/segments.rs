//! Which turn each harness message belongs to.
//!
//! The harness reports one conversation: its trajectory states say when its
//! run starts and rests, not where one input's work ends and the next one's
//! begins. What marks that is the input's echo, a step the harness adds to
//! the main trajectory as it hands the input to the model. [`Segments`]
//! cuts the conversation into turns at those echoes. It does no I/O: the
//! driver feeds it what arrived and carries out the [`Effect`]s it asks for.
//! What each harness message does to the turns is in `segments/receive.rs`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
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

/// How long the harness gets to act on something it always answers at once:
/// a halt, a denied message, or a message whose turn is already over. Past
/// it the client goes on without the answer.
pub(super) const SETTLE_TIMEOUT: Duration = Duration::from_secs(5);

/// Whose message is on its way to the harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sender {
    /// The message of a turn the caller started.
    Turn(TurnId),
    /// A trigger's, by the driver's number for it. Its turn has no id
    /// until its echo opens one.
    Trigger(u64),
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
    /// Send an input.
    Send(Sender, InputEvent),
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
}

/// An input the harness was sent and has not echoed.
#[derive(Debug)]
struct Awaiting {
    sender: Sender,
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

    /// Takes what the driver has to do, in order. Inputs that can go out
    /// now are sent, one at a time.
    pub(super) fn take_effects(&mut self, now: Instant) -> Vec<Effect> {
        self.flush_events();
        self.pump(now);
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

    /// Forgets an input that did not reach the harness.
    pub(super) fn not_sent(&mut self, sender: Sender) {
        if self.awaiting.as_ref().is_some_and(|a| a.sender == sender) {
            self.awaiting = None;
            if let Sender::Turn(id) = sender {
                self.turns.remove(&id);
            }
        }
    }

    /// Cancels a turn: it resolves with what it has. Nothing happens to one
    /// that is over.
    pub(super) fn cancel(&mut self, id: TurnId, now: Instant) {
        self.stop(id, None, now);
    }

    /// Ends a turn at once with `error` and stops its work. Nothing
    /// happens to one that is over.
    pub(super) fn fail(&mut self, id: TurnId, error: AntigravityError, now: Instant) {
        self.stop(id, Some(error), now);
    }

    fn stop(&mut self, id: TurnId, error: Option<AntigravityError>, now: Instant) {
        let sender = Sender::Turn(id);
        let queued = self.queue.iter().any(|(who, _)| *who == sender);
        let sent = self.awaiting.as_ref().is_some_and(|a| a.sender == sender);
        let Some(turn) = self.turns.get_mut(&id) else {
            return;
        };
        if turn.dead.is_some() {
            // Timed out while the harness was stopping it for a cancel.
            if turn.dead == Some(Dead::Cancelled)
                && let Some(error) = error
            {
                turn.dead = Some(Dead::Ended);
                self.effects.push(Effect::End(id, Err(error)));
            }
            return;
        }
        if queued {
            self.queue.retain(|(who, _)| *who != sender);
            turn.dead = Some(Dead::Cancelled);
            self.end_with(id, error);
            self.turns.remove(&id);
            return;
        }
        if sent {
            // The harness has the message but has not started on it, so
            // there is no output to wait for. Its echo, if it still comes,
            // is halted then (`open`).
            turn.dead = Some(Dead::Cancelled);
            self.end_with(id, error);
            self.effects.push(Effect::AbortWork(id));
            if let Some(awaiting) = &mut self.awaiting {
                awaiting.give_up = Some(now + SETTLE_TIMEOUT);
                if let Some(request) = awaiting.pre_turn.take() {
                    self.effects.push(Effect::Answer {
                        turn: Some(id),
                        request: Request::Hook(request),
                        refused: Some(REFUSED),
                    });
                    self.message_denied(REFUSED, now);
                }
            }
            return;
        }
        // The events that led up to a failure go out before it.
        self.flush_events();
        if let Some(turn) = self.turns.get_mut(&id) {
            turn.dead = Some(Dead::Cancelled);
        }
        if error.is_some() {
            self.end_with(id, error);
        }
        self.effects.push(Effect::AbortWork(id));
        self.halt(id, now);
    }

    /// Ends a dead turn for its reader, who hears nothing more of it.
    fn end_with(&mut self, id: TurnId, error: Option<AntigravityError>) {
        let Some(turn) = self.turns.get_mut(&id) else {
            return;
        };
        if turn.dead.replace(Dead::Ended) == Some(Dead::Ended) {
            return;
        }
        let outcome = match error {
            Some(error) => Err(error),
            None => {
                let mut response = turn.state.take_response();
                response.cancelled = true;
                response.shared_with = std::mem::take(&mut turn.shared_with);
                Ok(response)
            }
        };
        self.effects.push(Effect::End(id, outcome));
    }

    /// Halts the harness for `id`, unless a halt is out or its run is over.
    /// The halt stops every turn that is still at work.
    fn halt(&mut self, id: TurnId, now: Instant) {
        if self.run == Run::Idle {
            self.settle(None);
            return;
        }
        if self.halting.is_some() {
            return;
        }
        let working: Vec<TurnId> = self
            .open_turns()
            .filter(|(id, turn)| turn.answer_at.is_none() || self.has_live_subagents(**id))
            .map(|(id, _)| *id)
            .collect();
        for id in working {
            if let Some(turn) = self.turns.get_mut(&id) {
                turn.cut_short = true;
            }
        }
        self.halting = Some(now + SETTLE_TIMEOUT);
        self.effects.push(Effect::Halt(id));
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

    /// The message being sent was refused before the model saw it, so no
    /// echo follows. On a harness at rest its run then ends with the
    /// reason; one that is running says nothing (harness 0.1.24).
    fn message_denied(&mut self, reason: &str, now: Instant) {
        if let Some(Awaiting {
            sender: Sender::Turn(id),
            ..
        }) = self.awaiting.take()
        {
            self.turns.remove(&id);
        }
        self.denial = Some(reason.to_string());
        if self.run != Run::Running {
            self.denying = Some(now + SETTLE_TIMEOUT);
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

    /// Goes on without what the harness should have reported by now.
    pub(super) fn tick(&mut self, now: Instant) {
        if self.halting.is_some_and(|until| until <= now) {
            tracing::warn!(
                "The harness did not come to rest within {SETTLE_TIMEOUT:?} of a halt; going on."
            );
            self.settle(None);
        }
        if self.denying.is_some_and(|until| until <= now) {
            self.denying = None;
        }
        if let Some(awaiting) = &mut self.awaiting
            && awaiting.give_up.is_some_and(|until| until <= now)
        {
            if self.run == Run::Running {
                // It joins the run at the next model call.
                awaiting.give_up = Some(now + SETTLE_TIMEOUT);
            } else {
                tracing::warn!("The harness never took up a message it was sent; going on.");
                if let Sender::Turn(id) = awaiting.sender {
                    self.turns.remove(&id);
                }
                self.awaiting = None;
            }
        }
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

    /// The turn a trajectory works for now.
    fn owner(&self, id: Option<&str>, parent: Option<&str>) -> Option<TurnId> {
        id.and_then(|id| self.subagents.get(id))
            .or_else(|| parent.and_then(|parent| self.subagents.get(parent)))
            .map_or(self.current, |subagent| subagent.owner)
    }

    /// The turn a main-trajectory step belongs to, which for a late update
    /// of an older step is not the one at work.
    fn owner_of_step(&self, index: u32) -> Option<TurnId> {
        self.cuts
            .iter()
            .rev()
            .find(|(start, _)| *start <= index)
            .map(|(_, id)| *id)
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

    /// Sends the next input, when the harness is ready for one.
    ///
    /// One at a time, each only once the last was echoed and the run is at
    /// rest: harness 0.1.24 can end the session on an input that arrives as
    /// another starts a run, or just after a halt.
    fn pump(&mut self, now: Instant) {
        if self.run == Run::Running
            || self.awaiting.is_some()
            || self.halting.is_some()
            || self.denying.is_some()
        {
            return;
        }
        let Some((sender, input)) = self.queue.pop_front() else {
            return;
        };
        let give_up = match sender {
            Sender::Turn(_) => None,
            Sender::Trigger(_) => now.checked_add(self.trigger_patience),
        };
        self.awaiting = Some(Awaiting {
            sender,
            give_up,
            pre_turn: None,
        });
        self.effects.push(Effect::Send(sender, input));
    }
}

#[cfg(test)]
#[path = "segments_tests.rs"]
mod tests;
