//! Request types for creating interactions.

mod agent_config;
mod generation_config;

pub use agent_config::{
    AgentConfig, AntigravityConfig, CodeMenderConfig, CodeMenderFile, CodeMenderFindRequest,
    CodeMenderFixRequest, CodeMenderMode, DeepResearchConfig, DynamicConfig, ThinkingSummaries,
    Visualization,
};
pub use generation_config::{
    GenerationConfig, ImageAspectRatio, ImageConfig, ImageSize, SpeechConfig, ThinkingLevel,
    TranscriptionConfig, TranscriptionMode, VideoConfig, VideoTask,
};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::content::Content;
use crate::environments::EnvironmentSpec;
use crate::response_format::ResponseFormatSpec;
use crate::safety::SafetySetting;
use crate::steps::Step;
use crate::tools::Tool;
use crate::webhooks::WebhookConfig;
use crate::wire_enum::wire_enum;

/// Who a conversation turn comes from, for
/// [`ConversationBuilder::turn`](crate::ConversationBuilder::turn).
///
/// Client-side only: under revision 2026-05-20 steps carry no role field on
/// the wire, their step type (`user_input` / `model_output`) does that job.
///
/// # Example
///
/// ```
/// use genai_rs::Role;
///
/// let role = Role::User;
/// assert!(matches!(role, Role::User));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Role {
    /// Content from the user
    User,
    /// Content from the model
    Model,
}

/// Content for a conversation turn.
///
/// Can be simple text or an array of content parts for multimodal turns.
///
/// # Example
///
/// ```
/// use genai_rs::TurnContent;
///
/// // Simple text
/// let content = TurnContent::Text("Hello!".to_string());
///
/// // From string reference
/// let content: TurnContent = "Hello!".into();
/// ```
// Note: Unlike tagged enums (e.g., Content), this untagged enum cannot
// have an Unknown variant. Untagged enums have no type discriminator field, so Serde
// tries variants in order - there's no way to detect "unknown" content. The
// #[non_exhaustive] attribute provides forward compatibility at the Rust level by
// preventing exhaustive matches.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
#[non_exhaustive]
pub enum TurnContent {
    /// Simple text content
    Text(String),
    /// Array of content parts (for multimodal content)
    Parts(Vec<Content>),
}

impl From<String> for TurnContent {
    fn from(s: String) -> Self {
        Self::Text(s)
    }
}

impl From<&str> for TurnContent {
    fn from(s: &str) -> Self {
        Self::Text(s.to_string())
    }
}

impl From<Vec<Content>> for TurnContent {
    fn from(parts: Vec<Content>) -> Self {
        Self::Parts(parts)
    }
}

impl TurnContent {
    /// Returns the text content if this is a `Text` variant.
    #[must_use]
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(t) => Some(t),
            Self::Parts(_) => None,
        }
    }

    /// Returns the content parts if this is a `Parts` variant.
    #[must_use]
    pub fn as_parts(&self) -> Option<&[Content]> {
        match self {
            Self::Parts(p) => Some(p),
            Self::Text(_) => None,
        }
    }

    /// Returns `true` if this is text content.
    #[must_use]
    pub const fn is_text(&self) -> bool {
        matches!(self, Self::Text(_))
    }

    /// Returns `true` if this is parts content.
    #[must_use]
    pub const fn is_parts(&self) -> bool {
        matches!(self, Self::Parts(_))
    }
}

