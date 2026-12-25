//! Streaming event types for Antigravity agent turns.

use serde_json::Value;

use super::ChatResponse;
use super::protocol::{
    ActionCompaction, ActionCreateFile, ActionEditFile, ActionError, ActionFindFile, ActionFinish,
    ActionGenerateImage, ActionInvokeSubagent, ActionListDirectory, ActionMcpTool,
    ActionReadUrlContent, ActionRunCommand, ActionSearchDirectory, ActionSearchWeb, ActionViewFile,
    StepUpdate, TrajectoryState,
};

/// The trajectory an event belongs to: the agent's own, or that of a
/// subagent working for it. Subagents run beside the agent and each other,
/// so their events interleave; tell them apart by [`id`](Self::id).
///
/// Both fields say only what the harness said. An event it did not
/// attribute has neither, which is not the same as being the agent's own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct TrajectoryRef {
    /// The trajectory's id; `None` when the harness gave none. The agent's
    /// own is its
    /// [`conversation_id`](super::AntigravityAgent::conversation_id).
    pub id: Option<String>,
    /// Whether it is a subagent's: `Some(false)` for the agent's own, and
    /// `None` when that is not known.
    pub is_subagent: Option<bool>,
}

/// Whether a harness-side tool action was executed or blocked by this
/// client's policy/hook layer.
///
/// Surfaced on [`AgentEvent::ToolAction`] so consumers can tell an executed
/// action apart from one a policy rule or the pre-tool hook rejected — the
/// two are otherwise indistinguishable in the event stream.
///
/// This enum is `#[non_exhaustive]`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ToolDecision {
    /// The action was approved and executed by the harness.
    Allowed,
    /// The action was blocked before execution by a policy rule or the
    /// pre-tool hook; `reason` is the message surfaced to the model.
    Denied {
        /// Why the action was blocked.
        reason: String,
    },
}

impl ToolDecision {
    /// Whether the action was approved and executed.
    #[must_use]
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed)
    }

    /// Whether the action was blocked before execution.
    #[must_use]
    pub const fn is_denied(&self) -> bool {
        matches!(self, Self::Denied { .. })
    }

    /// The denial reason, when the action was blocked.
    #[must_use]
    pub fn denial_reason(&self) -> Option<&str> {
        match self {
            Self::Denied { reason } => Some(reason),
            Self::Allowed => None,
        }
    }
}

/// Severity of a harness-reported [`AgentEvent::Error`].
///
/// This enum is `#[non_exhaustive]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorSeverity {
    /// A transient, harness-internal error: the harness retries or the
    /// model reacts, and the turn usually continues. Consumers can treat
    /// these as noise (log at a low level, keep streaming) and let the
    /// turn's result say whether it failed: a model call whose retries ran
    /// out also arrives as one, just before the turn fails with
    /// [`TurnFailure::ModelBackend`](super::TurnFailure::ModelBackend) and
    /// the session ends. Harness 0.1.23 reports a call it is about to retry
    /// with the same error step, status included, so the event cannot tell
    /// the two apart. This is the severity of essentially every error event
    /// today.
    Transient,
    /// A serious error surfaced mid-turn: a fatal model-backend status
    /// (HTTP 400/401/403) that did not abort the turn, such as a subagent's.
    /// Despite the severity, the stream is *not* over: turn-*ending*
    /// failures do not arrive as this event at all — they surface as
    /// [`AntigravityError::Turn`](super::AntigravityError::Turn). (Named
    /// `Severe`, not `Terminal`/`Fatal`, precisely because it does not end
    /// the turn.)
    Severe,
}

