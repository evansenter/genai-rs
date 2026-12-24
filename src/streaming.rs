//! Streaming types for automatic function calling.
//!
//! This module contains types for streaming responses with automatic function execution.
//! The [`AutoFunctionStreamChunk`] enum provides events for tracking the progress of
//! an interaction that may involve multiple function call rounds. Events are wrapped
//! in [`AutoFunctionStreamEvent`], which carries the API's `event_id` when it sent
//! one (foreground streams don't; see its docs on resumption).
//!
//! # Example
//!
//! ```no_run
//! use futures_util::StreamExt;
//! use genai_rs::{Client, AutoFunctionStreamChunk};
//!
//! # async fn example() -> Result<(), genai_rs::GenaiError> {
//! let client = Client::new("your-api-key".to_string());
//!
//! let mut stream = client
//!     .interaction()
//!     .with_model(genai_rs::DEFAULT_MODEL)
//!     .with_text("What's the weather in London?")
//!     .create_stream_with_auto_functions();
//!
//! while let Some(result) = stream.next().await {
//!     let event = result?;
//!     match &event.chunk {
//!         AutoFunctionStreamChunk::Delta { delta, .. } => {
//!             if let Some(t) = delta.as_text() {
//!                 print!("{}", t);
//!             }
//!         }
//!         AutoFunctionStreamChunk::ExecutingFunctions { pending_calls, .. } => {
//!             println!("[Executing: {:?}]", pending_calls.iter().map(|c| &c.name).collect::<Vec<_>>());
//!         }
//!         AutoFunctionStreamChunk::FunctionResults(results) => {
//!             println!("[Got {} results]", results.len());
//!         }
//!         AutoFunctionStreamChunk::Complete { .. } => {
//!             println!("[Done]");
//!         }
//!         _ => {} // Handle unknown future variants
//!     }
//! }
//! # Ok(())
//! # }
//! ```

use std::time::Duration;

use crate::{InteractionResponse, OwnedFunctionCallInfo, StepDelta};
use serde::{Deserialize, Serialize};

mod serde_impls;

/// A chunk from streaming with automatic function calling.
///
/// This enum represents the different events that can occur during a streaming
/// interaction with automatic function execution. The stream yields deltas as
/// content arrives, signals when functions are being executed, and completes
/// when the model returns a response without function calls. A round's SSE
/// event of a type this crate does not recognize is passed on as
/// [`Unknown`](Self::Unknown); the round's other lifecycle events
/// (`interaction.created`, `status_update`, `step.start`, `step.stop`) are
/// the loop's to read, and reach a caller of
/// [`execute_stream()`](crate::Client::execute_stream) only. Each round's
/// `interaction.completed` is passed on in the loop's verdict on it: its
/// interaction and the keys beside it that the crate does not read come on
/// [`ExecutingFunctions`](Self::ExecutingFunctions) when the round calls
/// functions, and on [`Complete`](Self::Complete) when it ends the loop
/// with none. A loop that ends on
/// [`MaxLoopsReached`](Self::MaxLoopsReached) ends after a round that
/// called functions, so that round's keys came on its
/// `ExecutingFunctions`.
///
/// # Forward Compatibility
///
/// This enum uses `#[non_exhaustive]` to allow adding new event types in future
/// versions without breaking existing code. Always include a wildcard arm in
/// match statements. Unknown variants are preserved with their data for debugging.
///
/// # Serialization
///
/// This enum implements `Serialize` and `Deserialize` for logging, persistence,
/// and replay of streaming events.
#[derive(Clone, Debug)]
#[non_exhaustive]
#[expect(
    clippy::large_enum_variant,
    reason = "`Delta` is the chunk a stream sends most; boxing it would allocate per event"
)]
pub enum AutoFunctionStreamChunk {
    /// Incremental step payload from the model (text fragments,
    /// `arguments_delta` function-argument fragments, thought summaries and
    /// signatures, tool call/result deltas, ...), from a `step.delta` event.
    Delta {
        /// The delta payload: the event's
        /// [`StreamChunk::StepDelta`](crate::StreamChunk::StepDelta) `delta`.
        delta: StepDelta,
        /// The `step.delta` event's keys the crate does not read, as
        /// [`StreamChunk::extra`](crate::StreamChunk::extra) holds them.
        /// Empty for every event the API sends today.
        extra: serde_json::Map<String, serde_json::Value>,
    },

