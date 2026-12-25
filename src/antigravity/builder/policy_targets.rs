//! Checks at spawn time that every policy rule names a tool the agent could
//! have and the harness asks about: a rule for a misspelled name, or for a
//! tool the harness runs unasked, would never match, and a deny that never
//! matches protects nothing.

use super::AgentBuilder;
use crate::antigravity::hook_mapping::RESOURCE_TOOLS;
use crate::antigravity::policies::PolicyEngine;
use crate::antigravity::tools::ToolDispatcher;
use crate::antigravity::{AntigravityError, BuiltinTool, Capabilities, McpServer, Policy};

/// Tools the harness never asks about under the name the model calls, and
/// what to do instead of naming them in a rule. `schedule` is not here: a
/// rule may allow it, which [`AgentBuilder::validate_schedule`] asks for.
const NEVER_ASKED: [(&str, &str); 9] = [
    (
        "call_mcp_tool",
        "It asks about the MCP tool being called, under that tool's own name: target \
         mcp_<server>_<tool>, mcp_<server>_* or mcp_*",
    ),
    ("define_subagent", DEFINE_SUBAGENT),
    ("list_skills", SKILLS),
    ("lookup_skill", SKILLS),
    ("lookup_skills", SKILLS),
    ("manage_subagents", SUBAGENTS),
    (
        "manage_task",
        "It runs the tool unasked, whatever the policies say. The tool comes with \
         BuiltinTool::RunCommand and BuiltinTool::Schedule: leave both disabled to be without it, \
         and drop the rule",
    ),
    (
        "run_workflow",
        "This client never enables the tool, so there is nothing to judge: drop the rule",
    ),
    ("send_message", SUBAGENTS),
];

const DEFINE_SUBAGENT: &str = "It runs the tool unasked, whatever the policies say. The tool is \
     offered only after with_define_subagent_tool(true): leave that out to be without it, and drop \
     the rule";
const SKILLS: &str = "It runs the tool unasked, whatever the policies say. The tool comes with \
     skills: add none (add_inline_skill, add_skills_path) to be without it, or keep them from a \
     subagent with SubagentSkills::none(), and drop the rule";
const SUBAGENTS: &str = "It runs the tool unasked, whatever the policies say. The tool comes with \
     BuiltinTool::InvokeSubagent: leave that disabled to be without it, and drop the rule";

/// Builtins the model knows by another name, which is the one a model's
/// request or a trace shows.
const MODEL_NAMES: [(&str, BuiltinTool); 5] = [
    ("find_by_name", BuiltinTool::FindFile),
    ("grep_search", BuiltinTool::SearchDir),
    ("list_dir", BuiltinTool::ListDir),
    ("replace_file_content", BuiltinTool::EditFile),
    ("write_to_file", BuiltinTool::CreateFile),
];

/// How many names an error suggests.
const SUGGESTIONS: usize = 3;

impl AgentBuilder {
    /// Refuses a rule whose target is no tool of this agent's, or one the
    /// harness never asks about.
    pub(super) fn validate_policy_targets(
        &self,
        dispatcher: &ToolDispatcher,
    ) -> Result<(), AntigravityError> {
        let mut known: Vec<String> = BuiltinTool::all()
            .into_iter()
            .chain([BuiltinTool::Schedule])
            .map(BuiltinTool::wire_name)
            .chain(RESOURCE_TOOLS)
            .map(str::to_owned)
            .collect();
        known.extend(
            dispatcher
                .harness_declarations()
                .into_iter()
                .filter_map(|tool| tool.name),
        );
        let servers: Vec<&str> = self.mcp_servers.iter().map(McpServer::name).collect();
        for policy in &self.policies {
            check(policy, &known, &servers)?;
        }
        Ok(())
    }

    /// Who has [`BuiltinTool::Schedule`], if anyone: the agent, or a
    /// subagent.
    pub(super) fn schedule_owner(&self) -> Option<String> {
        let schedules =
            |capabilities: &Capabilities| capabilities.is_enabled(BuiltinTool::Schedule);
        if schedules(&self.capabilities) {
            return Some("the agent".to_string());
        }
        let subagent = self
            .subagents
            .iter()
            .find(|s| schedules(s.capabilities()))?;
        Some(format!("subagent '{}'", subagent.name()))
    }

