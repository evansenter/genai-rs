//! Turns the agent starts itself, as an application meets them (#535):
//! timers from the `schedule` builtin, events that arrive without polling,
//! and a chat beside a turn of the agent's own.

use super::*;
use genai_rs::antigravity::{AgentTurn, BackgroundTurns, TurnDecision, TurnOrigin};

/// Longer than anything here takes, and well short of the hang guard.
const LIMIT: Duration = Duration::from_secs(30);

async fn next_turn(turns: &mut BackgroundTurns) -> AgentTurn {
    tokio::time::timeout(LIMIT, turns.next())
        .await
        .expect("the agent starts a turn")
        .expect("the session goes on")
}

/// The contents of a model request's last entry, which it answers.
fn last_content(request: &Value) -> String {
    request["contents"]
        .as_array()
        .and_then(|contents| contents.last())
        .map(Value::to_string)
        .unwrap_or_default()
}

/// A one-shot timer, as the model sets it.
fn timer(seconds: u32, prompt: &str) -> ModelTurn {
    ModelTurn::call(
        "schedule",
        json!({
            "DurationSeconds": seconds, "Prompt": prompt, "TimerCondition": "never",
            "toolSummary": "Timer", "toolAction": "Setting a timer"
        }),
    )
}

fn scheduling_agent(fake: &FakeGemini) -> AgentBuilder {
    scripted_agent(fake)
        .with_capabilities(Capabilities::read_only().enable(BuiltinTool::Schedule))
        .add_policy(policy::deny_all())
        .add_policy(policy::allow(BuiltinTool::Schedule))
}

/// What a turn's reader saw: its text, and the custom tools it called.
async fn read(mut turn: AgentTurn) -> (String, Vec<String>) {
    let (mut text, mut tools) = (String::new(), Vec::new());
    while let Some(event) = turn.next().await {
        match event.expect("event") {
            AgentEvent::TextDelta { text: delta, .. } => text.push_str(&delta),
            AgentEvent::ToolCallDispatched { name, .. } => tools.push(name),
            _ => {}
        }
    }
    (text, tools)
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_timer_wakes_the_agent_in_a_turn_of_its_own() {
    let fake = FakeGemini::routed(|request, _| {
        let last = last_content(&request.json());
        if last.contains("remind-7501") {
            timer(2, "timer-prompt-7502")
        } else if last.contains("functionResponse") {
            ModelTurn::text("timer-set-7503")
        } else {
            assert!(last.contains("timer-prompt-7502"), "{last}");
            ModelTurn::text("reminder-7504")
        }
    })
    .await;
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = Arc::clone(&asked);
    let agent = scheduling_agent(&fake)
        .on_pre_turn(move |turn| {
            seen.lock().unwrap().push(turn.text.clone());
            TurnDecision::Allow
        })
        .spawn()
        .await
        .expect("spawn");
    let mut turns = agent.background_turns();
    let response = agent.chat("remind-7501").await.expect("turn");
    assert_eq!(response.text(), "timer-set-7503");
    assert!(response.has_pending_tasks(), "the timer is pending");
    let offered = fake.tool_names(0);
    for tool in ["schedule", "manage_task"] {
        assert!(offered.contains(&tool.to_string()), "{tool}: {offered:?}");
    }

    let fired = next_turn(&mut turns).await;
    let TurnOrigin::Task { id } = fired.origin() else {
        panic!("a timer's turn: {:?}", fired.origin());
    };
    assert!(id.starts_with(agent.conversation_id().unwrap()), "{id}");
    let fired = fired.response().await.expect("the timer's turn");
    assert_eq!(fired.text(), "reminder-7504");
    assert!(!fired.has_pending_tasks(), "a one-shot timer fires once");
    // As documented: the harness asks only about the caller's own turns.
    assert_eq!(asked.lock().unwrap().as_slice(), ["remind-7501"]);
    agent.shutdown().await.expect("shutdown");
}

/// The harness asks nobody about `schedule` or `manage_task`, so enabling
/// the builtin is the only control. When this fails, the harness has begun to
/// ask: let policies and hooks judge both (`BuiltinTool::Schedule`,
/// `builder/policy_targets.rs`) and say so in the guide.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_no_gate_is_asked_about_a_timer() {
    let list = ModelTurn::call(
        "manage_task",
        json!({"Action": "list", "toolSummary": "Tasks", "toolAction": "Listing"}),
    );
    let script = vec![
        timer(600, "never-7541"),
        list,
        ModelTurn::call("scripted_lookup", json!({"key": "asked"})),
        ModelTurn::text("done-7542"),
    ];
    let fake = FakeGemini::start(script).await;
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let (hook, auto) = (Arc::clone(&asked), Arc::clone(&asked));
    let agent = scheduling_agent(&fake)
        .add_tool(ScriptedLookupCallable)
        .add_policy(policy::auto().with_handler(move |call, _| {
            auto.lock().unwrap().push(format!("auto {}", call.name));
            false
        }))
        .add_policy(policy::allow("scripted_lookup"))
        .on_pre_tool(move |call| {
            hook.lock().unwrap().push(call.name.clone());
            PreToolDecision::deny("no-7543")
        })
        .spawn()
        .await
        .expect("spawn");
    let response = agent.chat("remind me").await.expect("turn");
    assert!(response.has_pending_tasks(), "the timer was set");
    let told = function_response_text(&fake, 2);
    assert!(told.contains("background task"), "{told}");
    assert!(
        told.contains("RUNNING") || told.contains("running"),
        "{told}"
    );
    assert!(!told.contains("no-7543"), "{told}");
    // The hook works: it was asked about the one call that is gated.
    assert_eq!(asked.lock().unwrap().as_slice(), ["scripted_lookup"]);
    agent.shutdown().await.expect("shutdown");
}