    /// Function calls detected, about to execute.
    ///
    /// This event is yielded when the model requests function calls and
    /// before the functions are executed. The `pending_calls` field contains
    /// the function calls that are about to be executed.
    ///
    /// **Note**: the calls also arrive incrementally as `Delta` chunks, and
    /// `response` holds them whole: the round's steps are assembled from
    /// the stream. `pending_calls` are the response's function calls that
    /// have no result in it
    /// ([`pending_function_calls`](InteractionResponse::pending_function_calls)),
    /// so `response.function_calls()` holds them too, along with any call a
    /// server-run tool already answered.
    ExecutingFunctions {
        /// The round's response: the
        /// [`StreamChunk::Completed`](crate::StreamChunk::Completed)
        /// `interaction`, its steps assembled from the stream. Boxed, so
        /// that a `Delta` chunk stays small (#490).
        response: Box<InteractionResponse>,
        /// The function calls about to be executed: the response's calls
        /// with no result in it, never empty.
        pending_calls: Vec<OwnedFunctionCallInfo>,
        /// That round's `interaction.completed` event's keys the crate
        /// does not read, as [`StreamChunk::extra`](crate::StreamChunk::extra)
        /// holds them. Empty for every event the API sends today.
        extra: serde_json::Map<String, serde_json::Value>,
    },

    /// Function execution completed with results.
    ///
    /// This event is yielded after all functions in a batch have been executed,
    /// before sending results back to the model for the next iteration.
    FunctionResults(Vec<FunctionExecutionResult>),

    /// Final complete response (no more function calls).
    ///
    /// This is the last event in the stream, yielded when the model returns
    /// a response that doesn't request any function calls.
    Complete {
        /// The response of the round with no function calls: the
        /// [`StreamChunk::Completed`](crate::StreamChunk::Completed)
        /// `interaction`, its steps assembled from the stream.
        response: Box<InteractionResponse>,
        /// That round's `interaction.completed` event's keys the crate
        /// does not read, as [`StreamChunk::extra`](crate::StreamChunk::extra)
        /// holds them. Empty for every event the API sends today.
        extra: serde_json::Map<String, serde_json::Value>,
    },

    /// Maximum function call loops reached.
    ///
    /// This event is yielded when the auto-function loop has reached the maximum
    /// number of iterations (set via `with_max_function_call_loops()`) without
    /// the model returning a response without function calls.
    ///
    /// The response contains the last response from the model, which likely still
    /// contains pending function calls. Use [`AutoFunctionResultAccumulator`] to
    /// collect all function execution results from prior `FunctionResults` chunks.
    /// The loop makes this chunk with no SSE event behind it: the last
    /// round's `interaction.completed` keys came on that round's
    /// [`ExecutingFunctions`](Self::ExecutingFunctions).
    ///
    /// This allows debugging why the model is stuck in a loop while preserving
    /// all partial results.
    MaxLoopsReached(Box<InteractionResponse>),

    /// Unknown event type (for forward compatibility).
    ///
    /// A round's SSE event of a type this crate does not recognize, passed on
    /// from the [`StreamChunk::Unknown`](crate::StreamChunk::Unknown) it was
    /// read as: `chunk_type` is the event's type and `data` its JSON.
    /// Deserializing the chunk's JSON form with an unrecognized `chunk_type`
    /// gives one too, so a log written by a later version still reads.
    ///
    /// An unknown event does not end the loop: the round goes on to its
    /// `interaction.completed`.
    Unknown {
        /// The unrecognized event or chunk type
        chunk_type: String,
        /// The raw JSON data, preserved for debugging and roundtrip serialization
        data: serde_json::Value,
    },
}

impl AutoFunctionStreamChunk {
    /// Check if this is an unknown chunk type.
    #[must_use]
    pub const fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown { .. })
    }

    /// Check if this chunk is a Delta variant.
    #[must_use]
    pub const fn is_delta(&self) -> bool {
        matches!(self, Self::Delta { .. })
    }

    /// Check if this chunk is a Complete variant.
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        matches!(self, Self::Complete { .. })
    }

    /// Returns the chunk type name if this is an unknown chunk type.
    ///
    /// Returns `None` for known chunk types.
    #[must_use]
    pub fn unknown_chunk_type(&self) -> Option<&str> {
        match self {
            Self::Unknown { chunk_type, .. } => Some(chunk_type),
            _ => None,
        }
    }

    /// Returns the raw JSON data if this is an unknown chunk type.
    ///
    /// Returns `None` for known chunk types.
    #[must_use]
    pub fn unknown_data(&self) -> Option<&serde_json::Value> {
        match self {
            Self::Unknown { data, .. } => Some(data),
            _ => None,
        }
    }
}

