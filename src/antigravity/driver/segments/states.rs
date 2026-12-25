//! What the trajectories' states do to the turns: following the subagents, and
//! ending the turns as the main trajectory comes to rest.

use super::{Dead, Effect, Heard, Reply, Run, Segments, Subagent, TurnId};
use crate::antigravity::protocol::{TrajectoryState, TrajectoryStateUpdate};
use crate::antigravity::turn::non_blank;
use crate::antigravity::{AgentEvent, AntigravityError, TurnFailure};

/// Why a turn fails whose input the model was never asked about.
const UNANSWERED: &str = "the harness ended its run without asking the model about the turn's \
                          input, and without saying why; it drops a message that arrives just as \
                          a subagent's report starts a run";

impl Segments {
    pub(super) fn trajectory(&mut self, update: &TrajectoryStateUpdate) {
        let id = non_blank(update.trajectory_id.as_deref());
        let parent = non_blank(update.parent_trajectory_id.as_deref());
        self.observe(id, parent);
        if parent.is_none() && (id.is_none() || id == self.main.as_deref()) {
            self.main_state(update);
        } else if let Some(id) = id
            && (parent.is_some() || self.subagents.contains_key(id))
        {
            self.subagent_state(id, parent, update);
        }
    }

    fn subagent_state(&mut self, id: &str, parent: Option<&str>, update: &TrajectoryStateUpdate) {
        let Some(state) = update.state.clone() else {
            return;
        };
        let working_for = parent.map_or(self.current, |parent| self.owner(Some(parent), None));
        let subagent = self
            .subagents
            .entry(id.to_string())
            .or_insert_with(|| Subagent::new(working_for));
        if subagent.state.as_ref() == Some(&state) {
            return;
        }
        // A nested one reports to the subagent that delegated to it.
        let is_nested = parent.is_some() && parent != self.main.as_deref();
        let has_failed = non_blank(update.error.as_deref()).is_some();
        let mut unclear = None;
        if subagent.has_ended() && state == TrajectoryState::Running {
            // Delegated to again, by whichever turn is at work now.
            if let Some(owner) = subagent.owner.filter(|id| !self.stopped.contains(id)) {
                match subagent.heard {
                    heard @ (Heard::Nothing | Heard::AllButItsFailure) => {
                        self.unheard.push((id.to_string(), owner, heard));
                    }
                    Heard::Message => unclear = working_for.map(|new| (owner, new)),
                    Heard::All => {}
                }
            }
            subagent.owner = working_for.or(subagent.owner);
            subagent.heard = Heard::Nothing;
        }
        // Its end is reported to the main trajectory, or not (0.1.24): a
        // failure always is, and otherwise only the end of a run of its own
        // in which it sent no message.
        let was_at_work = matches!(subagent.state, None | Some(TrajectoryState::Running));
        subagent.state = Some(state.clone());
        let mut is_over = false;
        if state == TrajectoryState::Idle
            && !is_nested
            && has_failed
            && subagent.heard != Heard::All
        {
            subagent.heard = Heard::AllButItsFailure;
        } else if subagent.has_ended() {
            let is_reported = state == TrajectoryState::Idle
                && !is_nested
                && was_at_work
                && subagent.heard == Heard::Nothing;
            is_over = !is_reported && self.run == Run::Waiting;
        }
        if is_over {
            subagent.heard = Heard::All;
        }
        let owner = subagent.owner;
        if let Some((before, now)) = unclear.filter(|(before, now)| before != now) {
            // Whether another message of its last work is still to come, and
            // so whose its next one is, nothing says. It may be for both.
            let origin = |id| self.turns.get(&id).map(|turn| turn.origin.clone());
            if let (Some(earlier), Some(later)) = (origin(before), origin(now)) {
                self.share(before, later);
                self.share(now, earlier);
            }
        }
        if let Some(turn) = owner.and_then(|id| self.turns.get_mut(&id)) {
            turn.state.events.push(AgentEvent::SubagentState {
                id: id.to_string(),
                parent_id: parent.map(str::to_owned),
                depth: update.depth,
                state,
            });
        }
        if is_over {
            self.end_answered(false);
        }
    }

