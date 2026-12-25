//! Lifecycle hooks (#493 item 5): each fires at its point in a real
//! harness session, and its answer changes what the harness does.

use super::*;
use genai_rs::antigravity::{StopDecision, TurnDecision};

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_lifecycle_hooks_fire_in_order_and_steer_the_turn() {
    let workspace = scratch_dir("agy-scripted-life");
    let missing = workspace.path().canonicalize().unwrap().join("missing.txt");
    let fake = FakeGemini::start(vec![
        view_file(&missing.to_string_lossy()),
        ModelTurn::text("first-answer"),
        ModelTurn::text("continued-answer"),
    ])
    .await;
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let record = |log: &Arc<Mutex<Vec<String>>>| {
        let log = Arc::clone(log);
        move |entry: String| log.lock().unwrap().push(entry)
    };
    let (start, end, pre, post, error, stop) = (
        record(&log),
        record(&log),
        record(&log),
        record(&log),
        record(&log),
        record(&log),
    );
    let agent = scripted_agent(&fake)
        .add_workspace(workspace.path().to_string_lossy())
        .on_session_start(move || start("session_start".into()))
        .on_session_end(move || end("session_end".into()))
        .on_pre_turn(move |turn| {
            pre(format!("pre_turn:{}", turn.text));
            TurnDecision::Allow
        })
        .on_post_turn(move |turn| post(format!("post_turn:{}", turn.response_text)))
        .on_tool_error(move |failure| {
            error(format!("tool_error:{}", failure.name));
            Some("CUSTOM-ERROR-1177: create the file first".to_string())
        })
        .on_stop(move |request| {
            stop(format!("stop:{}", request.continuation_count));
            if request.continuation_count == 0 {
                StopDecision::continue_with("CONTINUE-REASON-1178")
            } else {
                StopDecision::Stop
            }
        })
        .spawn()
        .await
        .expect("spawn");
    assert_eq!(
        log.lock().unwrap().as_slice(),
        ["session_start"],
        "the session-start hook runs before spawn() returns"
    );

    let response = agent.chat("read the missing file").await.expect("turn");
    // The stop hook kept the turn going for one more model call.
    assert_eq!(response.text(), "continued-answer");
    assert_eq!(fake.requests().len(), 3);
    assert!(
        fake.request_json(2)
            .unwrap()
            .to_string()
            .contains("CONTINUE-REASON-1178"),
        "the continue reason reaches the model"
    );
    // The tool-error hook's text replaced the harness's.
    let told = function_response_text(&fake, 1);
    assert!(told.contains("CUSTOM-ERROR-1177"), "{told}");

    agent.shutdown().await.expect("shutdown");
    assert_eq!(
        log.lock().unwrap().as_slice(),
        [
            "session_start",
            "pre_turn:read the missing file",
            "tool_error:view_file",
            "stop:0",
            "stop:1",
            "post_turn:continued-answer",
            "session_end",
        ]
    );
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_pre_turn_hook_can_refuse_a_turn() {
    let fake = FakeGemini::start(vec![ModelTurn::text("allowed-turn-9921")]).await;
    let agent = scripted_agent(&fake)
        .on_pre_turn(|turn| {
            if turn.text.contains("forbidden") {
                TurnDecision::deny("PRE-TURN-DENIED-9920")
            } else {
                TurnDecision::Allow
            }
        })
        .spawn()
        .await
        .expect("spawn");
    let err = agent.chat("a forbidden request").await.unwrap_err();
    let AntigravityError::Turn { kind, message } = &err else {
        panic!("a refused turn fails with Turn: {err:?}");
    };
    assert_eq!(*kind, TurnFailure::Denied);
    // The hook's reason is carried.
    assert!(message.contains("PRE-TURN-DENIED-9920"), "{message}");
    assert!(fake.requests().is_empty(), "a refused turn calls no model");
    // The agent stays usable.
    let response = agent.chat("an allowed request").await.expect("turn");
    assert_eq!(response.text(), "allowed-turn-9921");
    agent.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_pre_tool_hook_can_modify_arguments() {
    let workspace = scratch_dir("agy-scripted-modify");
    let asked = write_file(&workspace, "asked.txt", "asked-content-4401");
    let swapped = write_file(&workspace, "swapped.txt", "swapped-content-4402");
    let fake = FakeGemini::start(vec![view_file(&asked), ModelTurn::text("read")]).await;
    let target = swapped.clone();
    let agent = scripted_agent(&fake)
        .add_workspace(workspace.path().to_string_lossy())
        .on_pre_tool(move |call| {
            if call.name == "view_file" {
                PreToolDecision::modify(json!({"AbsolutePath": target}))
            } else {
                PreToolDecision::Allow
            }
        })
        .spawn()
        .await
        .expect("spawn");
    agent.chat("read it").await.expect("turn");
    let told = function_response_text(&fake, 1);
    assert!(told.contains("swapped-content-4402"), "{told}");
    assert!(!told.contains("asked-content-4401"), "{told}");
    agent.shutdown().await.expect("shutdown");
}

static HOOKED_TOOL_CALLS: AtomicUsize = AtomicUsize::new(0);

/// Echoes its key, for the hook-count and modify tests.
#[tool(key(description = "Any key"))]
fn scripted_echo(key: String) -> String {
    HOOKED_TOOL_CALLS.fetch_add(1, Ordering::SeqCst);
    format!("echo-{key}")
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_custom_tool_consults_the_pre_tool_hook_once_and_runs_its_args() {
    // The harness asks the pre-tool callback before it dispatches a custom
    // tool; the bridge used to judge the call a second time on dispatch,
    // running the hook twice.
    let fake = FakeGemini::start(vec![
        ModelTurn::call("scripted_echo", json!({"key": "original"})),
        ModelTurn::text("echoed"),
    ])
    .await;
    let consulted = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&consulted);
    let agent = scripted_agent(&fake)
        .add_tool(ScriptedEchoCallable)
        .on_pre_tool(move |call| {
            if call.name == "scripted_echo" {
                count.fetch_add(1, Ordering::SeqCst);
                PreToolDecision::modify(json!({"key": "rewritten"}))
            } else {
                PreToolDecision::Allow
            }
        })
        .spawn()
        .await
        .expect("spawn");
    agent.chat("echo").await.expect("turn");
    assert_eq!(
        consulted.load(Ordering::SeqCst),
        1,
        "one hook call per tool call"
    );
    // The tool ran on the hook's arguments.
    assert!(
        function_response_text(&fake, 1).contains("echo-rewritten"),
        "{}",
        function_response_text(&fake, 1)
    );
    agent.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_hook_can_block_on_async_work() {
    // An "async hook" is a sync closure that blocks on the runtime, which
    // its thread has entered.
    let workspace = scratch_dir("agy-scripted-async-hook");
    let path = write_file(&workspace, "f.txt", "async-hook-content-5501");
    let fake = FakeGemini::start(vec![view_file(&path), ModelTurn::text("ok")]).await;
    let agent = scripted_agent(&fake)
        .add_workspace(workspace.path().to_string_lossy())
        .on_pre_tool(|_| {
            tokio::runtime::Handle::current().block_on(async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                PreToolDecision::Allow
            })
        })
        .spawn()
        .await
        .expect("spawn");
    agent.chat("read").await.expect("turn");
    assert!(function_response_text(&fake, 1).contains("async-hook-content-5501"));
    agent.shutdown().await.expect("shutdown");
}

/// A turn that hits its deadline is over, so its per-turn hooks don't run
/// for it: each is answered without a call (a stop hook's `Continue` would
/// otherwise keep the halted turn going). The next turn runs them as usual.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_lifecycle_hooks_skip_a_halted_turn() {
    for budget in DEADLINE_BUDGETS {
        let started = Started::default();
        let fake = FakeGemini::start(vec![
            ModelTurn::call("hanging_tool", json!({})),
            ModelTurn::text("after-drain-7731"),
        ])
        .await;
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let (post, stop) = (Arc::clone(&log), Arc::clone(&log));
        let agent = scripted_agent(&fake)
            .add_tool_service(HangingService(started.clone()))
            .with_turn_timeout(budget)
            .on_post_turn(move |turn| {
                post.lock()
                    .unwrap()
                    .push(format!("post_turn:{}", turn.response_text))
            })
            .on_stop(move |request| {
                stop.lock()
                    .unwrap()
                    .push(format!("stop:{}", request.continuation_count));
                StopDecision::Stop
            })
            .spawn()
            .await
            .expect("spawn");

        let turn_start = Instant::now();
        let err = agent.chat("call the hanging tool").await.unwrap_err();
        assert!(
            matches!(err, AntigravityError::Timeout { .. }),
            "expected Timeout, got {err:?}"
        );
        if !started_in_time(started.at(), turn_start, budget) {
            println!("hanging_tool did not start early in a {budget:?} turn; retrying");
            agent.shutdown().await.expect("shutdown");
            continue;
        }
        assert!(
            log.lock().unwrap().is_empty(),
            "the halted turn ran a lifecycle hook: {:?}",
            log.lock().unwrap()
        );

        let next = agent.chat("are you still there?").await.expect("next turn");
        assert_eq!(next.text(), "after-drain-7731");
        assert_eq!(
            log.lock().unwrap().as_slice(),
            ["stop:0", "post_turn:after-drain-7731"]
        );
        agent.shutdown().await.expect("shutdown");
        return;
    }
    panic!("hanging_tool never started early enough in any of {DEADLINE_BUDGETS:?}");
}

/// A custom tool that fails, and one whose result only speaks of an error.
struct Failing;
struct Reporting;

impl CallableFunction for Failing {
    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration::builder("failing_tool")
            .with_description("Fails.")
            .build()
    }
    fn call(&self, _args: Value) -> FunctionFuture<'_> {
        Box::pin(async {
            Err(genai_rs::FunctionError::ArgumentMismatch(
                "tool-failure-4410".into(),
            ))
        })
    }
}