/// One event observed while an agent turn runs.
///
/// This enum is `#[non_exhaustive]`: new event kinds may be added in future
/// releases, so `match` statements must include a wildcard arm.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum AgentEvent {
    /// Incremental response text.
    TextDelta {
        /// The text to append.
        text: String,
        /// Whose text it is. Only the agent's own makes up
        /// [`ChatResponse::text`].
        trajectory: TrajectoryRef,
    },
    /// Incremental thinking text.
    ThinkingDelta {
        /// The text to append.
        text: String,
        /// Whose thinking it is.
        trajectory: TrajectoryRef,
    },
    /// A harness-side tool action was observed. `decision` records whether
    /// it executed or was blocked by this client's policy/hook layer.
    ToolAction {
        /// The action's details.
        action: Box<ToolAction>,
        /// Whether the action executed or was blocked.
        decision: ToolDecision,
        /// Whose action it is.
        trajectory: TrajectoryRef,
    },
    /// A custom (client-executed) tool was dispatched and its result
    /// returned to the harness.
    ToolCallDispatched {
        /// The tool name.
        name: String,
        /// The harness's correlation id for this call.
        id: String,
        /// Whose call it is.
        trajectory: TrajectoryRef,
    },
    /// A subagent's trajectory changed state: it started, finished, or
    /// waits on work of its own.
    SubagentState {
        /// The subagent's trajectory.
        id: String,
        /// The trajectory that started it.
        parent_id: Option<String>,
        /// How deeply it is nested, 1 for a subagent of the agent's own.
        depth: Option<i32>,
        /// Its new state.
        state: TrajectoryState,
    },
    /// The turn finished; carries the assembled response.
    Finished(Box<ChatResponse>),
    /// The harness reported an error step. `severity` classifies whether it
    /// is transient harness-internal noise or a serious mid-turn error (see
    /// [`ErrorSeverity`]). Fatal configuration errors that abort the turn
    /// surface as [`AntigravityError::Turn`](super::AntigravityError::Turn)
    /// instead of as this event.
    Error {
        /// The error message reported by the harness.
        message: String,
        /// How serious the error is.
        severity: ErrorSeverity,
        /// Whose step failed.
        trajectory: TrajectoryRef,
    },
    /// An event this crate does not recognize (Evergreen).
    Unknown {
        /// The unrecognized oneof field name.
        event_type: String,
        /// The raw JSON payload.
        data: Value,
    },
}

impl AgentEvent {
    /// Check if this is an unknown event.
    #[must_use]
    pub const fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown { .. })
    }

    /// Returns the unrecognized event type if this is an unknown event.
    #[must_use]
    pub fn unknown_event_type(&self) -> Option<&str> {
        match self {
            Self::Unknown { event_type, .. } => Some(event_type),
            _ => None,
        }
    }

    /// Returns the preserved raw JSON if this is an unknown event.
    #[must_use]
    pub fn unknown_data(&self) -> Option<&Value> {
        match self {
            Self::Unknown { data, .. } => Some(data),
            _ => None,
        }
    }
}

/// A structured view of one completed harness-side tool action.
///
/// This enum is `#[non_exhaustive]`: the harness grows new actions over
/// time; unrecognized ones surface through the `StepUpdate`'s preserved
/// `extra` fields rather than a dedicated variant here.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum ToolAction {
    /// `run_command` — shell execution.
    RunCommand(ActionRunCommand),
    /// `edit_file`.
    EditFile(ActionEditFile),
    /// `create_file`.
    CreateFile(ActionCreateFile),
    /// `view_file`.
    ViewFile(ActionViewFile),
    /// `list_directory`.
    ListDirectory(ActionListDirectory),
    /// `find_file`.
    FindFile(ActionFindFile),
    /// `search_directory` (grep).
    SearchDirectory(ActionSearchDirectory),
    /// An MCP tool call executed by the harness.
    McpTool(ActionMcpTool),
    /// `search_web`.
    SearchWeb(ActionSearchWeb),
    /// `read_url_content`.
    ReadUrlContent(ActionReadUrlContent),
    /// `generate_image`.
    GenerateImage(ActionGenerateImage),
    /// `invoke_subagent`.
    InvokeSubagent(ActionInvokeSubagent),
    /// History compaction.
    Compaction(ActionCompaction),
    /// `finish` with structured output.
    Finish(ActionFinish),
    /// An error step.
    Error(ActionError),
    /// A call this client's policies, pre-tool hook or auto-policy verdict
    /// denied. The harness reports such a call as an error step with no
    /// action, so this carries the name and arguments the hook was handed;
    /// the event's decision carries the reason.
    Denied {
        /// The tool, named as policies name it.
        name: String,
        /// Its arguments, in the tool's own schema.
        args: Value,
    },
}

