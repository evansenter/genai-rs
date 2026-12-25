//! The harness's requests, and this client's answers: custom tool calls,
//! the tool hooks (pre-tool and post-tool), the auto policy's decision
//! requests, tool confirmations and user questions. The other lifecycle
//! hooks are in `lifecycle.rs`.
//!
//! The driver runs [`ClientCode::answer`] on a task of its own for each
//! request, so the caller's code never holds up the connection, and calls
//! [`ClientCode::refuse`] instead for a turn that is over.

use super::hook_mapping::{
    confirmation_decision, map_question_reply, map_questions, normalize_tool_error, pre_tool_gate,
    pre_tool_invocation, tool_call_arguments, unwrap_result_string, unwrap_result_value,
};
use super::hooks::LifecycleHooks;
use super::policies::{self, PolicyDecision, PolicyEngine};
use super::protocol::{
    self, HookDecision, HookVerdict, InputEvent, PolicyEvaluationOutcome, StepUpdate,
};
use super::tools::{ToolDispatcher, panic_message};
use super::turn::HookDenial;
use super::{
    PostToolHook, PreToolDecision, PreToolHook, QuestionHook, QuestionReply, ToolDecision,
    ToolInvocation, ToolOutcome, streaming,
};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

/// The caller's code: its tools, policies and hooks.
pub(super) struct ClientCode {
    pub(super) dispatcher: ToolDispatcher,
    /// Shared with hook calls on their own threads (see [`run_hook`]).
    pub(super) policy_engine: Arc<PolicyEngine>,
    pub(super) pre_tool: Option<PreToolHook>,
    pub(super) questions: Option<QuestionHook>,
    pub(super) post_tool: Option<PostToolHook>,
    /// Session, turn, tool-error, compaction and stop hooks.
    pub(super) lifecycle: LifecycleHooks,
    /// Custom tool calls the post-tool hook has seen: the harness fires
    /// its own post-tool callback for them too, and once per call is the
    /// contract.
    pub(super) reported_calls: Mutex<HashSet<String>>,
}

impl std::fmt::Debug for ClientCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientCode")
            .field("dispatcher", &self.dispatcher)
            .finish_non_exhaustive()
    }
}

/// Something the harness waits for this client to answer.
#[derive(Debug)]
pub(super) enum Request {
    Tool(protocol::ToolCall),
    Hook(Box<protocol::CallHookRequest>),
    Policy(protocol::PolicyDecisionRequest),
    /// A step waiting on its `tool_confirmation_request`.
    Confirmation(Box<StepUpdate>),
    /// A step waiting on its `questions_request`.
    Questions(Box<StepUpdate>),
}

impl Request {
    /// Names the answer, for the error of one the harness does not take.
    pub(super) const fn answer_name(&self) -> &'static str {
        match self {
            Self::Tool(_) => "a tool result",
            Self::Hook(_) => "a hook's answer",
            Self::Policy(_) => "a policy decision",
            Self::Confirmation(_) => "a tool confirmation",
            Self::Questions(_) => "the answers to its questions",
        }
    }
}

/// What answering a request showed about its turn. The driver records it
/// before the answer goes out, so before anything the answer leads to.
#[derive(Debug)]
pub(super) enum Note {
    None,
    /// The pre-turn hook ran; `denied` is the reason it refused with.
    PreTurn {
        denied: Option<String>,
    },
    /// A custom tool ran.
    Dispatched {
        name: String,
        id: String,
        trajectory_id: Option<String>,
    },
    /// A call was denied, which the harness will report as an error step.
    Denied(HookDenial),
    /// A confirmation was denied.
    ConfirmationDenied {
        step: Box<StepUpdate>,
        action: Box<streaming::ToolAction>,
        decision: ToolDecision,
    },
}

/// The tool or hook that is running for a request, for the error of a turn
/// that times out on it.
#[derive(Debug, Clone, Default)]
pub(super) struct Running(Arc<Mutex<Option<String>>>);

impl Running {
    pub(super) fn set(&self, what: impl Into<String>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(what.into());
    }

