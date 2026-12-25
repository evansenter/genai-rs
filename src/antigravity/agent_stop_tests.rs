//! Stopped turns and ended sessions on the wire: what is written, whose
//! reply is whose, and what runs.

use super::*;
use crate::antigravity::StopDecision;
use crate::wire::{WireEvent, WireInspector};

/// A tool that counts its calls and answers at once.
fn counting(calls: &Arc<AtomicUsize>) -> AgentBuilder {
    let calls = Arc::clone(calls);
    tool("counts", move || {
        calls.fetch_add(1, Ordering::SeqCst);
        async { json!("ran") }
    })
}

// =============================================================================
// The message on its way
// =============================================================================

#[tokio::test]
async fn test_a_message_dropped_before_the_socket_took_it_is_never_sent() {
    let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    let releaser = hold_the_sink(&harness.sink, Duration::from_secs(6)).await;
    let dropped = agent.start_turn("DELETE EVERYTHING");
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(dropped);
    let chat = agent.start_turn("two");
    releaser.await.unwrap();
    let sent = harness.expect("userInput").await;
    assert!(sent.to_string().contains("two"), "{sent}");
    harness.echo_user().await;
    harness.finish("reply to two").await;
    assert_eq!(chat.response().await.unwrap().text(), "reply to two");
}

#[tokio::test]
async fn test_a_message_that_timed_out_half_written_keeps_its_own_reply() {
    // Larger than loopback's socket buffers, so it is stuck part-way until
    // the harness reads.
    let turn_timeout = Duration::from_secs(1);
    let builder = AntigravityAgent::builder().with_turn_timeout(turn_timeout);
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let first = agent.chat("A".repeat(32 << 20)).await;
    timed_out(&first, turn_timeout);

    let second = agent.start_turn("two");
    let sent = harness.expect("userInput").await;
    assert!(sent.to_string().contains("AAAA"));
    harness.echo_user().await;
    harness.expect("haltRequest").await;
    harness.finish("reply to A").await;
    let sent = harness.expect("userInput").await;
    assert!(sent.to_string().contains("two"));
    harness.echo_user().await;
    harness.finish("reply to two").await;
    assert_eq!(second.response().await.unwrap().text(), "reply to two");
}

#[tokio::test]
async fn test_a_halt_that_swallows_a_message_leaves_nobody_waiting() {
    let builder = AntigravityAgent::builder().without_turn_timeout();
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let mut turns = agent.background_turns();
    let caught = agent.start_turn("caught");
    harness.expect("userInput").await;
    harness.wake("automated_trigger").await;
    let own = turns.next().await.unwrap();
    own.cancel();
    harness.expect("haltRequest").await;
    let caught = caught.response().await.unwrap();
    assert!(caught.was_cancelled());
    harness.state("STATE_FULLY_IDLE").await;
    assert!(own.response().await.unwrap().was_cancelled());

    // It was never echoed, so the next echo could be anyone's.
    let next = agent.start_turn("next");
    harness.expect_silence().await;
    tokio::time::pause();
    let next = settled(next.response()).await;
    assert_closed(&next, "never took up a message");
    assert!(!agent.is_alive());
}

// =============================================================================
// What runs after a stop
// =============================================================================

