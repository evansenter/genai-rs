//! Spawn-time validation of an [`AgentBuilder`].

use std::collections::HashSet;

use super::AgentBuilder;
use crate::antigravity::process::API_KEY_ENV_VARS;
use crate::antigravity::tools::ToolDispatcher;
use crate::antigravity::{
    AgentBehavior, AntigravityError, Budget, BuiltinTool, Capabilities, McpServer, Policy,
    PolicyDecision, SessionContinuation,
};

/// A configuration error.
fn config(message: impl Into<String>) -> AntigravityError {
    AntigravityError::Config(message.into())
}

/// The first harness that holds a subagent's own tool calls to the agent's
/// gates (D-078).
const SUBAGENTS_GATED_SINCE: [u64; 3] = [0, 1, 24];

/// Whether `version` is known to come before [`SUBAGENTS_GATED_SINCE`],
/// going by its leading `X.Y.Z`: a suffix (`0.1.23.post1`, `0.1.23rc1`)
/// does not change the line it belongs to. False for a version that does not
/// start with three dotted numbers, which says nothing either way.
pub(super) fn lets_subagents_loose(version: &str) -> bool {
    let mut parts = version.splitn(3, '.');
    let mut next = || {
        let part = parts.next()?;
        let digits = part.find(|c: char| !c.is_ascii_digit());
        part[..digits.unwrap_or(part.len())].parse::<u64>().ok()
    };
    let (Some(major), Some(minor), Some(patch)) = (next(), next(), next()) else {
        return false;
    };
    [major, minor, patch] < SUBAGENTS_GATED_SINCE
}

impl AgentBuilder {
    /// Refuses an agent that offers subagents beside a gate when the
    /// harness is known to be too old to hold them to it: they would run
    /// past it, with nothing but a version warning to say so. An unknown
    /// version is let through, as everywhere else.
    pub(super) fn refuse_subagents_an_old_harness_lets_loose(
        &self,
        harness_version: Option<&str>,
    ) -> Result<(), AntigravityError> {
        let Some(version) = harness_version.filter(|v| lets_subagents_loose(v)) else {
            return Ok(());
        };
        if !self.capabilities.is_enabled(BuiltinTool::InvokeSubagent)
            && !self.options.define_subagent_tool
        {
            return Ok(());
        }
        // A policy set that only allows refuses nothing, so there is
        // nothing for a subagent to get around.
        let refusing_policy = self
            .policies
            .iter()
            .any(|p| !p.is_auto() && p.decision() != PolicyDecision::Allow);
        let gates: Vec<&str> = [
            (self.pre_tool.is_some(), "a pre-tool hook (on_pre_tool)"),
            (refusing_policy, "a deny or confirm policy (add_policy)"),
            (
                self.policies.iter().any(Policy::is_auto),
                "the auto policy (policy::auto)",
            ),
            (
                self.contains_workspaces(),
                "workspace containment (on by default with a workspace)",
            ),
        ]
        .into_iter()
        .filter_map(|(set, gate)| set.then_some(gate))
        .collect();
        if gates.is_empty() {
            return Ok(());
        }
        let [major, minor, patch] = SUBAGENTS_GATED_SINCE;
        Err(config(format!(
            "the harness is google-antigravity {version}, where subagents bypass this agent's \
             gates: {}. Harness {major}.{minor}.{patch} holds them to all of these: install it \
             with `pip install google-antigravity=={}`, or remove the gates or the subagent tools",
            gates.join(", "),
            crate::antigravity::SUPPORTED_HARNESS_VERSION
        )))
    }

