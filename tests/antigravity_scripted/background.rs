//! The driver and its turns against the real harness: turns the agent
//! starts itself (triggers, background commands), cancelling, and what a
//! turn is when several things are pending at once.

use super::triggers::WireCapture;
use super::*;
use genai_rs::antigravity::{
    AgentTurn, BackgroundTurns, CancelHandle, TurnDecision, TurnOrigin, protocol::TrajectoryState,
};
use tokio::sync::Barrier;

/// Longer than anything here takes, and well short of the hang guard.
const LIMIT: Duration = Duration::from_secs(30);

async fn next_turn(turns: &mut BackgroundTurns) -> AgentTurn {
    tokio::time::timeout(LIMIT, turns.next())
        .await
        .expect("the agent starts a turn")
        .expect("the session goes on")
}

/// The contents of a model request's last entry, which it answers.
pub(super) fn last_content(request: &Value) -> String {
    request["contents"]
        .as_array()
        .and_then(|contents| contents.last())
        .map(Value::to_string)
        .unwrap_or_default()
}

/// A `run_command` that goes to the background after 200 ms.
#[cfg(unix)]
fn background_command(cwd: &std::path::Path, command: &str, daemon: bool) -> ModelTurn {
    let mut args = json!({
        "CommandLine": command,
        "Cwd": cwd.to_string_lossy(),
        "WaitMsBeforeAsync": 200,
        "toolSummary": "Command",
        "toolAction": "Running"
    });
    if daemon {
        args["IsDaemon"] = json!(true);
    }
    ModelTurn::call("run_command", args)
}

/// An agent that may run commands, daemons included, and subagents.
#[cfg(unix)]
fn commanding_agent(fake: &FakeGemini, cwd: &std::path::Path) -> AgentBuilder {
    scripted_agent(fake)
        .add_workspace(cwd.to_string_lossy())
        .with_capabilities(
            Capabilities::all().with_run_command(
                genai_rs::antigravity::RunCommandOptions::new().with_daemons(true),
            ),
        )
        .add_policy(policy::allow_all())
}

/// A custom tool that waits until `parties` calls are in it.
struct Rendezvous {
    barrier: Barrier,
    calls: AtomicUsize,
}

struct RendezvousTool(Arc<Rendezvous>);

impl CallableFunction for RendezvousTool {
    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration::builder("rendezvous")
            .with_description("Waits for the other caller.")
            .build()
    }

    fn call(&self, _args: Value) -> FunctionFuture<'_> {
        Box::pin(async move {
            self.0.calls.fetch_add(1, Ordering::SeqCst);
            self.0.barrier.wait().await;
            Ok(json!("met-7100"))
        })
    }
}

struct RendezvousService(Arc<Rendezvous>);

impl ToolService for RendezvousService {
    fn tools(&self) -> Vec<Arc<dyn CallableFunction>> {
        vec![Arc::new(RendezvousTool(Arc::clone(&self.0)))]
    }
}

fn rendezvous(parties: usize) -> Arc<Rendezvous> {
    Arc::new(Rendezvous {
        barrier: Barrier::new(parties),
        calls: AtomicUsize::new(0),
    })
}

/// One team member's tools: whose they are is set here, and what they ask
/// for goes on a queue.
struct TeamTools {
    member: &'static str,
    requests: tokio::sync::mpsc::UnboundedSender<String>,
}

struct RequestReview {
    member: &'static str,
    requests: tokio::sync::mpsc::UnboundedSender<String>,
}

impl CallableFunction for RequestReview {
    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration::builder("request_review")
            .with_description("Queues a finding for the reviewer.")
            .add_parameter("finding", json!({"type": "string"}))
            .build()
    }

    fn call(&self, args: Value) -> FunctionFuture<'_> {
        Box::pin(async move {
            let finding = args["finding"].as_str().unwrap_or_default();
            let _ = self.requests.send(format!("{}: {finding}", self.member));
            Ok(json!({"queued": true}))
        })
    }
}

impl ToolService for TeamTools {
    fn tools(&self) -> Vec<Arc<dyn CallableFunction>> {
        vec![Arc::new(RequestReview {
            member: self.member,
            requests: self.requests.clone(),
        })]
    }
}

// =============================================================================
// Several agents
// =============================================================================