/// Streaming event with position metadata for auto-function stream resumption.
///
/// This wrapper pairs an [`AutoFunctionStreamChunk`] with its `event_id`,
/// enabling stream resumption after network interruptions or reconnects.
///
/// # Stream Resumption
///
/// An auto-function stream is a series of foreground streams, which carry no
/// `event_id` and which the server cancels when the connection drops, so
/// an interrupted loop is restarted, not
/// resumed. Only background interactions can be resumed, with
/// [`Interactions::resume_stream`](crate::Interactions::resume_stream).
///
/// # Example
///
/// ```no_run
/// use futures_util::StreamExt;
/// use genai_rs::{Client, AutoFunctionStreamEvent, AutoFunctionStreamChunk};
///
/// # async fn example() -> Result<(), genai_rs::GenaiError> {
/// let client = Client::new("your-api-key".to_string());
///
/// let mut stream = client
///     .interaction()
///     .with_model(genai_rs::DEFAULT_MODEL)
///     .with_text("What's the weather in London?")
///     .create_stream_with_auto_functions();
///
/// let mut last_event_id: Option<String> = None;
///
/// while let Some(event) = stream.next().await {
///     let event = event?;
///
///     // Save event_id for potential resume
///     if let Some(id) = &event.event_id {
///         last_event_id = Some(id.clone());
///     }
///
///     match &event.chunk {
///         AutoFunctionStreamChunk::Delta { delta, .. } => {
///             if let Some(text) = delta.as_text() {
///                 print!("{}", text);
///             }
///         }
///         AutoFunctionStreamChunk::Complete { .. } => {
///             println!("\n[Done]");
///         }
///         _ => {}
///     }
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct AutoFunctionStreamEvent {
    /// The auto-function stream chunk content
    pub chunk: AutoFunctionStreamChunk,
    /// Event ID for stream resumption.
    ///
    /// Pass this to `last_event_id` when resuming a stream to continue from
    /// this position. This is the `event_id` from the underlying API stream.
    ///
    /// May be `None` for client-generated events (like `ExecutingFunctions`
    /// and `FunctionResults`) that don't come from the API stream.
    pub event_id: Option<String>,
}

impl AutoFunctionStreamEvent {
    /// Creates a new auto-function stream event.
    #[must_use]
    pub fn new(chunk: AutoFunctionStreamChunk, event_id: Option<String>) -> Self {
        Self { chunk, event_id }
    }

    /// Check if the inner chunk is a Delta variant.
    #[must_use]
    pub const fn is_delta(&self) -> bool {
        self.chunk.is_delta()
    }

    /// Check if the inner chunk is a Complete variant.
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.chunk.is_complete()
    }

    /// Check if the inner chunk is an Unknown variant.
    #[must_use]
    pub const fn is_unknown(&self) -> bool {
        self.chunk.is_unknown()
    }

    /// Returns the unrecognized chunk type if this is an Unknown variant.
    #[must_use]
    pub fn unknown_chunk_type(&self) -> Option<&str> {
        self.chunk.unknown_chunk_type()
    }

    /// Returns the preserved JSON data if this is an Unknown variant.
    #[must_use]
    pub fn unknown_data(&self) -> Option<&serde_json::Value> {
        self.chunk.unknown_data()
    }
}

/// Result of executing a function locally.
///
/// This represents the output from a function that was executed by the library
/// during automatic function calling. It contains the function name, the call ID
/// (used to match with the original request), the arguments that were passed,
/// and the result value.
///
/// # Example
///
/// ```no_run
/// # use genai_rs::FunctionExecutionResult;
/// # let result: FunctionExecutionResult = todo!();
/// println!("Function {} called with: {}", result.name, result.args);
/// println!("  Returned: {}", result.result);
/// println!("  Call ID: {}, Duration: {:?}", result.call_id, result.duration);
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct FunctionExecutionResult {
    /// Name of the declared function that ran. When the API called it as
    /// `default_api:<name>`, this is the bare name while the response's
    /// `function_call` step keeps the API's, so match executions to calls by
    /// [`call_id`](Self::call_id).
    pub name: String,
    /// The call_id from the FunctionCall this result responds to
    pub call_id: String,
    /// The arguments passed to the function
    pub args: serde_json::Value,
    /// The result returned by the function
    pub result: serde_json::Value,
    /// How long the function took to execute
    #[serde(with = "duration_millis")]
    pub duration: Duration,
}