    /// Everything `spawn()` checks before it starts a harness: errors for
    /// configurations that cannot work or would be unsafe, `warn!`s for the
    /// likeliest harmless misconfigurations.
    pub(super) fn validate(&self, dispatcher: &ToolDispatcher) -> Result<(), AntigravityError> {
        // An explicit containment opt-in that can't be honored is an error,
        // not a warning: without a workspace the harness has nothing to
        // confine to, and the agent could read any file.
        if self.workspace_containment == Some(true) && self.workspaces.is_empty() {
            return Err(AntigravityError::Config(
                "with_workspace_containment(true) needs a workspace: add one with \
                 `.add_workspace(..)`, or drop the call to run unconfined"
                    .to_string(),
            ));
        }
        // Safety parity with the reference SDK: refuse to run write-capable
        // agents with no policy and no pre-tool hook. `schedule` alone asks
        // for neither, since it would obey neither.
        if (self.capabilities.needs_a_gate() || !self.mcp_servers.is_empty())
            && self.policies.is_empty()
            && self.pre_tool.is_none()
        {
            return Err(AntigravityError::Config(
                "write-capable built-in tools or MCP servers are enabled without a safety \
                 policy. Add `.add_policy(policy::allow_all())` to approve all tool calls, \
                 `.add_policy(policy::deny_all())` plus specific `policy::allow(..)` rules \
                 to selectively allow tools, or an `.on_pre_tool(..)` hook."
                    .to_string(),
            ));
        }
        if self.model.is_some() && self.api_key().is_none() {
            return Err(AntigravityError::Config(
                "a model is configured without an API key; call with_api_key(..) with a \
                 non-empty key"
                    .to_string(),
            ));
        }
        if self.gemini_base_url.is_some() && self.api_key().is_none() {
            return Err(AntigravityError::Config(
                "with_gemini_base_url(..) needs with_api_key(..) with a non-empty key: \
                 without one the harness sends its environment's GEMINI_API_KEY to the \
                 custom host"
                    .to_string(),
            ));
        }
        if let Some(setter) = self.options.needs_model_config()
            && self.api_key().is_none()
        {
            return Err(config(format!(
                "{setter}(..) needs with_api_key(..) with a non-empty key: model options \
                 travel in the model config, which is sent only with a key"
            )));
        }
        if self
            .gemini_base_url
            .as_ref()
            .and(
                API_KEY_ENV_VARS
                    .iter()
                    .find(|var| self.options.harness_env.contains_key(**var)),
            )
            .is_some()
        {
            return Err(config(
                "add_harness_env(..) sets an API key variable while with_gemini_base_url(..) \
                 is set; the harness would send it to the custom host",
            ));
        }
        self.validate_policy_targets(dispatcher)?;
        self.validate_schedule()?;
        self.validate_options()?;
        if let Some(trigger) = self.triggers.iter().find(|t| t.interval.is_zero()) {
            return Err(AntigravityError::Config(format!(
                "trigger '{}' has a zero interval; trigger intervals must be non-zero",
                trigger.message
            )));
        }
        if self.triggers.iter().any(|t| t.message.is_empty()) {
            return Err(config(
                "add_trigger(..) has an empty message, on which the harness would end the session",
            ));
        }
        // The likeliest first-time misconfiguration: with the builtin
        // disabled the hook never runs, which would read as an agent that
        // chose not to ask. A subagent may be the one that asks.
        let asks = |capabilities: &Capabilities| capabilities.is_enabled(BuiltinTool::AskQuestion);
        if self.questions.is_some()
            && !asks(&self.capabilities)
            && !self.subagents.iter().any(|s| asks(s.capabilities()))
        {
            return Err(config(
                "on_questions(..) needs the ask_question builtin, without which the hook never \
                 runs: enable it with \
                 with_capabilities(Capabilities::read_only().enable(BuiltinTool::AskQuestion))",
            ));
        }
        // One layer down (reference-SDK parity), and only a warning: the
        // tool is declared, but the default autonomous prompt tells the
        // model nobody will answer, so it asks in prose instead.
        if self.capabilities.is_enabled(BuiltinTool::AskQuestion)
            && self.agent_behavior != Some(AgentBehavior::Interactive)
        {
            tracing::warn!(
                "BuiltinTool::AskQuestion is enabled but agent behavior is not Interactive - \
                 the harness's autonomous prompt tells the model the user will not respond, \
                 so it rarely calls ask_question. Add \
                 .with_agent_behavior(AgentBehavior::Interactive)."
            );
        }
        self.validate_subagents(dispatcher)
    }

    /// Subagent validation: unique names, and every referenced custom tool
    /// registered on the parent (the harness dispatches subagent custom-tool
    /// calls through the parent's registry).
    fn validate_subagents(&self, dispatcher: &ToolDispatcher) -> Result<(), AntigravityError> {
        let declared: HashSet<String> = dispatcher
            .harness_declarations()
            .into_iter()
            .filter_map(|tool| tool.name)
            .collect();
        let mut subagent_names = HashSet::new();
        for subagent in &self.subagents {
            if !subagent_names.insert(subagent.name().to_string()) {
                return Err(AntigravityError::Config(format!(
                    "duplicate subagent name '{}'; subagent names must be unique",
                    subagent.name()
                )));
            }
            if let Some(missing) = subagent
                .tool_names()
                .iter()
                .find(|name| !declared.contains(name.as_str()))
            {
                return Err(AntigravityError::Config(format!(
                    "subagent '{}' references custom tool '{missing}' which is not \
                     registered on the agent; custom tools used by subagents must also \
                     be added via add_tool(..) or add_tool_service(..)",
                    subagent.name()
                )));
            }
        }
        let invokes = self.capabilities.is_enabled(BuiltinTool::InvokeSubagent);
        if !self.subagents.is_empty() && !invokes {
            return Err(config(
                "add_subagent(..) needs the invoke_subagent builtin, without which the agent \
                 cannot delegate: enable it with \
                 with_capabilities(Capabilities::read_only().enable(BuiltinTool::InvokeSubagent))",
            ));
        }
        if !invokes
            && let Some(setter) = [
                (
                    self.options.max_subagent_depth.is_some(),
                    "with_max_subagent_depth",
                ),
                (
                    self.options.allowed_subagents.is_some(),
                    "with_allowed_subagents",
                ),
            ]
            .into_iter()
            .find_map(|(set, setter)| set.then_some(setter))
        {
            return Err(config(format!(
                "{setter}(..) needs the invoke_subagent builtin: enable \
                 BuiltinTool::InvokeSubagent in with_capabilities(..)"
            )));
        }
        if self.options.max_subagent_depth == Some(0) {
            return Err(config("with_max_subagent_depth(..) must be at least 1"));
        }
        if !self.nests_subagents()
            && let Some(nesting) = self
                .subagents
                .iter()
                .find(|s| s.capabilities().is_enabled(BuiltinTool::InvokeSubagent))
        {
            return Err(config(format!(
                "subagent '{}' enables invoke_subagent, but the agent allows one level of \
                 subagents: set with_max_subagent_depth(2) or more, or take the builtin from the \
                 subagent",
                nesting.name()
            )));
        }
        let lists = std::iter::once(("the agent", self.options.allowed_subagents.as_deref()))
            .chain(
                self.subagents
                    .iter()
                    .map(|s| (s.name(), s.allowed_subagents())),
            );
        for (owner, allowed) in lists {
            if let Some(unknown) = allowed
                .unwrap_or_default()
                .iter()
                .find(|name| !subagent_names.contains(name.as_str()))
            {
                return Err(config(format!(
                    "allowed subagents of {owner} name '{unknown}', which is not a subagent \
                     added with add_subagent(..)"
                )));
            }
        }
        Ok(())
    }

