//! Stopping a turn before its end: a cancel, a dropped handle, a timeout, or
//! another turn's halt.
//!
//! A turn is over for its caller at once or as soon as the harness has
//! stopped, but not here. Its message, once any of it is in the socket, may
//! reach the model, so its echo is waited for and halted. And the harness may
//! ask something for it at any later time, so its id is kept, and every such
//! request is refused.

use std::sync::atomic::Ordering;

use tokio::time::Instant;

use super::{
    Awaiting, Dead, ECHO_LOST, Effect, GIVE_UP_TIMEOUT, HALT_LOST, Halted, REFUSED, Run,
    SETTLE_TIMEOUT, Segments, Sender, TurnId,
};
use crate::antigravity::AntigravityError;
use crate::antigravity::turn_requests::Request;

impl Segments {
    /// Cancels a turn: it resolves with what it has. Nothing happens to one
    /// that is over.
    pub(in crate::antigravity::driver) fn cancel(&mut self, id: TurnId, now: Instant) {
        self.stop(id, None, now);
    }

    /// Ends a turn at once with `error` and stops its work. Nothing
    /// happens to one that is over.
    pub(in crate::antigravity::driver) fn fail(
        &mut self,
        id: TurnId,
        error: AntigravityError,
        now: Instant,
    ) {
        self.stop(id, Some(error), now);
    }

    fn stop(&mut self, id: TurnId, error: Option<AntigravityError>, now: Instant) {
        let (queued, sent) = (self.is_queued(id), self.awaited() == Some(id));
        let Some(turn) = self.turns.get_mut(&id) else {
            return;
        };
        if turn.dead.is_some() {
            // Timed out while the harness was stopping it for a cancel.
            if error.is_some() {
                self.end_with(id, error);
            }
            return;
        }
        if queued {
            let sender = Sender::Turn(id);
            self.queue.retain(|(who, _)| *who != sender);
            self.end_with(id, error);
            self.turns.remove(&id);
            return;
        }
        if sent {
            self.stop_sent(id, error, now);
            return;
        }
        turn.dead = Some(Dead::Cancelled);
        // The events that led up to a failure go out before it.
        self.flush_events();
        if error.is_some() {
            self.end_with(id, error);
        }
        self.abandon_work(id);
        self.halt(id, now);
    }

    /// Stops the turn of the message on its way. The model has not started
    /// on it, so there is no output to wait for.
    fn stop_sent(&mut self, id: TurnId, error: Option<AntigravityError>, now: Instant) {
        self.end_with(id, error);
        self.abandon_work(id);
        let Some(awaiting) = &mut self.awaiting else {
            return;
        };
        if !awaiting.handed.load(Ordering::Acquire) {
            self.effects.push(Effect::Withdraw(awaiting.sender));
            self.awaiting = None;
            self.turns.remove(&id);
        } else if let Some(request) = awaiting.pre_turn.take() {
            self.effects.push(Effect::Answer {
                turn: Some(id),
                request: Request::Hook(request),
                refused: Some(REFUSED),
            });
            self.message_denied(REFUSED, now);
        } else {
            // Its echo is halted when it comes (`open`).
            self.expect_echo(now);
        }
    }

    /// Bounds the wait for the echo of a message whose turn is over, once
    /// the harness has the whole message.
    pub(super) fn expect_echo(&mut self, now: Instant) {
        if let Some(awaiting) = &mut self.awaiting
            && let Sender::Turn(id) = awaiting.sender
            && awaiting.written
            && self.turns.get(&id).is_none_or(|turn| turn.dead.is_some())
        {
            awaiting.give_up.get_or_insert(now + GIVE_UP_TIMEOUT);
        }
    }

    /// Ends a turn for its reader, who hears nothing more of it.
    pub(super) fn end_with(&mut self, id: TurnId, error: Option<AntigravityError>) {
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

    /// Stops the client's own work for a turn, now and for good.
    pub(super) fn abandon_work(&mut self, id: TurnId) {
        self.stopped.insert(id);
        self.effects.push(Effect::AbortWork(id));
    }

    /// Marks a turn that another one's halt stops before it is done.
    pub(super) fn cut_short(&mut self, id: TurnId) {
        if let Some(turn) = self.turns.get_mut(&id)
            && !turn.is_stopped()
        {
            turn.cut_short = true;
            self.abandon_work(id);
        }
    }

    /// Halts the harness for `id`, unless a halt is out or its run is over.
    ///
    /// The halt stops everything the harness has: every turn that is still
    /// at work, and the message on its way, which the harness echoes and
    /// drops (0.1.24). That message's turn ends here, since a harness that
    /// drops it unechoed would leave the turn waiting.
    pub(super) fn halt(&mut self, id: TurnId, now: Instant) {
        if self.run == Run::Idle {
            self.settle(None);
            return;
        }
        if self.halted.is_some() {
            return;
        }
        let working: Vec<TurnId> = self
            .open_turns()
            .map(|(id, _)| *id)
            .filter(|id| self.is_unfinished(*id))
            .collect();
        for id in working {
            self.cut_short(id);
        }
        if let Some(sent) = self.awaited()
            && self
                .turns
                .get(&sent)
                .is_some_and(|turn| turn.dead.is_none())
        {
            self.stop_sent(sent, None, now);
        }
        if let Some(awaiting) = &mut self.awaiting {
            awaiting.halted = true;
        }
        self.halted = Some(Halted {
            turn: id,
            due: now + SETTLE_TIMEOUT,
            overdue: false,
        });
        self.halt_unread = true;
        self.effects.push(Effect::Halt(id));
    }

    /// The message being sent was refused before the model saw it, so no
    /// echo follows. On a harness at rest its run then ends with the
    /// reason; one that is running says nothing (harness 0.1.24).
    pub(super) fn message_denied(&mut self, reason: &str, now: Instant) {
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

    /// The harness has taken up the message on its way, and so has read
    /// every halt that went out before it.
    pub(super) fn taken_up(&mut self) {
        if self.awaiting.as_ref().is_some_and(|sent| !sent.halted) {
            self.halt_unread = false;
        }
    }

    /// Ends the turns of a halted run for their callers, before the run has
    /// ended. The harness may still be at it, so nothing else goes on.
    fn halt_overdue(&mut self) {
        tracing::warn!(
            "The harness did not come to rest within {SETTLE_TIMEOUT:?} of a halt; holding the \
             agent's other messages until it does."
        );
        let open: Vec<(TurnId, bool)> = self
            .open_turns()
            .map(|(id, turn)| (*id, turn.is_stopped()))
            .collect();
        self.flush_events();
        for (id, stopped) in open {
            if stopped {
                self.end_with(id, None);
            } else {
                self.finish(id, false);
            }
        }
    }

    /// Goes on without what the harness should have reported by now.
    pub(in crate::antigravity::driver) fn tick(&mut self, now: Instant) {
        if let Some(halted) = self.halted.as_mut().filter(|halted| halted.due <= now) {
            if halted.overdue {
                self.effects.push(Effect::GiveUp(HALT_LOST));
                return;
            }
            halted.overdue = true;
            halted.due = now + GIVE_UP_TIMEOUT;
            self.halt_overdue();
        }
        if self.denying.is_some_and(|until| until <= now) {
            self.denying = None;
        }
        if let Some(awaiting) = &mut self.awaiting
            && awaiting.give_up.is_some_and(|until| until <= now)
        {
            if self.run == Run::Running {
                // It joins the run at the next model call.
                awaiting.give_up = Some(now + GIVE_UP_TIMEOUT);
            } else {
                self.effects.push(Effect::GiveUp(ECHO_LOST));
            }
        }
    }
}
