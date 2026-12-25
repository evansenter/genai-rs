use super::*;
use crate::antigravity::{AntigravityAgent, Capabilities, policy};

fn refusal(builder: AgentBuilder) -> Option<String> {
    let dispatcher = ToolDispatcher::new(&builder.tools, &builder.tool_services);
    builder.validate(&dispatcher).err().map(|e| e.to_string())
}

fn with(rule: Policy) -> AgentBuilder {
    AntigravityAgent::builder()
        .with_capabilities(Capabilities::all())
        .with_max_subagent_depth(1)
        .add_mcp_server(McpServer::stdio("uvx", ["mcp-server-git"]).with_name("git"))
        .add_tool(LookUp)
        .add_policy(rule)
}

struct LookUp;

impl crate::CallableFunction for LookUp {
    fn declaration(&self) -> crate::FunctionDeclaration {
        crate::FunctionDeclaration::builder("look_up_order").build()
    }

    fn call(&self, _args: serde_json::Value) -> crate::FunctionFuture<'_> {
        Box::pin(async { Ok(serde_json::Value::Null) })
    }
}

#[test]
fn test_a_rule_for_a_misspelled_tool_is_refused_with_the_name_meant() {
    for (target, meant) in [
        ("run_comand", "run_command"),
        ("RunCommand", "run_command"),
        ("view", "view_file"),
        ("lookup_order", "look_up_order"),
        ("mcp_gti_*", "mcp_git_*"),
        // The model's names for two builtins.
        ("grep_search", "search_directory"),
        ("write_to_file", "create_file"),
    ] {
        let Some(message) = refusal(with(policy::deny(target))) else {
            panic!("{target} was accepted");
        };
        assert!(message.contains(&format!("'{target}'")), "{message}");
        assert!(message.contains(".unlisted()"), "{message}");
        assert!(
            message.contains(&format!("Did you mean {meant}")),
            "{target}: {message}"
        );
    }
    let message = refusal(with(policy::allow("zzzzqqqq"))).expect("refused");
    assert!(message.contains("No tool has a similar name."), "{message}");
}

#[test]
fn test_a_rule_for_a_tool_the_agent_could_have_is_taken() {
    let builtins = BuiltinTool::all().into_iter().map(BuiltinTool::wire_name);
    let others = [
        "*",
        "mcp_*",
        "mcp_git_*",
        "mcp_git_status",
        "look_up_order",
        "start_subagent",
    ];
    for target in builtins.chain(COMPANIONS).chain(others) {
        assert_eq!(refusal(with(policy::deny(target))), None, "{target}");
    }
    assert_eq!(refusal(with(policy::deny(BuiltinTool::ViewFile))), None);
    assert_eq!(refusal(with(policy::auto())), None);
    // A builtin the agent does not enable is still one.
    let read_only = AntigravityAgent::builder().add_policy(policy::deny("run_command"));
    assert_eq!(refusal(read_only), None);
}

#[test]
fn test_a_wildcard_that_matches_nothing_is_refused_even_unlisted() {
    for target in ["file_*", "*_file", "mcp_git*", "mcp__*", "run_*command"] {
        for rule in [policy::deny(target), policy::deny(target).unlisted()] {
            let Some(message) = refusal(with(rule)) else {
                panic!("{target} was accepted");
            };
            assert!(message.contains("matches nothing"), "{message}");
        }
    }
}

#[test]
fn test_an_unlisted_rule_is_taken_as_it_is() {
    for target in ["tool_of_a_newer_harness", "mcp_later_*", "mcp_later_tool"] {
        assert!(refusal(with(policy::deny(target))).is_some(), "{target}");
        assert_eq!(refusal(with(policy::deny(target).unlisted())), None);
    }
}
