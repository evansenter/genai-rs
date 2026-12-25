//! The post-turn hook, which the driver runs itself as each turn ends.
//!
//! The harness has a callback for it, which this client does not ask for.
//! Harness 0.1.24 makes that call also when a halt stops it while it waits
//! for a subagent, and then hangs for good, whatever the answer. And it
//! makes one call for each time it goes idle, not one for each turn.
//!
//! What the harness's call gave the caller holds: the turn's reader gets the
//! response, and the harness the next message, only once the hook has
//! returned, and the turn's deadline bounds the wait.

use std::collections::VecDeque;
use std::pin::Pin;

use tokio::time::Instant;

use super::{Driver, TurnId};
use crate::antigravity::hooks::TurnEnd;
use crate::antigravity::turn_requests::observe;
use crate::antigravity::{AntigravityError, ChatResponse};

/// A turn that is over but for its post-turn hook.
struct Closing {
    turn: TurnId,
    response: ChatResponse,
    deadline: Option<Instant>,
}

/// The turns whose post-turn hook is to run, in the order they ended. The
/// hook runs for one at a time, the first.
#[derive(Default)]
pub(super) struct PostTurns {
    closing: VecDeque<Closing>,
    /// Dropping it leaves the hook to itself, on its own thread.
    hook: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
}

impl PostTurns {
    pub(super) fn is_empty(&self) -> bool {
        self.closing.is_empty()
    }

    /// Waits for the hook under way; `None` when there is none.
    pub(super) async fn hook_returned(&mut self) -> Option<()> {
        match &mut self.hook {
            Some(hook) => {
                hook.as_mut().await;
                Some(())
            }
            None => None,
        }
    }

    pub(super) fn next_deadline(&self) -> Option<Instant> {
        self.closing.iter().filter_map(|turn| turn.deadline).min()
    }

    fn expired(&self, now: Instant) -> Vec<TurnId> {
        self.closing
            .iter()
            .filter(|closing| closing.deadline.is_some_and(|deadline| deadline <= now))
            .map(|closing| closing.turn)
            .collect()
    }

    /// Takes a turn out, abandoning its hook if that is the one under way.
    fn take(&mut self, turn: TurnId) -> Option<ChatResponse> {
        let at = self.closing.iter().position(|c| c.turn == turn)?;
        if at == 0 {
            self.hook = None;
        }
        self.closing.remove(at).map(|closing| closing.response)
    }
}

impl Driver {
    /// Ends a turn that has its response: for its reader, once the post-turn
    /// hook has run.
    pub(super) fn turn_replied(
        &mut self,
        turn: TurnId,
        response: ChatResponse,
        deadline: Option<Instant>,
    ) {
        if self.client.lifecycle.post_turn.is_none() {
            self.end_turn(turn, Ok(response));
            return;
        }
        self.post_turns.closing.push_back(Closing {
            turn,
            response,
            deadline,
        });
        self.run_post_turn_hook();
    }

    /// Starts the hook for the first turn that waits for it, unless it is
    /// running.
    fn run_post_turn_hook(&mut self) {
        if self.post_turns.hook.is_some() {
            return;
        }
        let (Some(closing), Some(hook)) = (
            self.post_turns.closing.front(),
            self.client.lifecycle.post_turn.clone(),
        ) else {
            return;
        };
        let end = TurnEnd {
            response_text: closing.response.text().to_string(),
            trajectory_id: self.segments.main_trajectory().map(str::to_owned),
        };
        self.post_turns.hook = Some(Box::pin(observe("post-turn", move || hook(&end))));
    }

    /// The hook has returned, or panicked, which is logged.
    pub(super) fn post_turn_hook_returned(&mut self) {
        self.post_turns.hook = None;
        if let Some(closing) = self.post_turns.closing.pop_front() {
            self.end_turn(closing.turn, Ok(closing.response));
        }
        self.run_post_turn_hook();
    }

    /// Cancels a turn that waits for its hook only. The harness is done with
    /// it, so nothing is halted. Returns whether there was such a turn.
    pub(super) fn cancel_post_turn(&mut self, turn: TurnId) -> bool {
        let Some(mut response) = self.post_turns.take(turn) else {
            return false;
        };
        response.cancelled = true;
        self.end_turn(turn, Ok(response));
        self.run_post_turn_hook();
        true
    }

    /// Fails the turns whose deadline passed before their hook returned.
    pub(super) fn expire_post_turns(&mut self, now: Instant) {
        for turn in self.post_turns.expired(now) {
            self.post_turns.take(turn);
            let error = AntigravityError::Timeout {
                operation: "agent turn (the post-turn hook was still running at the deadline)"
                    .to_string(),
                timeout: self.turn_timeout.unwrap_or_default(),
            };
            self.end_turn(turn, Err(error));
        }
        self.run_post_turn_hook();
    }

    /// Hands every such turn its response without waiting for the hook, as
    /// the session is over.
    pub(super) fn release_post_turns(&mut self) {
        let PostTurns { closing, .. } = std::mem::take(&mut self.post_turns);
        for closing in closing {
            self.end_turn(closing.turn, Ok(closing.response));
        }
    }
}