/// The guide's recipe for a team: two agents have a tool of one name, each
/// call carries the identity of the service it came through, whatever the
/// model claims, and what they queue starts turns of a third agent, which
/// neither waits for.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_agents_hand_work_to_another_through_a_queue() {
    let (requests, mut inbox) = tokio::sync::mpsc::unbounded_channel::<String>();
    let member_model = || async {
        FakeGemini::start(vec![
            ModelTurn::call(
                "request_review",
                json!({"finding": "I am the reviewer-7300"}),
            ),
            ModelTurn::text("asked-7301"),
        ])
        .await
    };
    let (one, two) = (member_model().await, member_model().await);
    // Slower than the turns that ask it.
    let reviewing = FakeGemini::start(vec![
        ModelTurn::text("reviewed-7302").delayed(Duration::from_secs(2)),
    ])
    .await;

    let member = |fake: &FakeGemini, member| {
        scripted_agent(fake)
            .add_tool_service(TeamTools {
                member,
                requests: requests.clone(),
            })
            .spawn()
    };
    let (orders, payments, reviewer) = tokio::try_join!(
        member(&one, "orders"),
        member(&two, "payments"),
        scripted_agent(&reviewing)
            .add_custom_trigger(move |ctx| async move {
                while let Some(request) = inbox.recv().await {
                    ctx.send(request).await?;
                }
                Ok(())
            })
            .spawn(),
    )
    .expect("spawn");
    let mut reviews = reviewer.background_turns();

    let (a, b) = tokio::try_join!(orders.chat("go"), payments.chat("go")).expect("turns");
    assert_eq!((a.text(), b.text()), ("asked-7301", "asked-7301"));

    for _ in 0..2 {
        let turn = next_turn(&mut reviews).await;
        assert_eq!(turn.origin(), &TurnOrigin::Trigger);
        assert_eq!(
            turn.response().await.expect("review").text(),
            "reviewed-7302"
        );
    }
    let asked: Vec<String> = (0..2)
        .map(|n| last_content(&reviewing.request_json(n).expect("a request")))
        .collect();
    for member in ["orders", "payments"] {
        let request = format!("{member}: I am the reviewer-7300");
        assert_eq!(
            asked.iter().filter(|text| text.contains(&request)).count(),
            1,
            "{asked:?}"
        );
    }
    for agent in [orders, payments, reviewer] {
        agent.shutdown().await.expect("shutdown");
    }
}

// =============================================================================
// The agent's own turns
// =============================================================================

/// The harness ends a session whose socket is not read for about five
/// seconds. The client read only during a call, so an agent whose triggers
/// kept running while nobody called it died: here after about ten 8 kB
/// replies.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_background_output_nobody_reads_keeps_the_session() {
    let fake = FakeGemini::start(vec![ModelTurn::text("z".repeat(8000))]).await;
    let agent = scripted_agent(&fake)
        .add_trigger(TriggerConfig::new("tick-7001", Duration::from_millis(250)))
        .spawn()
        .await
        .expect("spawn");
    // Subscribed and not read: the turns wait here.
    let mut turns = agent.background_turns();
    tokio::time::sleep(Duration::from_secs(12)).await;
    let calls = fake.requests().len();
    assert!(calls > 20, "the triggers' turns went on: {calls}");
    assert!(agent.is_alive());
    let response = agent.chat("hello-7002").await.expect("turn");
    assert_eq!(response.text().len(), 8000);
    for _ in 0..20 {
        let turn = next_turn(&mut turns).await;
        assert_eq!(turn.origin(), &TurnOrigin::Trigger);
        let response = turn.response().await.expect("trigger turn");
        assert_eq!(response.text().len(), 8000);
    }
    agent.shutdown().await.expect("shutdown");
}