/// Nor is anyone asked when a subagent sets one.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_no_gate_is_asked_about_a_subagents_timer() {
    let fake = FakeGemini::routed(|request, _| {
        let request = request.json();
        let first = request["contents"][0].to_string();
        let last = last_content(&request);
        // Later requests end with a tool's answer, or the news that the
        // subagent is done.
        let begins = |prompt: &str| last.contains(prompt);
        match (
            first.contains("delegate-7551"),
            begins("delegate-7551") || begins("part-7552"),
        ) {
            (true, true) => ModelTurn::call(
                "invoke_subagent",
                json!({
                    "Subagents": [{"TypeName": "clock", "Prompt": "part-7552", "Role": "Clock"}],
                    "toolSummary": "Delegate", "toolAction": "Delegating"
                }),
            ),
            (true, false) => ModelTurn::text("answer-7553"),
            (false, true) => timer(1, "tick-7554"),
            (false, false) => ModelTurn::text("sub-done-7555"),
        }
    })
    .await;
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let hook = Arc::clone(&asked);
    let agent = scripted_agent(&fake)
        .with_capabilities(Capabilities::none().enable(BuiltinTool::InvokeSubagent))
        .add_subagent(
            genai_rs::antigravity::Subagent::new("clock")
                .with_description("Waits.")
                .with_capabilities(Capabilities::none().enable(BuiltinTool::Schedule)),
        )
        .on_pre_tool(move |call| {
            hook.lock().unwrap().push(call.name.clone());
            PreToolDecision::Allow
        })
        .spawn()
        .await
        .expect("spawn");
    agent.chat("delegate-7551").await.expect("turn");
    let told: String = (0..fake.requests().len())
        .map(|n| function_response_text(&fake, n))
        .collect();
    assert!(told.contains("Finished waiting"), "the timer ran: {told}");
    assert_eq!(asked.lock().unwrap().as_slice(), ["invoke_subagent"]);
    agent.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_shutdown_ends_a_pending_timer() {
    let fake = FakeGemini::start(vec![
        timer(600, "never-7511"),
        ModelTurn::text("timer-set-7512"),
    ])
    .await;
    let agent = scheduling_agent(&fake).spawn().await.expect("spawn");
    let mut turns = agent.background_turns();
    let response = agent.chat("remind me").await.expect("turn");
    assert!(response.has_pending_tasks());
    tokio::time::timeout(LIMIT, agent.shutdown())
        .await
        .expect("a pending timer holds up no shutdown")
        .expect("shutdown");
    assert!(turns.next().await.is_none(), "no turn follows");
    assert_eq!(fake.requests().len(), 2);
}