impl ToolAction {
    /// Extracts the action from a step update, if one is present.
    pub(crate) fn from_step(step: &StepUpdate) -> Option<Self> {
        if let Some(a) = &step.run_command {
            return Some(Self::RunCommand(a.clone()));
        }
        if let Some(a) = &step.edit_file {
            return Some(Self::EditFile(a.clone()));
        }
        if let Some(a) = &step.create_file {
            return Some(Self::CreateFile(a.clone()));
        }
        if let Some(a) = &step.view_file {
            return Some(Self::ViewFile(a.clone()));
        }
        if let Some(a) = &step.list_directory {
            return Some(Self::ListDirectory(a.clone()));
        }
        if let Some(a) = &step.find_file {
            return Some(Self::FindFile(a.clone()));
        }
        if let Some(a) = &step.search_directory {
            return Some(Self::SearchDirectory(a.clone()));
        }
        if let Some(a) = &step.mcp_tool {
            return Some(Self::McpTool(a.clone()));
        }
        if let Some(a) = &step.search_web {
            return Some(Self::SearchWeb(a.clone()));
        }
        if let Some(a) = &step.read_url_content {
            return Some(Self::ReadUrlContent(a.clone()));
        }
        if let Some(a) = &step.generate_image {
            return Some(Self::GenerateImage(a.clone()));
        }
        if let Some(a) = &step.invoke_subagent {
            return Some(Self::InvokeSubagent(a.clone()));
        }
        if let Some(a) = &step.compaction {
            return Some(Self::Compaction(a.clone()));
        }
        if let Some(a) = &step.finish {
            return Some(Self::Finish(a.clone()));
        }
        if let Some(a) = &step.error {
            return Some(Self::Error(a.clone()));
        }
        None
    }

    /// The policy/confirmation tool name for this action (the builtin wire
    /// name, or `mcp_<server>_<tool>` for MCP actions).
    #[must_use]
    pub fn tool_name(&self) -> String {
        match self {
            Self::RunCommand(_) => "run_command".to_string(),
            Self::EditFile(_) => "edit_file".to_string(),
            Self::CreateFile(_) => "create_file".to_string(),
            Self::ViewFile(_) => "view_file".to_string(),
            Self::ListDirectory(_) => "list_directory".to_string(),
            Self::FindFile(_) => "find_file".to_string(),
            Self::SearchDirectory(_) => "search_directory".to_string(),
            Self::McpTool(a) => super::policies::mcp_tool_name(
                a.server_name.as_deref().unwrap_or_default(),
                a.tool_name.as_deref().unwrap_or_default(),
            ),
            Self::SearchWeb(_) => "search_web".to_string(),
            Self::ReadUrlContent(_) => "read_url_content".to_string(),
            Self::GenerateImage(_) => "generate_image".to_string(),
            Self::InvokeSubagent(_) => "invoke_subagent".to_string(),
            Self::Compaction(_) => "compaction".to_string(),
            Self::Finish(_) => "finish".to_string(),
            Self::Error(_) => "error".to_string(),
            Self::Denied { name, .. } => name.clone(),
        }
    }

    /// The invoked subagent's name, for [`Self::InvokeSubagent`] actions
    /// that carry it. Returns `None` for other actions and on harness
    /// versions that do not report the name (see
    /// [`ActionInvokeSubagent`]).
    #[must_use]
    pub fn subagent_name(&self) -> Option<&str> {
        match self {
            Self::InvokeSubagent(a) => a.name.as_deref(),
            _ => None,
        }
    }

