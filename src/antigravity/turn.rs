//! What one turn has produced so far: the events for its reader, and the
//! [`ChatResponse`] they add up to. Which turn a harness message belongs to
//! is decided in `segments.rs`.

use super::protocol::{self, StepSource, StepState, StepTarget, StepUpdate, TrajectoryState};
use super::{
    AgentEvent, AntigravityError, ErrorSeverity, ToolDecision, TrajectoryRef, TurnFailure,
    TurnOrigin, streaming,
};
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};

/// Model backend HTTP codes that abort the turn (bad request / auth
/// failures cannot recover by retrying within the turn).
const FATAL_HTTP_CODES: [u32; 3] = [400, 401, 403];

/// The HTTP error statuses: a system error step's `httpCode` outside them
/// is not the model backend's (the harness puts gRPC codes there too).
const HTTP_ERROR_STATUSES: std::ops::Range<u32> = 400..600;

// =============================================================================
// ChatResponse
// =============================================================================

/// The assembled result of one agent turn.
#[derive(Debug, Clone, Default)]
pub struct ChatResponse {
    text: String,
    thoughts: String,
    usage: Option<protocol::UsageMetadata>,
    structured_output: Option<Value>,
    errors: Vec<String>,
    stop_reason: Option<protocol::StopReason>,
    pub(super) pending_tasks: bool,
    pub(super) cancelled: bool,
    pub(super) shared_with: Vec<TurnOrigin>,
}

impl ChatResponse {
    /// The final response text (the last completed model step directed at
    /// the user).
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Concatenated thinking text from the agent's completed steps of the
    /// turn. A subagent's thinking arrives only as
    /// [`AgentEvent::ThinkingDelta`], which names its trajectory.
    #[must_use]
    pub fn thoughts(&self) -> &str {
        &self.thoughts
    }

    /// The tokens this turn used, its subagents' included. `None` when the
    /// harness reported none. For the whole session, and for a turn that
    /// failed, see
    /// [`AntigravityAgent::total_usage`](super::AntigravityAgent::total_usage).
    #[must_use]
    pub fn usage(&self) -> Option<&protocol::UsageMetadata> {
        self.usage.as_ref()
    }

    /// Structured output from the agent's `finish` action, when a response
    /// schema was configured. A subagent's own `finish` is not it.
    #[must_use]
    pub fn structured_output(&self) -> Option<&Value> {
        self.structured_output.as_ref()
    }

    /// Non-fatal errors the harness reported during the turn.
    #[must_use]
    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    /// Why the harness stopped the turn early, when it did — e.g.
    /// [`StopReason::QuotaExhausted`](protocol::StopReason::QuotaExhausted).
    /// `None` for a normal completion.
    ///
    /// A stopped turn still *finishes*: it ends in the same terminal state
    /// as a completed one, so without this the only symptom is a short or
    /// empty [`text`](Self::text). New in harness 0.1.18.
    #[must_use]
    pub fn stop_reason(&self) -> Option<&protocol::StopReason> {
        self.stop_reason.as_ref()
    }

    /// Whether the agent still had timers or background commands pending
    /// when it answered. Each starts a turn of its own when it fires or
    /// ends (see
    /// [`background_turns`](super::AntigravityAgent::background_turns)).
    /// A command run as a daemon is not counted, since the harness does not
    /// report it as pending, unless it ended just as the agent answered.
    #[must_use]
    pub const fn has_pending_tasks(&self) -> bool {
        self.pending_tasks
    }

    /// Whether a cancel stopped this turn before the agent finished it, so
    /// the response holds what the turn had produced by then.
    ///
    /// True for the turn that was cancelled, and for any other turn still
    /// unfinished when the halt went out, one whose message had just been sent
    /// included: the harness's halt stops the whole session (see [`CancelHandle`](super::CancelHandle)).
    #[must_use]
    pub const fn was_cancelled(&self) -> bool {
        self.cancelled
    }

