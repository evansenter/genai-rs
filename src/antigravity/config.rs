//! User-facing configuration types for Antigravity agents.

use std::collections::HashSet;

use super::RunCommandOptions;
use super::protocol;

/// The `google-antigravity` wheel version this crate's protocol support is
/// pinned to and tested against.
///
/// The localharness wire protocol is internal to Google's SDK and changes
/// across 0.1.x releases. Each genai-rs release documents (and CI-tests
/// against) exactly one harness version; protocol drift on newer harnesses
/// degrades gracefully through the Evergreen `Unknown` variants rather than
/// erroring, but only the pinned version is verified end-to-end. Install it
/// with:
///
/// ```bash
/// pip install google-antigravity==0.1.24
/// ```
///
/// The 0.1.5 → 0.1.10 move renamed two wire spellings that the bridge
/// *reads* (`STATE_IDLE` → `STATE_FULLY_IDLE`, `usageMetadata` →
/// `usageUpdate`); both old spellings are still accepted. The 0.1.10 →
/// 0.1.18 move changed one the bridge *sends*: a user message is now a
/// multi-part `userInput` object, and the old plain-string form is a
/// harness-side parse error. An outbound shape cannot be aliased, so a
/// build drives one revision. 0.1.23 added the `runWorkflow` toggle, which
/// this build writes (disabled) and 0.1.18 rejects at init with `unknown
/// field "runWorkflow"`. 0.1.23 still takes everything this build sends,
/// but it does not hold a subagent's tool calls to your policies, hooks and
/// workspace containment, as 0.1.24 does, so `spawn()` refuses the two
/// together there.
///
/// "Degrades gracefully" is doing real work in the sentence above, too: a
/// renamed value an `Unknown` variant absorbs is invisible until behavior
/// that *matched* on it silently stops firing, and a rejected input is
/// reported only on the harness's stderr.
pub const SUPPORTED_HARNESS_VERSION: &str = "0.1.24";

/// How the harness frames the agent's task in its system prompt.
///
/// New in harness 0.1.18. Unset, the harness defaults to
/// [`Autonomous`](Self::Autonomous) — the same default as the reference
/// SDK, and a byte-identical system prompt. That default is why
/// [`BuiltinTool::AskQuestion`] needs [`Interactive`](Self::Interactive):
/// the autonomous prompt tells the model *"the user will not respond to
/// questions"*, so it asks in prose instead of calling the tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AgentBehavior {
    /// Work unattended from start to finish.
    Autonomous,
    /// Work with a human in the loop: clarifying questions via
    /// `ask_question`, plus the harness's artifact conventions.
    Interactive,
    /// A pruned system prompt for small-context models.
    Minimal,
}

impl AgentBehavior {
    pub(crate) fn to_wire(self) -> protocol::AgentBehavior {
        match self {
            Self::Autonomous => protocol::AgentBehavior::Autonomous,
            Self::Interactive => protocol::AgentBehavior::Interactive,
            Self::Minimal => protocol::AgentBehavior::Minimal,
        }
    }
}