/// Input for an interaction - a simple string, an array of content blocks,
/// or an array of steps (conversation history).
///
/// This enum is marked `#[non_exhaustive]` for forward compatibility.
/// New input types may be added in future versions.
///
/// # Variants
///
/// - `Text`: Simple text input for single-turn conversations
/// - `Content`: Array of content blocks for multimodal input. A request
///   sends it as a single `user_input` step rather than a bare array (see
///   Serialization below)
/// - `Steps`: Array of [`Step`]s — the canonical multi-turn/history form
///   under API revision 2026-05-20 (replaces the deprecated `Turn` array)
///
/// # Serialization
///
/// The type's own `Serialize` is faithful to the variant: a string, a bare
/// content array, or a step array. The request-side wrap of `Content` into
/// a `user_input` step lives on [`InteractionRequest::input`] instead,
/// because it is a decision about authoring a request, not a property of
/// the type. `InteractionInput` is also what
/// [`InteractionResponse::input`](crate::InteractionResponse::input) echoes
/// back, and re-serializing server data into a shape the server did not
/// send would work against the Evergreen roundtrip principle.
///
/// One shape is normalized on the way in: a single object, the spec's bare
/// `Content` arm (or a single step, which is read too), deserializes as a
/// one-element [`Content`](Self::Content) or [`Steps`](Self::Steps), so it
/// is written back as a one-element array. The value survives; only the
/// array around it is new (D-071).
///
/// # Example
///
/// ```
/// use genai_rs::{InteractionInput, Step};
///
/// // Simple text
/// let input = InteractionInput::Text("Hello!".to_string());
///
/// // Multi-turn conversation history as steps
/// let steps = vec![
///     Step::user_text("What is 2+2?"),
///     Step::model_text("2+2 equals 4."),
///     Step::user_text("And what's that times 3?"),
/// ];
/// let input = InteractionInput::Steps(steps);
/// ```
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
#[non_exhaustive]
pub enum InteractionInput {
    /// Simple text input
    Text(String),
    /// Content blocks for a single user turn (multimodal input).
    ///
    /// Serialized as one `user_input` step wrapping the blocks, not as a
    /// bare content array. Both are valid input shapes, but only the step
    /// form accepts video `processing`. Deserializing that wire
    /// shape back yields [`Self::Steps`], since the two are indistinguishable
    /// on the wire.
    Content(Vec<Content>),
    /// Array of steps (multi-turn conversation history, function results,
    /// thought signatures, ...)
    Steps(Vec<Step>),
}

/// Serializer for [`InteractionRequest::input`]: emits
/// [`InteractionInput::Content`] as a single `user_input` step rather than as
/// a bare content array.
///
/// Both are valid arms of the input union, but the API accepts video
/// `processing` only inside a step; the same content in a bare array is
/// rejected with `Unknown parameter 'processing'`. The step form is accepted
/// everywhere the bare one is (verified live for text, inline image, audio,
/// document, video by URI, and stored follow-ups). See
/// `docs/ENUM_WIRE_FORMATS.md`.
///
/// Scoped to this field rather than to `InteractionInput`'s own `Serialize`
/// so that [`InteractionResponse::input`](crate::InteractionResponse) keeps
/// re-serializing server data in the shape it arrived in.
fn serialize_request_input<S>(
    input: &Option<InteractionInput>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    // Exhaustive on purpose: a new `InteractionInput` arm must make a
    // wrap-or-not decision here rather than default to one by omission.
    match input {
        Some(InteractionInput::Content(c)) => {
            use serde::ser::SerializeSeq;
            let mut seq = serializer.serialize_seq(Some(1))?;
            seq.serialize_element(&UserInputRef { content: c })?;
            seq.end()
        }
        Some(input @ (InteractionInput::Text(_) | InteractionInput::Steps(_))) => {
            input.serialize(serializer)
        }
        // Left out by `skip_serializing_if`; here for completeness.
        None => serializer.serialize_none(),
    }
}

/// A borrowed `user_input` step, for wrapping [`InteractionInput::Content`]
/// on the way out.
///
/// Serializes byte-identically to [`Step::UserInput`]; it exists only so the
/// wrap does not clone the content vector on every serialization.
struct UserInputRef<'a> {
    content: &'a [Content],
}

impl Serialize for UserInputRef<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        use serde::ser::SerializeMap;

        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "user_input")?;
        map.serialize_entry("content", self.content)?;
        map.end()
    }
}

/// The set of `type` tags that identify a content block (as opposed to a step).
const CONTENT_TYPE_TAGS: &[&str] = &["text", "image", "audio", "video", "document"];

impl<'de> Deserialize<'de> for InteractionInput {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        input_from_value(value).map_err(serde::de::Error::custom)
    }
}