    /// The other inputs this turn's reply also answered.
    ///
    /// The harness gives one model call everything that is waiting when it
    /// starts, so a trigger, timer or background command that wakes the
    /// agent just as a message arrives gets one reply with it. The message's
    /// turn keeps that reply and names the wake here. If the wake had opened
    /// a background turn, that turn ends without the reply and names
    /// [`TurnOrigin::User`]. A subagent's result that reaches the model
    /// together with a later message is shared too: that message's turn gets
    /// the reply, and the turn that delegated ends with what it had said
    /// before. Empty when the reply answered this turn alone.
    #[must_use]
    pub fn shared_with(&self) -> &[TurnOrigin] {
        &self.shared_with
    }
}

/// The HTTP status of a model call the backend failed, from a system error
/// step. The step's `httpCode` holds other codes too, which are not the
/// backend's.
pub(super) fn backend_status(step: &StepUpdate) -> Option<u32> {
    // On 0.1.23 (scripted, 2026-11-09) a 503 with no retries left comes as
    // 503, and an MCP server that failed to load as 2, gRPC's UNKNOWN, on
    // the same "Agent execution terminated" step; either way the harness
    // then ends its run and closes the WebSocket.
    let status = step.error.as_ref().and_then(|e| e.http_code)?;
    (step.source == Some(StepSource::System) && HTTP_ERROR_STATUSES.contains(&status))
        .then_some(status)
}

/// Classifies a harness error step's severity for
/// [`AgentEvent::Error`](streaming::AgentEvent). A fatal model-backend
/// HTTP code (400/401/403) that reached the event path — i.e. did *not* abort
/// the turn as a [`TurnFailure::ModelBackend`] — is
/// still serious and surfaces as [`ErrorSeverity::Severe`]; every other
/// error is transient harness-internal noise the turn recovers from.
// A 5xx stays transient (#556): on 0.1.23 (scripted, 2026-11-13) a 503 the
// harness is about to retry arrives as the same system error step, httpCode
// 503, as one with no retries left, so the step cannot say the session ends.
fn classify_error_severity(http_code: Option<u32>) -> ErrorSeverity {
    if http_code.is_some_and(|code| FATAL_HTTP_CODES.contains(&code)) {
        ErrorSeverity::Severe
    } else {
        ErrorSeverity::Transient
    }
}

/// The `(thinking, text)` deltas of a step that belong on the event stream.
///
/// Every step carries a `textDelta`, not just the model's answer: the echo
/// of the user's own input arrives as a `SOURCE_USER` step, and each tool
/// step's one-line summary (`"Weather check"`, `"Invoke haiku-writer
/// subagent"`) streams as the delta of a `TARGET_ENVIRONMENT` step.
/// Forwarding them all put the user's prompt and tool labels into
/// [`AgentEvent::TextDelta`]. Text therefore needs `SOURCE_MODEL` *and*
/// `TARGET_USER` — the reference SDK's `receive_chunks` filter. Thinking
/// needs only `SOURCE_MODEL`: reasoning ahead of a tool call is still the
/// model's (the reference SDK drops it; keeping it loses nothing).
///
/// A step in an error state streams nothing: harness 0.1.23 puts the error
/// text in the delta of a `SOURCE_MODEL`/`TARGET_USER` error step (a hook
/// denial, for one), which would otherwise read as the model's answer. The
/// error surfaces as [`AgentEvent::Error`] instead, as in the Python SDK.
fn stream_deltas(step: &StepUpdate) -> (Option<&str>, Option<&str>) {
    if step.source != Some(StepSource::Model) || step.state == Some(StepState::Error) {
        return (None, None);
    }
    let thinking = step.thinking_delta.as_deref().filter(|d| !d.is_empty());
    let text = (step.target == Some(StepTarget::User))
        .then_some(step.text_delta.as_deref())
        .flatten()
        .filter(|d| !d.is_empty());
    (thinking, text)
}