/// Harness-executed built-in tools.
///
/// The variants map to the harness's wire names (also the names used in
/// [`policy`](super::policy) targets), e.g. [`BuiltinTool::RunCommand`] is
/// `"run_command"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BuiltinTool {
    /// List directory contents (`list_directory`).
    ListDir,
    /// Grep within directories (`search_directory`).
    SearchDir,
    /// Find files by name (`find_file`).
    FindFile,
    /// View file contents (`view_file`).
    ViewFile,
    /// Create a new file (`create_file`). Write-capable.
    CreateFile,
    /// Edit an existing file (`edit_file`). Write-capable.
    EditFile,
    /// Execute a shell command (`run_command`). Write-capable.
    RunCommand,
    /// Ask the user a clarifying question (`ask_question`). Write-capable.
    AskQuestion,
    /// Invoke a subagent (`invoke_subagent`). Write-capable. Policies may
    /// still target it by its pre-0.1.18 name, `start_subagent`.
    InvokeSubagent,
    /// Generate or edit images (`generate_image`). Write-capable.
    GenerateImage,
    /// Search the web (`search_web`). Write-capable (network egress).
    SearchWeb,
    /// Fetch the content of a URL (`read_url_content`). Write-capable
    /// (network egress) — unlike the reference SDK, which counts it as
    /// read-only and enables it by default: a fetched URL can carry data
    /// out as easily as it brings data in.
    ReadUrlContent,
    /// Set a timer or a recurring job that wakes the agent (`schedule`).
    /// Each firing is a turn the agent starts itself (see
    /// [`background_turns`](super::AntigravityAgent::background_turns)), on
    /// a prompt it wrote. Timers last as long as the session, and
    /// [`shutdown`](super::AntigravityAgent::shutdown) ends them.
    ///
    /// **Enabling it is the only control there is.** The harness runs
    /// `schedule`, and the `manage_task` that comes with it, without asking
    /// this client: no policy and no pre-tool hook judges a call, so an agent
    /// that has it can start any number of turns. It is therefore in neither
    /// [`all`](Self::all) nor [`read_only`](Self::read_only); enable it by
    /// name. Where a policy would refuse, ask about or conditionally judge
    /// it, as `deny_all()` would, `spawn()` fails with
    /// [`AntigravityError::Config`](super::AntigravityError::Config) until
    /// `policy::allow(BuiltinTool::Schedule)` says that it may run.
    Schedule,
    /// Finish with structured output (`finish`).
    Finish,
}

/// The [wire name](BuiltinTool::wire_name), so a [`policy`](super::policy)
/// can name the tool: `policy::deny(BuiltinTool::RunCommand)`.
impl From<BuiltinTool> for String {
    fn from(tool: BuiltinTool) -> Self {
        tool.wire_name().to_string()
    }
}

impl BuiltinTool {
    /// The harness wire name (used in step updates and policy targets).
    #[must_use]
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::ListDir => "list_directory",
            Self::SearchDir => "search_directory",
            Self::FindFile => "find_file",
            Self::ViewFile => "view_file",
            Self::CreateFile => "create_file",
            Self::EditFile => "edit_file",
            Self::RunCommand => "run_command",
            Self::AskQuestion => "ask_question",
            Self::InvokeSubagent => "invoke_subagent",
            Self::GenerateImage => "generate_image",
            Self::SearchWeb => "search_web",
            Self::ReadUrlContent => "read_url_content",
            Self::Schedule => "schedule",
            Self::Finish => "finish",
        }
    }

    /// All built-in tools but [`Schedule`](Self::Schedule), which starts
    /// turns nobody asked for and which no policy or hook can refuse. It is
    /// enabled by name only.
    #[must_use]
    pub fn all() -> Vec<Self> {
        vec![
            Self::ListDir,
            Self::SearchDir,
            Self::FindFile,
            Self::ViewFile,
            Self::CreateFile,
            Self::EditFile,
            Self::RunCommand,
            Self::AskQuestion,
            Self::InvokeSubagent,
            Self::GenerateImage,
            Self::SearchWeb,
            Self::ReadUrlContent,
            Self::Finish,
        ]
    }

    /// Tools that only read state (no writes, deletes, commands, or
    /// network egress). This is the default capability set.
    ///
    /// It deliberately diverges from the reference SDK's 0.1.18
    /// `read_only()`, which dropped `list_directory` / `search_directory`
    /// / `find_file` as deprecated (the harness still serves all three)
    /// and added `read_url_content` and `schedule`. Without the three
    /// local-exploration tools a read-only agent can open a file only by
    /// guessing its path; `read_url_content` is egress (see
    /// [`BuiltinTool::ReadUrlContent`]); and `schedule` starts turns nobody
    /// asked for (see [`BuiltinTool::Schedule`]).
    #[must_use]
    pub fn read_only() -> Vec<Self> {
        vec![
            Self::ListDir,
            Self::SearchDir,
            Self::FindFile,
            Self::ViewFile,
            Self::Finish,
        ]
    }

    /// Whether enabling this tool lets the agent mutate state or reach
    /// beyond read-only inspection. The spawn-time safety check asks for a
    /// policy or pre-tool hook beside such a tool, except
    /// [`Schedule`](Self::Schedule), which would not obey one.
    #[must_use]
    pub fn is_write_capable(self) -> bool {
        !Self::read_only().contains(&self)
    }
}