    /// The action's arguments as JSON, for display and logs: the harness's
    /// record of the step, under its own names (`commandLine`, `filePath`).
    /// They are not the names a policy condition or a pre-tool hook reads
    /// in [`ToolInvocation::args`](super::ToolInvocation::args), which are
    /// the model's (`CommandLine`, `AbsolutePath`). [`Self::Denied`] has no
    /// record, and keeps the model's.
    #[must_use]
    pub fn args(&self) -> Value {
        let result = match self {
            Self::RunCommand(a) => serde_json::to_value(a),
            Self::EditFile(a) => serde_json::to_value(a),
            Self::CreateFile(a) => serde_json::to_value(a),
            Self::ViewFile(a) => serde_json::to_value(a),
            Self::ListDirectory(a) => serde_json::to_value(a),
            Self::FindFile(a) => serde_json::to_value(a),
            Self::SearchDirectory(a) => serde_json::to_value(a),
            Self::McpTool(a) => a
                .arguments_json
                .as_deref()
                .map(serde_json::from_str)
                .unwrap_or_else(|| Ok(Value::Object(serde_json::Map::new()))),
            Self::SearchWeb(a) => serde_json::to_value(a),
            Self::ReadUrlContent(a) => serde_json::to_value(a),
            Self::GenerateImage(a) => serde_json::to_value(a),
            Self::InvokeSubagent(a) => serde_json::to_value(a),
            Self::Compaction(a) => serde_json::to_value(a),
            Self::Finish(a) => serde_json::to_value(a),
            Self::Error(a) => serde_json::to_value(a),
            Self::Denied { args, .. } => Ok(args.clone()),
        };
        result.unwrap_or_else(|_| Value::Object(serde_json::Map::new()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tool_action_from_step_extracts_run_command() {
        let step = StepUpdate {
            run_command: Some(ActionRunCommand {
                command_line: Some("ls".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let action = ToolAction::from_step(&step).unwrap();
        assert_eq!(action.tool_name(), "run_command");
        assert_eq!(action.args()["commandLine"], "ls");
    }

    #[test]
    fn test_tool_action_from_step_none_when_no_action() {
        let step = StepUpdate {
            text: Some("hi".to_string()),
            ..Default::default()
        };
        assert!(ToolAction::from_step(&step).is_none());
    }

    #[test]
    fn test_tool_action_mcp_naming_and_args() {
        let step = StepUpdate {
            mcp_tool: Some(ActionMcpTool {
                server_name: Some("git".to_string()),
                tool_name: Some("status".to_string()),
                arguments_json: Some(r#"{"repo": "."}"#.to_string()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let action = ToolAction::from_step(&step).unwrap();
        assert_eq!(action.tool_name(), "mcp_git_status");
        assert_eq!(action.args()["repo"], ".");
    }

    #[test]
    fn test_subagent_name_accessor_and_roundtrip() {
        // 0.1.5 through 0.1.23 emit an empty invokeSubagent: name is None.
        let empty: ActionInvokeSubagent = serde_json::from_str("{}").unwrap();
        assert_eq!(empty.name, None);
        let action = ToolAction::InvokeSubagent(empty);
        assert_eq!(action.subagent_name(), None);
        // Non-subagent actions never report a name.
        assert_eq!(
            ToolAction::RunCommand(ActionRunCommand::default()).subagent_name(),
            None
        );
        // A future harness that emits a name surfaces it, and roundtrips.
        let named = ActionInvokeSubagent {
            name: Some("file_auditor".to_string()),
            ..Default::default()
        };
        let json = serde_json::to_value(&named).unwrap();
        assert_eq!(json["name"], "file_auditor");
        let back: ActionInvokeSubagent = serde_json::from_value(json).unwrap();
        assert_eq!(
            ToolAction::InvokeSubagent(back).subagent_name(),
            Some("file_auditor")
        );
    }

    #[test]
    fn test_tool_decision_helpers() {
        assert!(ToolDecision::Allowed.is_allowed());
        assert!(!ToolDecision::Allowed.is_denied());
        assert_eq!(ToolDecision::Allowed.denial_reason(), None);
        let denied = ToolDecision::Denied {
            reason: "nope".to_string(),
        };
        assert!(denied.is_denied());
        assert_eq!(denied.denial_reason(), Some("nope"));
    }

    #[test]
    fn test_agent_event_unknown_helpers() {
        let event = AgentEvent::Unknown {
            event_type: "novel".to_string(),
            data: serde_json::json!({"x": 1}),
        };
        assert!(event.is_unknown());
        assert_eq!(event.unknown_event_type(), Some("novel"));
        assert_eq!(event.unknown_data(), Some(&serde_json::json!({"x": 1})));
        let known = AgentEvent::TextDelta {
            text: "t".to_string(),
            trajectory: TrajectoryRef::default(),
        };
        assert!(!known.is_unknown());
        assert_eq!(known.unknown_event_type(), None);
        assert_eq!(known.unknown_data(), None);
    }
}