/// Treats a blank wire string as absent.
///
/// Proto3 JSON is *allowed* to omit a default-valued string, but harness
/// 0.1.18 often emits it explicitly (`"thinking": ""`, `"serverName": ""`,
/// `"unavailableReason": ""`). Wherever presence carries meaning — an
/// error string that fails the turn, a parent id that marks a subagent —
/// `Some("")` must read as `None`.
pub(super) fn non_blank(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.trim().is_empty())
}

// =============================================================================
// Per-turn state
// =============================================================================

/// A denial this client sent (from its policies, pre-tool hook, or an auto
/// policy verdict), awaiting the error step the harness turns it into (see
/// [`TurnState::take_hook_denial`]). It keeps the call's name and arguments,
/// which that error step does not carry.
#[derive(Debug, Clone)]
pub(super) struct HookDenial {
    pub(super) trajectory_id: Option<String>,
    pub(super) reason: String,
    pub(super) name: String,
    pub(super) args: Value,
}

/// A step's identity: its trajectory and its index in it.
///
/// Proto3 JSON omits default-valued scalars, so an absent `step_index` *is*
/// index 0 (and an absent `trajectory_id` is the empty id).
pub(super) type StepKey = (String, u32);

pub(super) fn step_key(step: &StepUpdate) -> StepKey {
    (
        step.trajectory_id.clone().unwrap_or_default(),
        step.step_index.unwrap_or_default(),
    )
}

#[derive(Debug, Default)]
pub(super) struct TurnState {
    /// Events not yet handed to the turn's reader.
    pub(super) events: Vec<AgentEvent>,
    /// Unrecognized *main-trajectory* states seen this turn. Populated
    /// only on the Evergreen `Unknown` path; drives the stall diagnostic
    /// when a turn times out without ever reaching a terminal state.
    unknown_trajectory_states: BTreeSet<String>,
    announced_actions: HashSet<StepKey>,
    announced_errors: HashSet<StepKey>,
    thought_steps: HashSet<StepKey>,
    final_text: Option<String>,
    thoughts: String,
    /// What the harness's usage reports have grown by for this turn.
    pub(super) usage: Option<protocol::UsageMetadata>,
    structured_output: Option<Value>,
    errors: Vec<String>,
    stop_reason: Option<protocol::StopReason>,
    pub(super) hook_denials: Vec<HookDenial>,
    /// The step index and status of the main trajectory's model call the
    /// backend failed (from a system error step), until the harness goes
    /// on past it (a later model step or error step of that trajectory): a
    /// turn the harness then ends with an error is a
    /// [`TurnFailure::ModelBackend`].
    pub(super) backend_status: Option<(u32, u32)>,
    /// The first error a main-trajectory state update carried this turn,
    /// which fails the turn when it ends even if the terminal update has
    /// none.
    pub(super) trajectory_error: Option<String>,
}