/// Which built-in harness tools the agent may use.
///
/// The default is the read-only set ([`BuiltinTool::read_only`]). Enabling
/// any write-capable tool but [`BuiltinTool::Schedule`] requires a policy or
/// pre-tool hook at spawn time (safety parity with the reference SDK).
///
/// The harness's `manage_task` builtin, which lists and stops background
/// commands and timers, is not selectable here: it comes with the tools
/// that start them, [`BuiltinTool::RunCommand`] and
/// [`BuiltinTool::Schedule`]. No policy or hook is asked about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    enabled: HashSet<BuiltinTool>,
    run_command: RunCommandOptions,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self::read_only()
    }
}

impl Capabilities {
    /// Only read-only built-ins (the default).
    #[must_use]
    pub fn read_only() -> Self {
        Self {
            enabled: BuiltinTool::read_only().into_iter().collect(),
            run_command: RunCommandOptions::default(),
        }
    }

    /// All built-ins, including shell access and file writes, but
    /// [`BuiltinTool::Schedule`]: no policy or hook can refuse its calls, so
    /// it is enabled by name only, with
    /// `Capabilities::all().enable(BuiltinTool::Schedule)`.
    #[must_use]
    pub fn all() -> Self {
        Self {
            enabled: BuiltinTool::all().into_iter().collect(),
            run_command: RunCommandOptions::default(),
        }
    }

    /// No built-ins at all (custom tools only).
    #[must_use]
    pub fn none() -> Self {
        Self {
            enabled: HashSet::new(),
            run_command: RunCommandOptions::default(),
        }
    }

    /// Enables one built-in tool.
    #[must_use]
    pub fn enable(mut self, tool: BuiltinTool) -> Self {
        self.enabled.insert(tool);
        self
    }

    /// Disables one built-in tool.
    #[must_use]
    pub fn disable(mut self, tool: BuiltinTool) -> Self {
        self.enabled.remove(&tool);
        self
    }

    /// Whether the given tool is enabled.
    #[must_use]
    pub fn is_enabled(&self, tool: BuiltinTool) -> bool {
        self.enabled.contains(&tool)
    }

    /// Whether any write-capable built-in is enabled.
    #[must_use]
    pub fn has_write_tools(&self) -> bool {
        self.enabled.iter().any(|t| t.is_write_capable())
    }

    /// Whether any enabled built-in is one a policy or pre-tool hook should
    /// judge: write-capable, and one the harness asks about.
    pub(super) fn needs_a_gate(&self) -> bool {
        self.enabled
            .iter()
            .any(|&t| t.is_write_capable() && t != BuiltinTool::Schedule)
    }

    /// Sets the `run_command` builtin's timeout, daemon and sandbox options
    /// (the Python SDK's `run_command_config`). They apply only while
    /// [`BuiltinTool::RunCommand`] is enabled.
    #[must_use]
    pub fn with_run_command(mut self, options: RunCommandOptions) -> Self {
        self.run_command = options;
        self
    }

    /// The `run_command` options.
    #[must_use]
    pub fn run_command(&self) -> &RunCommandOptions {
        &self.run_command
    }