impl FunctionExecutionResult {
    /// Creates a new function execution result.
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        call_id: impl Into<String>,
        args: serde_json::Value,
        result: serde_json::Value,
        duration: Duration,
    ) -> Self {
        Self {
            name: name.into(),
            call_id: call_id.into(),
            args,
            result,
            duration,
        }
    }

    /// Returns true if this execution resulted in an error.
    ///
    /// Errors occur when:
    /// - The function was not found in the registry or tool service
    /// - The function execution failed (panicked or returned an error)
    ///
    /// # Example
    ///
    /// ```no_run
    /// # async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
    /// let result = client.interaction()
    ///     .with_model(genai_rs::DEFAULT_MODEL)
    ///     .with_text("What's the weather?")
    ///     .create_with_auto_functions()
    ///     .await?;
    ///
    /// for execution in &result.executions {
    ///     if execution.is_error() {
    ///         eprintln!("Function {} failed: {:?}", execution.name, execution.result);
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn is_error(&self) -> bool {
        self.result.get("error").is_some()
    }

    /// Returns true if this execution succeeded (no error).
    #[must_use]
    pub fn is_success(&self) -> bool {
        !self.is_error()
    }

    /// Returns the error message if this execution failed, None otherwise.
    #[must_use]
    pub fn error_message(&self) -> Option<&str> {
        self.result.get("error").and_then(|v| v.as_str())
    }
}

/// Serialize Duration as milliseconds for JSON compatibility
mod duration_millis {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::time::Duration;

    pub fn serialize<S>(duration: &Duration, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        duration.as_millis().serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Duration, D::Error>
    where
        D: Deserializer<'de>,
    {
        let millis = u64::deserialize(deserializer)?;
        Ok(Duration::from_millis(millis))
    }
}

/// Result from `create_with_auto_functions()` containing the final response
/// and a history of all function executions.
///
/// This type provides visibility into which functions were called during
/// automatic function execution, useful for debugging, logging, and evaluation.
///
/// # Memory Considerations
///
/// The `executions` vector accumulates all [`FunctionExecutionResult`] records
/// from each iteration of the auto-function loop. For typical use cases (1-5
/// iterations with 1-3 functions each), this is negligible.
///
/// For edge cases with many function calls or large result payloads, consider:
///
/// - **Limit iterations**: Use [`crate::InteractionBuilder::with_max_function_call_loops()`]
///   to cap the maximum number of iterations (default: 5)
/// - **Extract and drop**: Extract only the data you need, then drop the result
/// - **Manual control**: For fine-grained memory management, implement function
///   calling manually using [`crate::InteractionBuilder::add_functions()`] and
///   [`crate::InteractionBuilder::create()`] instead of the auto-function helpers
///
/// Each `FunctionExecutionResult` contains the function name, call ID, result
/// value (as `serde_json::Value`), and execution duration. Memory usage scales
/// primarily with the size of function result payloads.
///
/// # Example
///
/// ```no_run
/// # use genai_rs::{Client, AutoFunctionResult};
/// # async fn example() -> Result<(), genai_rs::GenaiError> {
/// # let client = Client::new("key".to_string());
/// let result = client
///     .interaction()
///     .with_model(genai_rs::DEFAULT_MODEL)
///     .with_text("What's the weather in London?")
///     .create_with_auto_functions()
///     .await?;
///
/// // Access the final response
/// if let Some(text) = result.response.as_text() {
///     println!("Answer: {}", text);
/// }
///
/// // Access execution history
/// for exec in &result.executions {
///     println!("Called {} -> {}", exec.name, exec.result);
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, Serialize, Deserialize)]
#[non_exhaustive]
pub struct AutoFunctionResult {
    /// The final response from the model (after all function calls completed)
    pub response: InteractionResponse,
    /// All functions that were executed during the auto-function loop
    pub executions: Vec<FunctionExecutionResult>,
    /// Whether the auto-function loop was terminated due to reaching the maximum
    /// number of iterations (set via `with_max_function_call_loops()`).
    ///
    /// When `true`, the `response` contains the last response from the model before
    /// hitting the limit, which likely still contains pending function calls.
    /// The `executions` vector contains all functions that were successfully executed
    /// before the limit was reached.
    ///
    /// This allows debugging why the model is stuck in a loop and preserves
    /// partial results that may still be useful.
    #[serde(default)]
    pub reached_max_loops: bool,
}

