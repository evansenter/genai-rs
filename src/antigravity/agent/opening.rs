//! Opening the conversation during `spawn()`: the initialization exchange
//! and the session-start hook. Closing it is the driver's.

use std::time::Duration;

use crate::antigravity::driver::ending::{is_hook, request_in};
use crate::antigravity::process::HarnessProcess;
use crate::antigravity::protocol::{
    self, LifecycleHook, OutputPayload, StepUpdate, TrajectoryState,
};
use crate::antigravity::session::Session;
use crate::antigravity::turn_requests::{ClientCode, Running};
use crate::antigravity::usage::UsageLedger;
use crate::antigravity::{AntigravityError, TurnFailure};

/// How long the initialization may take, sending its message included,
/// until the `initializeConversationResponse` arrives (and, separately, how
/// long to wait for the session-start hook's request after it).
pub(super) const INIT_TIMEOUT: Duration = Duration::from_secs(30);

/// A session being opened: the harness runs and is connected, and nothing
/// drives the connection yet.
#[derive(Debug)]
pub(in crate::antigravity) struct Opening {
    pub(in crate::antigravity) harness: HarnessProcess,
    pub(in crate::antigravity) session: Session,
    pub(in crate::antigravity) client: ClientCode,
    pub(in crate::antigravity) conversation_id: Option<String>,
    pub(in crate::antigravity) initial_history: Vec<StepUpdate>,
    /// The OS command sandbox status the harness reported at init.
    pub(in crate::antigravity) sandbox_status: Option<protocol::SandboxStatus>,
    pub(in crate::antigravity) usage: UsageLedger,
}

impl Opening {
    pub(in crate::antigravity) fn new(
        harness: HarnessProcess,
        session: Session,
        client: ClientCode,
    ) -> Self {
        Self {
            harness,
            session,
            client,
            conversation_id: None,
            initial_history: Vec::new(),
            sandbox_status: None,
            usage: UsageLedger::default(),
        }
    }

