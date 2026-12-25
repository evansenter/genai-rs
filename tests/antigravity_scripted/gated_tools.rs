//! Which of the harness's tools it asks this client about, and under which
//! name, held against what `spawn()` takes as a policy's target; and
//! server-wide MCP rules over the tools that read a server's resources.

use super::*;
use genai_rs::antigravity::{AgentBehavior, InlineSkill, McpServer};

/// A stdio MCP server, run by `python3 -c` with its name as the argument:
/// one tool, `alpha`, and one resource, `x://<name>`, whose text is
/// `content-of-<name>`.
const RESOURCE_SERVER: &str = r#"
import json, sys
name = sys.argv[1]
for line in sys.stdin:
    try:
        request = json.loads(line)
    except ValueError:
        continue
    if "id" not in request:
        continue
    method = request.get("method")
    if method == "initialize":
        result = {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}, "resources": {}},
                  "serverInfo": {"name": name, "version": "0"}}
    elif method == "tools/list":
        result = {"tools": [{"name": "alpha", "description": "Answers.",
                             "inputSchema": {"type": "object", "properties": {}}}]}
    elif method == "tools/call":
        result = {"content": [{"type": "text", "text": "called " + name}], "isError": False}
    elif method == "resources/list":
        result = {"resources": [{"uri": "x://" + name, "name": "listed-" + name}]}
    elif method == "resources/read":
        result = {"contents": [{"uri": "x://" + name, "mimeType": "text/plain",
                                "text": "content-of-" + name}]}
    else:
        result = {}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}) + "\n")
    sys.stdout.flush()
"#;

fn resource_server(name: &str) -> McpServer {
    McpServer::stdio("python3", ["-c", RESOURCE_SERVER, name]).with_name(name)
}

/// A call as the model makes it, with the two labels every tool requires.
fn labelled(tool: &str, mut args: Value) -> ModelTurn {
    args["toolSummary"] = json!("Probe");
    args["toolAction"] = json!("Probing");
    ModelTurn::call(tool, args)
}

/// Whether `spawn()` takes a policy for `target`: past its checks it looks
/// for the harness, which is not there.
async fn takes_a_rule_for(target: &str) -> bool {
    let spawned = AntigravityAgent::builder()
        .with_harness_path("/no/such/harness-7601")
        .add_mcp_server(resource_server("widgets"))
        .add_policy(policy::deny(target))
        .spawn()
        .await;
    match spawned.map(|_| ()) {
        Err(AntigravityError::Config(message)) => {
            assert!(message.contains(target), "{message}");
            false
        }
        Err(AntigravityError::HarnessNotFound { .. }) => true,
        other => panic!("{target}: {other:?}"),
    }
}