impl AutoFunctionResult {
    /// Returns true if all function executions succeeded (no errors).
    ///
    /// This is useful for detecting missing function implementations or
    /// function execution failures that would otherwise be silently
    /// sent to the model as error results.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # async fn run(client: genai_rs::Client, get_weather: genai_rs::FunctionDeclaration) -> Result<(), genai_rs::GenaiError> {
    /// let result = client.interaction()
    ///     .with_model(genai_rs::DEFAULT_MODEL)
    ///     .with_text("What's the weather?")
    ///     .add_functions(vec![get_weather])
    ///     .create_with_auto_functions()
    ///     .await?;
    ///
    /// assert!(result.all_executions_succeeded(),
    ///     "Function executions failed: {:?}",
    ///     result.failed_executions());
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn all_executions_succeeded(&self) -> bool {
        self.executions
            .iter()
            .all(FunctionExecutionResult::is_success)
    }

    /// Returns all executions that failed (had errors).
    #[must_use]
    pub fn failed_executions(&self) -> Vec<&FunctionExecutionResult> {
        self.executions.iter().filter(|e| e.is_error()).collect()
    }
}

/// Accumulator for building [`AutoFunctionResult`] from a stream of [`AutoFunctionStreamChunk`].
///
/// This helper collects all function execution results and the final response from
/// a streaming auto-function interaction, producing the same result type as the
/// non-streaming `create_with_auto_functions()` method.
///
/// # Example
///
/// ```no_run
/// use futures_util::StreamExt;
/// use genai_rs::{Client, AutoFunctionStreamChunk, AutoFunctionResultAccumulator};
///
/// # async fn example() -> Result<(), genai_rs::GenaiError> {
/// let client = Client::new("your-api-key".to_string());
///
/// let mut stream = client
///     .interaction()
///     .with_model(genai_rs::DEFAULT_MODEL)
///     .with_text("What's the weather in London?")
///     .create_stream_with_auto_functions();
///
/// let mut accumulator = AutoFunctionResultAccumulator::new();
///
/// while let Some(event) = stream.next().await {
///     let event = event?;
///
///     // Process deltas for UI updates
///     if let AutoFunctionStreamChunk::Delta { delta, .. } = &event.chunk {
///         if let Some(text) = delta.as_text() {
///             print!("{}", text);
///         }
///     }
///
///     // Feed all chunks to the accumulator
///     if let Some(result) = accumulator.push(event.chunk) {
///         // Stream is complete, we have the full result
///         println!("\n\nExecuted {} functions", result.executions.len());
///         for exec in &result.executions {
///             println!("  {} took {:?}", exec.name, exec.duration);
///         }
///     }
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, Default)]
pub struct AutoFunctionResultAccumulator {
    executions: Vec<FunctionExecutionResult>,
}

impl AutoFunctionResultAccumulator {
    /// Creates a new empty accumulator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds a chunk to the accumulator.
    ///
    /// Returns `Some(AutoFunctionResult)` when the stream ends, either:
    /// - With a `Complete` chunk (normal completion, `reached_max_loops: false`)
    /// - With a `MaxLoopsReached` chunk (limit hit, `reached_max_loops: true`)
    ///
    /// Returns `None` for all other chunk types.
    ///
    /// The accumulator collects all `FunctionResults` chunks and combines them
    /// with the final response.
    #[must_use]
    pub fn push(&mut self, chunk: AutoFunctionStreamChunk) -> Option<AutoFunctionResult> {
        match chunk {
            AutoFunctionStreamChunk::FunctionResults(results) => {
                self.executions.extend(results);
                None
            }
            AutoFunctionStreamChunk::Complete { response, .. } => Some(AutoFunctionResult {
                response: *response,
                executions: std::mem::take(&mut self.executions),
                reached_max_loops: false,
            }),
            AutoFunctionStreamChunk::MaxLoopsReached(response) => Some(AutoFunctionResult {
                response: *response,
                executions: std::mem::take(&mut self.executions),
                reached_max_loops: true,
            }),
            AutoFunctionStreamChunk::Delta { .. }
            | AutoFunctionStreamChunk::ExecutingFunctions { .. }
            | AutoFunctionStreamChunk::Unknown { .. } => None,
        }
    }

