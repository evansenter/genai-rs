//! [`InteractionBuilder`], which builds and sends an interaction request,
//! and [`ConversationBuilder`] for multi-turn input.

mod auto_functions;
mod conversation;
mod generation;
mod input;
mod output;
mod tools;

pub use conversation::ConversationBuilder;

use auto_functions::DEFAULT_MAX_FUNCTION_CALL_LOOPS;

use crate::GenaiError;
use crate::client::Client;
use crate::function_calling::ToolService;
use std::sync::Arc;
use std::time::Duration;
use tracing::debug;

use crate::{
    AgentConfig, Content, EnvironmentSpec, GenerationConfig, InteractionInput, InteractionRequest,
    InteractionResponse, ResponseFormatSpec, SafetySetting, ServiceTier, SpeechConfig, Step,
    StreamEvent, SystemInput, Tool as InternalTool, WebhookConfig,
};
use futures_util::{StreamExt, stream::BoxStream};

/// Builder for creating interactions with the Gemini Interactions API.
///
/// Provides a fluent interface for constructing interaction requests with models or agents.
/// All methods are available in any order - invalid combinations are validated at runtime
/// when calling `build()`, `create()`, or other terminal methods.
///
/// # Runtime Validation
///
/// The following combinations are invalid and will return an error:
/// - `with_store_disabled()` + `with_previous_interaction()`: chained interactions require storage
/// - `with_store_disabled()` + `with_background(true)`: background execution requires storage
/// - `with_store_disabled()` + `create_with_auto_functions()`: auto-function calling requires storage
///
/// # Examples
///
/// ## Simple interaction
///
/// ```no_run
/// # use genai_rs::{Client, StreamChunk};
/// # use futures_util::StreamExt;
/// # #[tokio::main]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let client = Client::builder("api_key".to_string()).build()?;
///
/// let response = client.interaction()
///     .with_model(genai_rs::DEFAULT_MODEL)
///     .with_text("What is the capital of France?")
///     .create()
///     .await?;
/// # Ok(())
/// # }
/// ```
///
/// ## Conditional chaining (no code duplication needed)
///
/// ```no_run
/// # use genai_rs::{Client, Content};
/// # #[tokio::main]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # let client = Client::builder("api_key".to_string()).build()?;
/// # let previous_interaction_id: Option<String> = None;
/// # let input = "Hello";
/// // Build common configuration, then conditionally add previous_interaction
/// let mut builder = client.interaction()
///     .with_model(genai_rs::DEFAULT_MODEL)
///     .with_system_instruction("You are a helpful assistant.")
///     .with_content(vec![Content::text(input)]);
///
/// if let Some(prev_id) = previous_interaction_id {
///     builder = builder.with_previous_interaction(prev_id);
/// }
///
/// let response = builder.create().await?;
/// # Ok(())
/// # }
/// ```
pub struct InteractionBuilder<'a> {
    client: &'a Client,
    model: Option<String>,
    agent: Option<String>,
    agent_config: Option<AgentConfig>,
    /// Conversation history as steps (set by `with_history()`)
    history: Vec<Step>,
    /// Current user message (set by `with_text()`)
    current_message: Option<String>,
    /// Content input for function results (set by `with_content()`)
    content_input: Option<Vec<Content>>,
    previous_interaction_id: Option<String>,
    tools: Option<Vec<InternalTool>>,
    response_modalities: Option<Vec<String>>,
    response_format: Option<ResponseFormatSpec>,
    generation_config: Option<GenerationConfig>,
    speech_configs: Option<Vec<SpeechConfig>>,
    background: Option<bool>,
    store: Option<bool>,
    system_instruction: Option<String>,
    /// Goes directly before this turn's user input (set by `with_system_input()`)
    system_input: Option<SystemInput>,
    service_tier: Option<ServiceTier>,
    webhook_config: Option<WebhookConfig>,
    environment: Option<EnvironmentSpec>,
    safety_settings: Option<Vec<SafetySetting>>,
    labels: Option<std::collections::BTreeMap<String, String>>,
    continuation_token: Option<String>,
    /// Unmodeled request fields (set by `add_extra()`)
    extra: serde_json::Map<String, serde_json::Value>,
    /// Maximum iterations for auto function calling loop
    max_function_call_loops: usize,
    /// Tool service for dependency-injected functions
    tool_service: Option<Arc<dyn ToolService>>,
    /// Optional timeout for the request
    timeout: Option<Duration>,
}