/// Every tool the harness declares is called once, under a hook that denies
/// everything. A tool added to the harness, or one it starts or stops asking
/// about, fails here: bring `builder/policy_targets.rs`, the `policy` module's
/// "Tools no rule reaches" and the guide up to date.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_rule_may_name_exactly_the_tools_the_harness_asks_about() {
    let workspace = scratch_dir("agy-scripted-gated");
    let file = write_file(&workspace, "a.txt", "gated-7602");
    let dir = workspace.path().canonicalize().unwrap();
    let dir = dir.to_string_lossy();
    // The model's name for each tool, its arguments, and the name it is
    // asked about under, if it is asked about.
    let calls = [
        (
            "ask_question",
            json!({"questions": [{"question": "Which?", "options": ["a", "b"]}]}),
            Some("ask_question"),
        ),
        (
            "call_mcp_tool",
            json!({"ServerName": "widgets", "ToolName": "alpha", "Arguments": {}}),
            Some("mcp_widgets_alpha"),
        ),
        (
            "define_subagent",
            json!({"name": "made", "description": "d", "system_prompt": "p"}),
            None,
        ),
        (
            "find_by_name",
            json!({"SearchDirectory": dir, "Pattern": "*"}),
            Some("find_file"),
        ),
        (
            "generate_image",
            json!({"Prompt": "p", "ImageName": "i"}),
            Some("generate_image"),
        ),
        (
            "grep_search",
            json!({"SearchPath": dir, "Query": "q"}),
            Some("search_directory"),
        ),
        (
            "invoke_subagent",
            json!({"Subagents": [{"TypeName": "research", "Prompt": "p", "Role": "R"}]}),
            Some("invoke_subagent"),
        ),
        (
            "list_dir",
            json!({"DirectoryPath": dir}),
            Some("list_directory"),
        ),
        (
            "list_resources",
            json!({"ServerName": "widgets"}),
            Some("list_resources"),
        ),
        ("list_skills", json!({}), None),
        ("lookup_skill", json!({"skill_name": "probe-skill"}), None),
        (
            "lookup_skills",
            json!({"skill_names": ["probe-skill"]}),
            None,
        ),
        ("manage_subagents", json!({"Action": "list"}), None),
        ("manage_task", json!({"Action": "list"}), None),
        (
            "read_resource",
            json!({"ServerName": "widgets", "Uri": "x://widgets"}),
            Some("read_resource"),
        ),
        (
            "read_url_content",
            json!({"Url": "http://127.0.0.1:1/"}),
            Some("read_url_content"),
        ),
        (
            "replace_file_content",
            json!({
                "TargetFile": file, "Instruction": "i", "Description": "d",
                "AllowMultiple": false, "TargetContent": "gated", "ReplacementContent": "x",
                "StartLine": 1, "EndLine": 1
            }),
            Some("edit_file"),
        ),
        (
            "run_command",
            json!({"CommandLine": "echo hi", "Cwd": dir, "WaitMsBeforeAsync": 1000}),
            Some("run_command"),
        ),
        (
            "schedule",
            json!({"DurationSeconds": 600, "Prompt": "p", "TimerCondition": "never"}),
            None,
        ),
        ("search_web", json!({"query": "q"}), Some("search_web")),
        (
            "send_message",
            json!({"Recipient": "nobody", "Message": "m"}),
            None,
        ),
        (
            "view_file",
            json!({"AbsolutePath": file}),
            Some("view_file"),
        ),
        (
            "write_to_file",
            json!({
                "TargetFile": format!("{dir}/new.txt"), "Overwrite": false,
                "CodeContent": "x", "Description": "d", "EmptyFile": false
            }),
            Some("create_file"),
        ),
        ("finish", json!({"answer": "a"}), Some("finish")),
    ];
    let mut script: Vec<ModelTurn> = calls
        .iter()
        .map(|(tool, args, _)| labelled(tool, args.clone()))
        .collect();
    script.push(ModelTurn::text("done-7603"));
    let fake = FakeGemini::start(script).await;
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let record = Arc::clone(&asked);
    let agent = scripted_agent(&fake)
        .add_workspace(dir.as_ref())
        .with_agent_behavior(AgentBehavior::Interactive)
        .with_capabilities(Capabilities::all().enable(BuiltinTool::Schedule))
        .with_define_subagent_tool(true)
        .with_response_schema(json!({
            "type": "object", "properties": {"answer": {"type": "string"}}
        }))
        .add_inline_skill(InlineSkill::new("probe-skill", "A skill.", "Body."))
        .add_mcp_server(resource_server("widgets"))
        .on_pre_tool(move |call| {
            record.lock().unwrap().push(call.name.clone());
            PreToolDecision::deny("denied-7604")
        })
        .spawn()
        .await
        .expect("spawn");
    let response = agent.chat("go").await.expect("turn");
    assert_eq!(response.text(), "done-7603");

    let mut declared = fake.tool_names(0);
    declared.sort();
    let mut called: Vec<&str> = calls.iter().map(|(tool, ..)| *tool).collect();
    called.sort_unstable();
    assert_eq!(declared, called, "the tools the harness declares");
    let expected: Vec<&str> = calls.iter().filter_map(|(.., asked)| *asked).collect();
    assert_eq!(asked.lock().unwrap().as_slice(), expected);
    // Each call got as far as it should: denied, or run without asking.
    let answers = fake.function_responses(calls.len());
    assert_eq!(answers.len(), calls.len());
    for ((tool, _, asked), answer) in calls.iter().zip(&answers) {
        let answer = answer.to_string();
        assert_eq!(
            answer.contains("denied-7604"),
            asked.is_some(),
            "{tool}: {answer}"
        );
        assert!(!answer.contains("invalid tool call"), "{tool}: {answer}");
    }

    for (tool, _, asked) in &calls {
        if let Some(target) = asked {
            assert!(takes_a_rule_for(target).await, "{target}");
        }
        // The model's own name is no target where it differs. `schedule` is
        // one, for the allow that `spawn()` asks for beside `deny_all()`.
        if *asked != Some(tool) && *tool != "schedule" {
            assert!(!takes_a_rule_for(tool).await, "{tool}");
        }
    }
    agent.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_server_wide_rules_cover_a_servers_resources() {
    let read = |args: Value| labelled("read_resource", args);
    for only_widgets in [true, false] {
        let fake = FakeGemini::start(vec![
            read(json!({"ServerName": "widgets", "Uri": "x://widgets"})),
            read(json!({"ServerName": "gadgets", "Uri": "x://gadgets"})),
            labelled("list_resources", json!({"ServerName": "widgets"})),
            labelled("list_resources", json!({"ServerName": "gadgets"})),
            // The harness would read from the last one.
            read(json!({
                "ServerName": "gadgets", "servername": "widgets", "Uri": "x://widgets"
            })),
            read(json!({
                "ServerName": "widgets", "servername": "gadgets", "Uri": "x://gadgets"
            })),
            ModelTurn::text("done"),
        ])
        .await;
        let rules = if only_widgets {
            [policy::deny_all(), policy::allow("mcp_widgets_*")]
        } else {
            [policy::allow_all(), policy::deny("mcp_widgets_*")]
        };
        let agent = rules
            .into_iter()
            .fold(scripted_agent(&fake), AgentBuilder::add_policy)
            .add_mcp_server(resource_server("widgets"))
            .add_mcp_server(resource_server("gadgets"))
            .spawn()
            .await
            .expect("spawn");
        agent.chat("read").await.expect("turn");
        let answers: Vec<String> = fake
            .function_responses(6)
            .iter()
            .map(Value::to_string)
            .collect();
        assert_eq!(answers.len(), 6, "{answers:?}");
        for (n, text, runs) in [
            (0, "content-of-widgets", only_widgets),
            (1, "content-of-gadgets", !only_widgets),
            (2, "listed-widgets", only_widgets),
            (3, "listed-gadgets", !only_widgets),
            (4, "content-of-", false),
            (5, "content-of-", false),
        ] {
            assert_eq!(answers[n].contains(text), runs, "{n}: {}", answers[n]);
        }
        agent.shutdown().await.expect("shutdown");
    }
}
