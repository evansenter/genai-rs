use super::*;
use serde_json::json;
use std::sync::mpsc;
use std::time::Duration;

#[tokio::test]
async fn test_a_hook_runs_off_the_turn_thread_and_returns_its_value() {
    let caller = std::thread::current().id();
    let (value, thread) = run_hook(|| (41 + 1, std::thread::current().id()))
        .await
        .unwrap();
    assert_eq!(value, 42);
    assert_ne!(
        thread, caller,
        "a blocking hook must not hold the turn's thread"
    );
}

#[tokio::test]
async fn test_a_hook_can_reach_the_callers_runtime() {
    // As it could on tokio's blocking pool: a sync hook may need
    // `Handle::current()` to hand work to the runtime.
    let reached = run_hook(|| tokio::runtime::Handle::try_current().is_ok())
        .await
        .unwrap();
    assert!(reached);
}

/// The caller's code with nothing set.
fn bare_client() -> ClientCode {
    ClientCode {
        dispatcher: ToolDispatcher::new(&[], &[]),
        policy_engine: Arc::new(PolicyEngine::new(Vec::new())),
        pre_tool: None,
        questions: None,
        post_tool: None,
        lifecycle: LifecycleHooks::default(),
        reported_calls: Mutex::default(),
    }
}

fn hook_request(value: Value) -> Request {
    Request::Hook(Box::new(
        serde_json::from_value(value).expect("a hook request"),
    ))
}

/// Answers `request`, as the wire sees the answer.
async fn answer(client: &ClientCode, request: Request) -> (Value, Note) {
    let (event, note) = client.answer(request, &Running::default()).await;
    (serde_json::to_value(event).expect("an input event"), note)
}

#[tokio::test]
async fn test_a_panicking_hook_is_an_error_with_its_message() {
    let result: Result<(), String> = run_hook(|| panic!("hook panic 7203")).await;
    let error = result.expect_err("the hook panicked");
    assert!(error.contains("hook panic 7203"), "{error}");
}

#[tokio::test]
async fn test_a_gate_that_panics_denies() {
    let mut client = bare_client();
    client.pre_tool = Some(Arc::new(|_| panic!("gate panic 7204")));
    client.lifecycle.pre_turn = Some(Arc::new(|_| panic!("gate panic 7205")));

    let (reply, note) = answer(
        &client,
        hook_request(json!({
            "requestId": "r1", "preToolArgs": {"toolName": "view_file", "argumentsJson": "{}"}
        })),
    )
    .await;
    let verdict = &reply["callHookResponse"]["preToolResult"];
    assert_eq!(verdict["decision"], "DENY", "{reply}");
    let reason = verdict["reason"].as_str().expect("a reason");
    assert!(reason.contains("gate panic 7204"), "{reason}");
    assert!(matches!(note, Note::Denied(denial) if denial.reason == reason));

    let (reply, note) = answer(
        &client,
        hook_request(json!({"requestId": "r2", "preTurnArgs": {}})),
    )
    .await;
    assert_eq!(
        reply["callHookResponse"]["preTurnResult"]["decision"], "DENY",
        "{reply}"
    );
    assert!(matches!(
        note,
        Note::PreTurn { denied: Some(reason) } if reason.contains("gate panic 7205")
    ));
}

#[tokio::test]
async fn test_a_policy_that_panics_denies() {
    let mut client = bare_client();
    client.policy_engine = Arc::new(PolicyEngine::new(vec![
        super::super::policy::allow("view_file").when(|_| panic!("policy panic 7206")),
    ]));
    let (reply, _) = answer(
        &client,
        hook_request(json!({
            "requestId": "r1", "preToolArgs": {"toolName": "view_file", "argumentsJson": "{}"}
        })),
    )
    .await;
    assert_eq!(
        reply["callHookResponse"]["preToolResult"]["decision"], "DENY",
        "{reply}"
    );
}

#[tokio::test]
async fn test_an_observer_that_panics_changes_nothing() {
    let mut client = bare_client();
    client.post_tool = Some(Arc::new(|_| panic!("observer panic 7207")));
    client.lifecycle.compaction = Some(Arc::new(|_| panic!("observer panic 7208")));
    client.lifecycle.stop = Some(Arc::new(|_| panic!("observer panic 7209")));
    for (args, result) in [
        (
            json!({"postToolArgs": {"toolName": "view_file"}}),
            "emptyResult",
        ),
        (json!({"onCompactionArgs": {}}), "emptyResult"),
        (json!({"stopArgs": {}}), "stopResult"),
    ] {
        let (reply, _) = answer(&client, hook_request(args)).await;
        assert!(
            reply["callHookResponse"].get(result).is_some(),
            "{result}: {reply}"
        );
        assert_ne!(
            reply["callHookResponse"]["stopResult"]["decision"], "CONTINUE",
            "{reply}"
        );
    }
}

