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
        "schedule",
        "list_resources",
        "read_resource",
        "*",
        "mcp_*",
        "mcp_git_*",
        "mcp_git_status",
        "look_up_order",
        "start_subagent",
    ];
    for target in builtins.chain(others) {
        assert_eq!(refusal(with(policy::deny(target))), None, "{target}");
    }
    assert_eq!(refusal(with(policy::deny(BuiltinTool::ViewFile))), None);
    assert_eq!(refusal(with(policy::auto())), None);
    // A builtin the agent does not enable is still one.
    let read_only = AntigravityAgent::builder().add_policy(policy::deny("run_command"));
    assert_eq!(refusal(read_only), None);
}

#[test]
fn test_a_rule_for_a_tool_the_harness_never_asks_about_says_what_to_do_instead() {
    for (target, instead) in [
        ("call_mcp_tool", "mcp_<server>_*"),
        ("define_subagent", "with_define_subagent_tool"),
        ("list_skills", "add_inline_skill"),
        ("lookup_skill", "SubagentSkills::none()"),
        ("lookup_skills", "add_skills_path"),
        ("manage_subagents", "BuiltinTool::InvokeSubagent"),
        ("manage_task", "BuiltinTool::RunCommand"),
        ("run_workflow", "never enables"),
        ("send_message", "BuiltinTool::InvokeSubagent"),
    ] {
        // `.unlisted()` is for names this client does not know.
        for rule in [
            policy::deny(target),
            policy::allow(target),
            policy::deny(target).unlisted(),
        ] {
            let message = refusal(with(rule)).unwrap_or_else(|| panic!("{target} was accepted"));
            assert!(message.contains(&format!("'{target}'")), "{message}");
            assert!(message.contains("does not ask"), "{message}");
            assert!(message.contains(instead), "{target}: {message}");
        }
    }
    // A custom tool of the same name is one the harness asks about.
    struct SendMessage;
    impl crate::CallableFunction for SendMessage {
        fn declaration(&self) -> crate::FunctionDeclaration {
            crate::FunctionDeclaration::builder("send_message").build()
        }
        fn call(&self, _args: serde_json::Value) -> crate::FunctionFuture<'_> {
            Box::pin(async { Ok(serde_json::Value::Null) })
        }
    }
    let own = AntigravityAgent::builder()
        .add_tool(SendMessage)
        .add_policy(policy::deny("send_message"));
    assert_eq!(refusal(own), None);
}

#[test]
fn test_schedule_is_refused_beside_a_policy_that_would_judge_it() {
    let on_the_agent = |builder: AgentBuilder| {
        builder.with_capabilities(Capabilities::none().enable(BuiltinTool::Schedule))
    };
    let on_a_subagent = |builder: AgentBuilder| {
        builder
            .with_capabilities(Capabilities::none().enable(BuiltinTool::InvokeSubagent))
            .add_subagent(
                crate::antigravity::Subagent::new("clock")
                    .with_capabilities(Capabilities::none().enable(BuiltinTool::Schedule)),
            )
    };
    let allow = || policy::allow(BuiltinTool::Schedule);
    let refused = [
        vec![policy::deny_all()],
        vec![policy::confirm("*")],
        vec![policy::ask_user("*", |_, _| true)],
        vec![policy::allow_all().when(|_| true)],
        vec![policy::deny_all().when(|_| false), policy::allow_all()],
        vec![policy::deny("schedule"), policy::allow_all()],
        vec![policy::deny("schedule"), allow()],
        vec![allow().when(|_| true)],
        vec![policy::deny("schedule").when(|_| false), allow()],
        vec![policy::auto()],
        vec![policy::allow_all(), policy::auto()],
    ];
    let accepted = [
        vec![allow()],
        vec![policy::deny_all(), allow()],
        vec![policy::deny_all().when(|_| true), allow()],
        vec![policy::allow_all()],
        vec![policy::allow_all(), policy::auto(), allow()],
        // Rules for other tools say nothing about this one.
        vec![policy::deny("run_command"), policy::deny("mcp_*")],
    ];
    let build = |rules: Vec<Policy>| {
        rules
            .into_iter()
            .fold(AntigravityAgent::builder(), AgentBuilder::add_policy)
    };
    for rules in refused {
        let shown = format!("{rules:?}");
        for (builder, owner) in [
            (on_the_agent(build(rules.clone())), "the agent"),
            (on_a_subagent(build(rules.clone())), "subagent 'clock'"),
        ] {
            let message = refusal(builder).unwrap_or_else(|| panic!("accepted {shown}"));
            for part in [
                owner,
                "does not ask",
                "manage_task",
                "policy::allow(BuiltinTool::Schedule)",
            ] {
                assert!(message.contains(part), "{shown}: {message}");
            }
        }
        // Without the builtin there is nothing to refuse.
        assert_eq!(refusal(build(rules)), None, "{shown}");
    }
    for rules in accepted {
        let shown = format!("{rules:?}");
        assert_eq!(refusal(on_the_agent(build(rules.clone()))), None, "{shown}");
        assert_eq!(refusal(on_a_subagent(build(rules))), None, "{shown}");
    }
}

#[test]
fn test_schedule_alone_asks_for_no_policy_or_hook() {
    let with = |capabilities: Capabilities| {
        refusal(AntigravityAgent::builder().with_capabilities(capabilities))
    };
    let timers = Capabilities::read_only().enable(BuiltinTool::Schedule);
    assert_eq!(with(timers.clone()), None);
    let message = with(timers.enable(BuiltinTool::EditFile)).expect("edit_file needs a gate");
    assert!(message.contains("safety policy"), "{message}");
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
