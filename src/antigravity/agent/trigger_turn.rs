//! The turns triggers start: delivering a trigger's message, and
//! [`AntigravityAgent::next_trigger_turn`], which consumes its turn.

use std::sync::Arc;
use std::time::Duration;

use super::{HALT_DRAIN_BUDGET, TurnGuard};
use crate::antigravity::protocol::InputEvent;
use crate::antigravity::turn::TurnState;
use crate::antigravity::{AgentEvent, AntigravityAgent, AntigravityError, ChatResponse, triggers};

impl AntigravityAgent {
    /// Waits for the next turn the agent starts on its own — a
    /// [trigger](crate::antigravity::AgentBuilder::add_trigger) delivery — for up to `wait`,
    /// drives it to completion and returns its response: the consumer for
    /// trigger-turn output. `Ok(None)` when no turn started in time.
    ///
    /// Triggers keep delivering while this waits (the agent counts as
    /// idle). Once the turn's first event arrives the agent is busy, so
    /// further deliveries wait for it to finish; the turn timeout applies
    /// from then. A trigger's turn that is already running or finished when
    /// this is called is consumed from where it stands.
    ///
    /// A turn that never ended (its caller dropped it, or it failed on this
    /// side) is halted and its events discarded first, as `chat` does, so it
    /// is never returned as a trigger's. That takes from half a second to
    /// five, within the turn timeout and on top of `wait`. A trigger
    /// delivered since that turn was abandoned is discarded with it.
    ///
    /// The next `chat`/`send_streaming` still makes sure no other trigger
    /// turn is running before it sends (a halt, which does nothing when no
    /// turn runs, and up to half a second of draining).
    ///
    /// # Errors
    ///
    /// [`AntigravityError::ConnectionClosed`] when the harness closes the
    /// connection while this waits, and at once, without waiting, once the
    /// session has ended (as for `chat`); [`AntigravityError::Timeout`]
    /// when a turn that never ended would not stop, so nothing was waited
    /// for (the next call halts it again); and a failed turn's errors, as for
    /// [`chat`](Self::chat).
    ///
    /// ```rust,no_run
    /// # use std::time::Duration;
    /// # async fn run(mut agent: genai_rs::antigravity::AntigravityAgent) -> Result<(), genai_rs::antigravity::AntigravityError> {
    /// // React to whatever the triggers start, between user turns.
    /// while let Some(response) = agent.next_trigger_turn(Duration::from_secs(60)).await? {
    ///     println!("trigger turn: {}", response.text());
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn next_trigger_turn(
        &mut self,
        wait: Duration,
    ) -> Result<Option<ChatResponse>, AntigravityError> {
        self.fail_if_session_ended().await?;
        self.discard_unfinished_turn().await?;
        let first = match tokio::time::timeout(wait, self.session.next_event()).await {
            Err(_) => return Ok(None),
            Ok(Ok(Some(event))) => event,
            Ok(Ok(None)) => {
                let stderr = self.harness.stderr_tail().await;
                return Err(AntigravityError::ConnectionClosed {
                    message: "harness closed the WebSocket while waiting for a trigger turn"
                        .to_string(),
                    stderr,
                });
            }
            Ok(Err(e)) => return Err(e),
        };
        // Busy from here: later deliveries wait for this turn. The flag is
        // left set, so the next chat still checks for a turn a racing
        // delivery may have started. The turn's deadline starts with its
        // first event, before the wait for a delivery in flight.
        let mut turn = TurnState::new(self.turn_timeout, None);
        self.turn_unfinished = true;
        let sync = self.lock_turn_sync(&turn).await?;
        turn.hold(TurnGuard::begin(&self.idle));
        drop(sync);
        self.step_in_time(&mut turn, Some(first)).await?;
        loop {
            match self.next_turn_event(&mut turn).await? {
                Some(AgentEvent::Finished(response)) => return Ok(Some(*response)),
                Some(_) => {}
                None => {
                    return Err(AntigravityError::protocol(
                        "trigger turn ended without a Finished event".to_string(),
                    ));
                }
            }
        }
    }

    /// Halts and drains a turn that never ended. The agent is busy
    /// meanwhile, so no trigger is delivered into the drain, and idle again
    /// after it. The turn stays marked unfinished until the drain is done,
    /// so one dropped halfway is drained again. Fails when the turn would not
    /// stop.
    async fn discard_unfinished_turn(&mut self) -> Result<(), AntigravityError> {
        if !self.turn_unfinished {
            return Ok(());
        }
        let mut turn = TurnState::new(self.turn_timeout, None);
        let sync = self.lock_turn_sync(&turn).await?;
        turn.hold(TurnGuard::begin(&self.idle));
        // A delivery up to here is drained with the turn, so the next chat
        // has no trigger's turn to look for.
        self.trigger_fired
            .store(false, std::sync::atomic::Ordering::SeqCst);
        drop(sync);
        let drained = self
            .halt_and_drain("discarding an abandoned or failed turn", turn.deadline)
            .await;
        self.turn_unfinished = !drained;
        self.fail_if_session_ended().await?;
        if drained {
            return Ok(());
        }
        // Its events are still coming: read on, and they would pass for a
        // trigger's turn.
        Err(AntigravityError::Timeout {
            operation: "stopping an abandoned or failed turn before waiting for a trigger's"
                .to_string(),
            timeout: self
                .turn_timeout
                .map_or(HALT_DRAIN_BUDGET, |limit| limit.min(HALT_DRAIN_BUDGET)),
        })
    }

    /// The delivery function trigger tasks share: flag the agent, then send
    /// the message through the out-of-band sink.
    pub(in crate::antigravity) fn trigger_delivery(&self) -> triggers::Deliver {
        let sink = self.session.sink_handle();
        let fired = Arc::clone(&self.trigger_fired);
        Arc::new(move |message| {
            let sink = sink.clone();
            let fired = Arc::clone(&fired);
            Box::pin(async move {
                // Flag before sending so the next chat can never miss an
                // in-flight delivery (a false positive on send failure only
                // costs a no-op drain).
                fired.store(true, std::sync::atomic::Ordering::SeqCst);
                sink.send(&InputEvent::AutomatedTrigger(message)).await
            })
        })
    }
}