// `extra` prints through the wire's walk, as `InteractionRequest`'s does
// (D-067). The client is left out, and the tool service, which has no
// `Debug`, prints as `...` when set.
impl std::fmt::Debug for InteractionBuilder<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            client: _,
            model,
            agent,
            agent_config,
            history,
            current_message,
            content_input,
            previous_interaction_id,
            tools,
            response_modalities,
            response_format,
            generation_config,
            speech_configs,
            background,
            store,
            system_instruction,
            system_input,
            service_tier,
            webhook_config,
            environment,
            safety_settings,
            labels,
            continuation_token,
            extra,
            max_function_call_loops,
            tool_service,
            timeout,
        } = self;
        f.debug_struct("InteractionBuilder")
            .field("model", model)
            .field("agent", agent)
            .field("agent_config", agent_config)
            .field("history", history)
            .field("current_message", current_message)
            .field("content_input", content_input)
            .field("previous_interaction_id", previous_interaction_id)
            .field("tools", tools)
            .field("response_modalities", response_modalities)
            .field("response_format", response_format)
            .field("generation_config", generation_config)
            .field("speech_configs", speech_configs)
            .field("webhook_config", webhook_config)
            .field("environment", environment)
            .field("background", background)
            .field("store", store)
            .field("system_instruction", system_instruction)
            .field("system_input", system_input)
            .field("service_tier", service_tier)
            .field("safety_settings", safety_settings)
            .field("labels", labels)
            .field("continuation_token", continuation_token)
            .field("extra", &crate::redact::map(extra))
            .field("max_function_call_loops", max_function_call_loops)
            .field("tool_service", &tool_service.as_ref().map(|_| "..."))
            .field("timeout", timeout)
            .finish()
    }
}

// ============================================================================
// InteractionBuilder implementation
// ============================================================================

impl<'a> InteractionBuilder<'a> {
    /// Creates a new interaction builder.
    pub(crate) fn new(client: &'a Client) -> Self {
        Self {
            client,
            model: None,
            agent: None,
            agent_config: None,
            history: Vec::new(),
            current_message: None,
            content_input: None,
            previous_interaction_id: None,
            tools: None,
            response_modalities: None,
            response_format: None,
            generation_config: None,
            speech_configs: None,
            background: None,
            store: None,
            system_instruction: None,
            system_input: None,
            service_tier: None,
            webhook_config: None,
            environment: None,
            safety_settings: None,
            labels: None,
            continuation_token: None,
            extra: serde_json::Map::new(),
            max_function_call_loops: DEFAULT_MAX_FUNCTION_CALL_LOOPS,
            tool_service: None,
            timeout: None,
        }
    }

    /// Validates the builder configuration against API constraints.
    ///
    /// This is called automatically by terminal methods (`build()`, `create()`, etc.).
    /// Invalid combinations return clear, actionable error messages.
    ///
    /// # Constraints
    ///
    /// - `with_store_disabled()` + `with_previous_interaction()`: chained interactions require storage
    /// - `with_store_disabled()` + `with_background(true)`: background execution requires storage
    fn validate(&self) -> Result<(), GenaiError> {
        // Constraint: Storage is required for chained interactions
        if self.store == Some(false) && self.previous_interaction_id.is_some() {
            return Err(GenaiError::InvalidInput(
                "Chained interactions require storage. \
                 Cannot use with_previous_interaction() with with_store_disabled(). \
                 Solution: Remove .with_store_disabled() to enable storage, \
                 or remove .with_previous_interaction() if this is a new conversation."
                    .to_string(),
            ));
        }

        // Constraint: Storage is required for background execution
        if self.store == Some(false) && self.background == Some(true) {
            return Err(GenaiError::InvalidInput(
                "Background execution requires storage. \
                 Cannot use with_background(true) with with_store_disabled(). \
                 Solution: Remove .with_store_disabled() to enable storage, \
                 or set .with_background(false)."
                    .to_string(),
            ));
        }

        Ok(())
    }

