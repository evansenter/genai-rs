//! What a step carries besides content: a function's result
//! ([`FunctionResultPayload`]) and a model output's error ([`StepError`]).

use serde::{Deserialize, Serialize};

use crate::content::Content;

// =============================================================================
// StepError (wire: google.rpc.Status-like {code, message, details})
// =============================================================================

/// Error details attached to a `model_output` step.
///
/// Mirrors the API's status shape: `{code, message, details}`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct StepError {
    /// Numeric error code, if provided.
    pub code: Option<i64>,
    /// Human-readable error message.
    pub message: Option<String>,
    /// Additional structured error details.
    pub details: Option<Vec<serde_json::Value>>,
    /// Fields not yet modeled, kept for round trip (Evergreen, #491). An
    /// entry named after a modeled field is not written.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// The modeled fields, then the extras that do not name one (#491).
impl Serialize for StepError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self {
            code,
            message,
            details,
            extra,
        } = self;
        let mut map = crate::wire_fields::ModeledMap::untagged(serializer)?;
        map.opt("code", code.as_ref())?;
        map.opt("message", message.as_ref())?;
        map.opt("details", details.as_ref())?;
        map.end(extra)
    }
}

// =============================================================================
// FunctionResultPayload
// =============================================================================

/// The `result` of a `function_result` (or `mcp_server_tool_result`) step.
///
/// The wire format is a union: a plain string, an arbitrary JSON object, or a
/// list of content blocks (text/image). This type models all three shapes and
/// preserves anything else (numbers, booleans, mixed arrays) in the
/// [`FunctionResultPayload::Json`] catch-all so no data is lost.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
#[non_exhaustive]
pub enum FunctionResultPayload {
    /// A plain string result.
    Text(String),
    /// A structured JSON result (object or any other non-string,
    /// non-content-list JSON value). This doubles as the Evergreen catch-all
    /// for shapes this library does not recognize.
    Json(serde_json::Value),
    /// A list of content blocks (e.g. text and images).
    Contents(Vec<Content>),
}

impl FunctionResultPayload {
    /// Returns the string result, if this is a `Text` payload.
    #[must_use]
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(t) => Some(t),
            _ => None,
        }
    }

    /// Returns the JSON value, if this is a `Json` payload.
    #[must_use]
    pub fn as_json(&self) -> Option<&serde_json::Value> {
        match self {
            Self::Json(v) => Some(v),
            _ => None,
        }
    }

    /// Returns the content blocks, if this is a `Contents` payload.
    #[must_use]
    pub fn as_contents(&self) -> Option<&[Content]> {
        match self {
            Self::Contents(c) => Some(c),
            _ => None,
        }
    }

    /// Converts the payload to a `serde_json::Value` (lossless).
    #[must_use]
    pub fn to_value(&self) -> serde_json::Value {
        match self {
            Self::Text(t) => serde_json::Value::String(t.clone()),
            Self::Json(v) => v.clone(),
            Self::Contents(c) => serde_json::to_value(c).unwrap_or(serde_json::Value::Null),
        }
    }
}

impl From<serde_json::Value> for FunctionResultPayload {
    /// Converts a function's return value into a payload the API accepts.
    ///
    /// Strings become [`FunctionResultPayload::Text`] and objects
    /// [`FunctionResultPayload::Json`]. Any other value (array, number, bool,
    /// null) is wrapped as `{"result": value}`, because the API rejects a
    /// top-level array. For content blocks, convert from `Vec<Content>`.
    ///
    /// This is the send-side conversion; deserializing a response uses
    /// [`FunctionResultPayload::from_value`], which keeps the wire shape.
    fn from(value: serde_json::Value) -> Self {
        match value {
            serde_json::Value::String(s) => Self::Text(s),
            object @ serde_json::Value::Object(_) => Self::Json(object),
            other => Self::Json(serde_json::json!({ "result": other })),
        }
    }
}

impl From<&str> for FunctionResultPayload {
    fn from(value: &str) -> Self {
        Self::Text(value.to_string())
    }
}

impl From<String> for FunctionResultPayload {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<Vec<Content>> for FunctionResultPayload {
    fn from(value: Vec<Content>) -> Self {
        Self::Contents(value)
    }
}

impl<'de> Deserialize<'de> for FunctionResultPayload {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        Ok(Self::from_value(value))
    }
}

impl FunctionResultPayload {
    /// Classifies a raw JSON value into the appropriate payload variant.
    ///
    /// Arrays where every element is a JSON object with a `type` field are
    /// treated as content-block lists; all other arrays stay as raw JSON.
    #[must_use]
    pub fn from_value(value: serde_json::Value) -> Self {
        match value {
            serde_json::Value::String(s) => Self::Text(s),
            serde_json::Value::Array(items) => {
                let looks_like_contents = !items.is_empty()
                    && items.iter().all(|v| {
                        v.is_object() && v.get("type").is_some_and(serde_json::Value::is_string)
                    });
                if looks_like_contents {
                    match serde_json::from_value::<Vec<Content>>(serde_json::Value::Array(
                        items.clone(),
                    )) {
                        Ok(contents) => Self::Contents(contents),
                        Err(_) => Self::Json(serde_json::Value::Array(items)),
                    }
                } else {
                    Self::Json(serde_json::Value::Array(items))
                }
            }
            other => Self::Json(other),
        }
    }
}