/// A consumer that only awaits the stream hears of each event as it
/// happens, while nothing calls the agent.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_background_events_reach_a_consumer_without_polling() {
    let slow = Duration::from_secs(3);
    let fake = FakeGemini::start(vec![
        ModelTurn::call("scripted_lookup", json!({"key": "pushed"})),
        ModelTurn::text("tick-reply-7521").delayed(slow),
    ])
    .await;
    let agent = scripted_agent(&fake)
        .add_tool(ScriptedLookupCallable)
        .add_custom_trigger(|ctx| async move { ctx.send("tick-7520").await })
        .spawn()
        .await
        .expect("spawn");
    let mut turns = agent.background_turns();
    let consumer = tokio::spawn(async move {
        let mut turn = next_turn(&mut turns).await;
        let mut dispatched = None;
        let mut text = String::new();
        while let Some(event) = turn.next().await {
            match event.expect("event") {
                AgentEvent::ToolCallDispatched { name, .. } => {
                    assert_eq!(name, "scripted_lookup");
                    dispatched = Some(Instant::now());
                }
                AgentEvent::TextDelta { text: delta, .. } => text.push_str(&delta),
                _ => {}
            }
        }
        (dispatched.expect("the tool call").elapsed(), text)
    });
    let (before_the_end, text) = tokio::time::timeout(LIMIT, consumer)
        .await
        .expect("the turn ends")
        .expect("the consumer");
    assert_eq!(text, "tick-reply-7521");
    assert!(
        before_the_end >= slow / 2,
        "the tool call was heard only {before_the_end:?} before the turn's end"
    );
    agent.shutdown().await.expect("shutdown");
}

/// A chat sent while a turn of the agent's own runs. Both are read at once,
/// and each has its own events, reply and tokens.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_chat_beside_a_background_turn_sees_only_its_own_events() {
    let fake = Arc::new(
        FakeGemini::routed(|request, _| {
            let request = request.json();
            let last = last_content(&request);
            if last.contains("tick-7530") {
                ModelTurn::call("scripted_lookup", json!({"key": "tick"}))
            } else if last.contains("functionResponse") {
                ModelTurn::text("tick-reply-7531").delayed(Duration::from_secs(2))
            } else {
                ModelTurn::text("chat-reply-7533")
            }
        })
        .await,
    );
    let agent = scripted_agent(&fake)
        .add_tool(ScriptedLookupCallable)
        .add_custom_trigger(|ctx| async move { ctx.send("tick-7530").await })
        .spawn()
        .await
        .expect("spawn");
    let mut turns = agent.background_turns();
    let background = next_turn(&mut turns).await;
    assert!(fake.wait_for_requests(2, LIMIT).await, "the tool ran");
    let chat = agent.start_turn("chat-7532");
    let (background, chat) = tokio::join!(read(background), read(chat));
    assert_eq!(
        background,
        (
            "tick-reply-7531".to_string(),
            vec!["scripted_lookup".to_string()]
        )
    );
    assert_eq!(chat, ("chat-reply-7533".to_string(), Vec::new()));

    let after = agent.chat("chat-7534").await.expect("turn");
    let tokens = |usage: &genai_rs::antigravity::protocol::UsageMetadata| usage.total_token_count;
    assert_eq!(after.usage().and_then(tokens), Some(2), "one model call");
    let total = agent.total_usage();
    assert_eq!(total.as_ref().and_then(tokens), Some(8), "all four");
    assert_eq!(
        agent.usage_by_trajectory().keys().collect::<Vec<_>>(),
        [agent.conversation_id().unwrap()]
    );
    agent.shutdown().await.expect("shutdown");
}