    /// Returns the accumulated executions so far.
    ///
    /// Useful for checking progress without consuming the accumulator.
    #[must_use]
    pub fn executions(&self) -> &[FunctionExecutionResult] {
        &self.executions
    }

    /// Resets the accumulator to its initial empty state.
    pub fn reset(&mut self) {
        self.executions.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_function_execution_result() {
        let result = FunctionExecutionResult::new(
            "get_weather",
            "call-123",
            json!({"city": "Seattle"}),
            json!({"temp": 20, "unit": "celsius"}),
            Duration::from_millis(42),
        );

        assert_eq!(result.name, "get_weather");
        assert_eq!(result.call_id, "call-123");
        assert_eq!(result.args, json!({"city": "Seattle"}));
        assert_eq!(result.result, json!({"temp": 20, "unit": "celsius"}));
        assert_eq!(result.duration, Duration::from_millis(42));
    }

    #[test]
    fn test_function_execution_result_serialization() {
        let result = FunctionExecutionResult::new(
            "get_weather",
            "call-456",
            json!({"city": "Miami"}),
            json!({"temp": 22, "conditions": "sunny"}),
            Duration::from_millis(150),
        );

        let json_str = serde_json::to_string(&result).expect("Serialization should succeed");

        // Verify key fields are present in serialized output
        assert!(
            json_str.contains("get_weather"),
            "Should contain function name"
        );
        assert!(json_str.contains("call-456"), "Should contain call_id");
        assert!(json_str.contains("sunny"), "Should contain result data");

        // Verify full roundtrip
        let deserialized: FunctionExecutionResult =
            serde_json::from_str(&json_str).expect("Deserialization should succeed");
        assert_eq!(deserialized, result);
    }

    #[test]
    fn test_auto_function_result_roundtrip() {
        use crate::InteractionStatus;

        // Create a realistic AutoFunctionResult with multiple executions
        let result = AutoFunctionResult {
            response: crate::InteractionResponse {
                id: Some("interaction-abc123".to_string()),
                model: Some("test-model".to_string()),
                steps: vec![
                    crate::Step::model_text("Based on the weather data:"),
                    crate::Step::model_text("Paris is 18°C and London is 15°C."),
                ],
                status: InteractionStatus::Completed,
                usage: Some(crate::UsageMetadata {
                    total_input_tokens: Some(50),
                    total_output_tokens: Some(30),
                    total_tokens: Some(80),
                    ..Default::default()
                }),
                previous_interaction_id: Some("prev-interaction-xyz".to_string()),
                ..Default::default()
            },
            executions: vec![
                FunctionExecutionResult::new(
                    "get_weather",
                    "call-001",
                    json!({"city": "Paris"}),
                    json!({"city": "Paris", "temp": 18, "unit": "celsius"}),
                    Duration::from_millis(120),
                ),
                FunctionExecutionResult::new(
                    "get_weather",
                    "call-002",
                    json!({"city": "London"}),
                    json!({"city": "London", "temp": 15, "unit": "celsius"}),
                    Duration::from_millis(95),
                ),
            ],
            reached_max_loops: false,
        };

        // Serialize
        let json_str = serde_json::to_string(&result).expect("Serialization should succeed");

        // Verify key data is present in JSON
        assert!(
            json_str.contains("interaction-abc123"),
            "Should contain interaction ID"
        );
        assert!(json_str.contains("test-model"), "Should contain model name");
        assert!(
            json_str.contains("get_weather"),
            "Should contain function name"
        );
        assert!(
            json_str.contains("call-001"),
            "Should contain first call_id"
        );
        assert!(
            json_str.contains("call-002"),
            "Should contain second call_id"
        );
        assert!(json_str.contains("Paris"), "Should contain Paris");
        assert!(json_str.contains("London"), "Should contain London");
        assert!(
            json_str.contains("prev-interaction-xyz"),
            "Should contain previous interaction ID"
        );

        // Deserialize
        let deserialized: AutoFunctionResult =
            serde_json::from_str(&json_str).expect("Deserialization should succeed");

        // Verify response fields
        assert_eq!(
            deserialized.response.id.as_deref(),
            Some("interaction-abc123")
        );
        assert_eq!(deserialized.response.model, Some("test-model".to_string()));
        assert_eq!(deserialized.response.status, InteractionStatus::Completed);
        assert_eq!(
            deserialized.response.previous_interaction_id,
            Some("prev-interaction-xyz".to_string())
        );

        // Verify usage metadata
        let usage = deserialized.response.usage.expect("Should have usage");
        assert_eq!(usage.total_input_tokens, Some(50));
        assert_eq!(usage.total_output_tokens, Some(30));
        assert_eq!(usage.total_tokens, Some(80));

        // Verify executions
        assert_eq!(deserialized.executions.len(), 2);
        assert_eq!(deserialized.executions[0].name, "get_weather");
        assert_eq!(deserialized.executions[0].call_id, "call-001");
        assert_eq!(deserialized.executions[0].result["city"], "Paris");
        assert_eq!(deserialized.executions[1].name, "get_weather");
        assert_eq!(deserialized.executions[1].call_id, "call-002");
        assert_eq!(deserialized.executions[1].result["city"], "London");

        // Verify reached_max_loops
        assert!(!deserialized.reached_max_loops);
    }

    #[test]
    fn test_auto_function_result_reached_max_loops() {
        use crate::InteractionStatus;

        // Create an AutoFunctionResult with reached_max_loops: true
        let result = AutoFunctionResult {
            response: crate::InteractionResponse {
                id: Some("interaction-stuck".to_string()),
                model: Some("test-model".to_string()),
                steps: vec![crate::Step::function_call(
                    "call-stuck",
                    "get_weather",
                    json!({"city": "Tokyo"}),
                )],
                status: InteractionStatus::Completed,
                ..Default::default()
            },
            executions: vec![FunctionExecutionResult::new(
                "get_weather",
                "call-1",
                json!({"city": "Berlin"}),
                json!({"temp": 25}),
                Duration::from_millis(50),
            )],
            reached_max_loops: true,
        };

        // Serialize
        let json_str = serde_json::to_string(&result).expect("Serialization should succeed");
        assert!(
            json_str.contains("reached_max_loops"),
            "Should contain reached_max_loops field"
        );
        assert!(json_str.contains("true"), "Should contain true value");

        // Deserialize
        let deserialized: AutoFunctionResult =
            serde_json::from_str(&json_str).expect("Deserialization should succeed");
        assert!(deserialized.reached_max_loops);
        assert_eq!(deserialized.executions.len(), 1);
    }

    #[test]
    fn test_auto_function_result_backwards_compatibility() {
        // Test that JSON without reached_max_loops (from older versions) still deserializes
        let legacy_json = r#"{
            "response": {
                "id": "interaction-old",
                "model": "test-model",
                "steps": [],
                "status": "completed"
            },
            "executions": []
        }"#;

        let deserialized: AutoFunctionResult =
            serde_json::from_str(legacy_json).expect("Should deserialize legacy JSON");

        // reached_max_loops should default to false
        assert!(
            !deserialized.reached_max_loops,
            "Missing field should default to false"
        );
    }

