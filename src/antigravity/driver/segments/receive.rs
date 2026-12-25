//! What each harness message does to the turns: cutting them at the inputs'
//! echoes, and passing the harness's requests to the client's code. What a
//! trajectory's state does is in `states.rs`.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use tokio::time::Instant;

use super::{Dead, Effect, Heard, REFUSED, Reply, Run, Segments, Sender, Turn, TurnId};
use crate::antigravity::driver::echo::{Echo, echo_of};
use crate::antigravity::protocol::{
    CallHookRequest, OutputPayload, StepSource, StepState, StepTarget, StepUpdate,
};
use crate::antigravity::turn::{non_blank, step_key};
use crate::antigravity::turn_requests::Request;
use crate::antigravity::usage::{self, Growth};
use crate::antigravity::{AgentEvent, AntigravityError, TurnFailure, TurnOrigin};

impl Segments {
    // ---------------------------------------------------------------------
    // What the harness reports
    // ---------------------------------------------------------------------

    /// Takes one harness message.
    pub(in crate::antigravity::driver) fn receive(&mut self, payload: OutputPayload, now: Instant) {
        match payload {
            OutputPayload::StepUpdate(step) => self.step(*step, now),
            OutputPayload::TrajectoryStateUpdate(update) => self.trajectory(&update),
            OutputPayload::ToolCall(call) => {
                let turn = self.owner(call.trajectory_id.as_deref(), None);
                self.ask(turn, Request::Tool(call), now);
            }
            OutputPayload::CallHookRequest(request) => self.hook(request, now),
            OutputPayload::PolicyDecisionRequest(request) => {
                let trajectory = request
                    .tool_args
                    .as_ref()
                    .and_then(|args| args.trajectory_id.as_deref());
                let turn = self.owner(trajectory, None);
                self.ask(turn, Request::Policy(request), now);
            }
            OutputPayload::SessionEndResponse(_) => {}
            OutputPayload::InitializeConversationResponse(_) => {
                tracing::warn!("Unexpected initializeConversationResponse mid-session; ignoring.");
            }
            OutputPayload::Unknown { event_type, data } => {
                tracing::warn!("Unknown harness event '{event_type}'; surfacing and continuing.");
                if let Some(turn) = self.current().and_then(|id| self.turns.get_mut(&id)) {
                    turn.state
                        .events
                        .push(AgentEvent::Unknown { event_type, data });
                }
            }
        }
    }

    /// Gives the turns the tokens used since the last report: a subagent's
    /// to the turn it works for, the rest to the turn at work.
    pub(in crate::antigravity::driver) fn usage(&mut self, growth: Growth) {
        let mut rest = growth.total;
        for (trajectory, used) in growth.by_trajectory {
            let Some(owner) = self.subagents.get(&trajectory).and_then(|s| s.owner) else {
                continue;
            };
            if Some(owner) == self.current {
                continue;
            }
            rest = usage::difference(&rest, Some(&used));
            if let Some(turn) = self.turns.get_mut(&owner) {
                usage::add(&mut turn.state.usage, &used);
            }
        }
        if let Some(turn) = self.current.and_then(|id| self.turns.get_mut(&id)) {
            usage::add(&mut turn.state.usage, &rest);
        }
    }

    fn step(&mut self, step: StepUpdate, now: Instant) {
        let trajectory_id = non_blank(step.trajectory_id.as_deref()).map(str::to_owned);
        let parent = non_blank(step.parent_trajectory_id.as_deref()).map(str::to_owned);
        self.observe(trajectory_id.as_deref(), parent.as_deref());
        let index = step.step_index.unwrap_or_default();
        let is_main = parent.is_none() && trajectory_id == self.main;

        if step.state != Some(StepState::WaitingForUser) {
            let key = step_key(&step);
            self.handled_waits.retain(|(waiting, _)| *waiting != key);
        }

        if is_main
            && self.last_echo.is_none_or(|last| index > last)
            && let Some(echo) = echo_of(&step)
        {
            self.last_echo = Some(index);
            self.echo(echo, index, now);
            return;
        }

        let turn = if is_main {
            self.owner_of_step(index)
        } else {
            self.owner(trajectory_id.as_deref(), parent.as_deref())
        };
        self.record(turn, &step, trajectory_id.as_deref(), is_main, now);
        if is_main && step.source == Some(StepSource::Model) && turn == self.current {
            self.model_went_on(now);
        }
        self.answer_wait(turn, step, now);
    }

