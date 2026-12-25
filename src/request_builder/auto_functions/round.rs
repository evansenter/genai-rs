//! The auto-function loop's state and its one round, shared by
//! `create_with_auto_functions()` and `create_stream_with_auto_functions()`:
//! tool discovery, function dispatch, and the bookkeeping between rounds
//! (usage, the previous-interaction chain, the max-loop result).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tracing::{debug, warn};

use crate::client::Client;
use crate::function_calling::{CallableFunction, FunctionRegistry, get_global_function_registry};
use crate::request::InteractionRequest;
use crate::request_builder::within;
use crate::streaming::FunctionExecutionResult;
use crate::{
    FunctionCallInfo, GenaiError, InteractionInput, InteractionResponse, OwnedFunctionCallInfo,
    Step, Tool, ToolService, UsageMetadata,
};

/// Default maximum iterations for auto function calling.
pub(crate) const DEFAULT_MAX_FUNCTION_CALL_LOOPS: usize = 5;

/// The prefix the API puts on a declared function's name on some turns:
/// `default_api:get_weather` for `get_weather` on the second user turn of a
/// non-streamed multi-turn chain.
const DECLARED_FUNCTION_NAMESPACE: &str = "default_api:";

/// What a round's response asks of the loop.
pub(super) enum Round {
    /// No calls left to run: the loop's final response, carrying the usage
    /// of every round.
    Done(InteractionResponse),
    /// Calls to run before the next round.
    Calls {
        /// The round's response, whose id the next round chains on.
        response: InteractionResponse,
        /// The calls the server left for us (MCP calls it answered itself
        /// are not among them).
        calls: Vec<OwnedFunctionCallInfo>,
    },
}

/// The auto-function loop between rounds: the next request, the functions
/// it can call, and what the rounds so far added up to.
pub(super) struct AutoFunctionLoop {
    /// The request the next round sends.
    pub(super) request: InteractionRequest,
    service_functions: HashMap<String, Arc<dyn CallableFunction>>,
    registry: &'static FunctionRegistry,
    /// The API may report 0 input tokens on the final response, so the loop
    /// totals every round's usage itself.
    usage: UsageMetadata,
    /// The last kept round's response, which
    /// [`max_loops_response`](Self::max_loops_response) returns.
    last_response: Option<InteractionResponse>,
}

/// The error for a loop that may run no round.
pub(crate) fn no_loops_allowed() -> GenaiError {
    GenaiError::InvalidInput("max_function_call_loops (0) must be at least 1".to_string())
}

impl AutoFunctionLoop {
    /// Prepares the first round. Discovery declares the functions the loop
    /// can run, except where the API refuses a change of `tools` (see
    /// [`must_keep_previous_tools`]): there the request takes the `tools`
    /// of the interaction it continues, which costs one read. Every
    /// function stays callable either way.
    ///
    /// # Errors
    ///
    /// Whatever that read fails with, a timeout included.
    pub(super) async fn start(
        client: &Client,
        mut request: InteractionRequest,
        tool_service: Option<&Arc<dyn ToolService>>,
        timeout: Option<Duration>,
    ) -> Result<Self, GenaiError> {
        let Some(previous_id) = must_keep_previous_tools(&request) else {
            return Ok(Self::new(request, tool_service));
        };
        // Not `get_with_input`, on which the API repeats list entries.
        let previous = within(
            timeout,
            "Reading the previous interaction's tools",
            client.interactions().get(previous_id),
        )
        .await??;
        debug!("Keeping the tools of the previous interaction: a system input is set");
        request.tools = previous.tools;
        Ok(Self::with_functions(
            request,
            service_functions(tool_service),
        ))
    }

    /// Declares the functions the loop can run on `request` and gathers
    /// them for dispatch.
    fn new(mut request: InteractionRequest, tool_service: Option<&Arc<dyn ToolService>>) -> Self {
        let service_functions = service_functions(tool_service);
        auto_discover_tools(&mut request, &service_functions);
        Self::with_functions(request, service_functions)
    }

    fn with_functions(
        request: InteractionRequest,
        service_functions: HashMap<String, Arc<dyn CallableFunction>>,
    ) -> Self {
        Self {
            request,
            service_functions,
            registry: get_global_function_registry(),
            usage: UsageMetadata::default(),
            last_response: None,
        }
    }