#[tokio::test]
async fn test_a_post_tool_callback_for_a_dispatched_call_is_not_reported_twice() {
    // 0.1.18 sends a PostTool callback for custom tools too; the
    // dispatch path already fed on_post_tool, and every call doubled.
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut client = bare_client();
    let record = Arc::clone(&seen);
    client.post_tool = Some(Arc::new(move |outcome| {
        record.lock().unwrap().push(outcome.name.clone());
    }));
    let call = Request::Tool(protocol::ToolCall {
        id: Some("call_101866".to_string()),
        name: Some("lookup".to_string()),
        trajectory_id: Some("t-1".to_string()),
        ..Default::default()
    });
    let (_, note) = answer(&client, call).await;
    assert!(
        matches!(note, Note::Dispatched { trajectory_id: Some(id), .. } if id == "t-1"),
        "the event says whose call it was"
    );
    let callback =
        |id: &str| hook_request(json!({"postToolArgs": {"toolName": "lookup", "callId": id}}));
    answer(&client, callback("call_101866")).await;
    assert_eq!(seen.lock().unwrap().len(), 1, "the echo is a duplicate");
    answer(&client, callback("call_101866")).await;
    assert_eq!(seen.lock().unwrap().len(), 2, "consumed once");
    // Builtins were never dispatched here, so their callbacks report.
    answer(&client, callback("call_999")).await;
    answer(&client, callback("")).await;
    assert_eq!(seen.lock().unwrap().len(), 4);
}

#[test]
fn test_every_request_of_a_turn_that_is_over_is_refused() {
    let refused = |request: Request| {
        serde_json::to_value(ClientCode::refuse(&request, "over 41")).expect("an input event")
    };
    let tool = refused(Request::Tool(protocol::ToolCall {
        id: Some("c1".to_string()),
        ..Default::default()
    }));
    assert_eq!(tool["toolResponse"]["id"], "c1");
    assert!(tool.to_string().contains("over 41"), "{tool}");
    for (args, result, decision) in [
        ("preToolArgs", "preToolResult", "DENY"),
        ("preTurnArgs", "preTurnResult", "DENY"),
        ("stopArgs", "stopResult", "ALLOW_STOP"),
    ] {
        let reply = refused(hook_request(json!({"requestId": "r1", args: {}})));
        assert_eq!(reply["callHookResponse"]["requestId"], "r1");
        assert_eq!(
            reply["callHookResponse"][result]["decision"], decision,
            "{reply}"
        );
    }
    let observed = refused(hook_request(json!({"requestId": "r1", "postToolArgs": {}})));
    assert!(
        observed["callHookResponse"].get("emptyResult").is_some(),
        "{observed}"
    );
    let policy = refused(Request::Policy(protocol::PolicyDecisionRequest::default()));
    assert_eq!(
        serde_json::to_value(PolicyEvaluationOutcome::Deny).unwrap(),
        policy["policyDecisionResponse"]["outcome"],
        "{policy}"
    );
    let step = || {
        Box::new(StepUpdate {
            questions_request: Some(Default::default()),
            ..Default::default()
        })
    };
    let confirmation = refused(Request::Confirmation(step()));
    assert_ne!(
        confirmation["toolConfirmation"]["accepted"],
        json!(true),
        "{confirmation}"
    );
    let questions = refused(Request::Questions(step()));
    assert_eq!(
        questions["questionResponse"]["cancelled"], true,
        "{questions}"
    );
}

#[test]
fn test_a_runtime_dropped_while_a_hook_blocks_does_not_wait_for_it() {
    // Regression: hooks ran on tokio's blocking pool, and dropping a runtime
    // waits for its blocking tasks. A hook abandoned at the turn deadline
    // and still blocked then hung the end of `#[tokio::main]`.
    let (release, blocked) = mpsc::channel::<()>();
    let (started, has_started) = tokio::sync::oneshot::channel::<()>();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async move {
        let hook = run_hook(move || {
            let _ = started.send(());
            let _ = blocked.recv();
        });
        // Abandon the hook once it is blocked, as the turn deadline does.
        tokio::select! {
            _ = hook => panic!("the hook cannot return before it is released"),
            started = has_started => started.expect("the hook started"),
        }
    });

    let (dropped, has_dropped) = mpsc::channel();
    std::thread::spawn(move || {
        drop(runtime);
        let _ = dropped.send(());
    });
    let returned = has_dropped.recv_timeout(Duration::from_secs(10)).is_ok();
    // Let the hook finish either way, so a failure doesn't leak a thread.
    let _ = release.send(());
    assert!(
        returned,
        "dropping the runtime waited for a hook it had abandoned"
    );
}