    fn main_state(&mut self, update: &TrajectoryStateUpdate) {
        let error = non_blank(update.error.as_deref());
        if error.is_some() && error == self.denial.as_deref() {
            // A refused message's, not the turn's at work.
        } else if let Some(turn) = self.current.and_then(|id| self.turns.get_mut(&id)) {
            turn.state.main_state(update);
        } else if update
            .state
            .as_ref()
            .is_some_and(TrajectoryState::is_unknown)
            && let Some(turn) = self.awaited().and_then(|id| self.turns.get_mut(&id))
        {
            turn.state.main_state(update);
        }
        match update.state {
            Some(TrajectoryState::Running) => self.run = Run::Running,
            Some(TrajectoryState::WaitingForTasks) => self.rest(true),
            Some(TrajectoryState::WaitingForSubagents) => self.rest(false),
            Some(TrajectoryState::Idle | TrajectoryState::Cancelled) => {
                self.main_ended(update);
            }
            Some(TrajectoryState::Unspecified | TrajectoryState::Unknown { .. }) | None => {}
        }
    }

    /// The run rests until something wakes it. A turn that has its answer
    /// is over, unless a subagent it started still works for it.
    fn rest(&mut self, for_tasks: bool) {
        self.run = Run::Waiting;
        self.all_heard();
        self.end_answered(for_tasks);
    }

    /// Ends the turns that have their answer, as the run is at rest.
    fn end_answered(&mut self, for_tasks: bool) {
        let open: Vec<TurnId> = self.open_turns().map(|(id, _)| *id).collect();
        for id in open {
            let delegating = self.is_delegating(id);
            // Waiting for subagents with none known means this client lost
            // track of whose they are: end nothing on that.
            let attributed = for_tasks
                || self
                    .subagents
                    .values()
                    .any(|s| s.is_live() && s.owner.is_some_and(|o| o != id));
            let Some(turn) = self.turns.get_mut(&id) else {
                continue;
            };
            if turn.is_stopped() {
                continue;
            }
            // An error reported as the run comes to rest fails the turn at
            // the run's end, which carries none (harness 0.1.23).
            let failing = turn.state.trajectory_error.is_some();
            if turn.is_answered() && !delegating && attributed && !failing {
                self.finish(id, for_tasks);
            } else if turn.reply == Reply::Working {
                turn.reply = Reply::Rested;
            }
        }
    }

    /// The run rests, which it does not between a subagent's end and the
    /// report of it (harness 0.1.24): one that has ended and was not reported
    /// will not be. A subagent that has sent the agent a message ends so, and
    /// one that the model stopped, and one that another subagent delegated
    /// to. Only a stopped turn's report can still come, in a later run, and no
    /// turn waits for it.
    fn all_heard(&mut self) {
        self.unheard.clear();
        for subagent in self.subagents.values_mut() {
            if subagent.has_ended() {
                subagent.heard = Heard::All;
            }
        }
    }