#[tokio::test]
async fn test_a_tool_call_after_a_halt_that_never_settled_does_not_run() {
    let calls = Arc::new(AtomicUsize::new(0));
    let (agent, mut harness) = StandIn::spawn(counting(&calls)).await;
    let turn = agent.start_turn("go");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.call_tool("t-1", "counts").await;
    harness.expect("toolResponse").await;
    turn.cancel();
    harness.expect("haltRequest").await;
    tokio::time::pause();
    assert!(settled(turn.response()).await.unwrap().was_cancelled());
    tokio::time::resume();
    harness.call_tool("t-2", "counts").await;
    let refused = harness.expect("toolResponse").await;
    assert!(refused.to_string().contains("cancelled"), "{refused}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_a_halt_drops_the_running_tools_of_every_turn_it_stops() {
    let finished = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Notify::new());
    let (counter, starts) = (Arc::clone(&finished), Arc::clone(&started));
    let builder = tool("slow", move || {
        let (counter, starts) = (Arc::clone(&counter), Arc::clone(&starts));
        async move {
            starts.notify_one();
            tokio::time::sleep(Duration::from_millis(300)).await;
            counter.fetch_add(1, Ordering::SeqCst);
            json!("done")
        }
    });
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let first = agent.start_turn("delegate");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness
        .send(json!({"trajectoryStateUpdate": {
            "trajectoryId": "sub", "parentTrajectoryId": MAIN, "state": "STATE_RUNNING"
        }}))
        .await;
    harness
        .send(json!({"toolCall": {
            "id": "t-1", "name": "slow", "argumentsJson": "{}", "trajectoryId": "sub"
        }}))
        .await;
    started.notified().await;
    harness.state("STATE_WAITING_FOR_SUBAGENTS").await;
    let second = agent.start_turn("two");
    harness.expect("userInput").await;
    harness.echo_user().await;
    second.cancel();
    harness.expect_refusal("t-1").await;
    harness.expect("haltRequest").await;
    harness.state("STATE_FULLY_IDLE").await;
    assert!(second.response().await.unwrap().was_cancelled());
    assert!(first.response().await.unwrap().was_cancelled());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(finished.load(Ordering::SeqCst), 0);
    harness.expect_silence().await;
}

/// A stop hook's request, which the harness makes once a turn has its reply.
fn stop_call(id: &str) -> Value {
    json!({"callHookRequest": {"requestId": id, "stopArgs": {"trajectoryId": MAIN}}})
}

#[tokio::test]
async fn test_a_run_end_hook_is_answered_before_the_halt() {
    // The harness (0.1.24) acts on no halt until it has the answer.
    let builder = AntigravityAgent::builder().on_stop(|_| {
        std::thread::sleep(Duration::from_millis(400));
        StopDecision::Stop
    });
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let turn = agent.start_turn("one");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.say("reply").await;
    harness.send(stop_call("r-1")).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    turn.cancel();
    let answer = harness.expect("callHookResponse").await;
    assert_eq!(answer["requestId"], "r-1", "{answer}");
    harness.expect("haltRequest").await;
    harness.state("STATE_FULLY_IDLE").await;
    let response = turn.response().await.unwrap();
    assert!(response.was_cancelled());
    assert_eq!(response.text(), "reply");
    // The hook's own answer, when it comes, is nobody's.
    tokio::time::sleep(Duration::from_millis(400)).await;
    harness.expect_silence().await;
}

// =============================================================================
// After the session
// =============================================================================

#[tokio::test]
async fn test_nothing_is_written_once_the_session_is_over() {
    let builder = AntigravityAgent::builder().on_session_end(|| {});
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let first = agent.start_turn("one");
    let second = agent.start_turn("two");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness
        .send(json!({"trajectoryStateUpdate": {
            "trajectoryId": MAIN, "state": "STATE_FULLY_IDLE", "error": "broke 7711"
        }}))
        .await;
    let failed = first.response().await.expect_err("the run failed");
    assert!(failed.to_string().contains("broke 7711"), "{failed}");
    assert_closed(
        &second.response().await,
        "an earlier turn ended the session",
    );
    harness.expect_silence().await;
    // Nor for the session-end hook, which only a session that goes on has.
    stop(&agent).await;
    harness.expect_closed().await;
}

#[tokio::test]
async fn test_a_request_beside_the_failure_that_ends_the_session_goes_unanswered() {
    let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    let turn = agent.start_turn("one");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness
        .send(json!({"stepUpdate": {
            "trajectoryId": MAIN, "stepIndex": 1, "state": "STATE_WAITING_FOR_USER",
            "source": "SOURCE_SYSTEM", "toolConfirmationRequest": {},
            "error": {"errorMessage": "bad key", "httpCode": 401}
        }}))
        .await;
    turn.response().await.expect_err("the backend refused");
    harness.expect_silence().await;
}