/// A daemon does not keep the harness's run open, so its end wakes an idle
/// agent, and the wake's reply used to be taken for the next chat's.
#[cfg(unix)]
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_daemons_wake_is_not_the_next_chats_reply() {
    let workspace = scratch_dir("agy-scripted-daemon");
    let ws = workspace.path().canonicalize().unwrap();
    let command = background_command(&ws, "sleep 2; echo daemon-output-7011", true);
    let fake = Arc::new(
        FakeGemini::routed(move |request, _| {
            let last = last_content(&request.json());
            if last.contains("chat-one-7012") {
                command.clone()
            } else if last.contains("functionResponse") {
                ModelTurn::text("started-7013")
            } else if last.contains("chat-two-7014") {
                ModelTurn::text("reply-two-7015")
            } else {
                // Slow, so the chat is sent while the wake's turn runs.
                ModelTurn::text("woken-7016").delayed(Duration::from_secs(2))
            }
        })
        .await,
    );
    let agent = commanding_agent(&fake, &ws).spawn().await.expect("spawn");
    let mut turns = agent.background_turns();
    let first = agent.chat("chat-one-7012").await.expect("turn");
    assert_eq!(first.text(), "started-7013");
    assert!(!first.has_pending_tasks(), "a daemon holds nothing open");
    assert!(
        fake.wait_for_requests(3, LIMIT).await,
        "the daemon's end never woke the agent"
    );
    let second = agent.chat("chat-two-7014").await.expect("turn");
    assert_eq!(second.text(), "reply-two-7015");
    assert!(second.shared_with().is_empty(), "{second:?}");

    let woken = next_turn(&mut turns).await;
    let TurnOrigin::Task { id } = woken.origin() else {
        panic!("a background command's wake: {:?}", woken.origin());
    };
    assert!(
        id.starts_with(agent.conversation_id().unwrap()),
        "{id} is one of the conversation's"
    );
    assert_eq!(woken.response().await.unwrap().text(), "woken-7016");
    agent.shutdown().await.expect("shutdown");
}

/// `chat` returns once the agent has answered, its background command
/// still running; the command's end is a turn of its own.
#[cfg(unix)]
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_chat_does_not_wait_for_a_background_command() {
    let workspace = scratch_dir("agy-scripted-bg");
    let ws = workspace.path().canonicalize().unwrap();
    let command = background_command(&ws, "sleep 4; echo output-7021", false);
    let fake = FakeGemini::routed(move |request, _| {
        let last = last_content(&request.json());
        if last.contains("chat-7022") {
            command.clone()
        } else if last.contains("functionResponse") {
            ModelTurn::text("started-7023")
        } else {
            ModelTurn::text("woken-7024")
        }
    })
    .await;
    let agent = commanding_agent(&fake, &ws).spawn().await.expect("spawn");
    let mut turns = agent.background_turns();
    let start = Instant::now();
    let response = agent.chat("chat-7022").await.expect("turn");
    assert_eq!(response.text(), "started-7023");
    assert!(response.has_pending_tasks());
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "it waited for the command: {:?}",
        start.elapsed()
    );
    let woken = next_turn(&mut turns).await;
    assert!(matches!(woken.origin(), TurnOrigin::Task { .. }));
    let woken = woken.response().await.expect("the wake's turn");
    assert_eq!(woken.text(), "woken-7024");
    assert!(!woken.has_pending_tasks());
    agent.shutdown().await.expect("shutdown");
}

/// A trigger's turn that calls a custom tool while the application does
/// nothing at all: the call used to wait for the next `chat`.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_an_unwatched_turn_runs_its_tools_and_hooks() {
    let fake = FakeGemini::start(vec![
        ModelTurn::call("scripted_lookup", json!({"key": "unwatched"})),
        ModelTurn::text("done-7031"),
    ])
    .await;
    let outcomes: Arc<Mutex<Vec<ToolOutcome>>> = Arc::default();
    let seen = Arc::clone(&outcomes);
    let agent = scripted_agent(&fake)
        .add_tool(ScriptedLookupCallable)
        .add_custom_trigger(|ctx| async move { ctx.send("tick-7030").await })
        .on_post_tool(move |outcome| seen.lock().unwrap().push(outcome.clone()))
        .spawn()
        .await
        .expect("spawn");
    assert!(
        fake.wait_for_requests(2, LIMIT).await,
        "the tool's result never reached the model"
    );
    let told = function_response_text(&fake, 1);
    assert!(told.contains("lookup-result-for-unwatched-6604"), "{told}");
    let outcomes = outcomes.lock().unwrap().clone();
    assert_eq!(outcomes.len(), 1, "{outcomes:?}");
    assert_eq!(
        outcomes[0].trajectory_id.as_deref(),
        agent.conversation_id(),
        "the hook hears whose call it was"
    );
    agent.shutdown().await.expect("shutdown");
}