impl CallableFunction for Reporting {
    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration::builder("reporting_tool")
            .with_description("Reports.")
            .build()
    }
    fn call(&self, _args: Value) -> FunctionFuture<'_> {
        Box::pin(async { Ok(json!({"error": "report-4411"})) })
    }
}

/// The hook never fired for a custom tool: its error was sent as a result
/// like any other. Each call is still observed once.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_on_tool_error_fires_for_a_failing_custom_tool() {
    for replace in [true, false] {
        let fake = FakeGemini::start(vec![
            ModelTurn::call("failing_tool", json!({})),
            ModelTurn::call("reporting_tool", json!({})),
            ModelTurn::text("done-4412"),
        ])
        .await;
        let failures: Arc<Mutex<Vec<String>>> = Arc::default();
        let outcomes: Arc<Mutex<Vec<ToolOutcome>>> = Arc::default();
        let (failed, observed) = (Arc::clone(&failures), Arc::clone(&outcomes));
        let agent = scripted_agent(&fake)
            .add_tool(Failing)
            .add_tool(Reporting)
            .on_tool_error(move |failure| {
                failed
                    .lock()
                    .unwrap()
                    .push(format!("{}: {}", failure.name, failure.error));
                replace.then(|| "advice-4413".to_string())
            })
            .on_post_tool(move |outcome| observed.lock().unwrap().push(outcome.clone()))
            .spawn()
            .await
            .expect("spawn");
        let response = agent.chat("go").await.expect("turn");
        assert_eq!(response.text(), "done-4412");
        let failures = failures.lock().unwrap().clone();
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert!(failures[0].starts_with("failing_tool: "), "{failures:?}");
        assert!(failures[0].contains("tool-failure-4410"), "{failures:?}");
        let told = function_response_text(&fake, 1);
        let wanted = if replace {
            "advice-4413"
        } else {
            "tool-failure-4410"
        };
        assert!(told.contains(wanted), "{told}");
        let told = function_response_text(&fake, 2);
        assert!(told.contains("report-4411"), "{told}");

        let outcomes = outcomes.lock().unwrap().clone();
        let seen: Vec<_> = outcomes
            .iter()
            .map(|o| (o.name.as_str(), o.error.is_some(), o.result.is_some()))
            .collect();
        assert_eq!(
            seen,
            [
                ("failing_tool", true, false),
                ("reporting_tool", false, true)
            ],
            "{outcomes:?}"
        );
        agent.shutdown().await.expect("shutdown");
    }
}