impl TurnState {
    /// Records one step of the turn. `trajectory` says whose it is, and
    /// `is_main` whether that is the main trajectory.
    pub(super) fn step(
        &mut self,
        step: &StepUpdate,
        trajectory: &TrajectoryRef,
        is_main: bool,
    ) -> Result<(), AntigravityError> {
        let step_key = step_key(step);

        // Deltas stream through from every trajectory (subagents
        // included), but only the model's own output — see `stream_deltas`.
        let (thinking_delta, text_delta) = stream_deltas(step);
        if let Some(delta) = thinking_delta {
            self.events.push(AgentEvent::ThinkingDelta {
                text: delta.to_string(),
                trajectory: trajectory.clone(),
            });
        }
        if let Some(delta) = text_delta {
            self.events.push(AgentEvent::TextDelta {
                text: delta.to_string(),
                trajectory: trajectory.clone(),
            });
        }

        // Completed tool actions surface once. A denied action was already
        // announced (with its `Denied` decision) at its confirmation step,
        // so `announced_actions` dedups it here. A call the pre-tool hook (or
        // the auto policy's verdict) denied has no confirmation step: the
        // harness turns it into an error step carrying the reason and no
        // action, which `take_hook_denial` recognizes and names from what
        // the hook was handed. Anything else reaching a terminal state
        // executed.
        if matches!(step.state, Some(StepState::Done | StepState::Error)) {
            if let Some(denial) = self.take_hook_denial(step) {
                self.announce_tool_action(
                    &step_key,
                    streaming::ToolAction::Denied {
                        name: denial.name,
                        args: denial.args,
                    },
                    ToolDecision::Denied {
                        reason: denial.reason,
                    },
                    trajectory.clone(),
                );
            } else if let Some(action) = streaming::ToolAction::from_step(step) {
                self.announce_tool_action(
                    &step_key,
                    action,
                    ToolDecision::Allowed,
                    trajectory.clone(),
                );
            }
        }

        // Structured output from the finish action: the agent's, as a
        // subagent finishes with one of its own.
        if is_main
            && let Some(finish) = &step.finish
            && let Some(output) = &finish.output_string
            && !output.is_empty()
        {
            match serde_json::from_str(output) {
                Ok(value) => self.structured_output = Some(value),
                Err(e) => tracing::warn!("Failed to parse structured output JSON: {e}"),
            }
        }

        // Errors: a fatal model-backend code on the main trajectory aborts
        // the turn; everything else is surfaced as an event and recorded (the
        // harness retries or the model reacts).
        self.record_step_errors(step, &step_key, trajectory, is_main)?;

        // The agent's thinking text accumulates from completed steps.
        if is_main
            && step.state == Some(StepState::Done)
            && let Some(thinking) = &step.thinking
            && !thinking.is_empty()
            && self.thought_steps.insert(step_key)
        {
            if !self.thoughts.is_empty() {
                self.thoughts.push('\n');
            }
            self.thoughts.push_str(thinking);
        }

        // Final-response candidate: completed model text directed at the
        // user, on the main trajectory. The last one wins.
        if is_main
            && step.source == Some(StepSource::Model)
            && step.state == Some(StepState::Done)
            && step.target == Some(StepTarget::User)
            && let Some(text) = &step.text
            && !text.is_empty()
        {
            self.final_text = Some(text.clone());
        }
        Ok(())
    }

    /// Whether the harness has given a reason for stopping early.
    pub(super) fn stopped_early(&self) -> bool {
        self.stop_reason
            .as_ref()
            .is_some_and(|reason| *reason != protocol::StopReason::Unspecified)
    }

    /// Notes what a main-trajectory state update says beside its state: why
    /// the harness stopped early, its error, and a state this client does
    /// not know.
    ///
    /// Harness 0.1.23 can report the error that ends its run on a
    /// non-terminal update (a 503 while waiting for subagents) and then go
    /// idle without it, so the first error is kept for the terminal update.
    pub(super) fn main_state(&mut self, update: &protocol::TrajectoryStateUpdate) {
        if let Some(reason) = &update.stop_reason {
            self.stop_reason = Some(reason.clone());
        }
        if let Some(error) = non_blank(update.error.as_deref()) {
            self.trajectory_error
                .get_or_insert_with(|| error.to_string());
        }
        // Only a known state ends a turn, so if the harness renamed the
        // terminal one (as 0.1.10 did, `STATE_IDLE` to `STATE_FULLY_IDLE`)
        // the turn runs to its timeout. The value lets the timeout name the
        // cause instead of reporting a bare stall.
        if let Some(unknown) = update
            .state
            .as_ref()
            .and_then(TrajectoryState::unknown_state_type)
        {
            self.unknown_trajectory_states.insert(unknown.to_string());
        }
    }