    /// Reads a round's response: its usage joins the total, and its pending
    /// calls decide whether the loop goes on.
    ///
    /// # Errors
    ///
    /// [`GenaiError::MalformedResponse`] for a response without an id: with
    /// storage on (checked before the first round) the API always sends one,
    /// and without it the next round could not chain on this one.
    pub(super) fn read_round(
        &mut self,
        response: InteractionResponse,
    ) -> Result<Round, GenaiError> {
        if response.id.is_none() {
            return Err(GenaiError::MalformedResponse(
                "Response missing interaction ID. Auto-function calling requires stored \
                 interactions (store != false) to maintain conversation context."
                    .to_string(),
            ));
        }
        if let Some(usage) = &response.usage {
            self.usage.accumulate(usage);
        }
        let calls: Vec<_> = response
            .pending_function_calls()
            .iter()
            .map(FunctionCallInfo::to_owned)
            .collect();
        if calls.is_empty() {
            debug!("No function calls in response, completing the auto-function loop");
            return Ok(Round::Done(self.with_total_usage(response)));
        }
        Ok(Round::Calls { response, calls })
    }

    /// Runs a round's calls in order and chains the next request on the
    /// round: the results become its input, and `round_id` (the round's
    /// response id) its previous interaction. Returns each call's execution.
    pub(super) async fn run_calls(
        &mut self,
        round_id: Option<String>,
        calls: &[OwnedFunctionCallInfo],
    ) -> Vec<FunctionExecutionResult> {
        debug!("Executing {} function call(s)", calls.len());
        let mut executions = Vec::with_capacity(calls.len());
        let mut results = Vec::with_capacity(calls.len());
        for call in calls {
            let start = Instant::now();
            let (function_name, result) = execute_function(
                &call.name,
                call.args.clone(),
                &self.service_functions,
                self.registry,
            )
            .await;
            let duration = start.elapsed();
            debug!("Function '{function_name}' executed in {duration:?}");
            executions.push(FunctionExecutionResult::new(
                function_name,
                call.id.clone(),
                call.args.clone(),
                result.clone(),
                duration,
            ));
            // Only the result: the server has the call through
            // `previous_interaction_id`, under the call's own name.
            results.push(Step::function_result(
                call.name.clone(),
                call.id.clone(),
                result,
            ));
        }
        self.request.previous_interaction_id = round_id;
        self.request.input = Some(InteractionInput::Steps(results));
        executions
    }

    /// Keeps a round that ran calls for
    /// [`max_loops_response`](Self::max_loops_response), which returns the
    /// last one kept. Only the final round's is needed, so the streaming
    /// loop, which must clone it, keeps no other.
    pub(super) fn keep_last_response(&mut self, response: InteractionResponse) {
        self.last_response = Some(response);
    }

    /// The last round's response, with every round's usage, once the loop
    /// has run `max_loops` rounds without a final answer.
    ///
    /// # Errors
    ///
    /// [`GenaiError::InvalidInput`] when no response was kept, because no
    /// round ran: `max_loops` was 0.
    pub(super) fn max_loops_response(
        mut self,
        max_loops: usize,
    ) -> Result<InteractionResponse, GenaiError> {
        let response = self.last_response.take().ok_or_else(no_loops_allowed)?;
        warn!(
            "Reached maximum function call loops ({max_loops}); returning the last response. \
             The model may be stuck in a loop."
        );
        Ok(self.with_total_usage(response))
    }

    fn with_total_usage(&self, response: InteractionResponse) -> InteractionResponse {
        InteractionResponse {
            usage: Some(self.usage.clone()),
            ..response
        }
    }
}

/// The tool service's functions by name, for dispatch.
fn service_functions(
    tool_service: Option<&Arc<dyn ToolService>>,
) -> HashMap<String, Arc<dyn CallableFunction>> {
    tool_service
        .map(|service| {
            service
                .tools()
                .into_iter()
                .map(|f| (f.declaration().name().to_string(), f))
                .collect()
        })
        .unwrap_or_default()
}