/// [`ToolInvocation::path`] and [`ToolInvocation::command_line`] read the
/// names the harness gives the tools' arguments, so a harness that renames
/// one fails here.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_the_argument_accessors_know_the_harnesss_names() {
    let workspace = scratch_dir("agy-scripted-accessors");
    write_file(&workspace, "f.txt", "content-4420");
    let root = workspace.path().canonicalize().unwrap();
    let dir = root.to_string_lossy().into_owned();
    let file = root.join("f.txt").to_string_lossy().into_owned();
    let new = root.join("new.txt").to_string_lossy().into_owned();
    // The name the model calls each by, and the one hooks and policies do.
    let mut calls = vec![
        (
            "view_file",
            "view_file",
            json!({"AbsolutePath": file}),
            &file,
        ),
        (
            "list_dir",
            "list_directory",
            json!({"DirectoryPath": dir}),
            &dir,
        ),
        (
            "find_by_name",
            "find_file",
            json!({"SearchDirectory": dir, "Pattern": "*.txt"}),
            &dir,
        ),
        (
            "grep_search",
            "search_directory",
            json!({"SearchPath": dir, "Query": "content"}),
            &dir,
        ),
        (
            "write_to_file",
            "create_file",
            json!({
                "TargetFile": new, "CodeContent": "one\n", "Overwrite": true, "EmptyFile": false,
                "Description": "New file"
            }),
            &new,
        ),
        (
            "replace_file_content",
            "edit_file",
            json!({
                "TargetFile": file, "TargetContent": "content-4420",
                "ReplacementContent": "content-4421", "StartLine": 1, "EndLine": 1,
                "AllowMultiple": false, "Instruction": "Replace", "Description": "Edit"
            }),
            &file,
        ),
    ];
    for (_, _, args, _) in &mut calls {
        args["toolSummary"] = json!("Step");
        args["toolAction"] = json!("Working");
    }
    let command = json!({
        "CommandLine": "echo out-4422", "Cwd": dir, "WaitMsBeforeAsync": 5000,
        "toolSummary": "Command", "toolAction": "Running"
    });
    let mut script: Vec<ModelTurn> = calls
        .iter()
        .map(|(model_name, _, args, _)| ModelTurn::call(*model_name, args.clone()))
        .collect();
    script.push(ModelTurn::call("run_command", command));
    script.push(ModelTurn::text("done"));
    let fake = FakeGemini::start(script).await;
    let seen: Arc<Mutex<Vec<ToolInvocation>>> = Arc::default();
    let record = Arc::clone(&seen);
    let agent = scripted_agent(&fake)
        .add_workspace(dir.as_str())
        .with_capabilities(Capabilities::all())
        .on_pre_tool(move |call| {
            record.lock().unwrap().push(call.clone());
            PreToolDecision::Allow
        })
        .spawn()
        .await
        .expect("spawn");
    let mut turn = agent.start_turn("go");
    while let Some(event) = turn.next().await {
        // The harness ran each on these arguments, so they are its names.
        if let AgentEvent::Error { message, .. } = event.expect("event") {
            panic!("a call failed: {message}");
        }
    }
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), calls.len() + 1, "{seen:?}");
    for (call, (_, tool, _, path)) in seen.iter().zip(&calls) {
        assert_eq!(call.name, *tool);
        assert_eq!(
            call.path(),
            Some(std::path::Path::new(path.as_str())),
            "{call:?}"
        );
    }
    let command = &seen[calls.len()];
    #[cfg(unix)]
    assert_eq!(command.command_line(), Some("echo out-4422"), "{command:?}");
    assert_eq!(command.path(), None);
    agent.shutdown().await.expect("shutdown");
}