    /// Describes *why* a turn stalled, for the timeout error's
    /// `operation` field.
    ///
    /// A bare "agent turn timed out" is the least actionable error the
    /// bridge can raise: it looks identical whether the model is slow,
    /// the harness died quietly, or — the case this exists for — the
    /// harness renamed the terminal trajectory state and the bridge
    /// stopped recognizing the end of a turn. When unknown
    /// main-trajectory states were seen, name them and the likely cause,
    /// so the failure points at the version mismatch instead of looking
    /// like latency.
    ///
    /// The other version-mismatch shape is the harness *rejecting* a
    /// message this build sent. It reports that only on stderr (the 0.1.18
    /// `userInput` change: `failed to unmarshal InputEvent`), never on the
    /// socket, so the turn simply never starts; `stderr` is the harness's
    /// retained stderr tail, searched for that line.
    ///
    /// A harness whose installed version (`harness_version`) differs from
    /// [`SUPPORTED_HARNESS_VERSION`](super::SUPPORTED_HARNESS_VERSION) names
    /// itself too.
    pub(super) fn stall_diagnosis(&self, stderr: &str, harness_version: Option<&str>) -> String {
        let mismatch = super::process::version_mismatch(harness_version);
        let mut causes = Vec::new();
        if !self.unknown_trajectory_states.is_empty() {
            let states: Vec<_> = self
                .unknown_trajectory_states
                .iter()
                .map(String::as_str)
                .collect();
            causes.push(format!(
                "never saw a terminal trajectory state; the harness sent \
                 unrecognized state(s) [{}] that this build does not treat as \
                 terminal",
                states.join(", ")
            ));
        }
        if let Some(line) = stderr
            .lines()
            .rev()
            .find(|line| line.contains("failed to unmarshal"))
        {
            causes.push(format!(
                "the harness rejected a message this session sent, reporting on \
                 its stderr: {:?}",
                line.trim()
            ));
        }
        if causes.is_empty() {
            return match mismatch {
                Some(mismatch) => format!("agent turn ({mismatch})"),
                None => "agent turn".to_string(),
            };
        }
        causes.extend(mismatch);
        format!(
            "agent turn ({} — most likely a harness/bridge version mismatch, \
             see antigravity::SUPPORTED_HARNESS_VERSION)",
            causes.join("; ")
        )
    }

    /// Handles a step's error, if it has one. A fatal model-backend status
    /// on the main trajectory fails the turn at once; a subagent's ends only
    /// the subagent, and the main trajectory's model is told of it (harness
    /// 0.1.24). Another backend failure on the main
    /// trajectory is kept for the turn's end until a later model step or
    /// error step of that trajectory follows it: the harness went on after
    /// it, retrying the call (harness 0.1.23 reports a call it retries with
    /// the same system error step as one it gives up on) or failing on
    /// something else, so a failure that ends the turn later is not that
    /// one. A later system step that is neither does not count: after a
    /// delegation, 0.1.23 can follow a 503 with no retries left with a
    /// done system step (its message to the model that the subagent went
    /// idle) before it goes idle. A subagent's failure is not kept: its
    /// error is not the turn's. An absent step index is index 0, as
    /// [`step_key`] reads it: proto3 JSON omits a zero. Every error that
    /// does not fail the turn
    /// surfaces once, as an [`AgentEvent::Error`], and in the response's
    /// `errors()`.
    fn record_step_errors(
        &mut self,
        step: &StepUpdate,
        step_key: &StepKey,
        trajectory: &TrajectoryRef,
        is_main: bool,
    ) -> Result<(), AntigravityError> {
        let index = step.step_index.unwrap_or_default();
        let is_error = step.state == Some(StepState::Error) || step.error.is_some();
        if is_main
            && (is_error || step.source == Some(StepSource::Model))
            && self
                .backend_status
                .is_some_and(|(failed_at, _)| index > failed_at)
        {
            self.backend_status = None;
        }
        if !is_error {
            return Ok(());
        }
        let message = non_blank(step.error.as_ref().and_then(|e| e.error_message.as_deref()))
            .or_else(|| non_blank(step.error_message.as_deref()))
            .or_else(|| non_blank(step.text.as_deref()))
            .unwrap_or("unknown harness error")
            .to_string();
        if let Some(status) = backend_status(step) {
            if is_main && FATAL_HTTP_CODES.contains(&status) {
                return Err(AntigravityError::turn(
                    TurnFailure::ModelBackend { status },
                    message,
                ));
            }
            // Any other status the harness may retry; if the turn then
            // fails before the trajectory goes on, this is why.
            if is_main {
                self.backend_status = Some((index, status));
            }
        }
        // An error step is terminal, so the harness re-delivers it on each
        // tick; dedup on the step key (a dedicated set, not
        // `announced_actions` — a step can carry both an action and an
        // error, and the two must each surface exactly once).
        if self.announced_errors.insert(step_key.clone()) {
            self.errors.push(message.clone());
            // Reaching here means the turn continues: the turn-aborting case
            // (the main trajectory's system-source fatal HTTP code) returned
            // above. A fatal code that did *not* abort (a subagent's, or a
            // non-system source) is still serious, so it surfaces as
            // `Severe`; everything else is transient harness-internal noise
            // (retried, model reacts).
            let severity = classify_error_severity(step.error.as_ref().and_then(|e| e.http_code));
            self.events.push(AgentEvent::Error {
                message,
                severity,
                trajectory: trajectory.clone(),
            });
        }
        Ok(())
    }