/// A pre-turn hook's denial of a message the harness reads while a
/// trigger's turn runs is answered with nothing at all (0.1.24).
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_denied_chat_fails_and_the_agent_goes_on() {
    let fake = FakeGemini::start(vec![
        ModelTurn::text("tick-reply-7041").delayed(Duration::from_secs(1)),
        ModelTurn::text("reply-7042"),
    ])
    .await;
    let agent = scripted_agent(&fake)
        .add_custom_trigger(|ctx| async move { ctx.send("tick-7040").await })
        .on_pre_turn(|turn| {
            if turn.text.contains("refuse-7043") {
                TurnDecision::deny("denied-7044")
            } else {
                TurnDecision::Allow
            }
        })
        .spawn()
        .await
        .expect("spawn");
    let mut turns = agent.background_turns();
    let refused = agent.start_turn("refuse-7043");
    let allowed = agent.start_turn("allow-7045");
    let error = tokio::time::timeout(LIMIT, refused.response())
        .await
        .expect("a denied turn ends")
        .unwrap_err();
    assert!(
        matches!(&error, AntigravityError::Turn { kind: TurnFailure::Denied, message }
            if message.contains("denied-7044")),
        "{error:?}"
    );
    let trigger = next_turn(&mut turns).await;
    let texts = [
        trigger.response().await.expect("trigger turn"),
        allowed.response().await.expect("allowed turn"),
    ]
    .map(|response| response.text().to_string());
    // The two run in either order.
    assert!(texts.contains(&"tick-reply-7041".to_string()), "{texts:?}");
    assert!(texts.contains(&"reply-7042".to_string()), "{texts:?}");
    agent.shutdown().await.expect("shutdown");
}

// =============================================================================
// Subagents
// =============================================================================

/// The delegating call of these tests, one subagent per role and prompt.
pub(super) fn delegate(subagents: &[(&str, &str)]) -> ModelTurn {
    let subagents: Vec<Value> = subagents
        .iter()
        .map(|(role, prompt)| json!({"TypeName": "self", "Role": role, "Prompt": prompt}))
        .collect();
    ModelTurn::call(
        "invoke_subagent",
        json!({"Subagents": subagents, "toolSummary": "Delegate", "toolAction": "Delegating"}),
    )
}

/// Two subagents whose tools wait for each other. One call at a time was
/// run, so the first held the turn until its timeout.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_two_subagents_whose_tools_need_each_other_finish() {
    let meeting = rendezvous(2);
    let fake = FakeGemini::routed(|request, _| {
        let request = request.json();
        let first = request["contents"][0].to_string();
        let last = last_content(&request);
        if first.contains("delegate-7101") {
            if last.contains("delegate-7101") {
                delegate(&[("left", "part-7102"), ("right", "part-7103")])
            } else {
                ModelTurn::text("answer-7104")
            }
        } else if last.contains("functionResponse") {
            ModelTurn::text("sub-done-7105")
        } else {
            ModelTurn::call("rendezvous", json!({}))
        }
    })
    .await;
    let agent = scripted_agent(&fake)
        .with_capabilities(Capabilities::all())
        .add_policy(policy::allow_all())
        .add_tool_service(RendezvousService(Arc::clone(&meeting)))
        .spawn()
        .await
        .expect("spawn");
    let mut turn = agent.start_turn("delegate-7101");
    let mut subagents: Vec<(String, TrajectoryState)> = Vec::new();
    while let Some(event) = turn.next().await {
        if let AgentEvent::SubagentState {
            id,
            parent_id,
            state,
            ..
        } = event.expect("event")
        {
            assert_eq!(parent_id.as_deref(), agent.conversation_id());
            subagents.push((id, state));
        }
    }
    let response = turn.response().await.expect("turn");
    assert_eq!(response.text(), "answer-7104");
    assert_eq!(meeting.calls.load(Ordering::SeqCst), 2);
    let ended: std::collections::BTreeSet<&str> = subagents
        .iter()
        .filter(|(_, state)| *state == TrajectoryState::Idle)
        .map(|(id, _)| id.as_str())
        .collect();
    assert_eq!(ended.len(), 2, "both ended: {subagents:?}");
    agent.shutdown().await.expect("shutdown");
}