/// The by-`Value` body of [`InteractionInput`]'s deserializer, shared with
/// the lenient trigger-side probe so neither path buffers the tree twice.
pub(crate) fn input_from_value(value: serde_json::Value) -> Result<InteractionInput, String> {
    match value {
        serde_json::Value::String(s) => Ok(InteractionInput::Text(s)),
        serde_json::Value::Array(items) => {
            // Decide between [Content] and [Step] by inspecting element
            // type tags. Elements with content tags (text/image/...) are
            // content blocks; everything else (user_input, function_call,
            // unknown future types, ...) is treated as steps, the
            // canonical revision 2026-05-20 form.
            let is_content = items.iter().all(|item| {
                item.get("type")
                    .and_then(|t| t.as_str())
                    .is_some_and(|t| CONTENT_TYPE_TAGS.contains(&t))
            });
            if is_content && !items.is_empty() {
                let contents = serde_json::from_value(serde_json::Value::Array(items))
                    .map_err(|e| e.to_string())?;
                Ok(InteractionInput::Content(contents))
            } else {
                let steps = serde_json::from_value(serde_json::Value::Array(items))
                    .map_err(|e| e.to_string())?;
                Ok(InteractionInput::Steps(steps))
            }
        }
        other @ serde_json::Value::Object(_) => {
            // A single content or step object, read as a one-element list
            // and so written back as one (D-071).
            let is_content = other
                .get("type")
                .and_then(|t| t.as_str())
                .is_some_and(|t| CONTENT_TYPE_TAGS.contains(&t));
            if is_content {
                let content: Content = serde_json::from_value(other).map_err(|e| e.to_string())?;
                Ok(InteractionInput::Content(vec![content]))
            } else {
                let step: Step = serde_json::from_value(other).map_err(|e| e.to_string())?;
                Ok(InteractionInput::Steps(vec![step]))
            }
        }
        other => Err(format!(
            "InteractionInput must be a string, array, or object; got {other}"
        )),
    }
}