/// The id of the interaction whose `tools` this request must repeat, if any.
///
/// The API refuses a chained request with a system input unless its `tools`
/// are the previous interaction's, order included. Discovery cannot know
/// them: a function an earlier system input added is registered but not
/// among them. Tools set explicitly are the caller's to keep.
fn must_keep_previous_tools(request: &InteractionRequest) -> Option<&str> {
    let has_system_input = matches!(
        &request.input,
        Some(InteractionInput::Steps(steps))
            if steps.iter().any(|step| matches!(step, Step::SystemInput { .. }))
    );
    if has_system_input && request.tools.is_none() {
        request.previous_interaction_id.as_deref()
    } else {
        None
    }
}

/// Declares the functions the auto-function loop can execute.
///
/// A tool service was set on purpose, so its functions are always declared,
/// next to any tools set explicitly (skipping a name already declared).
/// The global `#[tool]` registry is only consulted when no tools were set;
/// a service function shadows a registry one of the same name. A function
/// that a system input in the request adds is not declared again.
fn auto_discover_tools(
    request: &mut InteractionRequest,
    service_functions: &HashMap<String, Arc<dyn CallableFunction>>,
) {
    let mut service_declarations: Vec<_> = service_functions
        .values()
        .map(CallableFunction::declaration)
        .collect();
    // HashMap order is arbitrary; keep the wire deterministic.
    service_declarations.sort_by(|a, b| a.name().cmp(b.name()));

    let mut declarations = match &request.tools {
        Some(_) => Vec::new(),
        None => {
            let mut registry = get_global_function_registry().all_declarations();
            registry.retain(|decl| {
                let shadowed = service_functions.contains_key(decl.name());
                if shadowed {
                    warn!(
                        "Tool service function '{}' shadows global registry function with same name",
                        decl.name()
                    );
                }
                !shadowed
            });
            registry.sort_by(|a, b| a.name().cmp(b.name()));
            registry
        }
    };
    declarations.extend(service_declarations);

    // A function a system input adds is active already, and the API refuses
    // one that is also in `tools`.
    let added: Vec<Tool> = match &request.input {
        Some(InteractionInput::Steps(steps)) => steps
            .iter()
            .filter_map(|step| match step {
                Step::SystemInput { added_tools, .. } => Some(added_tools),
                _ => None,
            })
            .flatten()
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    let names =
        |tool: &Tool, wanted: &str| matches!(tool, Tool::Function { name, .. } if name == wanted);
    declarations.retain(|declaration| !added.iter().any(|tool| names(tool, declaration.name())));
    if declarations.is_empty() {
        return;
    }

    let tools = request.tools.get_or_insert_with(Vec::new);
    for declaration in declarations {
        if !tools.iter().any(|tool| names(tool, declaration.name())) {
            tools.push(declaration.into_tool());
        }
    }
}

/// Executes the function a call names. A `default_api:`-prefixed name that
/// matches no function falls back to its bare form.
///
/// Returns the name of the function that ran (the call's own name when none
/// matched) and its result as JSON. The function result sent back to the API
/// must still carry the call's name.
async fn execute_function<'n>(
    name: &'n str,
    args: Value,
    service_functions: &HashMap<String, Arc<dyn CallableFunction>>,
    function_registry: &FunctionRegistry,
) -> (&'n str, Value) {
    // A tool service's function (dependency-injected) shadows a `#[tool]`
    // one of the same name.
    let lookup = |name: &str| {
        service_functions
            .get(name)
            .map(|f| &**f)
            .or_else(|| function_registry.get(name))
    };
    let name = match name.strip_prefix(DECLARED_FUNCTION_NAMESPACE) {
        Some(bare) if lookup(name).is_none() && lookup(bare).is_some() => {
            debug!("Resolved namespaced function call '{name}' to '{bare}'");
            bare
        }
        _ => name,
    };
    // Failures go back to the model as JSON, so it can retry or adapt,
    // rather than failing the loop.
    let result = match lookup(name) {
        Some(function) => function.call(args).await.unwrap_or_else(|e| {
            let error = crate::function_calling::error_for_model(&e);
            warn!(
                "Function execution failed (recoverable): function='{name}', error='{error}'. \
                 The error will be sent to the model, which may retry or adapt."
            );
            json!({ "error": error })
        }),
        None => {
            warn!(
                "Function not found in registry or tool service: function='{name}'. \
                 Informing model."
            );
            json!({ "error": format!("Function '{name}' is not available or not found.") })
        }
    };
    (name, result)
}

#[cfg(test)]
#[path = "round_tests.rs"]
mod tests;