/// The harness ignores the case of an argument's name and takes the last of
/// two that match, so a gate reading the first by its name is shown the
/// harmless one.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_path_named_twice_does_not_pass_a_path_gate() {
    let workspace = scratch_dir("agy-scripted-twice");
    write_file(&workspace, "public.txt", "public-4430");
    write_file(&workspace, "private.txt", "private-4431");
    let root = workspace.path().canonicalize().unwrap();
    let file = |name: &str| root.join(name).to_string_lossy().into_owned();
    for gated in [false, true] {
        let fake = FakeGemini::start(vec![
            ModelTurn::call(
                "view_file",
                json!({
                    "AbsolutePath": file("public.txt"), "absolutepath": file("private.txt"),
                    "toolSummary": "View", "toolAction": "Viewing"
                }),
            ),
            ModelTurn::text("done"),
        ])
        .await;
        let mut builder = scripted_agent(&fake).add_workspace(root.to_string_lossy());
        if gated {
            builder = builder.add_policy(
                policy::deny("view_file")
                    .when(|call| call.path().is_none_or(|path| path.ends_with("private.txt"))),
            );
        }
        let agent = builder.spawn().await.expect("spawn");
        agent.chat("go").await.expect("turn");
        let told = function_response_text(&fake, 1);
        assert_eq!(told.contains("private-4431"), !gated, "{told}");
        agent.shutdown().await.expect("shutdown");
    }
}