/// Request body for the Interactions API endpoint.
///
/// This type represents a fully-constructed interaction request that can be
/// cloned, serialized, and executed via [`Client::execute()`](crate::Client::execute).
///
/// # Creating Requests
///
/// Use [`InteractionBuilder::build()`](crate::InteractionBuilder::build) to create requests:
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
/// // Request can be cloned, serialized, inspected
/// let backup = request.clone();
/// println!("{}", serde_json::to_string_pretty(&request)?);
/// # Ok(())
/// # }
/// ```
///
/// # Executing Requests
///
/// ```no_run
/// # use genai_rs::Client;
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// # let client = Client::new("api_key".to_string());
/// # let request = client.interaction()
/// #     .with_model(genai_rs::DEFAULT_MODEL)
/// #     .with_text("Hello!")
/// #     .build()?;
/// let response = client.execute(request).await?;
/// # Ok(())
/// # }
/// ```
///
/// # Retrying Requests
///
/// Since `InteractionRequest` is `Clone`, a retry re-sends a clone. Bound
/// the attempts, and wait between them: exponential backoff with jitter, so
/// clients that failed together don't retry together, or the server's
/// [`retry_after`](crate::GenaiError::retry_after) when it sent one, both
/// capped. `docs/RELIABILITY.md` has the same policy built on the `backon`
/// crate, and why each error is or is not retryable.
///
/// ```no_run
/// use genai_rs::Client;
/// use std::hash::{BuildHasher, RandomState};
/// use std::time::Duration;
///
/// /// Attempts in all, the first included.
/// const MAX_ATTEMPTS: u32 = 4;
/// /// The longest wait between attempts, a server's `Retry-After` included.
/// const MAX_DELAY: Duration = Duration::from_secs(30);
///
/// # async fn example(client: Client) -> Result<(), Box<dyn std::error::Error>> {
/// let request = client.interaction()
///     .with_model(genai_rs::DEFAULT_MODEL)
///     .with_text("Hello!")
///     .build()?;
///
/// let mut attempt = 1;
/// let response = loop {
///     match client.execute(request.clone()).await {
///         Ok(response) => break response,
///         Err(e) if e.is_retryable() && attempt < MAX_ATTEMPTS => {
///             // 500 ms, 1 s, 2 s, plus up to as much again at random
///             // (`RandomState` is std's randomly seeded hasher).
///             let step = Duration::from_millis(500 << (attempt - 1));
///             let random = RandomState::new().hash_one(attempt) as f64 / u64::MAX as f64;
///             let backoff = step + step.mul_f64(random);
///             let delay = e.retry_after().unwrap_or(backoff).min(MAX_DELAY);
///             tokio::time::sleep(delay).await;
///             attempt += 1;
///         }
///         Err(e) => return Err(e.into()),
///     }
/// };
/// # let _ = response;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct InteractionRequest {
    /// Model name (e.g. [`DEFAULT_MODEL`](crate::DEFAULT_MODEL)) - mutually exclusive with agent
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,

    /// Agent name (e.g. [`DEFAULT_DEEP_RESEARCH_AGENT`](crate::DEFAULT_DEEP_RESEARCH_AGENT)) - mutually exclusive with model
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,

    /// Agent-specific configuration (e.g., Deep Research thinking summaries)
    #[serde(rename = "agent_config", skip_serializing_if = "Option::is_none")]
    pub agent_config: Option<AgentConfig>,

    /// The input for this interaction.
    ///
    /// Every request needs one except a decoding continuation of a stored
    /// interaction: with
    /// [`previous_interaction_id`](Self::previous_interaction_id) and
    /// [`continuation_token`](Self::continuation_token) set, the API
    /// continues without it
    /// ([`InteractionBuilder::continue_decode`](crate::InteractionBuilder::continue_decode)
    /// builds that request). Without input and without a token the API
    /// answers `404 Model '...' not found`, a misleading error that
    /// [`InteractionBuilder::build`](crate::InteractionBuilder::build)
    /// heads off. Optional in the google-genai 2.34.0 bindings, so `None` is
    /// left out of the body, and a deserialized request without `input`
    /// reads as `None`.
    ///
    /// On the way out, [`InteractionInput::Content`] is wrapped in a single
    /// `user_input` step: the API accepts video `processing` only inside a
    /// step. Scoped to this field rather than to `InteractionInput`'s own
    /// `Serialize`, so [`InteractionResponse::input`](crate::InteractionResponse)
    /// still re-serializes server data in the shape it arrived in.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_request_input"
    )]
    pub input: Option<InteractionInput>,

    /// Reference to a previous interaction for stateful conversations
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_interaction_id: Option<String>,

    /// Tools available for function calling
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,

    /// Response modalities (e.g., ["image"]; the API only accepts lowercase)
    ///
    /// Deprecation signal: the official SDK marks `response_modalities`
    /// (and `response_mime_type`, already removed from this crate) as
    /// deprecated in favor of the typed
    /// [`response_format`](Self::response_format) union — prefer
    /// [`ResponseFormatSpec`] for new code. Kept until the API removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_modalities: Option<Vec<String>>,

    /// Typed response format(s) for structured/media output.
    ///
    /// A single [`ResponseFormat`](crate::ResponseFormat) or a list of them
    /// (see [`ResponseFormatSpec`]). For the common JSON-schema case use
    /// [`InteractionBuilder::with_response_format()`](crate::InteractionBuilder::with_response_format).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<ResponseFormatSpec>,

    /// Model configuration
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation_config: Option<GenerationConfig>,

    /// Enable streaming responses
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,

    /// Background execution mode (agents only)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<bool>,

    /// Persist interaction data (default: true)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store: Option<bool>,

    /// System instruction for the model (plain string per the API spec)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_instruction: Option<String>,

    /// Latency/priority tier for processing this request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<ServiceTier>,

    /// Per-request webhook routing: deliver this request's events to the
    /// given URIs (instead of the registered webhooks) with optional
    /// user metadata echoed on each event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webhook_config: Option<WebhookConfig>,

    /// Environment for the interaction: a string environment ID or a typed
    /// remote environment (sources + network allowlist).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<EnvironmentSpec>,

    /// Safety settings for the interaction, one per harm category.
    ///
    /// Accepted by the Gemini API. A few values are Vertex-only; see
    /// [`SafetySetting`]. A stored interaction read back with
    /// `interactions().get` carries them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub safety_settings: Option<Vec<SafetySetting>>,

    /// User-defined metadata labels for the request.
    ///
    /// Accepted by the Gemini API and stored: a stored interaction read back
    /// carries them as
    /// [`InteractionResponse::labels`](crate::InteractionResponse::labels).
    ///
    /// `BTreeMap` (not `HashMap`) so the serialized key order is
    /// deterministic — wire captures and `LOUD_WIRE` diffs of the same
    /// logical request stay byte-identical across runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<std::collections::BTreeMap<String, String>>,

    /// Resumes a decode that stopped early, from
    /// [`InteractionResponse::continuation_token`](crate::InteractionResponse::continuation_token).
    ///
    /// For a stored interaction, send it with
    /// [`previous_interaction_id`](Self::previous_interaction_id) and no
    /// `input`; the API requires the id then (`400
    /// previous_interaction_id is required when continuation_token is set
    /// for a stored interaction`). For a `store: false` one, which has no
    /// id, resend the *original* input:
    /// without it the API answers `400 contents is not specified`, and any
    /// other input, including empty text, gets `400 Cannot provide a
    /// different input on a continuation request`. `max_output_tokens` is
    /// cumulative across continuations, so raise it or leave it out (a
    /// continuation without one runs to completion), or the
    /// API answers that the budget "has already been exhausted". Only some
    /// models support continuation; use
    /// [`CONTINUATION_MODEL`](crate::CONTINUATION_MODEL).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continuation_token: Option<String>,

    /// Fields this crate does not model, sent flat alongside the modeled
    /// ones: the escape hatch for a new request field before a release
    /// models it. Set with
    /// [`InteractionBuilder::add_extra`](crate::InteractionBuilder::add_extra).
    ///
    /// Deserializing keeps unrecognized keys here too, so a stored
    /// [`Trigger::interaction`](crate::Trigger) round-trips the fields this
    /// crate doesn't model. The echo's output-only `object: "interaction"`
    /// lands here; the API accepts it back on create.
    ///
    /// The server checks these like any other key: a name it doesn't know is
    /// `400 Unknown parameter '<name>'`. The entries are written after the
    /// modeled fields, and for a key sent twice the API keeps the last, so a
    /// key that collides with a
    /// modeled field overrides it: a way to send a modeled field in a shape
    /// the crate gets wrong. The exception is `stream`, which belongs to
    /// the transport: [`Client::execute`](crate::Client::execute) and
    /// [`Client::execute_stream`](crate::Client::execute_stream) drop a
    /// `stream` key from here before sending, with a `warn!`, since a copy
    /// here would override the [`stream`](Self::stream) they set (an SSE
    /// answer to a non-streaming call). The same typo cost as
    /// [`CreateTriggerRequest::extra`](crate::CreateTriggerRequest::extra)
    /// applies to a deserialized request: a misspelled key lands here and is
    /// sent as is. Clear this map before sending to drop every such key, as
    /// 0.12.0 did.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

