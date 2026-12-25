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
    let deliver = trigger_delivery(&agent.commands);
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
    agent.shutdown().await.unwrap();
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
