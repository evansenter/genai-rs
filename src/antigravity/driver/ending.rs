//! How a session ends: the turns that are pending then, the session-end
//! hooks, and what is left behind for the calls made after it.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;
use tokio::time::Instant;

use super::segments::Effect;
use super::{Command, Driver, TurnMessage};
use crate::antigravity::AntigravityError;
use crate::antigravity::harness_stderr::lock_ring;
use crate::antigravity::protocol::{InputEvent, LifecycleHook, OutputPayload, StepState};
use crate::antigravity::turn_requests::{ClientCode, Request, Running};
use crate::errors::ErrorChain;

/// How long shutdown gives the session-end hooks, sending the request to
/// run them included.
pub(in crate::antigravity) const SESSION_END_TIMEOUT: Duration = Duration::from_secs(30);

/// Whether an agent's session goes on, for its handle.
#[derive(Debug, Default)]
pub(in crate::antigravity) struct Life {
    over: AtomicBool,
    /// Why the driver is gone, once it is.
    driver_gone: OnceLock<&'static str>,
}

impl Life {
    /// Whether the session can still run a turn.
    pub(in crate::antigravity) fn is_alive(&self) -> bool {
        !self.over.load(Ordering::Acquire)
    }

    /// Records that it cannot.
    pub(in crate::antigravity) fn end(&self) {
        self.over.store(true, Ordering::Release);
    }

    /// The error of a call the driver is not there to take.
    pub(in crate::antigravity) fn gone(&self) -> AntigravityError {
        closed(
            self.driver_gone.get().copied().unwrap_or(SHUT_DOWN),
            String::new(),
        )
    }
}

/// Why the driver is gone when the caller let it go.
pub(in crate::antigravity) const SHUT_DOWN: &str = "the agent was shut down or dropped";
const SHUTTING_DOWN: &str = "the agent was shut down";
const BROKE: &str = "the agent's own task panicked, a bug in genai-rs; spawn a new agent";

pub(in crate::antigravity) fn closed(why: &str, stderr: String) -> AntigravityError {
    AntigravityError::ConnectionClosed {
        message: why.to_string(),
        stderr,
    }
}

impl Driver {
    pub(super) fn connection_closed(&self, why: &str) -> AntigravityError {
        closed(why, lock_ring(&self.stderr).tail())
    }

    /// Fails everything that is pending because of `why`, the turn at work
    /// with `error` itself if there is one, and refuses what comes later
    /// because of `afterwards`.
    pub(super) async fn end_session(
        &mut self,
        why: &str,
        afterwards: &str,
        error: Option<AntigravityError>,
    ) {
        if self.over.is_some() {
            return;
        }
        self.over = Some(afterwards.to_string());
        self.shared.life.end();
        // Nothing more is written, and none of the caller's code goes on.
        self.outbox.clear();
        self.writing = None;
        self.work.abort_all();
        self.jobs.clear();
        // What the harness printed as it went is a moment behind.
        tokio::time::sleep(Duration::from_millis(50)).await;
        self.fail_pending(why, error);
    }

    /// Ends every pending turn and trigger's message. A turn that waits only
    /// for its post-turn hook has its response.
    fn fail_pending(&mut self, why: &str, mut error: Option<AntigravityError>) {
        let by_caller = [SHUT_DOWN, SHUTTING_DOWN].contains(&why);
        let waiting = self.segments.close();
        for effect in self.segments.take_effects() {
            match effect {
                Effect::Event(id, event) => self.event(id, event),
                Effect::Reply { turn, response, .. } => self.turn_replied(turn, response, None),
                Effect::End(id, outcome) => self.end_turn(id, outcome),
                Effect::Background(..)
                | Effect::Withdraw(_)
                | Effect::Halt(_)
                | Effect::AbortWork(_)
                | Effect::Answer { .. }
                | Effect::SessionOver(_)
                | Effect::GiveUp(_) => {}
            }
        }
        self.release_post_turns();
        for id in waiting {
            let error = error.take().unwrap_or_else(|| self.connection_closed(why));
            if by_caller && self.readers.get(&id).is_none_or(UnboundedSender::is_closed) {
                // The caller left it behind: nothing to warn about.
                continue;
            }
            self.end_turn(id, Err(error));
        }
        for (_, written) in std::mem::take(&mut self.triggers) {
            let _ = written.send(Err(self.connection_closed(why)));
        }
        self.readers.clear();
        self.subscriber = None;
    }

    pub(super) async fn shut_down(&mut self) {
        // A session that is over already gets nothing more.
        let open = self.connected && self.over.is_none();
        let active = self.segments.is_active();
        self.end_session(SHUTTING_DOWN, SHUTTING_DOWN, None).await;
        if open && self.client.lifecycle.session_end.is_some() {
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

/// The driver goes when its agent does, when it was shut down, and when it
/// panics. Whichever it was, the agent is not alive any more, and whoever
/// still waits for a turn learns why.
impl Drop for Driver {
    fn drop(&mut self) {
        self.shared.life.end();
        let why = if std::thread::panicking() {
            tracing::error!("The agent's driver task panicked; its session is over.");
            BROKE
        } else {
            SHUT_DOWN
        };
        let _ = self.shared.life.driver_gone.set(why);
        self.fail_pending(why, None);
        self.commands.close();
        while let Ok(command) = self.commands.try_recv() {
            match command {
                Command::Start { reader, .. } => {
                    let _ = reader.send(TurnMessage::End(Err(self.connection_closed(why))));
                }
                Command::Trigger { written, .. } => {
                    let _ = written.send(Err(self.connection_closed(why)));
                }
                Command::Cancel(_) | Command::Subscribe(_) | Command::Shutdown(_) => {}
                #[cfg(test)]
                #[cfg(unix)]
                Command::Panic => {}
            }
        }
    }
}

/// The request in a harness message that waits for an answer, for the
/// exchanges before the first turn and after the last.
pub(in crate::antigravity) fn request_in(payload: OutputPayload) -> Option<Request> {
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
pub(in crate::antigravity) fn is_hook(request: &Request, hook: &LifecycleHook) -> bool {
    matches!(request, Request::Hook(request) if request.hook_type.as_ref() == Some(hook))
}