    /// Answers the session-start hook, which the harness calls right after
    /// initialization when it is enabled. Bounded by [`INIT_TIMEOUT`], and
    /// part of `spawn()`'s start-up as [`Self::initialize`] is: every
    /// failure is [`AntigravityError::InitFailed`] with the harness's
    /// stderr tail, and the error that caused it, if any, as its source.
    pub(in crate::antigravity) async fn start_session(&mut self) -> Result<(), AntigravityError> {
        if self.client.lifecycle.session_start.is_none() {
            return Ok(());
        }
        let deadline = tokio::time::Instant::now() + INIT_TIMEOUT;
        loop {
            let event = match tokio::time::timeout_at(deadline, self.session.next_event()).await {
                Ok(Ok(Some(event))) => event,
                Ok(Ok(None)) => {
                    return Err(AntigravityError::init_failed(
                        "harness closed the connection before the session-start hook",
                        self.harness.stderr_tail().await,
                    ));
                }
                Ok(Err(e)) => {
                    return Err(AntigravityError::init_failed_by(
                        "reading the harness's messages before the session-start hook failed",
                        self.harness.stderr_tail().await,
                        e,
                    ));
                }
                Err(_) => {
                    return Err(AntigravityError::init_failed(
                        format!(
                            "the harness did not call the session-start hook within \
                             {INIT_TIMEOUT:?}"
                        ),
                        self.harness.stderr_tail().await,
                    ));
                }
            };
            if let Some(OutputPayload::TrajectoryStateUpdate(update)) = &event.payload
                && let Some(failure) = failed(update)
            {
                return Err(AntigravityError::init_failed_by(
                    "the harness's run failed before the session-start hook",
                    self.harness.stderr_tail().await,
                    failure,
                ));
            }
            let Some(request) = event.payload.and_then(request_in) else {
                continue;
            };
            let is_start = is_hook(&request, &LifecycleHook::OnSessionStart);
            let answer = async {
                let (answer, _) = self.client.answer(request, &Running::default()).await;
                match self.session.send_before(&answer, deadline).await {
                    Ok(sent) => sent,
                    // The timeout around this one fires with it.
                    Err(_) => std::future::pending().await,
                }
            };
            match tokio::time::timeout_at(deadline, answer).await {
                Ok(Ok(())) if is_start => return Ok(()),
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    let step = if is_start {
                        "answering the session-start hook failed"
                    } else {
                        "handling a harness message before the session-start hook failed"
                    };
                    return Err(AntigravityError::init_failed_by(
                        step,
                        self.harness.stderr_tail().await,
                        e,
                    ));
                }
                Err(_) => {
                    return Err(AntigravityError::init_failed(
                        format!("the session-start hook did not finish within {INIT_TIMEOUT:?}"),
                        self.harness.stderr_tail().await,
                    ));
                }
            }
        }
    }

    /// Sends the initialization and waits for its answer, all within
    /// [`INIT_TIMEOUT`]. Every failure is
    /// [`AntigravityError::InitFailed`] with the harness's stderr tail.
    pub(in crate::antigravity) async fn initialize(
        &mut self,
        init: protocol::InitializeConversationEvent,
    ) -> Result<(), AntigravityError> {
        let deadline = tokio::time::Instant::now() + INIT_TIMEOUT;
        match self.session.send_before(&init, deadline).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                return Err(AntigravityError::init_failed_by(
                    "sending the initialization message failed",
                    self.harness.stderr_tail().await,
                    e,
                ));
            }
            Err(_) => {
                return Err(AntigravityError::init_failed(
                    format!(
                        "the harness did not take the initialization message within \
                         {INIT_TIMEOUT:?}"
                    ),
                    self.harness.stderr_tail().await,
                ));
            }
        }
        loop {
            let event = match tokio::time::timeout_at(deadline, self.session.next_event()).await {
                Ok(Ok(Some(event))) => event,
                Ok(Ok(None)) => {
                    return Err(AntigravityError::init_failed(
                        "harness closed the connection during initialization",
                        self.harness.stderr_tail().await,
                    ));
                }
                Ok(Err(e)) => {
                    return Err(AntigravityError::init_failed_by(
                        "reading the initialization response failed",
                        self.harness.stderr_tail().await,
                        e,
                    ));
                }
                Err(_) => {
                    return Err(AntigravityError::init_failed(
                        format!("no initialization response within {INIT_TIMEOUT:?}"),
                        self.harness.stderr_tail().await,
                    ));
                }
            };
            match event.payload {
                Some(OutputPayload::InitializeConversationResponse(response)) => {
                    self.usage = UsageLedger::opened(&response);
                    self.conversation_id.clone_from(&response.cascade_id);
                    self.initial_history = response.history;
                    self.sandbox_status = response.sandbox_status;
                    return Ok(());
                }
                Some(other) => {
                    tracing::debug!(
                        "Ignoring pre-init event while waiting for initialization: {other:?}"
                    );
                }
                None => {}
            }
        }
    }
}

/// The failure a trajectory's end reports, if it is one.
fn failed(update: &protocol::TrajectoryStateUpdate) -> Option<AntigravityError> {
    let error = update.error.as_deref().filter(|error| !error.is_empty());
    let kind = match update.state.as_ref()? {
        TrajectoryState::Cancelled => TurnFailure::Cancelled,
        TrajectoryState::Idle if error.is_some() => TurnFailure::Trajectory,
        TrajectoryState::Idle
        | TrajectoryState::Unspecified
        | TrajectoryState::Running
        | TrajectoryState::WaitingForSubagents
        | TrajectoryState::WaitingForTasks
        | TrajectoryState::Unknown { .. } => return None,
    };
    Some(AntigravityError::turn(
        kind,
        error.unwrap_or("no reason given"),
    ))
}

#[cfg(test)]
#[path = "opening_tests.rs"]
mod tests;
