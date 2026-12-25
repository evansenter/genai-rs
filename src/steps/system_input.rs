//! [`SystemInput`], which builds a [`Step::SystemInput`].

use crate::content::Content;
use crate::tools::{FunctionDeclaration, Tool};

use super::Step;

/// New instructions, and functions to add or remove, for a conversation
/// already under way.
///
/// Give one to
/// [`InteractionBuilder::with_system_input`](crate::InteractionBuilder::with_system_input)
/// to send it with this turn, to
/// [`ConversationBuilder::system`](crate::ConversationBuilder::system) or to
/// [`Step::system_input`]. A string converts to one that holds only
/// instructions.
///
/// Unlike `with_system_instruction()` and `tools`, what it says stays in the
/// conversation: a turn chained with `with_previous_interaction()` keeps the
/// instructions, the added functions and the removals without sending them
/// again.
///
/// # What the API accepts
///
/// - [`DEFAULT_MODEL`](crate::DEFAULT_MODEL) takes it. Older models and the
///   agents refuse it with a 400; which do is under System input in
///   `docs/INTERACTIONS_API_GAP.md`.
/// - It goes directly before a user input, one per turn, and never with
///   function results.
/// - Only functions can be added or removed, not built-in tools. Adding one
///   that is already declared, or removing one that is not, is a 400.
/// - On a chained turn, `tools` must be the same as on the turn before, order
///   included. The auto-function loops see to it when you set none.
///
/// # Example
///
/// ```
/// use genai_rs::{FunctionDeclaration, SystemInput};
///
/// let refund = FunctionDeclaration::builder("refund_order")
///     .with_description("Refunds an order")
///     .add_parameter("order_id", serde_json::json!({"type": "string"}))
///     .build();
///
/// let change = SystemInput::new()
///     .with_text("The customer is verified. You may now issue refunds.")
///     .add_function(refund)
///     .remove_function("verify_customer");
/// # let _ = change;
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SystemInput {
    content: Vec<Content>,
    added_tools: Vec<Tool>,
    removed_tools: Vec<Tool>,
}

impl SystemInput {
    /// Creates an empty system input. The API refuses one that is still
    /// empty when sent, and
    /// [`with_system_input()`](crate::InteractionBuilder::with_system_input)
    /// fails at `build()`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether it holds nothing to send.
    pub(crate) fn is_empty(&self) -> bool {
        self.content.is_empty() && self.added_tools.is_empty() && self.removed_tools.is_empty()
    }

    /// Sets the instructions to one block of text, replacing any set
    /// earlier.
    #[must_use]
    pub fn with_text(self, text: impl Into<String>) -> Self {
        self.with_content(vec![Content::text(text)])
    }

    /// Sets the instructions as content blocks, replacing any set earlier.
    #[must_use]
    pub fn with_content(mut self, content: Vec<Content>) -> Self {
        self.content = content;
        self
    }

    /// Adds a function the model can call from this turn on.
    #[must_use]
    pub fn add_function(mut self, function: FunctionDeclaration) -> Self {
        self.added_tools.push(function.into_tool());
        self
    }

    /// Takes a function away from the model from this turn on, by name. It
    /// can be one from the request's `tools` or one an earlier system input
    /// added.
    #[must_use]
    pub fn remove_function(mut self, name: impl Into<String>) -> Self {
        self.removed_tools.push(Tool::Function {
            name: name.into(),
            description: None,
            parameters: None,
            defer_loading: None,
            short_description: None,
            extra: serde_json::Map::new(),
        });
        self
    }
}

impl From<String> for SystemInput {
    fn from(text: String) -> Self {
        Self::new().with_text(text)
    }
}

impl From<&str> for SystemInput {
    fn from(text: &str) -> Self {
        Self::new().with_text(text)
    }
}

impl Step {
    /// Creates a `system_input` step from text or a [`SystemInput`], for a
    /// history built by hand. It must come directly before a `user_input`
    /// step.
    ///
    /// ```
    /// use genai_rs::Step;
    ///
    /// let history = vec![
    ///     Step::user_text("Hi"),
    ///     Step::model_text("Hello!"),
    ///     Step::system_input("From now on, reply in French."),
    ///     Step::user_text("What is the capital of Japan?"),
    /// ];
    /// assert_eq!(history[2].step_type(), "system_input");
    /// ```
    pub fn system_input(input: impl Into<SystemInput>) -> Self {
        let SystemInput {
            content,
            added_tools,
            removed_tools,
        } = input.into();
        Self::SystemInput {
            content,
            added_tools,
            removed_tools,
            extra: serde_json::Map::new(),
        }
    }
}

#[cfg(test)]
#[path = "system_input_tests.rs"]
mod tests;