    /// Refuses [`BuiltinTool::Schedule`] beside a policy that would judge
    /// it. The harness runs `schedule`, and the `manage_task` that comes with
    /// it, without asking, so the policy would not hold. No rule can name
    /// `manage_task`, so one check on `schedule` speaks for both.
    pub(super) fn validate_schedule(&self) -> Result<(), AntigravityError> {
        let Some(owner) = self.schedule_owner() else {
            return Ok(());
        };
        let engine = PolicyEngine::new(self.policies.clone());
        let Some(rule) = engine.would_judge(BuiltinTool::Schedule.wire_name()) else {
            return Ok(());
        };
        Err(AntigravityError::Config(format!(
            "{owner} has BuiltinTool::Schedule, and policy '{}' would judge its calls, but the \
             harness does not ask about them: it runs schedule, and the manage_task that comes \
             with it, whatever the policies say. Leave the builtin disabled, or let the agent set \
             any timer it likes with .add_policy(policy::allow(BuiltinTool::Schedule)) as the only \
             rule for that tool",
            rule.label()
        )))
    }
}

fn check(policy: &Policy, known: &[String], servers: &[&str]) -> Result<(), AntigravityError> {
    let target = policy.target();
    let scope = policy.server_scope();
    if target.contains('*') && target != "*" && scope.is_none() {
        return Err(AntigravityError::Config(format!(
            "policy target '{target}' uses '*' in a way that matches nothing: a rule names one \
             tool, every tool of an MCP server (mcp_<server>_*), every MCP tool (mcp_*) or every \
             tool (*)"
        )));
    }
    let listed = match scope {
        Some(server) => server.is_none_or(|server| servers.contains(&server)),
        None => {
            target == "*"
                || known.iter().any(|name| name == target)
                || servers.iter().any(|server| is_tool_of(target, server))
        }
    };
    if listed {
        return Ok(());
    }
    // Not even an unlisted rule: the name is known, and never asked about.
    if let Some((_, instead)) = NEVER_ASKED.iter().find(|(name, _)| *name == target) {
        return Err(AntigravityError::Config(format!(
            "policy target '{target}' would never match: the harness does not ask about that \
             tool by this name. {instead}"
        )));
    }
    if policy.is_unlisted() {
        return Ok(());
    }
    let every_server = servers.iter().map(|server| format!("mcp_{server}_*"));
    let candidates: Vec<String> = known.iter().cloned().chain(every_server).collect();
    let same_tool = MODEL_NAMES
        .iter()
        .find(|(name, _)| *name == target)
        .map(|(_, tool)| vec![tool.wire_name()]);
    let closest = same_tool.unwrap_or_else(|| closest(target, &candidates));
    let advice = if closest.is_empty() {
        "No tool has a similar name.".to_string()
    } else {
        format!("Did you mean {}?", closest.join(", "))
    };
    Err(AntigravityError::Config(format!(
        "policy target '{target}' is not a builtin tool, a custom tool of this agent or a tool of \
         its MCP servers, so the rule would never match. {advice} To keep the rule, for a tool \
         this client does not know, add .unlisted() to it"
    )))
}

/// Whether `target` is `mcp_<server>_<tool>`.
fn is_tool_of(target: &str, server: &str) -> bool {
    target
        .strip_prefix("mcp_")
        .and_then(|rest| rest.strip_prefix(server))
        .and_then(|rest| rest.strip_prefix('_'))
        .is_some_and(|tool| !tool.is_empty())
}

/// The names a misspelled `target` most likely meant, the closest first:
/// those a few edits away, and those that contain it or that it contains.
fn closest<'a>(target: &str, names: &'a [String]) -> Vec<&'a str> {
    let wanted = letters(target);
    let mut near: Vec<(usize, &str)> = names
        .iter()
        .filter_map(|name| {
            let letters = letters(name);
            let distance = distance(&wanted, &letters);
            let contained = wanted.len() >= 3
                && letters.len() >= 3
                && (contains(&letters, &wanted) || contains(&wanted, &letters));
            (contained || distance * 3 <= wanted.len().max(3)).then_some((distance, name.as_str()))
        })
        .collect();
    near.sort_unstable();
    near.into_iter()
        .take(SUGGESTIONS)
        .map(|(_, name)| name)
        .collect()
}

/// A name's letters and digits in lower case, so that `RunCommand` and
/// `run-command` are both `run_command`.
fn letters(name: &str) -> Vec<char> {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn contains(name: &[char], part: &[char]) -> bool {
    name.windows(part.len()).any(|window| window == part)
}

/// How many single-letter edits turn `a` into `b` (Levenshtein).
fn distance(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diagonal = std::mem::replace(&mut row[0], i + 1);
        for (j, y) in b.iter().enumerate() {
            let substituted = diagonal + usize::from(x != y);
            diagonal = row[j + 1];
            row[j + 1] = substituted.min(diagonal + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

#[cfg(test)]
#[path = "policy_targets_tests.rs"]
mod tests;