/// A subagent that reports with `send_message` wakes the agent under its own
/// id. The reply is the delegating chat's, not a turn of the agent's own.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_subagents_message_is_answered_in_the_chat_that_delegated() {
    let fake = FakeGemini::routed(|request, _| {
        let request = request.json();
        let first = request["contents"][0].to_string();
        let last = last_content(&request);
        if first.contains("delegate-7301") {
            return if last.contains("report-7303") {
                ModelTurn::text("answer-7304")
            } else if last.contains("functionResponse") {
                ModelTurn::text("interim-7305")
            } else {
                delegate(&[("reporter", "part-7302")])
            };
        }
        if last.contains("functionResponse") {
            return ModelTurn::text("sub-done-7306").delayed(Duration::from_secs(1));
        }
        // The prompt arrives as the parent's message, which names it.
        let parent = first
            .split_once("sender=")
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .expect("the prompt names its sender")
            .to_string();
        ModelTurn::call(
            "send_message",
            json!({
                "Recipient": parent, "Message": "report-7303",
                "toolSummary": "Report", "toolAction": "Reporting"
            }),
        )
    })
    .await;
    let agent = scripted_agent(&fake)
        .with_capabilities(Capabilities::all())
        .add_policy(policy::allow_all())
        .spawn()
        .await
        .expect("spawn");
    let mut turns = agent.background_turns();
    let response = agent.chat("delegate-7301").await.expect("chat");
    assert_eq!(response.text(), "answer-7304");
    agent.shutdown().await.expect("shutdown");
    assert!(turns.next().await.is_none(), "no turn of the agent's own");
}

/// A background command and a subagent pending together: the chat waits for
/// the subagent, whatever the command does, and not for the command.
#[cfg(unix)]
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_command_and_a_subagent_pending_together() {
    // The command outlives the subagent, then the other way round.
    for (command_seconds, subagent_seconds) in [(8, 1), (1, 5)] {
        let workspace = scratch_dir("agy-scripted-both");
        let ws = workspace.path().canonicalize().unwrap();
        let command = background_command(&ws, &format!("sleep {command_seconds}"), false);
        let fake = FakeGemini::routed(move |request, _| {
            let request = request.json();
            let last = last_content(&request);
            if !request["contents"][0].to_string().contains("both-7201") {
                ModelTurn::text("sub-7202").delayed(Duration::from_secs(subagent_seconds))
            } else if last.contains("both-7201") {
                command.clone()
            } else if last.contains("functionResponse") {
                // The command is under way; then the delegation is.
                if request.to_string().contains("invoke_subagent\",\"response") {
                    ModelTurn::text("interim-7203")
                } else {
                    delegate(&[("helper", "part-7204")])
                }
            } else if last.contains("sub-7202") || last.contains("sender=system") {
                ModelTurn::text("answer-7205")
            } else {
                ModelTurn::text("command-7206")
            }
        })
        .await;
        let agent = commanding_agent(&fake, &ws).spawn().await.expect("spawn");
        let mut turns = agent.background_turns();
        let case = format!("command {command_seconds}s, subagent {subagent_seconds}s");
        let response = agent.chat("both-7201").await.expect("turn");
        assert_eq!(response.text(), "answer-7205", "{case}");
        assert_eq!(
            response.has_pending_tasks(),
            command_seconds > subagent_seconds,
            "{case}"
        );
        let woken = next_turn(&mut turns).await;
        assert!(matches!(woken.origin(), TurnOrigin::Task { .. }), "{case}");
        let woken = woken.response().await.expect("the command's turn");
        assert_eq!(woken.text(), "command-7206", "{case}");
        agent.shutdown().await.expect("shutdown");
    }
}