    /// Halts a run in which the model goes on with a turn that was stopped,
    /// unless a message on its way, or another turn, would be stopped too.
    /// What the run asks of this client is refused either way.
    fn model_went_on(&mut self, now: Instant) {
        if let Some(id) = self.current
            && !self.turns.contains_key(&id)
            && self.awaiting.is_none()
            && self.open_turns().next().is_none()
        {
            self.halt(id, now);
        }
    }

    /// Records a step in its turn.
    fn record(
        &mut self,
        id: Option<TurnId>,
        step: &StepUpdate,
        trajectory_id: Option<&str>,
        is_main: bool,
        now: Instant,
    ) {
        let trajectory = self.reference(trajectory_id, step.parent_trajectory_id.as_deref());
        let index = step.step_index.unwrap_or_default();
        // A late update of the turn's latest input, or of a step before it,
        // says nothing of the reply to that.
        let is_late = self
            .cuts
            .iter()
            .rev()
            .find(|(_, turn)| Some(*turn) == id)
            .is_some_and(|(start, _)| index <= *start);
        let Some((id, turn)) = id.and_then(|id| Some((id, self.turns.get_mut(&id)?))) else {
            tracing::debug!(
                "A step of no turn under way (trajectory {trajectory_id:?}, index {:?}).",
                step.step_index
            );
            return;
        };
        if is_main && !is_late {
            let from_model = step.source == Some(StepSource::Model);
            let done = step.state == Some(StepState::Done);
            let said = step.target == Some(StepTarget::User)
                && step.text.as_deref().is_some_and(|text| !text.is_empty());
            if from_model && done && (said || step.finish.is_some()) {
                turn.reply = match turn.reply {
                    Reply::Answered(earlier) => Reply::Answered(earlier.max(index)),
                    Reply::Due | Reply::Working | Reply::Rested => Reply::Answered(index),
                };
            } else if (from_model || step.state == Some(StepState::Error))
                && !matches!(turn.reply, Reply::Answered(answer) if index <= answer)
            {
                turn.reply = Reply::Working;
            }
        }
        if let Err(error) = turn.state.step(step, &trajectory, is_main) {
            let AntigravityError::Turn { kind, .. } = &error else {
                self.fail(id, error, now);
                return;
            };
            let kind = *kind;
            self.flush_events();
            self.over(Some(id), error, kind);
        }
    }

    /// The harness ends the session with this failure, `id`'s.
    pub(super) fn over(&mut self, id: Option<TurnId>, error: AntigravityError, kind: TurnFailure) {
        if let Some(id) = id {
            if let Some(turn) = self.turns.get_mut(&id) {
                turn.dead.get_or_insert(Dead::Cancelled);
            }
            self.end_with(id, Some(error));
        }
        self.effects.push(Effect::SessionOver(kind));
    }

    /// Asks the client's code about a step that waits on it, once: the
    /// harness repeats the request until it is answered.
    fn answer_wait(&mut self, turn: Option<TurnId>, step: StepUpdate, now: Instant) {
        if step.state != Some(StepState::WaitingForUser) {
            return;
        }
        let key = step_key(&step);
        if step.tool_confirmation_request.is_some()
            && self.handled_waits.insert((key.clone(), "confirmation"))
        {
            self.ask(turn, Request::Confirmation(Box::new(step.clone())), now);
        }
        if step.questions_request.is_some() && self.handled_waits.insert((key, "questions")) {
            self.ask(turn, Request::Questions(Box::new(step)), now);
        }
    }

    /// Routes a hook request. The pre-turn hook asks about the message that
    /// is on its way, which has no echo yet.
    fn hook(&mut self, request: Box<CallHookRequest>, now: Instant) {
        let trajectory = non_blank(request.trajectory_id()).map(str::to_owned);
        // A subagent's turn has a pre-turn hook too, and may ask before the
        // subagent is announced.
        let is_main = trajectory.as_ref().is_none_or(|id| {
            !self.subagents.contains_key(id) && self.main.as_ref().is_none_or(|main| main == id)
        });
        if request.pre_turn_args.is_some()
            && is_main
            && let Some(id) = self.awaited()
        {
            self.taken_up();
            if self.turns.get(&id).is_some_and(|turn| turn.dead.is_none())
                && let Some(awaiting) = &mut self.awaiting
            {
                awaiting.at_hook = true;
            }
            self.ask(Some(id), Request::Hook(request), now);
            return;
        }
        let turn = self.owner(trajectory.as_deref(), None);
        self.ask(turn, Request::Hook(request), now);
    }