    /// Range and combination checks on the harness options (the Python
    /// SDK's pydantic validators, where the harness has the same limits).
    fn validate_options(&self) -> Result<(), AntigravityError> {
        let options = &self.options;
        if let Some(cap) = options.budget.as_ref().and_then(Budget::zero_cap) {
            return Err(config(format!("Budget {cap} must be at least 1")));
        }
        if options.max_output_tokens == Some(0) {
            return Err(config("with_max_output_tokens(..) must be at least 1"));
        }
        if options.compaction_threshold == Some(0) {
            return Err(config("with_compaction_threshold(..) must be at least 1"));
        }
        if options
            .mcp_max_output_bytes
            .is_some_and(|bytes| bytes == 0 || i32::try_from(bytes).is_err())
        {
            return Err(config(
                "with_mcp_max_output_bytes(..) must be between 1 and i32::MAX",
            ));
        }
        if options
            .tool_output_truncation
            .is_some_and(|tokens| i32::try_from(tokens).is_err())
        {
            return Err(config(
                "with_tool_output_truncation(..) must be at most i32::MAX",
            ));
        }
        if !options.inline_skills.is_empty() && !self.skills_paths.is_empty() {
            return Err(config(
                "add_inline_skill(..) and add_skills_path(..) cannot be combined: the harness \
                 takes skills from one source or the other",
            ));
        }
        let mut skill_names = HashSet::new();
        if let Some(duplicate) = options
            .inline_skills
            .iter()
            .find(|skill| !skill_names.insert(skill.name()))
        {
            return Err(config(format!(
                "duplicate inline skill name '{}'; skill names must be unique",
                duplicate.name()
            )));
        }
        if self.policies.iter().filter(|p| p.is_auto()).count() > 1 {
            return Err(config("at most one policy::auto() rule may be added"));
        }
        for (short, long) in overlapping_mcp_servers(self.mcp_servers.iter().map(McpServer::name)) {
            tracing::warn!(
                "MCP servers '{short}' and '{long}': a rule naming a tool as \
                 mcp_{short}_<tool> can also match a tool of '{long}' (tool \
                 names are read the same both ways). Server-wide rules \
                 (mcp_{short}_*) match on the server and are not affected; \
                 rename a server to rule this out."
            );
        }
        if options.session_continuation == Some(SessionContinuation::Resume)
            && self.conversation_id.is_none()
        {
            return Err(config(
                "SessionContinuation::Resume needs with_conversation_id(..)",
            ));
        }
        if options.session_continuation == Some(SessionContinuation::Resume)
            && self.save_dir.is_none()
        {
            return Err(config(
                "SessionContinuation::Resume needs with_save_dir(..), the directory the \
                 conversation was saved in",
            ));
        }
        Ok(())
    }
}

/// Pairs of MCP server names where the first, followed by `_`, starts the
/// second (`git`, `git_admin`): their `mcp_<server>_<tool>` names overlap.
pub(super) fn overlapping_mcp_servers<'a>(
    names: impl Iterator<Item = &'a str> + Clone,
) -> Vec<(&'a str, &'a str)> {
    names
        .clone()
        .flat_map(|short| {
            names
                .clone()
                .filter(move |long| {
                    long.strip_prefix(short)
                        .is_some_and(|rest| rest.starts_with('_'))
                })
                .map(move |long| (short, long))
        })
        .collect()
}