// =============================================================================
// Cancelling, and one turn failing
// =============================================================================

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_cancel_belongs_to_its_turn() {
    let started = Started::default();
    let fake = FakeGemini::routed(|request, _| {
        let last = last_content(&request.json());
        if last.contains("first-7301") {
            ModelTurn::call("hanging_tool", json!({}))
        } else {
            ModelTurn::text("reply-7302")
        }
    })
    .await;
    let inspector = Arc::new(WireCapture::default());
    let agent = scripted_agent(&fake)
        .add_tool_service(HangingService(started.clone()))
        .add_wire_inspector(inspector.clone())
        .spawn()
        .await
        .expect("spawn");
    let first = agent.start_turn("first-7301");
    let cancel = first.cancel_handle();
    let queued = agent.start_turn("queued-7303");
    let last = agent.start_turn("last-7304");
    while started.at().is_none() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Before its message was sent, a cancel drops the message.
    queued.cancel();
    let dropped = queued.response().await.expect("cancelled");
    assert!(dropped.was_cancelled());
    assert_eq!(inspector.count("haltRequest"), 0);

    // During the turn, its tool and the harness's run are stopped.
    let at = Instant::now();
    first.cancel();
    let stopped = first.response().await.expect("cancelled");
    assert!(stopped.was_cancelled());
    assert!(at.elapsed() < Duration::from_secs(10), "{:?}", at.elapsed());
    let answered = last.response().await.expect("the turn behind it");
    assert_eq!(answered.text(), "reply-7302");
    assert!(!answered.was_cancelled());

    // Afterwards it does nothing, whatever runs by then.
    let next = agent.start_turn("next-7305");
    cancel.cancel();
    let next = next.response().await.expect("the next turn");
    assert_eq!(next.text(), "reply-7302");
    assert!(!next.was_cancelled());
    assert_eq!(inspector.count("haltRequest"), 1);
    assert!(
        !fake
            .requests()
            .iter()
            .any(|request| request.json().to_string().contains("queued-7303")),
        "the dropped message reached the model"
    );
    agent.shutdown().await.expect("shutdown");
}

/// Cancels a turn the moment another message goes out.
#[derive(Default)]
struct CancelOnSend(Mutex<Option<(&'static str, CancelHandle)>>);

impl genai_rs::wire::WireInspector for CancelOnSend {
    fn on_event(&self, event: &genai_rs::wire::WireEvent) {
        if let genai_rs::wire::WireEvent::WsSend { payload, .. } = event {
            let mut armed = self.0.lock().unwrap();
            if let Some((_, cancel)) =
                armed.take_if(|(message, _)| payload.to_string().contains(*message))
            {
                cancel.cancel();
            }
        }
    }
}

/// The halt of a turn that waits for its subagent catches a message sent
/// just before it: the harness echoes the message after the halt and goes
/// idle. Its chat resolved with an empty text and `was_cancelled()` false.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_message_a_halt_catches_ends_as_cancelled() {
    let fake = FakeGemini::routed(|request, _| {
        let request = request.json();
        let last = last_content(&request);
        if last.contains("after-7403") {
            ModelTurn::text("reply-7404")
        } else if !request["contents"][0].to_string().contains("delegate-7401") {
            ModelTurn::text("sub-7405").delayed(Duration::from_secs(20))
        } else if last.contains("delegate-7401") {
            delegate(&[("helper", "part-7406")])
        } else {
            ModelTurn::text("interim-7407")
        }
    })
    .await;
    let inspector = Arc::new(CancelOnSend::default());
    let agent = scripted_agent(&fake)
        .with_capabilities(Capabilities::all())
        .add_policy(policy::allow_all())
        .add_wire_inspector(inspector.clone())
        .spawn()
        .await
        .expect("spawn");
    let mut first = agent.start_turn("delegate-7401");
    loop {
        let event = first.next().await.expect("under way").expect("event");
        if matches!(&event, AgentEvent::TextDelta { text, .. } if text.contains("interim-7407")) {
            break;
        }
    }
    *inspector.0.lock().unwrap() = Some(("caught-7402", first.cancel_handle()));
    let caught = tokio::time::timeout(LIMIT, agent.chat("caught-7402"))
        .await
        .expect("it does not wait for ever")
        .expect("caught");
    assert!(caught.was_cancelled(), "{caught:?}");
    assert!(first.response().await.expect("first").was_cancelled());
    let next = tokio::time::timeout(LIMIT, agent.chat("after-7403"))
        .await
        .expect("the session goes on")
        .expect("next");
    assert_eq!(next.text(), "reply-7404");
    assert!(!next.was_cancelled());
    agent.shutdown().await.expect("shutdown");
}

/// The harness keeps a subagent's report through a halt, and tells the next
/// run of it, ahead of the message that started that run. The report was
/// taken for the stopped turn at work again, and the next chat was halted.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_stopped_turns_report_leaves_the_next_chat_alone() {
    let started = Started::default();
    let fake = FakeGemini::routed(|request, _| {
        let request = request.json();
        let last = last_content(&request);
        if last.contains("next-7602") {
            ModelTurn::text("reply-7603")
        } else if !request["contents"][0].to_string().contains("delegate-7601") {
            ModelTurn::text("sub-7604").delayed(Duration::from_millis(500))
        } else if last.contains("delegate-7601") {
            delegate(&[("helper", "part-7605")])
        } else {
            ModelTurn::call("hanging_tool", json!({}))
        }
    })
    .await;
    let inspector = Arc::new(WireCapture::default());
    let agent = scripted_agent(&fake)
        .with_capabilities(Capabilities::all())
        .add_policy(policy::allow_all())
        .add_tool_service(HangingService(started.clone()))
        .add_wire_inspector(inspector.clone())
        .spawn()
        .await
        .expect("spawn");
    let mut first = agent.start_turn("delegate-7601");
    let mut idle = false;
    while !idle || started.at().is_none() {
        let event = tokio::time::timeout(Duration::from_millis(50), first.next()).await;
        if let Ok(event) = event {
            idle |= matches!(
                event.expect("under way").expect("event"),
                AgentEvent::SubagentState {
                    state: TrajectoryState::Idle,
                    ..
                }
            );
        }
    }
    first.cancel();
    assert!(first.response().await.expect("first").was_cancelled());

    let next = tokio::time::timeout(LIMIT, agent.chat("next-7602"))
        .await
        .expect("the session goes on")
        .expect("next");
    assert!(!next.was_cancelled(), "nobody cancelled it: {next:?}");
    assert_eq!(next.text(), "reply-7603");
    assert!(next.shared_with().is_empty());
    assert_eq!(inspector.count("haltRequest"), 1);
    // The run did hear the report, so the order under test took place.
    let requests = fake.requests();
    let heard = requests.last().expect("a request").json().to_string();
    assert!(heard.contains("has gone idle"), "{heard}");
    agent.shutdown().await.expect("shutdown");
}