    /// The one place that decides whether the client's code runs for a
    /// request: not for a turn that was cancelled, dropped or timed out, or
    /// cut short by such a one's halt, nor for anything while a halt is out.
    fn ask(&mut self, turn: Option<TurnId>, request: Request, now: Instant) {
        let refused = self.halted.is_some() || turn.is_some_and(|id| self.stopped.contains(&id));
        // The rest of a refused message is known at once: no echo follows.
        let denied = refused
            && matches!(&request, Request::Hook(hook) if hook.pre_turn_args.is_some())
            && self.awaited().is_some()
            && self.awaited() == turn;
        self.effects.push(Effect::Answer {
            turn,
            request,
            refused: refused.then_some(REFUSED),
        });
        if denied {
            self.message_denied(REFUSED, now);
        }
    }

    // ---------------------------------------------------------------------
    // Cutting turns
    // ---------------------------------------------------------------------

    /// An input reached the model: the point where turns are cut.
    fn echo(&mut self, echo: Echo, index: u32, now: Instant) {
        self.run = Run::Running;
        match echo {
            Echo::User => {
                if let Some(id) = self.awaited() {
                    self.taken_up();
                    self.awaiting = None;
                    self.make_room(true, &TurnOrigin::User, Some(id), false, index);
                    self.open(id, index, now);
                } else if self.current().is_none() {
                    // Nothing this client sent: another writer's.
                    self.wake(
                        TurnOrigin::Unknown {
                            sender: "user".to_string(),
                        },
                        index,
                        now,
                    );
                }
            }
            Echo::System { sender, text } => {
                // "system" when a subagent went idle, naming it in the text,
                // and the subagent's own id when it called `send_message`.
                if sender == "system" || self.subagents.contains_key(&sender) {
                    self.subagent_reported(sender, &text, index, now);
                    return;
                }
                let origin = TurnOrigin::from_sender(sender);
                if origin == TurnOrigin::Trigger
                    && self
                        .awaiting
                        .as_ref()
                        .is_some_and(|a| matches!(a.sender, Sender::Trigger(_)))
                {
                    self.taken_up();
                    self.awaiting = None;
                }
                self.wake(origin, index, now);
            }
        }
    }

    /// Something other than the caller woke the agent.
    fn wake(&mut self, origin: TurnOrigin, index: u32, now: Instant) {
        let from_task = matches!(origin, TurnOrigin::Task { .. });
        if !self.make_room(false, &origin, None, from_task, index) {
            return;
        }
        let id = self.ids.fetch_add(1, Ordering::Relaxed);
        let deadline = self
            .background_timeout
            .and_then(|timeout| now.checked_add(timeout));
        self.turns.insert(id, Turn::new(origin.clone(), deadline));
        self.effects.push(Effect::Background(id, origin));
        self.open(id, index, now);
    }

    fn open(&mut self, id: TurnId, index: u32, now: Instant) {
        self.current = Some(id);
        self.cuts.push((index, id));
        if self.turns.get(&id).is_some_and(|turn| turn.dead.is_some()) {
            // Cancelled between its sending and its echo.
            self.halt(id, now);
        } else if self.halted.is_some() {
            self.cut_short(id);
        }
    }

    /// Takes the open turn out of the way of a new input. One that has
    /// answered is done. One still waiting for an answer shares the model's
    /// next reply with the new input: a turn the caller started keeps that
    /// reply over one the agent started. Returns whether the new input
    /// opens a turn, which it does not when the open one took it in.
    ///
    /// `task_ended` says the new input is a task's, so that one was pending
    /// when the open turn answered.
    fn make_room(
        &mut self,
        from_user: bool,
        origin: &TurnOrigin,
        new: Option<TurnId>,
        task_ended: bool,
        index: u32,
    ) -> bool {
        let Some(id) = self.current else {
            return true;
        };
        let delegating = self.is_delegating(id);
        let new_is_dead = new
            .and_then(|new| self.turns.get(&new))
            .is_some_and(|new| new.dead.is_some());
        let Some(turn) = self.turns.get_mut(&id) else {
            self.current = None;
            return true;
        };
        if turn.is_stopped() {
            self.finish(id, false);
        } else if delegating && (turn.is_answered() || turn.reply == Reply::Rested) {
            // It resumes when a subagent reports.
            self.current = None;
        } else if turn.is_answered() {
            self.finish(id, task_ended);
        } else if new_is_dead {
            // A message whose turn is over gets no reply to share: its halt
            // cuts this turn short.
            self.current = None;
        } else if from_user {
            turn.shared_with.push(origin.clone());
            turn.reply = Reply::Answered(index);
            let replaced = turn.origin.clone();
            if let Some(new) = new.and_then(|new| self.turns.get_mut(&new)) {
                new.shared_with.push(replaced);
            }
            if delegating {
                self.current = None;
            } else {
                self.finish(id, false);
            }
        } else {
            turn.shared_with.push(origin.clone());
            return false;
        }
        true
    }