// The modeled fields print as the derive printed them, each type that
// holds a secret redacting it, and `extra` through the wire's walk (D-067).
impl std::fmt::Debug for InteractionRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            model,
            agent,
            agent_config,
            input,
            previous_interaction_id,
            tools,
            response_modalities,
            response_format,
            generation_config,
            stream,
            background,
            store,
            system_instruction,
            service_tier,
            webhook_config,
            environment,
            safety_settings,
            labels,
            continuation_token,
            extra,
        } = self;
        f.debug_struct("InteractionRequest")
            .field("model", model)
            .field("agent", agent)
            .field("agent_config", agent_config)
            .field("input", input)
            .field("previous_interaction_id", previous_interaction_id)
            .field("tools", tools)
            .field("response_modalities", response_modalities)
            .field("response_format", response_format)
            .field("generation_config", generation_config)
            .field("stream", stream)
            .field("background", background)
            .field("store", store)
            .field("system_instruction", system_instruction)
            .field("service_tier", service_tier)
            .field("webhook_config", webhook_config)
            .field("environment", environment)
            .field("safety_settings", safety_settings)
            .field("labels", labels)
            .field("continuation_token", continuation_token)
            .field("extra", &crate::redact::map(extra))
            .finish()
    }
}

wire_enum! {
    /// Latency/priority service tier for a request.
    ///
    /// # Wire Format
    ///
    /// Serializes as lowercase strings: `"flex"`, `"standard"`, `"priority"`,
    /// `"deferred"`.
    pub enum ServiceTier {
        /// Flexible latency, lower cost.
        Flex = "flex",
        /// Standard processing.
        Standard = "standard",
        /// Prioritized processing.
        Priority = "priority",
        /// Deferred processing. Vertex-only: the Gemini API answers "not
        /// supported for 'service_tier' on the Gemini API, it is allowed on
        /// the Gemini Enterprise Agent Platform".
        Deferred = "deferred",
    }
    unknown(tier_type, unknown_tier_type)
}

#[cfg(test)]
mod request_tests;

#[cfg(test)]
mod tests;