    #[test]
    fn test_accumulator_handles_max_loops_reached() {
        use crate::InteractionStatus;

        let mut accumulator = AutoFunctionResultAccumulator::new();

        // Simulate function results being yielded
        let results = AutoFunctionStreamChunk::FunctionResults(vec![FunctionExecutionResult::new(
            "test_func",
            "call-1",
            json!({}),
            json!({"ok": true}),
            Duration::from_millis(10),
        )]);

        assert!(
            accumulator.push(results).is_none(),
            "Should not complete yet"
        );
        assert_eq!(accumulator.executions().len(), 1);

        // Simulate MaxLoopsReached being yielded
        let response = crate::InteractionResponse {
            id: Some("max-loops-response".to_string()),
            model: Some("test-model".to_string()),
            status: InteractionStatus::Completed,
            ..Default::default()
        };

        let max_loops_chunk = AutoFunctionStreamChunk::MaxLoopsReached(Box::new(response));
        let result = accumulator.push(max_loops_chunk);

        assert!(result.is_some(), "Should complete on MaxLoopsReached");
        let result = result.unwrap();
        assert!(
            result.reached_max_loops,
            "Should have reached_max_loops: true"
        );
        assert_eq!(result.executions.len(), 1);
        assert_eq!(result.response.id.as_deref(), Some("max-loops-response"));
    }
}