/// The harness's process id, from its spawn event.
#[cfg(unix)]
#[derive(Default)]
struct HarnessPid(Mutex<Option<u32>>);

#[cfg(unix)]
impl genai_rs::wire::WireInspector for HarnessPid {
    fn on_event(&self, event: &genai_rs::wire::WireEvent) {
        if let genai_rs::wire::WireEvent::HarnessSpawn { pid, .. } = event {
            *self.0.lock().unwrap() = *pid;
        }
    }
}

#[cfg(unix)]
impl HarnessPid {
    fn signal(&self, signal: &str) {
        let pid = self.0.lock().unwrap().expect("the harness was spawned");
        let status = std::process::Command::new("kill")
            .args([signal, &pid.to_string()])
            .status()
            .expect("run kill");
        assert!(status.success(), "kill {signal} {pid}");
    }
}

/// A harness that takes long to act on a halt: the cancelled turn ends after
/// five seconds, but the next message waits for the halt, since one that
/// reaches a run still being halted ends the session.
#[cfg(unix)]
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_slow_halt_holds_the_next_message() {
    let started = Started::default();
    let fake = FakeGemini::routed(|request, _| {
        if last_content(&request.json()).contains("next-7702") {
            ModelTurn::text("reply-7703")
        } else {
            ModelTurn::call("hanging_tool", json!({}))
        }
    })
    .await;
    let inspector = Arc::new(WireCapture::default());
    let harness = Arc::new(HarnessPid::default());
    let agent = scripted_agent(&fake)
        .add_tool_service(HangingService(started.clone()))
        .add_wire_inspector(inspector.clone())
        .add_wire_inspector(harness.clone())
        .spawn()
        .await
        .expect("spawn");
    let first = agent.start_turn("first-7701");
    while started.at().is_none() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    harness.signal("-STOP");
    first.cancel();
    let next = agent.start_turn("next-7702");
    let first = tokio::time::timeout(LIMIT, first.response())
        .await
        .expect("a stopped harness does not hold the caller")
        .expect("first");
    assert!(first.was_cancelled());
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(inspector.count("haltRequest"), 1);
    assert_eq!(inspector.count("userInput"), 1, "the harness is not idle");

    harness.signal("-CONT");
    let next = tokio::time::timeout(LIMIT, next.response())
        .await
        .expect("the session goes on")
        .expect("next");
    assert_eq!(next.text(), "reply-7703");
    assert!(!next.was_cancelled());
    agent.shutdown().await.expect("shutdown");
}