    /// Validates for auto-function calling (stricter than general validation).
    fn validate_for_auto_functions(&self) -> Result<(), GenaiError> {
        // Base validation first
        self.validate()?;

        // Auto-functions require storage to maintain context across function calls
        if self.store == Some(false) {
            return Err(GenaiError::InvalidInput(
                "create_with_auto_functions() requires storage to maintain conversation context \
                 across multiple function execution rounds. \
                 Solution: Remove .with_store_disabled() to enable storage, \
                 or use create() for single-turn function handling."
                    .to_string(),
            ));
        }

        // Found here, before the loop may read the previous interaction.
        if self.max_function_call_loops == 0 {
            return Err(auto_functions::no_loops_allowed());
        }

        Ok(())
    }

    /// Creates the interaction and returns the response.
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - No input was provided
    /// - Neither model nor agent was specified
    /// - The API request fails
    /// - The request times out (if `with_timeout()` was set)
    pub async fn create(self) -> Result<InteractionResponse, GenaiError> {
        let client = self.client;
        let timeout = self.timeout;
        let request = self.build()?;

        within(timeout, "Request", client.execute(request)).await?
    }

    /// Creates a streaming interaction that yields chunks as they arrive.
    ///
    /// Returns a stream of `StreamChunk` items:
    /// - `StreamChunk::StepDelta`: Incremental step payload (text, thought
    ///   signatures, streaming function-call arguments, ...)
    /// - `StreamChunk::Completed`: The final complete interaction response
    ///
    /// # Timeout Behavior
    ///
    /// If `with_timeout()` was set, the timeout applies **per-chunk**, not to
    /// the total stream duration. Each `stream.next().await` call must complete
    /// within the timeout, or a [`GenaiError::Timeout`] error is yielded. The
    /// poll after the terminal event, which reads the body's tail so the
    /// stored interaction is readable once the stream ends, is not bounded by
    /// it (the crate bounds that read itself).
    ///
    /// This is useful for detecting stalled connections (e.g., model stops
    /// responding mid-stream), but does **not** limit the total time to
    /// complete the stream. For a total timeout, wrap the stream consumption
    /// in `tokio::time::timeout()`:
    ///
    /// ```no_run
    /// # use genai_rs::Client;
    /// # use futures_util::StreamExt;
    /// # use std::time::Duration;
    /// # #[tokio::main]
    /// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # let client = Client::new("api_key".to_string());
    /// let mut stream = client.interaction()
    ///     .with_model(genai_rs::DEFAULT_MODEL)
    ///     .with_text("Write a story")
    ///     .create_stream();
    ///
    /// // Total timeout for entire stream consumption
    /// tokio::time::timeout(Duration::from_secs(60), async {
    ///     while let Some(chunk) = stream.next().await {
    ///         // process chunk...
    ///     }
    /// }).await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns errors if:
    /// - No input was provided
    /// - Neither model nor agent was specified
    /// - The API request fails
    /// - A chunk doesn't arrive within the timeout (if set)
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use genai_rs::{Client, StreamChunk, StreamEvent};
    /// # use futures_util::StreamExt;
    /// # #[tokio::main]
    /// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let client = Client::builder("api_key".to_string()).build()?;
    ///
    /// let mut stream = client.interaction()
    ///     .with_model(genai_rs::DEFAULT_MODEL)
    ///     .with_text("Count to 5")
    ///     .create_stream();
    ///
    /// while let Some(event) = stream.next().await {
    ///     let event = event?;
    ///     match &event.chunk {
    ///         StreamChunk::StepDelta { delta, .. } => {
    ///             if let Some(text) = delta.as_text() {
    ///                 print!("{}", text);
    ///             }
    ///         }
    ///         StreamChunk::Completed { interaction, .. } => {
    ///             println!("\nFinal response ID: {:?}", interaction.id);
    ///         }
    ///         _ => {} // Handle unknown future variants
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// The stream owns a clone of the client, so it can be stored or
    /// `tokio::spawn`ed. Nothing is sent until it is polled; a request the
    /// builder rejects is the stream's only item.
    ///
    /// [`GenaiError::Timeout`]: crate::GenaiError::Timeout
    pub fn create_stream(self) -> BoxStream<'static, Result<StreamEvent, GenaiError>> {
        let client = self.client.clone();
        let timeout = self.timeout;
        let request = self.build();
        Box::pin(async_stream::try_stream! {
            let mut stream = client.execute_stream(request?);
            let mut finished = false;

            loop {
                // After the terminal event the stream only reads the body's
                // tail, under its own bound: the per-chunk timeout must not
                // fail a finished stream.
                let result = if finished {
                    stream.next().await
                } else {
                    within(timeout, "Stream chunk", stream.next()).await?
                };

                match result {
                    Some(Ok(event)) => {
                        finished = event.is_terminal();
                        yield event;
                    }
                    Some(Err(e)) => Err(e)?,
                    None => break,
                }
            }
        })
    }

    /// Builds the [`InteractionRequest`] without executing it.
    ///
    /// Returns a fully-constructed request that can be:
    /// - Cloned for retry logic
    /// - Serialized for logging or replay
    /// - Inspected for debugging
    /// - Executed later via [`Client::execute()`](crate::Client::execute)
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use genai_rs::Client;
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let client = Client::new("api_key".to_string());
    ///
    /// let request = client.interaction()
    ///     .with_model(genai_rs::DEFAULT_MODEL)
    ///     .with_text("Hello!")
    ///     .build()?;
    ///
    /// // Clone, serialize, inspect
    /// let backup = request.clone();
    /// println!("{}", serde_json::to_string_pretty(&request)?);
    ///
    /// // Execute later
    /// // let response = client.execute(request).await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`GenaiError::InvalidInput`] if:
    /// - No input was provided (via `with_text()`, `with_history()`, `with_content()`, etc.),
    ///   unless this is a decoding continuation of a stored interaction
    ///   ([`continue_decode`](Self::continue_decode))
    /// - A continuation token is set without input and without a previous
    ///   interaction id
    /// - `with_content()` was given no content blocks (and no `with_text()`)
    /// - `with_system_input()` was set to an empty `SystemInput`, or this turn
    ///   has no user input, or its history already has a system input there
    /// - Neither model nor agent was specified
    /// - Both model and agent were specified (mutually exclusive)
    pub fn build(self) -> Result<InteractionRequest, GenaiError> {
        // Runtime validation for storage-related constraints
        self.validate()?;

        // Validate that agent_config is not set without agent
        if self.agent_config.is_some() && self.agent.is_none() {
            return Err(GenaiError::InvalidInput(
                "with_agent_config() requires with_agent(). \
                 Agent config is ignored when using with_model()."
                    .to_string(),
            ));
        }

        // Compose the input. This turn's input is the content (with the text,
        // if any, prepended as its first block) or else the text; history
        // comes before it, so `[...history, user_input(this turn)]` (#454:
        // the API takes that like any history, live 2026-11-06).
        let input = if let Some(mut content) = self.content_input {
            if let Some(text) = self.current_message {
                content.insert(0, Content::text(text));
            }
            // The API would refuse it too (`400 Request has empty input.`,
            // live 2026-08-16), a round trip later (#452).
            if content.is_empty() {
                return Err(GenaiError::InvalidInput(
                    "with_content() was given no content blocks. Pass at least one \
                     block, or set the input with with_text() or with_history()."
                        .to_string(),
                ));
            }
            if self.history.is_empty() {
                Some(InteractionInput::Content(content))
            } else {
                let mut steps = self.history;
                steps.push(Step::user_input(content));
                Some(InteractionInput::Steps(steps))
            }
        } else {
            // Text/history mode
            match (self.history.is_empty(), self.current_message) {
                (true, None) => None,
                (true, Some(msg)) => Some(InteractionInput::Text(msg)),
                (false, None) => Some(InteractionInput::Steps(self.history)),
                (false, Some(msg)) => {
                    // Compose: history + current message as final user_input step
                    let mut steps = self.history;
                    steps.push(Step::user_text(msg));
                    Some(InteractionInput::Steps(steps))
                }
            }
        };
        let input = match self.system_input {
            Some(system) => Some(place_system_input(input, system)?),
            None => input,
        };
        // Only a continuation of a stored interaction goes without input
        // (live 2026-11-05). Without one, the API answers with a misleading
        // `404 Model '...' not found` rather than naming the missing input.
        if input.is_none() {
            match (&self.continuation_token, &self.previous_interaction_id) {
                (None, _) => {
                    return Err(GenaiError::InvalidInput(
                        "Input is required for interaction (only a decoding continuation, \
                         with_continuation_token() or continue_decode(), may leave it out)"
                            .to_string(),
                    ));
                }
                (Some(_), None) => {
                    return Err(GenaiError::InvalidInput(
                        "A continuation without input continues a stored interaction, so it \
                         needs that interaction's id: call with_previous_interaction(), or \
                         continue_decode() with a stored response. A store-disabled \
                         interaction has no id; resend its original input instead."
                            .to_string(),
                    ));
                }
                (Some(_), Some(_)) => {}
            }
        }

        // Validate that we have either model or agent (but not both)
        match (&self.model, &self.agent) {
            (None, None) => {
                return Err(GenaiError::InvalidInput(
                    "Either model or agent must be specified".to_string(),
                ));
            }
            (Some(model), Some(agent)) => {
                return Err(GenaiError::InvalidInput(format!(
                    "Cannot specify both model ('{model}') and agent ('{agent}') - use one or the other"
                )));
            }
            _ => {} // Valid: exactly one is set
        }

        // Merge speech_configs into generation_config if present
        let generation_config = match (self.generation_config, self.speech_configs) {
            (Some(mut config), Some(speech)) => {
                config.speech_config = Some(speech);
                Some(config)
            }
            (None, Some(speech)) => Some(GenerationConfig {
                speech_config: Some(speech),
                ..Default::default()
            }),
            (config, None) => config,
        };

        Ok(InteractionRequest {
            model: self.model,
            agent: self.agent,
            agent_config: self.agent_config,
            input,
            previous_interaction_id: self.previous_interaction_id,
            tools: self.tools,
            response_modalities: self.response_modalities,
            response_format: self.response_format,
            generation_config,
            stream: None, // Set by the transport: execute() vs execute_stream()
            background: self.background,
            store: self.store,
            system_instruction: self.system_instruction,
            service_tier: self.service_tier,
            webhook_config: self.webhook_config,
            environment: self.environment,
            safety_settings: self.safety_settings,
            labels: self.labels,
            continuation_token: self.continuation_token,
            extra: self.extra,
        })
    }
}

