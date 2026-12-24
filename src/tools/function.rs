use super::Tool;
use serde::{Deserialize, Serialize};

/// Represents a function that can be called by the model.
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct FunctionDeclaration {
    name: String,
    description: String,
    parameters: FunctionParameters,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    defer_loading: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    short_description: Option<String>,
}

/// Represents the parameters schema for a function.
///
/// A JSON Schema object. `type`, `properties` and `required` are read out;
/// any other keyword (`additionalProperties`, `$defs`, ...) is kept as it
/// came, so a function tool echoed on a stored interaction serializes back
/// unchanged. A schema without `type` or `properties` (`{}`, or
/// `{"type": "object"}` for a function with no arguments) reads too.
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct FunctionParameters {
    #[serde(rename = "type", default, skip_serializing_if = "String::is_empty")]
    type_: String,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    properties: serde_json::Value,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    required: Vec<String>,
    /// The schema's other keywords, kept for round trip.
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

impl FunctionDeclaration {
    /// Creates a FunctionDeclaration from its parts: what `#[tool]` builds
    /// (through `__private::function_declaration`) and the crate's own
    /// tools. Callers outside the crate use [`FunctionDeclaration::builder`].
    #[must_use]
    pub(crate) fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters: FunctionParameters,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters,
            defer_loading: None,
            short_description: None,
        }
    }

    /// Creates a builder for ergonomic FunctionDeclaration construction
    #[must_use]
    pub fn builder(name: impl Into<String>) -> FunctionDeclarationBuilder {
        FunctionDeclarationBuilder::new(name)
    }

    /// Returns the function name
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the function description
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Returns a reference to the function parameters
    #[must_use]
    pub fn parameters(&self) -> &FunctionParameters {
        &self.parameters
    }

    /// Whether the function waits for tool search to load it; see
    /// [`with_defer_loading`](Self::with_defer_loading).
    #[must_use]
    pub fn defer_loading(&self) -> Option<bool> {
        self.defer_loading
    }

    /// Returns the shorter description, if one is set.
    #[must_use]
    pub fn short_description(&self) -> Option<&str> {
        self.short_description.as_deref()
    }

    /// Leaves the declaration out of the prompt until tool search picks it
    /// ([`with_tool_search`](crate::InteractionBuilder::with_tool_search),
    /// without which the API refuses it). Works on a `#[tool]` function's
    /// declaration too.
    ///
    /// ```
    /// use genai_rs::FunctionDeclaration;
    ///
    /// let lookup = FunctionDeclaration::builder("lookup_order")
    ///     .with_description("Looks up an order by its number")
    ///     .build()
    ///     .with_defer_loading(true);
    /// assert_eq!(lookup.defer_loading(), Some(true));
    /// ```
    #[must_use]
    pub fn with_defer_loading(mut self, defer: bool) -> Self {
        self.defer_loading = Some(defer);
        self
    }

    /// Sets a shorter description, for a deferred function.
    #[must_use]
    pub fn with_short_description(mut self, description: impl Into<String>) -> Self {
        self.short_description = Some(description.into());
        self
    }

    /// Converts this FunctionDeclaration into a Tool for API requests
    #[must_use]
    pub fn into_tool(self) -> Tool {
        Tool::Function {
            name: self.name,
            description: Some(self.description),
            parameters: Some(self.parameters),
            defer_loading: self.defer_loading,
            short_description: self.short_description,
            extra: serde_json::Map::new(),
        }
    }
}

impl FunctionParameters {
    /// Creates a FunctionParameters schema from its parts, with no other
    /// keywords. Callers outside the crate use
    /// [`FunctionDeclaration::builder`], or deserialize a schema.
    #[must_use]
    pub(crate) fn new(
        type_: impl Into<String>,
        properties: serde_json::Value,
        required: Vec<String>,
    ) -> Self {
        Self {
            type_: type_.into(),
            properties,
            required,
            extra: serde_json::Map::new(),
        }
    }

    /// Returns the parameter type (typically "object"; empty when the schema
    /// has none)
    #[must_use]
    pub fn type_(&self) -> &str {
        &self.type_
    }

    /// Returns the properties schema (`Null` when the schema has none)
    #[must_use]
    pub fn properties(&self) -> &serde_json::Value {
        &self.properties
    }

    /// Returns the list of required parameter names
    #[must_use]
    pub fn required(&self) -> &[String] {
        &self.required
    }

    /// Returns the schema's other keywords (`additionalProperties`, `$defs`,
    /// ...), kept as they came.
    #[must_use]
    pub fn extra(&self) -> &serde_json::Map<String, serde_json::Value> {
        &self.extra
    }
}

/// Builder for ergonomic FunctionDeclaration creation
#[derive(Debug)]
pub struct FunctionDeclarationBuilder {
    name: String,
    description: String,
    properties: serde_json::Value,
    required: Vec<String>,
}

impl FunctionDeclarationBuilder {
    /// Creates a new builder with the given function name
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: String::new(),
            properties: serde_json::Value::Object(serde_json::Map::new()),
            required: Vec::new(),
        }
    }

    /// Sets the function description.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// Adds a parameter to the function schema (replacing one of the same
    /// name).
    #[must_use]
    pub fn add_parameter(mut self, name: impl Into<String>, schema: serde_json::Value) -> Self {
        if let serde_json::Value::Object(ref mut map) = self.properties {
            map.insert(name.into(), schema);
        }
        self
    }

    /// Sets the list of required parameter names.
    #[must_use]
    pub fn with_required(mut self, required: Vec<String>) -> Self {
        self.required = required;
        self
    }

    /// Builds the FunctionDeclaration
    ///
    /// # Validation
    ///
    /// This method performs validation and logs warnings for:
    /// - Empty or whitespace-only function names
    /// - Required parameters that don't exist in the properties schema
    ///
    /// These are warnings rather than errors: the API is the authority on
    /// what it accepts.
    pub fn build(self) -> FunctionDeclaration {
        // Validate function name
        if self.name.trim().is_empty() {
            tracing::warn!(
                "FunctionDeclaration built with empty or whitespace-only name. \
                This will likely be rejected by the API."
            );
        }

        // Validate required parameters exist in properties
        if let serde_json::Value::Object(ref props) = self.properties {
            for req in &self.required {
                if !props.contains_key(req) {
                    tracing::warn!(
                        "FunctionDeclaration '{}' requires parameter '{}' which is not defined in properties. \
                        This will likely cause API errors.",
                        self.name,
                        req
                    );
                }
            }
        }

        FunctionDeclaration {
            name: self.name,
            description: self.description,
            parameters: FunctionParameters {
                type_: "object".to_string(),
                properties: self.properties,
                required: self.required,
                extra: serde_json::Map::new(),
            },
            defer_loading: None,
            short_description: None,
        }
    }
}

#[cfg(test)]
#[path = "function_tests.rs"]
mod tests;
