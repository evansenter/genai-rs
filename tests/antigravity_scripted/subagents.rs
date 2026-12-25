//! Subagent controls (#493 item 3), each shown changing what the harness
//! offers the root agent or a subagent: its tools, the subagents it may
//! invoke, its skills and its model.

use super::*;
#[cfg(unix)]
use genai_rs::antigravity::RunCommandOptions;
use genai_rs::antigravity::{RetryConfig, Subagent, SubagentSkills};

/// The model the `helper` subagent runs on, so its requests are told apart
/// from the root agent's.
const HELPER_MODEL: &str = "scripted-helper-model";

/// A model whose root agent invokes `helper` once, then answers; `helper`
/// answers at once.
async fn delegating_model() -> FakeGemini {
    let main_calls = Arc::new(AtomicUsize::new(0));
    FakeGemini::routed(move |request, _| {
        if request.target.contains(HELPER_MODEL) {
            return ModelTurn::text("helper-done");
        }
        match main_calls.fetch_add(1, Ordering::SeqCst) {
            0 => ModelTurn::call(
                "invoke_subagent",
                json!({"Subagents": [{
                    "TypeName": "helper", "Prompt": "say done", "Role": "Helper"
                }]}),
            ),
            _ => ModelTurn::text("delegated"),
        }
    })
    .await
}