    /// The run ended: idle, or cancelled by the harness.
    fn main_ended(&mut self, update: &TrajectoryStateUpdate) {
        let error = non_blank(update.error.as_deref()).map(str::to_owned);
        self.denying = None;
        if error.is_some() && error == self.denial {
            // The end of a message the pre-turn hook refused, whose turn
            // has failed already.
            if update.state == Some(TrajectoryState::Idle) {
                self.denial = None;
            }
            let delegating = self.turns.keys().any(|id| self.is_delegating(*id));
            if delegating || self.halted.is_some() {
                // An earlier turn still waits for these, or the halt's own
                // end is still to come.
                self.run = Run::Waiting;
            } else {
                self.settle(None);
            }
            return;
        }
        // A message sent and not echoed is not this run's: the run may have
        // ended just before the message arrived. An error is, when nothing
        // else is open to carry it.
        let id = self
            .current()
            .filter(|id| error.is_some() || Some(*id) == self.current);
        let turn = id.and_then(|id| self.turns.get(&id));
        let error = error.or_else(|| turn.and_then(|turn| turn.state.trajectory_error.clone()));
        if update.state == Some(TrajectoryState::Cancelled) {
            // A halt of this client's reads as idle on every harness so
            // far; one that reads as cancelled is still the halt.
            let failure = self
                .halted
                .is_none()
                .then(|| error.unwrap_or_else(|| "no reason given".to_string()));
            self.settle(failure);
            return;
        }
        let Some(error) = error else {
            let lost = self.unanswered();
            if let Some(id) = lost {
                self.flush_events();
                let error = AntigravityError::turn(TurnFailure::Trajectory, UNANSWERED);
                self.end_with(id, Some(error));
            }
            self.settle(None);
            if lost.is_some() {
                self.effects
                    .push(Effect::SessionOver(TurnFailure::Trajectory));
            }
            return;
        };
        // An error ending the run after the model backend failed a call (a
        // 503 whose retries ran out) is that failure.
        let kind = turn
            .and_then(|turn| turn.state.backend_status)
            .map_or(TurnFailure::Trajectory, |(_, status)| {
                TurnFailure::ModelBackend { status }
            });
        self.run = Run::Idle;
        self.flush_events();
        self.over(id, AntigravityError::turn(kind, error), kind);
    }

    /// A turn whose input the run took in and ended on, with no word of the
    /// model's, no error and no halt to say why. The harness drops an input so
    /// when it arrives just as a subagent wakes the run, and then ends the
    /// session (0.1.24). A turn that ends on a tool call has a step of the
    /// model's, and one that a budget stops has its reason.
    fn unanswered(&self) -> Option<TurnId> {
        if self.halted.is_some() || self.halt_unread {
            return None;
        }
        self.open_turns()
            .find(|(_, turn)| {
                turn.reply == Reply::Due && !turn.is_stopped() && !turn.state.stopped_early()
            })
            .map(|(id, _)| *id)
    }

    /// Ends every open turn, as the run is over: with what each has, or as
    /// cancelled by the harness for the reason given.
    pub(super) fn settle(&mut self, cancelled: Option<String>) {
        self.run = Run::Idle;
        self.halted = None;
        let open: Vec<TurnId> = self.open_turns().map(|(id, _)| *id).collect();
        for id in open {
            if self.halt_unread && self.is_unfinished(id) {
                // A halt stopped it that went out before it began.
                self.cut_short(id);
            }
            if let Some(reason) = &cancelled
                && let Some(turn) = self.turns.get_mut(&id)
                && turn.dead.is_none()
            {
                self.flush_events();
                self.end_with(
                    id,
                    Some(AntigravityError::turn(TurnFailure::Cancelled, reason)),
                );
                self.abandon_work(id);
            }
            self.finish(id, false);
        }
        self.current = None;
        self.all_heard();
        // Every turn the earlier steps belong to is closed.
        let last = self.cuts.pop();
        self.cuts.clear();
        self.cuts.extend(last);
        // No subagent is at work now, though the harness says nothing of one
        // that the model stopped while it was at rest (0.1.24).
        let stopped = &self.stopped;
        self.subagents
            .retain(|_, subagent| subagent.owner.is_some_and(|id| stopped.contains(&id)));
    }

    /// Closes a turn. Its reader gets the response, unless it has had the
    /// outcome already.
    pub(super) fn finish(&mut self, id: TurnId, pending_tasks: bool) {
        self.flush_events();
        if self.current == Some(id) {
            self.current = None;
        }
        let Some(mut turn) = self.turns.remove(&id) else {
            return;
        };
        if turn.dead == Some(Dead::Ended) {
            return;
        }
        let stopped = turn.is_stopped();
        let mut response = turn.state.take_response();
        response.pending_tasks = pending_tasks;
        response.cancelled = stopped;
        response.shared_with = turn.shared_with;
        self.effects.push(if stopped {
            Effect::End(id, Ok(response))
        } else {
            Effect::Reply {
                turn: id,
                response,
                deadline: turn.deadline,
            }
        });
    }
}