    /// The model hears of a subagent: that it went idle, or a message it
    /// sent. The reply belongs to the turn that delegated.
    fn subagent_reported(&mut self, sender: String, text: &str, index: u32, now: Instant) {
        let delegated = self.heard_from(&sender, text);
        let owner = delegated
            .filter(|id| self.turns.contains_key(id))
            .or(self.current);
        if let Some(stopped) =
            delegated.filter(|id| self.stopped.contains(id) && !self.turns.contains_key(id))
        {
            // The harness keeps a report through a halt, and the next run
            // hears it just before what started it (0.1.24). A turn at work
            // keeps its reply. Otherwise the run is the stopped turn's until
            // another input's echo.
            let at_work = self.current.and_then(|id| self.turns.get(&id));
            if at_work.is_none_or(|turn| turn.is_answered() || turn.is_stopped()) {
                self.make_room(false, &TurnOrigin::User, None, false, index);
                self.current = Some(stopped);
                self.cuts.push((index, stopped));
            }
            return;
        }
        let Some(owner) = owner else {
            self.wake(TurnOrigin::Unknown { sender }, index, now);
            return;
        };
        if let Some(current) = self.current.filter(|current| *current != owner) {
            let origins = |turns: &BTreeMap<TurnId, Turn>, id: TurnId| {
                turns.get(&id).map(|turn| turn.origin.clone())
            };
            let answered = self
                .turns
                .get(&current)
                .is_none_or(|turn| turn.is_answered() || turn.dead.is_some());
            let yields = origins(&self.turns, current) != Some(TurnOrigin::User)
                && origins(&self.turns, owner) == Some(TurnOrigin::User);
            if answered || yields {
                if !answered && let Some(origin) = origins(&self.turns, current) {
                    self.share(owner, origin);
                }
                self.make_room(
                    !answered,
                    &origins(&self.turns, owner).unwrap_or(TurnOrigin::User),
                    None,
                    false,
                    index,
                );
            } else {
                // The open turn's reply covers the report too.
                let origin = origins(&self.turns, owner);
                if let Some(origin) = origins(&self.turns, current) {
                    self.share(owner, origin);
                }
                if let Some(origin) = origin {
                    self.share(current, origin);
                }
                if !self.is_delegating(owner) {
                    self.finish(owner, false);
                }
                return;
            }
        }
        if let Some(turn) = self.turns.get_mut(&owner) {
            turn.reply = Reply::Due;
        }
        self.current = Some(owner);
        self.cuts.push((index, owner));
    }

    /// The turn that delegated to the subagent the model hears of.
    fn heard_from(&mut self, sender: &str, text: &str) -> Option<TurnId> {
        let wrote = self.subagents.contains_key(sender);
        let id = if wrote {
            sender.to_string()
        } else {
            // Its answer follows its id, and may name another.
            let named = self.subagents.keys();
            let named = named.filter_map(|id| Some((text.find(id.as_str())?, id)));
            named.min()?.1.clone()
        };
        if let Some(earlier) = self.unheard.iter().position(|(of, ..)| *of == id) {
            let (_, owner, heard) = self.unheard[earlier];
            if !wrote || heard != Heard::AllButItsFailure {
                self.unheard.remove(earlier);
            }
            return Some(owner);
        }
        let subagent = self.subagents.get_mut(&id)?;
        if !wrote {
            subagent.heard = Heard::All;
        } else if !subagent.has_ended() {
            subagent.heard = Heard::Message;
        } else if subagent.heard != Heard::AllButItsFailure {
            subagent.heard = Heard::All;
        }
        subagent.owner
    }

    pub(super) fn share(&mut self, id: TurnId, origin: TurnOrigin) {
        if let Some(turn) = self.turns.get_mut(&id) {
            turn.shared_with.push(origin);
        }
    }
}