/// The index of the first model request `helper` made.
async fn helper_request(fake: &FakeGemini) -> usize {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(n) = fake
            .requests()
            .iter()
            .position(|r| r.target.contains(HELPER_MODEL))
        {
            return n;
        }
        assert!(
            Instant::now() < deadline,
            "helper never called its model: {:?}",
            fake.requests()
                .iter()
                .map(|r| &r.target)
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// An agent whose root may invoke subagents, with `subagents` added.
fn delegating_agent(fake: &FakeGemini, subagents: Vec<Subagent>) -> AgentBuilder {
    subagents.into_iter().fold(
        scripted_agent(fake)
            .with_capabilities(Capabilities::read_only().enable(BuiltinTool::InvokeSubagent))
            .add_policy(policy::allow_all()),
        AgentBuilder::add_subagent,
    )
}

/// The `helper` subagent, on its own model.
fn helper() -> Subagent {
    Subagent::new("helper")
        .with_description("Says done.")
        .with_model(HELPER_MODEL)
}

/// A skills directory holding one skill, `name`, whose description carries
/// `marker`.
fn skill_dir(name: &str, marker: &str) -> tempfile::TempDir {
    let dir = scratch_dir("agy-scripted-subskills");
    std::fs::create_dir_all(dir.path().join(name)).unwrap();
    std::fs::write(
        dir.path().join(format!("{name}/SKILL.md")),
        format!("---\nname: {name}\ndescription: {marker} for probes.\n---\nBody.\n"),
    )
    .unwrap();
    dir
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_subagent_runs_on_its_model_without_define_subagent() {
    let fake = delegating_model().await;
    let agent = delegating_agent(&fake, vec![helper()])
        .spawn()
        .await
        .expect("spawn");
    agent.chat("delegate").await.expect("turn");
    // define_subagent is off by default; the rest of the subagent tools
    // are there.
    let tools = fake.tool_names(0);
    assert!(tools.contains(&"invoke_subagent".to_string()), "{tools:?}");
    assert!(!tools.contains(&"define_subagent".to_string()), "{tools:?}");
    // The subagent ran on its own model.
    helper_request(&fake).await;
    agent.shutdown().await.expect("shutdown");

    // Opting in offers define_subagent again.
    let fake = FakeGemini::start(vec![ModelTurn::text("ok")]).await;
    let agent = delegating_agent(&fake, Vec::new())
        .with_define_subagent_tool(true)
        .spawn()
        .await
        .expect("spawn");
    agent.chat("hi").await.expect("turn");
    let tools = fake.tool_names(0);
    assert!(tools.contains(&"define_subagent".to_string()), "{tools:?}");
    agent.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_start_subagent_policy_judges_invoke_subagent() {
    // `start_subagent`, the builtin's old name, still targets the call.
    let fake = delegating_model().await;
    let agent = delegating_agent(&fake, vec![helper()])
        .add_policy(policy::deny("start_subagent"))
        .spawn()
        .await
        .expect("spawn");
    let (actions, _, response) = streamed_turn(&agent, "delegate").await;
    assert_eq!(response.text(), "delegated");
    assert!(
        matches!(
            actions.as_slice(),
            [(name, ToolDecision::Denied { .. })] if name == "invoke_subagent"
        ),
        "{actions:?}"
    );
    assert!(
        !fake
            .requests()
            .iter()
            .any(|r| r.target.contains(HELPER_MODEL)),
        "the denied subagent ran"
    );
    agent.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_allowed_subagents_limit_what_the_root_agent_is_offered() {
    let subagents = || {
        vec![
            Subagent::new("alphaagent").with_description("Alpha."),
            Subagent::new("betaagent").with_description("Beta."),
        ]
    };
    for allowed in [false, true] {
        let fake = FakeGemini::start(vec![ModelTurn::text("ok")]).await;
        let mut builder = delegating_agent(&fake, subagents());
        if allowed {
            builder = builder.with_allowed_subagents(["alphaagent"]);
        }
        let agent = builder.spawn().await.expect("spawn");
        agent.chat("hi").await.expect("turn");
        let request = fake.request_json(0).unwrap().to_string();
        assert!(request.contains("alphaagent"), "{request}");
        assert_eq!(
            request.contains("betaagent"),
            !allowed,
            "allowed_subagents={allowed}: {request}"
        );
        agent.shutdown().await.expect("shutdown");
    }
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_subagent_depth_and_allowed_subagents_shape_a_subagents_tools() {
    // (max depth, helper's allowed list) → whether the agent spawns, and
    // whether helper is offered `otheragent`.
    for (depth, allow_only_leaf) in [(None, false), (Some(2), false), (Some(2), true)] {
        let fake = delegating_model().await;
        let mut nesting_helper = helper()
            .with_capabilities(Capabilities::read_only().enable(BuiltinTool::InvokeSubagent));
        if allow_only_leaf {
            nesting_helper = nesting_helper.with_allowed_subagents(["leafagent"]);
        }
        let mut builder = delegating_agent(
            &fake,
            vec![
                nesting_helper,
                Subagent::new("leafagent").with_description("Leaf."),
                Subagent::new("otheragent").with_description("Other."),
            ],
        );
        if let Some(depth) = depth {
            builder = builder.with_max_subagent_depth(depth);
        }
        let spawned = builder.spawn().await;
        if depth.is_none() {
            // The harness's default is one level, and it would drop the
            // helper's builtin in silence.
            let error = spawned.map(|_| ()).unwrap_err();
            assert!(
                matches!(&error, AntigravityError::Config(message)
                    if message.contains("with_max_subagent_depth(2)")),
                "{error:?}"
            );
            continue;
        }
        let agent = spawned.expect("spawn");
        agent.chat("delegate").await.expect("turn");
        let n = helper_request(&fake).await;
        let tools = fake.tool_names(n);
        let request = fake.request_json(n).unwrap().to_string();
        let label = format!("depth {depth:?}, only leaf {allow_only_leaf}");
        for tool in ["invoke_subagent", "manage_subagents"] {
            assert!(tools.contains(&tool.to_string()), "{label}: {tools:?}");
        }
        assert!(request.contains("leafagent"), "{label}: {request}");
        assert_eq!(
            request.contains("otheragent"),
            !allow_only_leaf,
            "{label}: {request}"
        );
        agent.shutdown().await.expect("shutdown");
    }
}

/// A 503 with no retries left, on the root agent's call after it delegated,
/// ends the harness's run as it does without a subagent. Harness 0.1.23
/// puts the error on a non-terminal main-trajectory update (waiting for
/// subagents) and goes idle without one, so the turn must remember it.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_503_after_delegating_fails_the_turn() {
    let main_calls = Arc::new(AtomicUsize::new(0));
    let fake = FakeGemini::routed(move |request, _| {
        if request.target.contains(HELPER_MODEL) {
            return ModelTurn::text("helper-done");
        }
        match main_calls.fetch_add(1, Ordering::SeqCst) {
            0 => ModelTurn::call(
                "invoke_subagent",
                json!({"Subagents": [{
                    "TypeName": "helper", "Prompt": "say done", "Role": "Helper"
                }]}),
            ),
            _ => ModelTurn::error(503, "scripted-unavailable-5503"),
        }
    })
    .await;
    let agent = delegating_agent(&fake, vec![helper()])
        .with_retry(RetryConfig::new().with_max_api_retries(0))
        .spawn()
        .await
        .expect("spawn");
    let result = agent.chat("delegate").await;
    let Err(AntigravityError::Turn { kind, .. }) = &result else {
        panic!("a 503 with no retries left must fail the turn: {result:?}");
    };
    assert_eq!(*kind, TurnFailure::ModelBackend { status: 503 });
    assert!(kind.ends_session());
    let next = agent.chat("again").await.unwrap_err();
    // The agent refuses it without sending: the harness can take a
    // message before it closes and answer with an empty turn.
    let AntigravityError::ConnectionClosed { message, .. } = &next else {
        panic!(
            "the call after a 503 that ended the turn must fail with ConnectionClosed, got {next:?}"
        );
    };
    assert!(message.contains("ended the session"), "{message}");
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_subagent_agent_behavior_frames_its_prompt() {
    use genai_rs::antigravity::AgentBehavior;

    // Each behavior writes its own sections into the subagent's system
    // prompt (0.1.23, 2026-11-09): autonomous, the default, a
    // non-interactive section; interactive, an artifacts section instead;
    // minimal, neither, nor the MCP section the other two carry.
    let cases = [
        (
            None,
            ["<non_interactive_mode>", "<mcp_servers>"],
            "<artifacts>",
        ),
        (
            Some(AgentBehavior::Interactive),
            ["<artifacts>", "<mcp_servers>"],
            "<non_interactive_mode>",
        ),
        (
            Some(AgentBehavior::Minimal),
            ["<identity>", "<communication_style>"],
            "<mcp_servers>",
        ),
    ];
    for (behavior, present, absent) in cases {
        let fake = delegating_model().await;
        let mut subagent = helper();
        if let Some(behavior) = behavior {
            subagent = subagent.with_agent_behavior(behavior);
        }
        let agent = delegating_agent(&fake, vec![subagent])
            .spawn()
            .await
            .expect("spawn");
        agent.chat("delegate").await.expect("turn");
        let prompt = fake.system_prompt(helper_request(&fake).await);
        for section in present {
            assert!(
                prompt.contains(section),
                "{behavior:?}: {section}: {prompt}"
            );
        }
        assert!(!prompt.contains(absent), "{behavior:?}: {absent}: {prompt}");
        if behavior == Some(AgentBehavior::Minimal) {
            assert!(!prompt.contains("<non_interactive_mode>"), "{prompt}");
            assert!(!prompt.contains("<artifacts>"), "{prompt}");
        }
        // The root agent keeps the default.
        assert!(fake.system_prompt(0).contains("<non_interactive_mode>"));
        agent.shutdown().await.expect("shutdown");
    }
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_subagent_skills_choose_the_skills_a_subagent_sees() {
    let first = skill_dir("first-skill", "FIRST-MARK-5101");
    let second = skill_dir("second-skill", "SECOND-MARK-5102");
    let own = skill_dir("own-skill", "OWN-MARK-5103");
    let own_path = || own.path().to_string_lossy().to_string();
    // (skills, sees first, sees second, sees own)
    let cases = [
        (None, true, true, false),
        (Some(SubagentSkills::inherit()), true, true, false),
        (Some(SubagentSkills::none()), false, false, false),
        (
            Some(SubagentSkills::inherit().add_skill_name("second-skill")),
            false,
            true,
            false,
        ),
        (
            Some(SubagentSkills::inherit().add_extra_path(own_path())),
            true,
            true,
            true,
        ),
        (
            Some(SubagentSkills::from_paths([own_path()])),
            false,
            false,
            true,
        ),
    ];
    for (skills, first_seen, second_seen, own_seen) in cases {
        let label = format!("{skills:?}");
        let fake = delegating_model().await;
        let subagent = match skills {
            Some(skills) => helper().with_skills(skills),
            None => helper(),
        };
        let agent = delegating_agent(&fake, vec![subagent])
            .add_skills_path(first.path().to_string_lossy())
            .add_skills_path(second.path().to_string_lossy())
            .spawn()
            .await
            .expect("spawn");
        agent.chat("delegate").await.expect("turn");
        let prompt = fake.system_prompt(helper_request(&fake).await);
        assert_eq!(
            [
                prompt.contains("FIRST-MARK-5101"),
                prompt.contains("SECOND-MARK-5102"),
                prompt.contains("OWN-MARK-5103"),
            ],
            [first_seen, second_seen, own_seen],
            "{label}: {prompt}"
        );
        // The root agent keeps its own skills whatever the subagent sees.
        let root = fake.system_prompt(0);
        assert!(
            root.contains("FIRST-MARK-5101") && root.contains("SECOND-MARK-5102"),
            "{root}"
        );
        agent.shutdown().await.expect("shutdown");
    }
}

/// A model whose root agent invokes subagent `type_name` once, and whose
/// subagent makes one `call`. The two are told apart by the tools they are
/// offered: only the root agent may invoke.
async fn subagent_calling(
    type_name: &'static str,
    call: impl Fn() -> ModelTurn + Send + Sync + 'static,
) -> FakeGemini {
    let root_calls = AtomicUsize::new(0);
    let subagent_calls = AtomicUsize::new(0);
    FakeGemini::routed(move |request, _| {
        let is_root = request
            .json()
            .to_string()
            .contains("\"name\":\"invoke_subagent\"");
        let calls = if is_root {
            &root_calls
        } else {
            &subagent_calls
        };
        match (is_root, calls.fetch_add(1, Ordering::SeqCst)) {
            (true, 0) => ModelTurn::call(
                "invoke_subagent",
                json!({"Subagents": [{
                    "TypeName": type_name, "Prompt": "do it", "Role": "Helper"
                }]}),
            ),
            (false, 0) => call(),
            _ => ModelTurn::text("done"),
        }
    })
    .await
}

/// Runs the turn, and returns what the subagent's `tool` call was answered
/// with, as the model was told it.
async fn subagent_told(fake: &FakeGemini, builder: AgentBuilder, tool: &str) -> String {
    let agent = builder.spawn().await.expect("spawn");
    agent.chat("delegate").await.expect("turn");
    agent.shutdown().await.expect("shutdown");
    (0..fake.requests().len())
        .flat_map(|n| {
            let request = fake.request_json(n).unwrap();
            request["contents"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|content| content["parts"].as_array().into_iter().flatten())
                .filter(|part| part["functionResponse"]["name"] == tool)
                .map(|part| part["functionResponse"]["response"].to_string())
                .collect::<Vec<_>>()
        })
        .next()
        .unwrap_or_else(|| panic!("the subagent's {tool} call was never answered"))
}

/// The parent's policies and pre-tool hook each judge a subagent's own
/// calls (since harness 0.1.24; 0.1.23 ran them unasked, #520), those of
/// the harness's built-in `research` subagent included. One gate at a time:
/// with several set, one that holds hides one that does not. If this fails,
/// a harness release reopened the gap: `spawn()` must refuse that gate
/// beside subagents again (D-078).
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_policies_and_the_hook_judge_a_subagents_calls() {
    type Gate = (&'static str, fn(AgentBuilder) -> AgentBuilder);
    let gates: [Gate; 4] = [
        ("deny", |b| b.add_policy(policy::deny("view_file"))),
        ("confirm", |b| b.add_policy(policy::confirm("view_file"))),
        ("ask_user", |b| {
            b.add_policy(policy::ask_user("view_file", |_, _| false))
        }),
        ("hook", |b| {
            b.on_pre_tool(|call| {
                if call.name == "view_file" {
                    PreToolDecision::deny("no reads")
                } else {
                    PreToolDecision::Allow
                }
            })
        }),
    ];
    let dir = scratch_dir("agy-scripted-subgate");
    let secret = write_file(&dir, "secret.txt", "SUBAGENT-READ-9913");
    for type_name in ["helper", "research"] {
        let read = |secret: &str| {
            let secret = secret.to_string();
            subagent_calling(type_name, move || view_file(&secret))
        };
        // The control: without a gate the read goes through.
        let fake = read(&secret).await;
        let told = subagent_told(&fake, delegating_agent(&fake, vec![helper()]), "view_file").await;
        assert!(told.contains("SUBAGENT-READ-9913"), "{type_name}: {told}");
        for (gate, apply) in gates {
            let fake = read(&secret).await;
            let agent = apply(delegating_agent(&fake, vec![helper()]));
            let told = subagent_told(&fake, agent, "view_file").await;
            assert!(
                told.contains("denied by pre-tool hook"),
                "{type_name}, {gate}: {told}"
            );
            assert!(
                !told.contains("SUBAGENT-READ-9913"),
                "{type_name}, {gate}: {told}"
            );
        }
    }
}

/// The agent's workspace containment confines a subagent's file tools too
/// (since harness 0.1.24, #520). If this fails, `spawn()` must refuse
/// subagents in contained workspaces again (D-078).
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_containment_confines_a_subagent() {
    let workspace = scratch_dir("agy-scripted-contain");
    // Not under the temp directory, which containment lets anyone read.
    let target_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    std::fs::create_dir_all(&target_dir).unwrap();
    let outside = tempfile::Builder::new()
        .prefix("agy-contain-probe")
        .tempdir_in(&target_dir)
        .expect("create probe dir");
    let secret = write_file(&outside, "outside.txt", "OUTSIDE-READ-9914");
    for type_name in ["helper", "research"] {
        for contain in [false, true] {
            let path = secret.clone();
            let fake = subagent_calling(type_name, move || view_file(&path)).await;
            let agent = delegating_agent(&fake, vec![helper()])
                .add_workspace(workspace.path().to_string_lossy())
                .with_workspace_containment(contain);
            let told = subagent_told(&fake, agent, "view_file").await;
            assert_eq!(
                told.contains("OUTSIDE-READ-9914"),
                !contain,
                "{type_name}, containment {contain}: {told}"
            );
            assert_eq!(
                told.contains("outside the allowed workspace"),
                contain,
                "{type_name}, containment {contain}: {told}"
            );
        }
    }
}

/// The agent's sandbox holds for its subagents' commands, and one set in a
/// subagent's own capabilities does nothing: callers must set it on the
/// agent.
#[cfg(unix)]
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_the_agents_sandbox_holds_for_its_subagents() {
    let workspace = scratch_dir("agy-scripted-subbox");
    let ws = workspace.path().canonicalize().unwrap();
    // The sandbox lets a command write to the temp directory.
    let target_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    std::fs::create_dir_all(&target_dir).unwrap();
    let outside = tempfile::Builder::new()
        .prefix("agy-subbox-probe")
        .tempdir_in(&target_dir)
        .expect("create probe dir");
    let file = outside.path().canonicalize().unwrap().join("written.txt");
    let runs = |sandbox| {
        Capabilities::read_only()
            .enable(BuiltinTool::RunCommand)
            .with_run_command(RunCommandOptions::new().with_sandbox(sandbox))
    };
    for (agents, subagents) in [(false, false), (true, false), (false, true)] {
        let _ = std::fs::remove_file(&file);
        let command = format!("echo hi > '{}'", file.display());
        let cwd = ws.clone();
        let fake = subagent_calling("helper", move || {
            ModelTurn::call(
                "run_command",
                json!({"CommandLine": command, "Cwd": cwd, "WaitMsBeforeAsync": 5000}),
            )
        })
        .await;
        let agent = scripted_agent(&fake)
            .with_capabilities(runs(agents).enable(BuiltinTool::InvokeSubagent))
            .add_policy(policy::allow_all())
            .add_subagent(helper().with_capabilities(runs(subagents)));
        let told = subagent_told(&fake, agent, "run_command").await;
        // Where the host has no sandbox, a sandboxed command fails instead,
        // so nothing is written there either.
        assert_eq!(
            file.exists(),
            !agents,
            "sandbox on the agent {agents}, on the subagent {subagents}: {told}"
        );
    }
}