/// Puts the system input directly before this turn's user input, the only
/// place the API takes one.
fn place_system_input(
    input: Option<InteractionInput>,
    system: SystemInput,
) -> Result<InteractionInput, GenaiError> {
    // The API refuses both of these too, a round trip later.
    if system.is_empty() {
        return Err(GenaiError::InvalidInput(
            "with_system_input() was given an empty SystemInput. Give it instructions, or a \
             function to add or remove, or leave the call out."
                .to_string(),
        ));
    }
    let system = Step::system_input(system);
    let steps = match input {
        Some(InteractionInput::Text(text)) => vec![system, Step::user_text(text)],
        Some(InteractionInput::Content(content)) => vec![system, Step::user_input(content)],
        Some(InteractionInput::Steps(mut steps))
            if matches!(steps.last(), Some(Step::UserInput { .. })) =>
        {
            let at = steps.len() - 1;
            if at > 0 && matches!(steps[at - 1], Step::SystemInput { .. }) {
                return Err(GenaiError::InvalidInput(
                    "with_system_input() was set, and the history already has a system input \
                     directly before this turn's user input. The API takes one per turn: put \
                     everything in one SystemInput."
                        .to_string(),
                ));
            }
            steps.insert(at, system);
            steps
        }
        Some(InteractionInput::Steps(_)) | None => {
            return Err(GenaiError::InvalidInput(
                "with_system_input() goes directly before this turn's user input, and there \
                 is none. Set one with with_text(), with_content(), or a user_input step at \
                 the end of with_history(). A turn that sends function results cannot carry \
                 a system input; send it with the next user turn."
                    .to_string(),
            ));
        }
    };
    Ok(InteractionInput::Steps(steps))
}

/// Bounds `future` by `timeout` when one is set: the per-request and
/// per-chunk limit behind [`InteractionBuilder::with_timeout`]. `what`
/// names the bounded step in the timeout log.
///
/// Built from combinators rather than an `async fn`, which would store the
/// wrapped future twice and roughly double the size of every caller's
/// future.
pub(super) fn within<F: std::future::Future>(
    timeout: Option<Duration>,
    what: &'static str,
    future: F,
) -> impl std::future::Future<Output = Result<F::Output, GenaiError>> {
    use futures_util::FutureExt;
    use futures_util::future::Either;
    match timeout {
        Some(duration) => Either::Left(tokio::time::timeout(duration, future).map(move |r| {
            r.map_err(|_| {
                debug!("{what} timed out after {duration:?}");
                GenaiError::Timeout(duration)
            })
        })),
        None => Either::Right(future.map(Ok)),
    }
}

#[cfg(test)]
mod tests;