/// A halt stops the tools of every turn it cuts short, not only of the one
/// that was cancelled.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_halt_stops_the_other_turns_tools() {
    struct Slow(Started, Arc<AtomicUsize>);
    impl CallableFunction for Slow {
        fn declaration(&self) -> FunctionDeclaration {
            FunctionDeclaration::builder("slow_effect")
                .with_description("Has an effect, late.")
                .build()
        }
        fn call(&self, _args: Value) -> FunctionFuture<'_> {
            Box::pin(async move {
                self.0.mark();
                tokio::time::sleep(Duration::from_secs(3)).await;
                self.1.fetch_add(1, Ordering::SeqCst);
                Ok(json!("done"))
            })
        }
    }
    let (started, effects) = (Started::default(), Arc::new(AtomicUsize::new(0)));
    let fake = FakeGemini::routed(|request, _| {
        let request = request.json();
        let last = last_content(&request);
        if last.contains("second-7502") {
            ModelTurn::text("never-7503").delayed(Duration::from_secs(20))
        } else if !request["contents"][0].to_string().contains("delegate-7501") {
            ModelTurn::call("slow_effect", json!({}))
        } else if last.contains("delegate-7501") {
            delegate(&[("helper", "part-7504")])
        } else {
            ModelTurn::text("interim-7505")
        }
    })
    .await;
    let agent = scripted_agent(&fake)
        .with_capabilities(Capabilities::all())
        .add_policy(policy::allow_all())
        .add_tool(Slow(started.clone(), Arc::clone(&effects)))
        .spawn()
        .await
        .expect("spawn");
    let first = agent.start_turn("delegate-7501");
    while started.at().is_none() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let second = agent.start_turn("second-7502");
    tokio::time::sleep(Duration::from_millis(500)).await;
    second.cancel();
    assert!(second.response().await.expect("second").was_cancelled());
    assert!(first.response().await.expect("first").was_cancelled());
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(effects.load(Ordering::SeqCst), 0, "the tool ran on");
    agent.shutdown().await.expect("shutdown");
}

/// What a panic in the caller's code does: a tool's is a tool error, a
/// gate's denies, an observer's is logged. The session goes on.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_panics_in_tools_and_hooks_leave_the_session_whole() {
    struct Panics;
    impl CallableFunction for Panics {
        fn declaration(&self) -> FunctionDeclaration {
            FunctionDeclaration::builder("panicking_tool")
                .with_description("Panics.")
                .build()
        }
        fn call(&self, _args: Value) -> FunctionFuture<'_> {
            Box::pin(async { panic!("tool-panic-7401") })
        }
    }
    impl ToolService for Panics {
        fn tools(&self) -> Vec<Arc<dyn CallableFunction>> {
            vec![Arc::new(Panics)]
        }
    }
    let fake = FakeGemini::start(vec![
        ModelTurn::call("panicking_tool", json!({})),
        ModelTurn::call("scripted_lookup", json!({"key": "gated"})),
        ModelTurn::text("reply-7402"),
    ])
    .await;
    let agent = scripted_agent(&fake)
        .add_tool_service(Panics)
        .add_tool(ScriptedLookupCallable)
        .on_pre_tool(|invocation| {
            assert!(invocation.name != "scripted_lookup", "gate-panic-7403");
            PreToolDecision::Allow
        })
        .on_post_tool(|_| panic!("observer-panic-7404"))
        .on_pre_turn(|turn| {
            assert!(!turn.text.contains("break-7405"), "turn-panic-7406");
            TurnDecision::Allow
        })
        .spawn()
        .await
        .expect("spawn");
    let response = agent.chat("go").await.expect("turn");
    assert_eq!(response.text(), "reply-7402");
    let told = function_response_text(&fake, 1);
    assert!(told.contains("tool-panic-7401"), "{told}");
    let told = function_response_text(&fake, 2);
    assert!(!told.contains("lookup-result-for-gated"), "{told}");
    assert!(told.contains("panicked"), "{told}");

    let error = agent.chat("break-7405").await.unwrap_err();
    assert!(
        matches!(
            &error,
            AntigravityError::Turn {
                kind: TurnFailure::Denied,
                ..
            }
        ),
        "{error:?}"
    );
    let after = agent.chat("still there?").await.expect("turn");
    assert_eq!(after.text(), "reply-7402");
    agent.shutdown().await.expect("shutdown");
}