    /// Claims the pending hook denial a terminal error step reports, if
    /// any, returning its reason.
    ///
    /// Since harness 0.1.18 the harness gates the agent's own tool calls
    /// through the pre-tool hook rather than a confirmation step (a
    /// subagent's own calls are not gated), and answers a denial with a
    /// `STATE_ERROR` step whose `errorMessage` is the verdict's reason
    /// verbatim (and no action payload). The match is on that exact string
    /// — the one this client itself sent — in the same trajectory, so it is
    /// structural rather than message-sniffing: nothing the model or a tool
    /// wrote can produce it by accident.
    fn take_hook_denial(&mut self, step: &StepUpdate) -> Option<HookDenial> {
        if step.state != Some(StepState::Error) {
            return None;
        }
        let message = non_blank(step.error_message.as_deref())?;
        let index = self.hook_denials.iter().position(|denial| {
            denial.reason == message
                && (denial.trajectory_id.is_none()
                    || denial.trajectory_id.as_deref() == step.trajectory_id.as_deref())
        })?;
        Some(self.hook_denials.remove(index))
    }

    /// Queues a [`AgentEvent::ToolAction`] for a step at most once, keyed on
    /// `step_key`. The first decision seen for a step wins: a `Denied`
    /// announcement at the confirmation step suppresses the later `Allowed`
    /// announcement at the same step's terminal delivery (the harness
    /// re-delivers terminal steps on every tick). Returns whether the event
    /// was queued.
    pub(super) fn announce_tool_action(
        &mut self,
        step_key: &StepKey,
        action: streaming::ToolAction,
        decision: ToolDecision,
        trajectory: TrajectoryRef,
    ) -> bool {
        if self.announced_actions.insert(step_key.clone()) {
            self.events.push(AgentEvent::ToolAction {
                action: Box::new(action),
                decision,
                trajectory,
            });
            true
        } else {
            false
        }
    }

    /// The response the turn adds up to.
    pub(super) fn take_response(&mut self) -> ChatResponse {
        ChatResponse {
            pending_tasks: false,
            cancelled: false,
            shared_with: Vec::new(),
            text: self.final_text.take().unwrap_or_default(),
            thoughts: std::mem::take(&mut self.thoughts),
            usage: self.usage.take(),
            structured_output: self.structured_output.take(),
            errors: std::mem::take(&mut self.errors),
            // UNSPECIFIED is the wire's "normal completion"; only a real
            // reason is worth surfacing.
            stop_reason: self
                .stop_reason
                .take()
                .filter(|r| *r != protocol::StopReason::Unspecified),
        }
    }
}

#[cfg(test)]
#[path = "turn_tests.rs"]
mod tests;