    pub(super) fn clear(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub(super) fn get(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl ClientCode {
    /// Runs the caller's code for a request, and returns the answer.
    pub(super) async fn answer(&self, request: Request, running: &Running) -> (InputEvent, Note) {
        let answer = match request {
            Request::Tool(call) => self.run_tool_call(call, running).await,
            Request::Hook(request) => {
                let (response, note) = self.answer_hook(&request, running).await;
                (InputEvent::CallHookResponse(Box::new(response)), note)
            }
            Request::Policy(request) => self.answer_policy(request, running).await,
            Request::Confirmation(step) => self.answer_confirmation(step, running).await,
            Request::Questions(step) => (self.answer_questions(&step, running).await, Note::None),
        };
        running.clear();
        answer
    }

    /// The answer to a request of a turn that is over: none of the
    /// caller's code runs, and nothing more is started.
    pub(super) fn refuse(request: &Request, why: &str) -> InputEvent {
        let deny = || HookVerdict {
            decision: Some(HookDecision::Deny),
            reason: Some(why.to_string()),
            ..Default::default()
        };
        match request {
            Request::Tool(call) => tool_response(
                call.id.clone().unwrap_or_default(),
                &serde_json::json!({ "error": format!("Tool execution denied: {why}") }),
            ),
            Request::Hook(request) => {
                let mut response = protocol::CallHookResponse {
                    request_id: request.request_id.clone().unwrap_or_default(),
                    ..Default::default()
                };
                if request.pre_tool_args.is_some() {
                    response.pre_tool_result = Some(deny());
                } else if request.pre_turn_args.is_some() {
                    response.pre_turn_result = Some(deny());
                } else if request.stop_args.is_some() {
                    response.stop_result = Some(super::lifecycle::stop_result(
                        super::hooks::StopDecision::Stop,
                    ));
                } else {
                    response.empty_result = Some(protocol::EmptyResult {});
                }
                InputEvent::CallHookResponse(Box::new(response))
            }
            Request::Policy(request) => {
                InputEvent::PolicyDecisionResponse(protocol::PolicyDecisionResponse {
                    request_id: request.request_id.clone().unwrap_or_default(),
                    outcome: Some(PolicyEvaluationOutcome::Deny),
                    deny_reason: Some(why.to_string()),
                })
            }
            Request::Confirmation(step) => confirmation(step, false),
            Request::Questions(step) => questions_response(step, Some(QuestionReply::Cancel)),
        }
    }

    /// Policy-checks a pending harness-side tool. A denial surfaces as a
    /// [`AgentEvent::ToolAction`](super::AgentEvent::ToolAction) with a
    /// [`ToolDecision::Denied`] marker, so consumers see denied actions
    /// distinctly — a denied action still reaches a terminal step, but with
    /// no signal that it was blocked.
    async fn answer_confirmation(
        &self,
        step: Box<StepUpdate>,
        running: &Running,
    ) -> (InputEvent, Note) {
        let decision = match self.pre_tool.clone() {
            None if !self.policy_engine.has_callbacks() => {
                confirmation_decision(&step, &self.policy_engine, None)
            }
            hook => {
                let (engine, owned) = (Arc::clone(&self.policy_engine), step.clone());
                running.set("the pre-tool hook for a tool confirmation");
                run_hook(move || confirmation_decision(&owned, &engine, hook.as_ref()))
                    .await
                    .unwrap_or_else(|failure| gate_failed("pre-tool hook or policy", &failure))
            }
        };
        // `confirmation_decision` never returns `Modify`: a confirmation
        // cannot carry arguments, so it turns one into a denial.
        let answer = confirmation(&step, decision.allows());
        let note = match decision {
            PreToolDecision::Deny { reason } => {
                streaming::ToolAction::from_step(&step).map_or(Note::None, |action| {
                    Note::ConfirmationDenied {
                        step,
                        action: Box::new(action),
                        decision: ToolDecision::Denied { reason },
                    }
                })
            }
            PreToolDecision::Allow | PreToolDecision::Modify { .. } => Note::None,
        };
        (answer, note)
    }

    /// Replies to a `questions_request`.
    ///
    /// With an [`AgentBuilder::on_questions`] hook set, the batch is handed
    /// to the hook and its answers (or cancellation) are relayed. Without
    /// one, every question is answered "unanswered" so the harness never
    /// deadlocks (the protocol requires a response).
    ///
    /// [`AgentBuilder::on_questions`]: super::AgentBuilder::on_questions
    async fn answer_questions(&self, step: &StepUpdate, running: &Running) -> InputEvent {
        let Some(hook) = self.questions.clone() else {
            tracing::warn!(
                "Harness asked {} user question(s) but no questions hook \
                 is set; answering as unanswered. Set `.on_questions(..)` on the \
                 builder to answer interactively, or disable the ask_question \
                 builtin (Capabilities) to prevent this.",
                step.questions_request
                    .as_ref()
                    .map_or(0, |request| request.questions.len())
            );
            return questions_response(step, None);
        };
        let batch = step
            .questions_request
            .as_ref()
            .map(map_questions)
            .unwrap_or_default();
        running.set("the questions hook");
        let reply = run_hook(move || hook(&batch))
            .await
            .map_err(|failure| {
                tracing::warn!("The questions hook failed ({failure}); answering as unanswered.");
            })
            .ok();
        questions_response(step, reply)
    }

    /// Runs a custom (client-executed) tool through the crate's function
    /// registry / tool services.
    ///
    /// Policies and the pre-tool hook already judged the call: the harness
    /// asks the pre-tool callback before it dispatches a custom tool
    /// (verified on 0.1.18 and 0.1.23), and sends its arguments as the hook
    /// left them. Judging it again here called the hook twice per call.
    async fn run_tool_call(
        &self,
        call: protocol::ToolCall,
        running: &Running,
    ) -> (InputEvent, Note) {
        let id = call.id.clone().unwrap_or_default();
        let name = call.name.clone().unwrap_or_default();
        let trajectory_id = call.trajectory_id.clone().filter(|id| !id.is_empty());
        // Fail closed: a tool run on a placeholder (or a hook judging one)
        // is worse than a call the model sees fail and can retry.
        let args = match tool_call_arguments(&call) {
            Ok(args) => args,
            Err(error) => {
                tracing::warn!("Not running custom tool '{name}': {error}");
                let refusal = serde_json::json!({
                    "error": format!(
                        "Tool execution denied: the arguments could not be parsed ({error})"
                    )
                });
                return (tool_response(id, &refusal), Note::None);
            }
        };

        running.set(format!("custom tool '{name}'"));
        let result = self.dispatcher.execute(&name, args).await;
        if let Some(post_tool) = self.post_tool.clone() {
            // Hand the hook the inner value, not the `{"result": ...}`
            // wire envelope the harness expects (Item: unwrap
            // ToolOutcome.result). The error branch keeps the
            // envelope's error string.
            let error = normalize_tool_error(
                result
                    .get("error")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            );
            let outcome = ToolOutcome {
                name: name.clone(),
                result: error.is_none().then(|| unwrap_result_value(&result)),
                error,
                trajectory_id: trajectory_id.clone(),
            };
            running.set(format!("the post-tool hook for '{name}'"));
            observe("post-tool", move || post_tool(&outcome)).await;
            self.reported_calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(id.clone());
        }
        (
            tool_response(id.clone(), &result),
            Note::Dispatched {
                name,
                id,
                trajectory_id,
            },
        )
    }

    /// Whether the harness's post-tool callback for `call_id` repeats a
    /// custom tool call the hook has seen. A call is claimed at most once.
    fn take_reported_call(&self, call_id: Option<&str>) -> bool {
        call_id.is_some_and(|id| {
            self.reported_calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(id)
        })
    }

    /// Answers a hook callback. The protocol requires a response for every
    /// request, so unknown hook kinds get an `empty_result`.
    pub(super) async fn answer_hook(
        &self,
        request: &protocol::CallHookRequest,
        running: &Running,
    ) -> (protocol::CallHookResponse, Note) {
        let mut response = protocol::CallHookResponse {
            request_id: request.request_id.clone().unwrap_or_default(),
            ..Default::default()
        };
        if let Some(pre_tool_args) = &request.pre_tool_args {
            let (invocation, decision) = match pre_tool_gate(pre_tool_args, self.pre_tool.is_some())
            {
                Ok(invocation) => {
                    let decision = self.decide(invocation.clone(), running).await;
                    (invocation, decision)
                }
                Err(denial) => (pre_tool_invocation(pre_tool_args), denial),
            };
            let (verdict, note) = match decision {
                PreToolDecision::Allow => (
                    HookVerdict {
                        decision: Some(HookDecision::Allow),
                        ..Default::default()
                    },
                    Note::None,
                ),
                PreToolDecision::Modify { args } => (
                    HookVerdict {
                        decision: Some(HookDecision::Allow),
                        modified_args: Some(protocol::encode_genai_struct(&args)),
                        ..Default::default()
                    },
                    Note::None,
                ),
                PreToolDecision::Deny { reason } => (
                    HookVerdict {
                        decision: Some(HookDecision::Deny),
                        reason: Some(reason.clone()),
                        ..Default::default()
                    },
                    denial(invocation, reason),
                ),
            };
            response.pre_tool_result = Some(verdict);
            (response, note)
        } else if let Some(post_tool_args) = &request.post_tool_args {
            let already_reported = self.take_reported_call(post_tool_args.call_id.as_deref());
            if let Some(post_tool) = self.post_tool.clone()
                && !already_reported
            {
                let outcome = ToolOutcome {
                    name: protocol::hook_tool_name(
                        post_tool_args.tool_name.as_deref().unwrap_or_default(),
                        post_tool_args.server_name.as_deref(),
                    ),
                    // Unwrap the `{"result": ...}` envelope for consistency
                    // with the custom-tool dispatch path.
                    result: post_tool_args.result.as_deref().map(unwrap_result_string),
                    error: normalize_tool_error(post_tool_args.error.clone()),
                    trajectory_id: post_tool_args
                        .trajectory_id
                        .clone()
                        .filter(|id| !id.is_empty()),
                };
                running.set(format!("the post-tool hook for '{}'", outcome.name));
                observe("post-tool", move || post_tool(&outcome)).await;
            }
            response.empty_result = Some(protocol::EmptyResult {});
            (response, Note::None)
        } else {
            let note = self
                .answer_lifecycle_hook(request, &mut response, running)
                .await;
            (response, note)
        }
    }

    /// Answers a `policyDecisionRequest`: the auto policy flagged a call
    /// (rule id `"auto"`), and its handler, or a denial, decides. This
    /// client sends no dynamic rules of its own, so any other rule id is
    /// denied (fail closed).
    async fn answer_policy(
        &self,
        request: protocol::PolicyDecisionRequest,
        running: &Running,
    ) -> (InputEvent, Note) {
        let args = request.tool_args.clone().unwrap_or_default();
        let invocation = pre_tool_invocation(&args);
        let rule = request.rule_id.as_deref().unwrap_or_default();
        let decision = if rule == "auto" && self.policy_engine.auto().is_some() {
            let engine = Arc::clone(&self.policy_engine);
            let (owned, reason) = (invocation.clone(), request.reason.clone());
            running.set(format!("the auto policy handler for '{}'", invocation.name));
            run_hook(move || policies::decide_flagged(&engine, &owned, reason.as_deref()))
                .await
                .unwrap_or_else(|failure| gate_failed("auto policy handler", &failure))
        } else {
            tracing::warn!(
                "Harness asked about policy rule '{rule}', which this client did not send; \
                 denying '{}'.",
                invocation.name
            );
            PreToolDecision::deny(format!(
                "Tool '{}' denied: unknown policy rule '{rule}' (failing closed).",
                invocation.name
            ))
        };
        let (outcome, deny_reason, note) = match decision {
            PreToolDecision::Deny { reason } => (
                PolicyEvaluationOutcome::Deny,
                Some(reason.clone()),
                denial(invocation, reason),
            ),
            PreToolDecision::Allow | PreToolDecision::Modify { .. } => {
                (PolicyEvaluationOutcome::Allow, None, Note::None)
            }
        };
        let response = InputEvent::PolicyDecisionResponse(protocol::PolicyDecisionResponse {
            request_id: request.request_id.unwrap_or_default(),
            outcome: Some(outcome),
            deny_reason,
        });
        (response, note)
    }

    /// The policy-then-hook verdict for a tool call. User code (the
    /// pre-tool hook, a policy's condition or handler) runs through
    /// [`run_hook`]; a verdict that needs none — no callbacks, or a plain
    /// deny — stays on this thread.
    async fn decide(&self, invocation: ToolInvocation, running: &Running) -> PreToolDecision {
        let plain_deny = !self.policy_engine.has_callbacks()
            && self.policy_engine.evaluate(&invocation) == Some(PolicyDecision::Deny);
        if plain_deny || (self.pre_tool.is_none() && !self.policy_engine.has_callbacks()) {
            return policies::decide(&self.policy_engine, self.pre_tool.as_ref(), &invocation);
        }
        let engine = Arc::clone(&self.policy_engine);
        let hook = self.pre_tool.clone();
        running.set(format!("the pre-tool hook for '{}'", invocation.name));
        run_hook(move || policies::decide(&engine, hook.as_ref(), &invocation))
            .await
            .unwrap_or_else(|failure| gate_failed("pre-tool hook or policy", &failure))
    }
}

fn denial(invocation: ToolInvocation, reason: String) -> Note {
    Note::Denied(HookDenial {
        trajectory_id: invocation.trajectory_id,
        reason,
        name: invocation.name,
        args: invocation.args,
    })
}

/// The denial of a call whose gate broke (failing closed).
fn gate_failed(gate: &str, failure: &str) -> PreToolDecision {
    tracing::warn!("The {gate} failed ({failure}); denying the call.");
    PreToolDecision::deny(format!("the {gate} failed: {failure} (failing closed)"))
}

fn tool_response(id: String, result: &Value) -> InputEvent {
    InputEvent::ToolResponse(protocol::ToolResponse {
        id,
        response_json: Some(result.to_string()),
        ..Default::default()
    })
}

fn confirmation(step: &StepUpdate, accepted: bool) -> InputEvent {
    InputEvent::ToolConfirmation(protocol::ToolConfirmation {
        trajectory_id: step.trajectory_id.clone().unwrap_or_default(),
        step_index: step.step_index.unwrap_or_default(),
        accepted,
    })
}

/// The answer to a step's questions; `None` leaves each unanswered.
fn questions_response(step: &StepUpdate, reply: Option<QuestionReply>) -> InputEvent {
    let batch = step
        .questions_request
        .as_ref()
        .map(map_questions)
        .unwrap_or_default();
    let mut response = map_question_reply(reply, &batch);
    response.trajectory_id = step.trajectory_id.clone().unwrap_or_default();
    response.step_index = step.step_index.unwrap_or_default();
    InputEvent::QuestionResponse(response)
}

/// Runs a hook whose answer changes nothing: one that fails is logged.
pub(super) async fn observe(hook_name: &str, hook: impl FnOnce() + Send + 'static) {
    if let Err(failure) = run_hook(hook).await {
        tracing::warn!("The {hook_name} hook failed: {failure}");
    }
}

/// Runs a user hook on a thread of its own.
///
/// Hooks are synchronous closures. Called inline, one that blocks holds a
/// runtime thread, and on a current-thread runtime the whole agent with it.
/// The hook's thread cannot be stopped: once its turn is over it runs to
/// completion and its result is discarded.
///
/// The thread is detached rather than taken from tokio's blocking pool,
/// because dropping a runtime waits for the blocking tasks still running on
/// it. A hook abandoned at the deadline and still blocked would then hang
/// the end of `#[tokio::main]`; a detached thread holds up neither runtime
/// shutdown nor process exit. The thread enters the caller's runtime, so a
/// hook can still use `Handle::current()` as it could on the blocking pool.
///
/// `Err` says why there is no result: the hook panicked, or its thread did
/// not start.
pub(super) async fn run_hook<T, F>(hook: F) -> Result<T, String>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let runtime = tokio::runtime::Handle::current();
    let (sender, receiver) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("antigravity-hook".to_string())
        .spawn(move || {
            let _runtime = runtime.enter();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(hook));
            // Fails only when the turn stopped waiting, and then nobody
            // wants the result.
            let _ = sender.send(outcome);
        })
        .map_err(|e| format!("could not start its thread: {e}"))?;
    match receiver.await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(panic)) => Err(format!("it panicked: {}", panic_message(&*panic))),
        Err(_) => Err("its thread ended without a result".to_string()),
    }
}

#[cfg(test)]
#[path = "turn_requests_tests.rs"]
mod tests;