    /// Builds the harness `HarnessSideTools` flags. Every flag is written
    /// explicitly, disabled ones included: what an omitted flag means is
    /// the harness's call and has changed between revisions. Harness
    /// 0.1.18 treats omitted as off, but 0.1.10 exposed `manage_task` and
    /// `schedule` to every agent — including the default read-only one —
    /// because it had no flag for them at all.
    pub(crate) fn to_harness_side_tools(&self) -> protocol::HarnessSideTools {
        let on = |tool: BuiltinTool| Some(protocol::ToolToggle::new(self.is_enabled(tool)));
        protocol::HarnessSideTools {
            find: on(BuiltinTool::FindFile),
            run_command: Some(
                self.run_command
                    .to_wire(self.is_enabled(BuiltinTool::RunCommand)),
            ),
            // Depth, allow-list and `define_subagent` are the agent's or
            // the subagent's to fill in.
            subagents: Some(protocol::SubagentsConfig {
                enabled: self.is_enabled(BuiltinTool::InvokeSubagent),
                ..Default::default()
            }),
            user_questions: on(BuiltinTool::AskQuestion),
            file_edit: on(BuiltinTool::EditFile),
            view_file: on(BuiltinTool::ViewFile),
            write_to_file: on(BuiltinTool::CreateFile),
            grep_search: on(BuiltinTool::SearchDir),
            list_dir: on(BuiltinTool::ListDir),
            permissions: None,
            generate_image: on(BuiltinTool::GenerateImage),
            search_web: on(BuiltinTool::SearchWeb),
            read_url_content: on(BuiltinTool::ReadUrlContent),
            // Left to the harness default (off); tool search only applies
            // to tools declared with deferred loading, which this crate
            // never declares.
            tool_search_config: None,
            manage_task: Some(protocol::ToolToggle::new(
                self.is_enabled(BuiltinTool::RunCommand) || self.is_enabled(BuiltinTool::Schedule),
            )),
            schedule: on(BuiltinTool::Schedule),
            run_workflow: Some(protocol::ToolToggle::new(false)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_capabilities_are_read_only() {
        let caps = Capabilities::default();
        assert!(caps.is_enabled(BuiltinTool::ViewFile));
        assert!(caps.is_enabled(BuiltinTool::ListDir));
        assert!(caps.is_enabled(BuiltinTool::Finish));
        assert!(!caps.is_enabled(BuiltinTool::RunCommand));
        assert!(!caps.is_enabled(BuiltinTool::EditFile));
        assert!(!caps.is_enabled(BuiltinTool::InvokeSubagent));
        assert!(!caps.has_write_tools());
    }

    #[test]
    fn test_capabilities_enable_disable() {
        let caps = Capabilities::read_only()
            .enable(BuiltinTool::RunCommand)
            .disable(BuiltinTool::ViewFile);
        assert!(caps.is_enabled(BuiltinTool::RunCommand));
        assert!(!caps.is_enabled(BuiltinTool::ViewFile));
        assert!(caps.has_write_tools());
    }

    #[test]
    fn test_capabilities_all_and_none() {
        assert!(Capabilities::all().has_write_tools());
        assert!(!Capabilities::none().has_write_tools());
        assert!(!Capabilities::none().is_enabled(BuiltinTool::ViewFile));
    }

    #[test]
    fn test_harness_side_tools_flags_all_explicit() {
        let flags = Capabilities::read_only().to_harness_side_tools();
        // Read-only tools enabled...
        assert!(flags.view_file.unwrap().enabled);
        assert!(flags.list_dir.unwrap().enabled);
        assert!(flags.grep_search.unwrap().enabled);
        assert!(flags.find.unwrap().enabled);
        // ...write tools explicitly disabled (not omitted: the harness
        // defaults them to enabled).
        assert!(!flags.run_command.unwrap().enabled);
        assert!(!flags.file_edit.unwrap().enabled);
        assert!(!flags.write_to_file.unwrap().enabled);
        assert!(!flags.subagents.unwrap().enabled);
        assert!(!flags.generate_image.unwrap().enabled);
        assert!(!flags.search_web.unwrap().enabled);
        assert!(!flags.user_questions.unwrap().enabled);
        assert!(!flags.read_url_content.unwrap().enabled);
        assert!(!flags.manage_task.unwrap().enabled);
        assert!(!flags.schedule.unwrap().enabled);
        // `run_workflow` (0.1.23) is written, disabled, under every
        // capability set.
        assert!(!flags.run_workflow.unwrap().enabled);
        assert!(
            !Capabilities::all()
                .to_harness_side_tools()
                .run_workflow
                .unwrap()
                .enabled
        );
    }

    #[test]
    fn test_manage_task_comes_with_the_tools_that_start_tasks() {
        // Background commands and timers are both tasks, and the tool that
        // lists and stops them comes with either.
        for starter in [BuiltinTool::RunCommand, BuiltinTool::Schedule] {
            let with = Capabilities::none().enable(starter);
            let flags = with.to_harness_side_tools();
            assert!(flags.manage_task.unwrap().enabled, "{starter:?}");
        }
        let without = Capabilities::all().disable(BuiltinTool::RunCommand);
        assert!(!without.to_harness_side_tools().manage_task.unwrap().enabled);
    }

    #[test]
    fn test_schedule_is_enabled_by_name_only() {
        for set in [Capabilities::read_only(), Capabilities::all()] {
            assert!(!set.is_enabled(BuiltinTool::Schedule));
            let caps = set.enable(BuiltinTool::Schedule);
            assert!(caps.to_harness_side_tools().schedule.unwrap().enabled);
        }
        assert!(!BuiltinTool::all().contains(&BuiltinTool::Schedule));
        // More than reading, but nothing a policy could gate.
        let caps = Capabilities::read_only().enable(BuiltinTool::Schedule);
        assert!(caps.has_write_tools());
        assert!(!caps.needs_a_gate());
        assert!(caps.enable(BuiltinTool::RunCommand).needs_a_gate());
    }

    #[test]
    fn test_read_url_content_is_write_capable() {
        // Egress, like search_web — so enabling it trips the safety gate.
        assert!(BuiltinTool::ReadUrlContent.is_write_capable());
        assert!(!Capabilities::read_only().is_enabled(BuiltinTool::ReadUrlContent));
        let caps = Capabilities::none().enable(BuiltinTool::ReadUrlContent);
        assert!(caps.has_write_tools());
        assert!(
            caps.to_harness_side_tools()
                .read_url_content
                .unwrap()
                .enabled
        );
    }

    #[test]
    fn test_builtin_wire_names_match_reference_sdk() {
        // Values must match google.antigravity.types.BuiltinTools exactly.
        let expected = [
            (BuiltinTool::ListDir, "list_directory"),
            (BuiltinTool::SearchDir, "search_directory"),
            (BuiltinTool::FindFile, "find_file"),
            (BuiltinTool::ViewFile, "view_file"),
            (BuiltinTool::CreateFile, "create_file"),
            (BuiltinTool::EditFile, "edit_file"),
            (BuiltinTool::RunCommand, "run_command"),
            (BuiltinTool::AskQuestion, "ask_question"),
            (BuiltinTool::InvokeSubagent, "invoke_subagent"),
            (BuiltinTool::GenerateImage, "generate_image"),
            (BuiltinTool::SearchWeb, "search_web"),
            (BuiltinTool::ReadUrlContent, "read_url_content"),
            (BuiltinTool::Schedule, "schedule"),
            (BuiltinTool::Finish, "finish"),
        ];
        // All of them but `schedule`, which is enabled by name only.
        assert_eq!(expected.len(), BuiltinTool::all().len() + 1);
        for (tool, name) in expected {
            assert_eq!(tool.wire_name(), name);
            assert_eq!(String::from(tool), name);
        }
    }
}