struct Panics;

impl WireInspector for Panics {
    fn on_event(&self, event: &WireEvent) {
        if format!("{event:?}").contains("break 4410") {
            panic!("inspector panic 4411");
        }
    }
}

#[test]
fn test_an_inspector_that_panics_is_logged_and_ends_nothing() {
    let (text, messages) = logged(async {
        let builder = AntigravityAgent::builder().add_wire_inspector(Arc::new(Panics));
        let (agent, mut harness) = StandIn::spawn(builder).await;
        let turn = agent.start_turn("break 4410");
        harness.answer("break 4410 too").await;
        let response = turn.response().await.unwrap();
        assert!(agent.is_alive());
        response.text().to_string()
    });
    assert_eq!(text, "break 4410 too");
    assert!(logs(&messages, "inspector panic 4411"), "{messages:?}");
}

#[tokio::test]
async fn test_a_driver_that_breaks_ends_the_session_and_says_so() {
    let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    let deliver = trigger_delivery(&agent.commands, &agent.life);
    let turn = agent.start_turn("one");
    harness.expect("userInput").await;
    let trigger = tokio::spawn(deliver("tick".to_string()));
    tokio::task::yield_now().await;
    assert!(agent.commands.send(Command::Panic).is_ok());
    // On its way to the driver as it breaks.
    let behind = agent.start_turn("two");
    let cause = "task panicked";
    assert_closed(&turn.response().await, cause);
    assert_closed(&behind.response().await, cause);
    assert_closed(&trigger.await.unwrap(), cause);
    assert!(!agent.is_alive());
    let late = agent.chat("three").await.expect_err("nobody runs it");
    assert!(late.to_string().contains(cause), "{late}");
    let late = deliver("tock".to_string()).await.expect_err("nor this");
    assert!(late.to_string().contains(cause), "{late}");
    agent.shutdown().await.unwrap();
}

// =============================================================================
// The post-turn hook
// =============================================================================

/// What a post-turn hook saw.
struct Hooked {
    texts: Arc<Mutex<Vec<String>>>,
    called: Arc<Notify>,
    /// Dropping it lets the calls that block return.
    release: std::sync::mpsc::Sender<()>,
}

/// Adds a post-turn hook that records each text it is given, blocks on a
/// "slow" one and panics on a "panic" one.
fn post_turns(builder: AgentBuilder) -> (AgentBuilder, Hooked) {
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = Mutex::new(released);
    let hooked = Hooked {
        texts: Arc::default(),
        called: Arc::default(),
        release,
    };
    let (texts, called) = (Arc::clone(&hooked.texts), Arc::clone(&hooked.called));
    let builder = builder.on_post_turn(move |turn| {
        assert_eq!(turn.trajectory_id.as_deref(), Some(MAIN));
        texts.lock().unwrap().push(turn.response_text.clone());
        called.notify_one();
        if turn.response_text.contains("slow") {
            let _ = released.lock().unwrap().recv();
        }
        assert!(!turn.response_text.contains("panic"), "hook panic 4501");
    });
    (builder, hooked)
}

#[tokio::test]
async fn test_a_response_and_the_next_message_wait_for_the_post_turn_hook() {
    let builder = AntigravityAgent::builder().without_turn_timeout();
    let (builder, hooked) = post_turns(builder);
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let mut first = agent.start_turn("one");
    harness.answer("slow 1").await;
    hooked.called.notified().await;
    let second = agent.start_turn("two");
    harness.expect_silence().await;
    // The reply's events are out; its end is not.
    assert!(matches!(
        first.next().await,
        Some(Ok(AgentEvent::TextDelta { .. }))
    ));
    let early = tokio::time::timeout(Duration::from_millis(50), first.next()).await;
    assert!(early.is_err(), "{early:?}");
    drop(hooked.release);
    let response = first.response().await.unwrap();
    assert_eq!(response.text(), "slow 1");
    assert!(!response.was_cancelled());
    harness.answer("2").await;
    assert_eq!(second.response().await.unwrap().text(), "2");
    assert_eq!(*hooked.texts.lock().unwrap(), ["slow 1", "2"]);
}

/// The harness makes no call for these: the run goes on, or rests.
#[tokio::test]
async fn test_the_post_turn_hook_runs_for_every_turn_that_ends_with_a_response() {
    let (builder, hooked) = post_turns(AntigravityAgent::builder());
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let first = agent.start_turn("one");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.say("1").await;
    harness.state("STATE_WAITING_FOR_TASKS").await;
    assert!(first.response().await.unwrap().has_pending_tasks());
    assert_eq!(*hooked.texts.lock().unwrap(), ["1"]);
    // The agent's own turn, which nobody reads, and a chat after it.
    harness.wake("stand-in/task-2").await;
    harness.finish("task").await;
    let second = agent.start_turn("two");
    harness.answer("2").await;
    second.response().await.unwrap();
    assert_eq!(*hooked.texts.lock().unwrap(), ["1", "task", "2"]);
    // Not for one that was cancelled, or that failed.
    let third = agent.start_turn("three");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.say("3").await;
    third.cancel();
    harness.expect("haltRequest").await;
    harness.state("STATE_FULLY_IDLE").await;
    assert!(third.response().await.unwrap().was_cancelled());
    let fourth = agent.start_turn("four");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.fail_backend(400).await;
    fourth.response().await.expect_err("the backend failed");
    assert_eq!(hooked.texts.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn test_a_post_turn_hook_past_the_deadline_fails_its_turn_alone() {
    let turn_timeout = Duration::from_secs(1);
    let builder = AntigravityAgent::builder().with_turn_timeout(turn_timeout);
    let (builder, hooked) = post_turns(builder);
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let turn = agent.start_turn("one");
    harness.answer("slow 1").await;
    let failed = turn.response().await;
    let operation = timed_out(&failed, turn_timeout);
    assert!(operation.contains("post-turn hook"), "{operation}");
    // The harness was done: nothing is halted, and the next turn runs, its
    // hook beside the one left behind.
    let next = agent.start_turn("two");
    harness.answer("2").await;
    assert_eq!(next.response().await.unwrap().text(), "2");
    drop(hooked.release);
}

#[tokio::test]
async fn test_a_cancel_during_the_post_turn_hook_halts_nothing() {
    let (builder, hooked) = post_turns(AntigravityAgent::builder());
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let turn = agent.start_turn("one");
    harness.answer("slow 1").await;
    hooked.called.notified().await;
    let next = agent.start_turn("two");
    turn.cancel();
    let response = turn.response().await.unwrap();
    assert!(response.was_cancelled());
    assert_eq!(response.text(), "slow 1");
    harness.answer("2").await;
    assert_eq!(next.response().await.unwrap().text(), "2");
    drop(hooked.release);
    assert_eq!(*hooked.texts.lock().unwrap(), ["slow 1", "2"]);
}

#[test]
fn test_a_post_turn_hook_that_panics_is_logged_and_ends_nothing() {
    let ((), messages) = logged(async {
        let (builder, _hooked) = post_turns(AntigravityAgent::builder());
        let (agent, mut harness) = StandIn::spawn(builder).await;
        for text in ["panic 1", "2"] {
            let turn = agent.start_turn("go");
            harness.answer(text).await;
            assert_eq!(turn.response().await.unwrap().text(), text);
        }
    });
    assert!(logs(&messages, "hook panic 4501"), "{messages:?}");
}

/// Starts a turn whose post-turn hook is slow and leaves a task at work, then
/// has the agent's own turn end behind that hook.
async fn two_ended_turns(
    agent: &AntigravityAgent,
    harness: &mut StandIn,
    hooked: &Hooked,
) -> AgentTurn {
    let first = agent.start_turn("one");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.say("slow 1").await;
    harness.state("STATE_WAITING_FOR_TASKS").await;
    hooked.called.notified().await;
    harness.wake("stand-in/task-2").await;
    harness.finish("task").await;
    // Read by the driver before anything the test does next.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(*hooked.texts.lock().unwrap(), ["slow 1"]);
    first
}

#[tokio::test]
async fn test_a_turn_behind_anothers_post_turn_hook_has_its_own_when_the_session_ends() {
    let (builder, hooked) = post_turns(AntigravityAgent::builder());
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let mut background = agent.background_turns();
    let first = two_ended_turns(&agent, &mut harness, &hooked).await;
    stop(&agent).await;
    assert_eq!(first.response().await.unwrap().text(), "slow 1");
    let second = background.next().await.expect("the agent's own turn");
    assert_eq!(second.response().await.unwrap().text(), "task");
    // One at a time, after the session too.
    assert_eq!(*hooked.texts.lock().unwrap(), ["slow 1"]);
    drop(hooked.release);
    hooked.called.notified().await;
    assert_eq!(*hooked.texts.lock().unwrap(), ["slow 1", "task"]);
}

#[tokio::test]
async fn test_a_turn_behind_anothers_post_turn_hook_says_so_at_its_deadline() {
    let turn_timeout = Duration::from_secs(1);
    let builder = AntigravityAgent::builder().with_turn_timeout(turn_timeout);
    let (builder, hooked) = post_turns(builder);
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let mut background = agent.background_turns();
    let first = two_ended_turns(&agent, &mut harness, &hooked).await;
    let second = background.next().await.expect("the agent's own turn");
    let (first, second) = tokio::join!(first.response(), second.response());
    let operation = timed_out(&first, turn_timeout);
    assert!(operation.contains("(the post-turn hook"), "{operation}");
    let operation = timed_out(&second, turn_timeout);
    assert!(operation.contains("(an earlier turn's"), "{operation}");
    drop(hooked.release);
}

#[tokio::test]
async fn test_a_session_that_ends_does_not_wait_for_the_post_turn_hook() {
    for shuts_down in [true, false] {
        let (builder, hooked) = post_turns(AntigravityAgent::builder());
        let (agent, mut harness) = StandIn::spawn(builder).await;
        let turn = agent.start_turn("one");
        harness.answer("slow 1").await;
        hooked.called.notified().await;
        let behind = agent.start_turn("two");
        if shuts_down {
            stop(&agent).await;
        } else {
            harness.hang_up().await;
        }
        let response = turn.response().await.expect("the agent had answered");
        assert_eq!(response.text(), "slow 1");
        behind.response().await.expect_err("never sent");
        assert!(!agent.is_alive());
        drop(hooked.release);
    }
}

// =============================================================================
// Failures nobody reads
// =============================================================================

#[test]
fn test_a_detached_turns_failure_is_logged() {
    let ((), messages) = logged(async {
        let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
        agent.start_turn(Prompt::new()).detach();
        agent.start_turn("one").detach();
        harness.expect("userInput").await;
        harness.echo_user().await;
        harness.fail_backend(400).await;
        assert_closed(&agent.chat("two").await, "HTTP 400");
    });
    let warned = |text: &str| {
        messages
            .iter()
            .any(|m| m.contains(text) && m.contains("Agent turn"))
    };
    assert!(warned("which was detached, failed"), "{messages:?}");
    assert!(warned("which nobody reads, failed"), "{messages:?}");
}

#[test]
fn test_a_turn_left_behind_at_shutdown_is_not_a_failure_to_log() {
    let ((), messages) = logged(async {
        let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
        agent.start_turn("one").detach();
        harness.expect("userInput").await;
        harness.echo_user().await;
        agent.shutdown().await.unwrap();
    });
    assert!(!logs(&messages, "which nobody reads"), "{messages:?}");
}
