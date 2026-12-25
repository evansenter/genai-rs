//! The agent and its driver against a stand-in harness.

// The stand-in harness is a shell script.
#![cfg(unix)]

use std::sync::atomic::{AtomicBool, AtomicUsize};

use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::{Barrier, Notify};

use super::super::driver::ending::SESSION_END_TIMEOUT;
use super::super::stand_in::{GUARD, MAIN, STAND_IN_STDERR, StandIn, hold_the_sink, logged, logs};
use super::*;
use crate::antigravity::{AgentEvent, DEFAULT_TURN_TIMEOUT, Prompt, TurnFailure};
use crate::function_calling::CallableFunction;
use crate::{FunctionDeclaration, FunctionFuture, FunctionParameters};

/// Fails the test when `call` outlasts [`GUARD`].
async fn settled<T>(call: impl Future<Output = T>) -> T {
    tokio::time::timeout(GUARD, call)
        .await
        .expect("gives up rather than hanging")
}

/// The operation of a turn timeout of `turn_timeout`.
fn timed_out<T: std::fmt::Debug>(
    result: &Result<T, AntigravityError>,
    turn_timeout: Duration,
) -> &str {
    match result {
        Err(AntigravityError::Timeout { operation, timeout }) if *timeout == turn_timeout => {
            operation
        }
        other => panic!("expected the turn timeout: {other:?}"),
    }
}

/// Asserts a `ConnectionClosed` whose message contains `cause`, with the
/// harness's stderr.
fn assert_closed<T: std::fmt::Debug>(result: &Result<T, AntigravityError>, cause: &str) {
    let Err(AntigravityError::ConnectionClosed { message, stderr }) = result else {
        panic!("expected ConnectionClosed: {result:?}");
    };
    assert!(message.contains(cause), "{message}");
    assert!(stderr.contains(STAND_IN_STDERR), "{stderr}");
}

/// Whether `elapsed` is `bound`, give or take a moment.
fn at(elapsed: Duration, bound: Duration) -> bool {
    elapsed >= bound && elapsed < bound + Duration::from_secs(1)
}

type Body = Box<dyn Fn() -> FunctionFuture<'static> + Send + Sync>;

/// A custom tool with no arguments.
struct Tool(&'static str, Body);

impl CallableFunction for Tool {
    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration::new(
            self.0.to_string(),
            "A test tool".to_string(),
            FunctionParameters::new("object".to_string(), json!({}), vec![]),
        )
    }

    fn call(&self, _args: Value) -> FunctionFuture<'_> {
        (self.1)()
    }
}

fn tool<F>(name: &'static str, body: impl Fn() -> F + Send + Sync + 'static) -> AgentBuilder
where
    F: Future<Output = Value> + Send + 'static,
{
    let body: Body = Box::new(move || {
        let run = body();
        Box::pin(async move { Ok(run.await) })
    });
    AntigravityAgent::builder().add_tool(Tool(name, body))
}

#[test]
fn test_the_agent_and_its_turns_can_move_between_tasks() {
    fn shared<T: Send + Sync + 'static>() {}
    fn sent<T: Send + 'static>() {}
    shared::<AntigravityAgent>();
    shared::<super::super::CancelHandle>();
    sent::<AgentTurn>();
    sent::<BackgroundTurns>();
}

// =============================================================================
// Turns
// =============================================================================

#[tokio::test]
async fn test_chats_from_several_tasks_are_answered_in_order() {
    let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    let first = agent.start_turn("one");
    let second = agent.start_turn("two");
    let sent = harness.expect("userInput").await;
    assert!(sent.to_string().contains("one"), "{sent}");
    harness.expect_silence().await;
    harness.echo_user().await;
    harness.finish("1").await;
    let sent = harness.expect("userInput").await;
    assert!(sent.to_string().contains("two"), "{sent}");
    harness.echo_user().await;
    harness.finish("2").await;
    // Read in the other order, on other tasks.
    let second = tokio::spawn(second.response()).await.unwrap().unwrap();
    let first = tokio::spawn(first.response()).await.unwrap().unwrap();
    assert_eq!((first.text(), second.text()), ("1", "2"));
}

#[tokio::test]
async fn test_an_empty_prompt_fails_its_turn_unsent() {
    let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    let error = agent
        .chat(Prompt::new())
        .await
        .expect_err("nothing to send");
    assert!(matches!(error, AntigravityError::Config(_)), "{error:?}");
    harness.expect_silence().await;
}

#[tokio::test]
async fn test_a_triggers_empty_message_is_refused_unsent() {
    let (told, refused) = oneshot::channel();
    let builder = AntigravityAgent::builder().add_custom_trigger(|context| async move {
        let _ = told.send(context.send("").await);
        // The harness takes a blank one.
        context.send(" ").await
    });
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let error = refused.await.unwrap().expect_err("nothing to send");
    assert!(
        matches!(&error, AntigravityError::Config(m) if m.contains("must not be empty")),
        "{error:?}"
    );
    assert_eq!(harness.expect("automatedTrigger").await, json!(" "));
    assert!(agent.is_alive());
}

#[tokio::test]
async fn test_a_message_the_client_cannot_read_fails_the_turn_at_work_alone() {
    let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    let first = agent.start_turn("one");
    let second = agent.start_turn("two");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.send(json!({"stepUpdate": 7})).await;
    let error = first.response().await.expect_err("unreadable");
    assert!(
        matches!(error, AntigravityError::Protocol { .. }),
        "{error:?}"
    );
    // What it left running is halted, and the next goes out after it.
    harness.expect("haltRequest").await;
    harness.state("STATE_FULLY_IDLE").await;
    harness.answer("2").await;
    assert_eq!(second.response().await.unwrap().text(), "2");
}

#[tokio::test]
async fn test_a_dropped_chat_stops_its_turn_and_a_detached_one_runs_on() {
    let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    let chat = agent.chat("one");
    tokio::select! {
        _ = chat => panic!("nothing answered it"),
        () = async {
            harness.expect("userInput").await;
            harness.echo_user().await;
        } => {}
    }
    harness.expect("haltRequest").await;
    harness.state("STATE_FULLY_IDLE").await;

    agent.start_turn("two").detach();
    harness.answer("2").await;
    let third = agent.start_turn("three");
    harness.answer("3").await;
    assert_eq!(third.response().await.unwrap().text(), "3");
}

#[tokio::test]
async fn test_a_cancelled_turn_drops_its_running_tool() {
    let started = Arc::new(Notify::new());
    let dropped = Arc::new(Notify::new());
    struct OnDrop(Arc<Notify>);
    impl Drop for OnDrop {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }
    let (starts, drops) = (Arc::clone(&started), Arc::clone(&dropped));
    let builder = tool("hangs", move || {
        let guard = OnDrop(Arc::clone(&drops));
        let starts = Arc::clone(&starts);
        async move {
            let _guard = guard;
            starts.notify_one();
            std::future::pending().await
        }
    });
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let turn = agent.start_turn("go");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.say("so far").await;
    harness.call_tool("t-1", "hangs").await;
    started.notified().await;
    turn.cancel();
    dropped.notified().await;
    harness.expect_refusal("t-1").await;
    harness.expect("haltRequest").await;
    // A call that was on its way is refused too.
    harness.call_tool("t-2", "hangs").await;
    harness.expect_refusal("t-2").await;
    harness.state("STATE_FULLY_IDLE").await;
    let response = turn.response().await.unwrap();
    assert!(response.was_cancelled());
    assert_eq!(response.text(), "so far");
}

#[tokio::test]
async fn test_tools_that_need_each_other_finish() {
    // Two subagents' calls, each waiting for the other's.
    let barrier = Arc::new(Barrier::new(2));
    let builder = tool("meets", move || {
        let barrier = Arc::clone(&barrier);
        async move {
            barrier.wait().await;
            json!({"met": true})
        }
    });
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let turn = agent.start_turn("go");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.call_tool("t-1", "meets").await;
    harness.call_tool("t-2", "meets").await;
    for _ in 0..2 {
        let answer = harness.expect("toolResponse").await;
        assert!(answer.to_string().contains("met"), "{answer}");
    }
    harness.finish("done").await;
    assert_eq!(turn.response().await.unwrap().text(), "done");
}

#[tokio::test]
async fn test_a_tool_that_panics_leaves_the_session_whole() {
    let builder = tool("breaks", || async { panic!("tool panic 5521") });
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let turn = agent.start_turn("go");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.call_tool("t-1", "breaks").await;
    let answer = harness.expect("toolResponse").await;
    assert!(answer.to_string().contains("tool panic 5521"), "{answer}");
    harness.finish("done").await;
    assert_eq!(turn.response().await.unwrap().text(), "done");
    assert!(agent.is_alive());
}

// =============================================================================
// The agent's own turns
// =============================================================================

#[tokio::test]
async fn test_the_agents_own_turns_run_unwatched_and_wait_for_their_subscriber() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let builder = tool("counts", move || {
        let calls = counted.fetch_add(1, Ordering::SeqCst);
        async move { json!({"calls": calls}) }
    });
    let (agent, mut harness) = StandIn::spawn(builder).await;

    // Nobody subscribed: the turn's tool runs all the same.
    harness.wake("automated_trigger").await;
    harness.call_tool("t-1", "counts").await;
    harness.expect("toolResponse").await;
    harness.finish("unwatched").await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Subscribed: each turn is there, however late it is read. A chat's is
    // not among them.
    let mut turns = agent.background_turns();
    let chat = agent.start_turn("hi");
    harness.answer("chat").await;
    assert_eq!(chat.response().await.unwrap().text(), "chat");
    harness.wake("automated_trigger").await;
    harness.finish("first").await;
    harness.wake("stand-in/task-3").await;
    harness.finish("second").await;
    let first = turns.next().await.unwrap();
    assert_eq!(first.origin(), &TurnOrigin::Trigger);
    let mut second = turns.next().await.unwrap();
    let task = TurnOrigin::Task {
        id: "stand-in/task-3".to_string(),
    };
    assert_eq!(second.origin(), &task);
    assert_eq!(first.response().await.unwrap().text(), "first");
    let event = second.next().await.unwrap().unwrap();
    assert!(
        matches!(&event, AgentEvent::TextDelta { text, .. } if text == "second"),
        "{event:?}"
    );

    // Another subscriber takes over, and the first stream ends.
    let mut others = agent.background_turns();
    assert!(turns.next().await.is_none());
    agent.shutdown().await.unwrap();
    assert!(others.next().await.is_none(), "the session is over");
    assert!(agent.background_turns().next().await.is_none());
}

#[tokio::test]
async fn test_a_chat_behind_the_agents_own_turn_waits_without_halting_it() {
    let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    let mut turns = agent.background_turns();
    harness.wake("automated_trigger").await;
    let own = turns.next().await.unwrap();
    let chat = agent.start_turn("hi");
    harness.expect_silence().await;
    harness.finish("own").await;
    assert_eq!(own.response().await.unwrap().text(), "own");
    harness.answer("chat").await;
    assert_eq!(chat.response().await.unwrap().text(), "chat");
}

#[tokio::test]
async fn test_a_triggers_delivery_waits_for_the_turn_at_work() {
    let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    let deliver = trigger_delivery(&agent.commands, &agent.life);
    let turn = agent.start_turn("hi");
    harness.expect("userInput").await;
    harness.echo_user().await;
    let mut delivery = tokio::spawn(deliver("tick".to_string()));
    let early = tokio::time::timeout(Duration::from_millis(100), &mut delivery).await;
    assert!(early.is_err(), "{early:?}");
    harness.finish("done").await;
    turn.response().await.unwrap();
    assert_eq!(harness.expect("automatedTrigger").await, json!("tick"));
    delivery.await.unwrap().unwrap();
    // A trigger whose task is gone takes its message back.
    let gone = tokio::spawn(deliver("late".to_string()));
    tokio::task::yield_now().await;
    gone.abort();
    let _ = gone.await;
    harness.wake("automated_trigger").await;
    harness.finish("").await;
    harness.expect_silence().await;
}

// =============================================================================
// Deadlines
// =============================================================================

#[tokio::test]
async fn test_a_harness_that_stops_reading_fails_each_turn_at_its_deadline() {
    // A turn timeout shorter than a send's own 30 s bound, and the default
    // one, which is longer: each turn fails at its own deadline.
    let short = Duration::from_secs(10);
    for (builder, turn_timeout) in [
        (AntigravityAgent::builder().with_turn_timeout(short), short),
        (AntigravityAgent::builder(), DEFAULT_TURN_TIMEOUT),
    ] {
        let (agent, _harness) = StandIn::spawn(builder).await;
        tokio::time::pause();
        // Larger than loopback's socket buffers, as inline media can be, so
        // its send to a peer that does not read cannot complete.
        let started = tokio::time::Instant::now();
        let first = settled(agent.chat("x".repeat(32 << 20))).await;
        let operation = timed_out(&first, turn_timeout);
        assert!(
            operation.contains("did not take the message"),
            "{operation}"
        );
        assert!(at(started.elapsed(), turn_timeout), "{started:?}");

        let started = tokio::time::Instant::now();
        let second = settled(agent.chat("again")).await;
        if turn_timeout == short {
            timed_out(&second, turn_timeout);
            assert!(at(started.elapsed(), turn_timeout), "{started:?}");
            assert!(agent.is_alive(), "it may still be taken");
        } else {
            // Nothing can follow a message stuck half-way for that long.
            assert_closed(&second, "stopped reading: it did not take the message");
            assert!(!agent.is_alive());
        }
        tokio::time::resume();
    }
}

#[tokio::test]
async fn test_the_turn_deadline_counts_the_wait_behind_other_turns() {
    let turn_timeout = Duration::from_millis(400);
    let builder = AntigravityAgent::builder().with_turn_timeout(turn_timeout);
    let (agent, mut harness) = StandIn::spawn(builder).await;
    // The agent's own turn holds the chat up, and is bounded itself.
    let mut turns = agent.background_turns();
    let chat = agent.start_turn("held up");
    harness.expect("userInput").await;
    harness.wake("automated_trigger").await;
    let own = turns.next().await.unwrap();
    let queued = agent.chat("behind").await;
    let operation = timed_out(&queued, turn_timeout);
    assert!(
        operation.contains("before the message was sent"),
        "{operation}"
    );
    timed_out(&chat.response().await, turn_timeout);
    timed_out(&own.response().await, turn_timeout);
    harness.expect("haltRequest").await;
    harness.expect_silence().await;
}

#[tokio::test]
async fn test_a_reply_mid_turn_is_bounded_by_the_turn_deadline_alone() {
    // #552: replies went through the session's 30 s bound on a send, so a
    // turn whose deadline was further off failed at 30 s.
    let turn_timeout = Duration::from_secs(120);
    for (hold, goes_out) in [(45, true), (300, false)] {
        let builder = AntigravityAgent::builder().with_turn_timeout(turn_timeout);
        let (agent, mut harness) = StandIn::spawn(builder).await;
        let turn = agent.start_turn("go");
        harness.expect("userInput").await;
        let releaser = hold_the_sink(&harness.sink, Duration::from_secs(hold)).await;
        harness.echo_user().await;
        harness.call_post_tool("r-3470").await;
        // Real time, for the messages to arrive before the clock runs.
        tokio::time::sleep(Duration::from_millis(100)).await;
        tokio::time::pause();
        if goes_out {
            settled(releaser).await.unwrap();
            tokio::time::resume();
            let answer = harness.expect("callHookResponse").await;
            assert!(answer.to_string().contains("r-3470"), "{answer}");
            harness.finish("done").await;
            turn.response().await.unwrap();
        } else {
            let failed = settled(turn.response()).await;
            let operation = timed_out(&failed, turn_timeout);
            assert!(operation.contains("a hook's answer"), "{operation}");
            releaser.abort();
            tokio::time::resume();
        }
    }
}

#[tokio::test]
async fn test_a_turn_timeout_names_the_tool_or_hook_still_running() {
    let turn_timeout = Duration::from_millis(300);
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = Mutex::new(released);
    let builder = tool("hangs", std::future::pending)
        .with_turn_timeout(turn_timeout)
        .on_post_tool(move |_| {
            let _ = released.lock().unwrap().recv();
        });
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let turn = agent.start_turn("go");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.call_tool("t-1", "hangs").await;
    let failed = turn.response().await;
    let operation = timed_out(&failed, turn_timeout);
    assert!(operation.contains("hangs"), "{operation}");
    assert!(operation.contains("still running"), "{operation}");
    harness.expect_refusal("t-1").await;
    harness.expect("haltRequest").await;
    harness.state("STATE_FULLY_IDLE").await;

    // A hook that blocks its thread is left behind, and the turn ends.
    let turn = agent.start_turn("again");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.call_post_tool("r-1").await;
    let failed = turn.response().await;
    let operation = timed_out(&failed, turn_timeout);
    assert!(operation.contains("post-tool"), "{operation}");
    drop(release);
}

#[tokio::test]
async fn test_a_turn_timeout_too_large_for_the_clock_runs_without_a_deadline() {
    // J-12: `with_turn_timeout(Duration::MAX)` panicked at the first turn.
    let builder = AntigravityAgent::builder().with_turn_timeout(Duration::MAX);
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let turn = agent.start_turn("hi");
    harness.expect("userInput").await;
    harness.echo_user().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    tokio::time::pause();
    let waited = tokio::time::timeout(GUARD, turn.response()).await;
    assert!(waited.is_err(), "no deadline ends the turn: {waited:?}");
    tokio::time::resume();
    // Nor one the agent starts itself.
    harness.expect("haltRequest").await;
    harness.state("STATE_FULLY_IDLE").await;
    let mut turns = agent.background_turns();
    agent.chat(Prompt::new()).await.unwrap_err();
    harness.wake("automated_trigger").await;
    harness.finish("own").await;
    let own = turns.next().await.unwrap();
    assert_eq!(own.response().await.unwrap().text(), "own");
}

// =============================================================================
// The session's end
// =============================================================================

#[tokio::test]
async fn test_when_the_session_ends_every_turn_fails_with_why() {
    let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    let deliver = trigger_delivery(&agent.commands, &agent.life);
    let first = agent.start_turn("one");
    let second = agent.start_turn("two");
    let trigger = tokio::spawn(deliver("tick".to_string()));
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.fail_backend(400).await;
    let failed = first.response().await.expect_err("the backend failed");
    assert!(
        matches!(
            &failed,
            AntigravityError::Turn {
                kind: TurnFailure::ModelBackend { status: 400 },
                ..
            }
        ),
        "{failed:?}"
    );
    let cause = "an earlier turn ended the session (model backend error, HTTP 400)";
    assert_closed(&second.response().await, cause);
    assert_closed(&trigger.await.unwrap(), cause);

    // Later calls fail at once, with nobody left to send to.
    assert!(!agent.is_alive());
    assert_closed(&agent.chat("three").await, cause);
    assert_closed(&deliver("tock".to_string()).await, cause);
    assert!(agent.background_turns().next().await.is_none());
    agent.shutdown().await.unwrap();
}

#[tokio::test]
async fn test_a_harness_that_hangs_up_fails_what_is_pending_and_what_follows() {
    let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    let turn = agent.start_turn("one");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.say("half").await;
    harness.hang_up().await;
    // What had arrived is there to read, then the reason.
    let events: Vec<_> = turn.collect().await;
    assert!(
        matches!(&events[0], Ok(AgentEvent::TextDelta { text, .. }) if text == "half"),
        "{events:?}"
    );
    let end = events.into_iter().next_back().unwrap();
    assert_closed(&end, "closed the WebSocket mid-turn");
    assert_closed(&agent.chat("two").await, "the harness ended the session");
    assert!(!agent.is_alive());
}

#[tokio::test]
async fn test_a_session_that_ends_between_turns_is_noticed_without_a_call() {
    let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    let mut turns = agent.background_turns();
    harness.wake("automated_trigger").await;
    harness.fail_backend(400).await;
    let own = turns.next().await.unwrap();
    own.response().await.expect_err("the backend failed");
    assert!(turns.next().await.is_none());
    assert!(!agent.is_alive());
    assert_closed(&agent.chat("hi").await, "HTTP 400");
}

#[tokio::test]
async fn test_shutdown_fails_the_pending_turns_and_can_be_called_again() {
    let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    let turn = agent.start_turn("one");
    harness.expect("userInput").await;
    let (one, other) = tokio::join!(agent.shutdown(), agent.shutdown());
    one.unwrap();
    other.unwrap();
    agent.shutdown().await.unwrap();
    assert_closed(&turn.response().await, "shut down");
    let late = agent.chat("two").await.expect_err("shut down");
    assert!(late.to_string().contains("shut down"), "{late}");
    assert!(!agent.is_alive());
}

#[tokio::test]
async fn test_dropping_the_agent_fails_the_turns_that_outlive_it() {
    let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    let turn = agent.start_turn("one");
    harness.expect("userInput").await;
    drop(agent);
    let error = turn.response().await.expect_err("nobody runs it");
    assert!(
        matches!(error, AntigravityError::ConnectionClosed { .. }),
        "{error:?}"
    );
}

// =============================================================================
// Session-end hooks
// =============================================================================

/// A builder whose session-end hook reports on the channel, then blocks
/// until the sender returned drops.
fn session_end_hook(blocks: bool) -> (AgentBuilder, Arc<AtomicBool>, std::sync::mpsc::Sender<()>) {
    let ran = Arc::new(AtomicBool::new(false));
    let hook_ran = Arc::clone(&ran);
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = Mutex::new(released);
    let builder = AntigravityAgent::builder().on_session_end(move || {
        hook_ran.store(true, Ordering::SeqCst);
        if blocks {
            let _ = released.lock().unwrap().recv_timeout(GUARD);
        }
    });
    (builder, ran, release)
}

/// Stops `agent`'s driver, without waiting for the process, and returns how
/// long it took.
async fn stop(agent: &AntigravityAgent) -> Duration {
    let started = tokio::time::Instant::now();
    let (done, stopped) = oneshot::channel();
    assert!(agent.commands.send(Command::Shutdown(done)).is_ok());
    settled(stopped).await.unwrap();
    started.elapsed()
}

fn session_end_call() -> Value {
    json!({"callHookRequest": {
        "requestId": "hook-1", "type": "LIFECYCLE_HOOK_ON_SESSION_END"
    }})
}

#[test]
fn test_session_end_runs_the_hook_and_returns_on_the_harness_confirmation() {
    let (builder, ran, _release) = session_end_hook(false);
    let (elapsed, messages) = logged(async {
        let (agent, mut harness) = StandIn::spawn(builder).await;
        let turn = agent.start_turn("under way");
        harness.expect("userInput").await;
        harness.echo_user().await;
        harness.say("half").await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (elapsed, ()) = tokio::join!(stop(&agent), async {
            // The run nobody waits for any more is stopped first.
            harness.expect("haltRequest").await;
            harness.expect("sessionEndRequest").await;
            harness.send(session_end_call()).await;
            harness.expect("callHookResponse").await;
            // Neither is the end.
            harness.state("STATE_CANCELLED").await;
            harness.call_tool("t-1", "late").await;
            harness.expect("toolResponse").await;
            harness.send(json!({"sessionEndResponse": true})).await;
        });
        assert_closed(&turn.response().await, "shut down");
        elapsed
    });
    assert!(ran.load(Ordering::SeqCst), "the session-end hook ran");
    assert!(elapsed < SESSION_END_TIMEOUT / 2, "{elapsed:?}");
    assert!(!logs(&messages, "did not finish"), "{messages:?}");
}

#[test]
fn test_session_end_returns_when_the_harness_closes_the_connection() {
    let (builder, _ran, _release) = session_end_hook(false);
    let (elapsed, messages) = logged(async {
        let (agent, mut harness) = StandIn::spawn(builder).await;
        let (elapsed, ()) = tokio::join!(stop(&agent), async {
            harness.expect("sessionEndRequest").await;
            harness.hang_up().await;
        });
        elapsed
    });
    assert!(elapsed < SESSION_END_TIMEOUT / 2, "{elapsed:?}");
    assert!(!logs(&messages, "did not finish"), "{messages:?}");
}

#[test]
fn test_a_session_end_the_harness_never_takes_or_confirms_ends_at_its_bound() {
    for (held, log) in [
        (true, "Could not ask the harness to end the session"),
        (false, "The session-end hooks did not finish"),
    ] {
        let (builder, _ran, _release) = session_end_hook(false);
        let (elapsed, messages) = logged(async {
            let (agent, harness) = StandIn::spawn(builder).await;
            let releaser = if held {
                Some(hold_the_sink(&harness.sink, SESSION_END_TIMEOUT * 2).await)
            } else {
                None
            };
            tokio::time::pause();
            let elapsed = stop(&agent).await;
            tokio::time::resume();
            if let Some(releaser) = releaser {
                releaser.abort();
            }
            elapsed
        });
        assert!(at(elapsed, SESSION_END_TIMEOUT), "{log}: {elapsed:?}");
        assert!(logs(&messages, log), "{messages:?}");
    }
}

#[test]
fn test_session_end_counts_its_send_against_its_budget() {
    let (builder, _ran, _release) = session_end_hook(false);
    let (elapsed, _) = logged(async {
        let (agent, harness) = StandIn::spawn(builder).await;
        // The request goes out late, and the wait for the hooks gets what
        // is left rather than a full budget of its own.
        let releaser = hold_the_sink(&harness.sink, SESSION_END_TIMEOUT * 2 / 3).await;
        tokio::time::pause();
        let elapsed = stop(&agent).await;
        releaser.await.unwrap();
        elapsed
    });
    assert!(at(elapsed, SESSION_END_TIMEOUT), "{elapsed:?}");
}

#[test]
fn test_a_session_end_hook_that_overruns_ends_session_end_at_its_bound() {
    let (builder, ran, release) = session_end_hook(true);
    let (elapsed, messages) = logged(async {
        let (agent, mut harness) = StandIn::spawn(builder).await;
        let (elapsed, ()) = tokio::join!(stop(&agent), async {
            harness.expect("sessionEndRequest").await;
            harness.send(session_end_call()).await;
            while !ran.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tokio::time::pause();
        });
        drop(release);
        elapsed
    });
    assert!(at(elapsed, SESSION_END_TIMEOUT), "{elapsed:?}");
    assert!(logs(&messages, "did not finish"), "{messages:?}");
}

#[tokio::test]
async fn test_the_main_trajectory_is_the_conversation() {
    let (agent, _harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    assert_eq!(agent.conversation_id(), Some(MAIN));
}

// =============================================================================
// What a session starts with, uses and is told
// =============================================================================

#[tokio::test]
async fn test_a_saved_conversation_of_any_size_can_be_resumed() {
    // Over tungstenite's default limits, of 16 MiB for a frame and 64 MiB
    // for a message: the harness sends the history as one frame.
    let long = "x".repeat(65 * 1024 * 1024);
    let response = json!({"cascadeId": MAIN, "history": [{"text": long}]});
    let mut builder = AntigravityAgent::builder();
    let (opening, _harness) = StandIn::open_with(&mut builder, response).await;
    let agent = builder.run(opening);
    let restored = agent.initial_history()[0].text.as_deref().map(str::len);
    assert_eq!(restored, Some(long.len()));
}

fn used(total: u64) -> Value {
    json!({"totalTokenCount": total.to_string()})
}

fn total(usage: Option<super::super::protocol::UsageMetadata>) -> Option<u64> {
    usage.and_then(|usage| usage.total_token_count)
}

#[tokio::test]
async fn test_a_resumed_session_counts_from_its_saved_usage() {
    let response = json!({
        "cascadeId": MAIN, "cumulativeUsage": used(100),
        "trajectoryUsage": [
            {"trajectoryId": MAIN, "usage": used(90)},
            {"trajectoryId": "earlier-subagent", "usage": used(10)}
        ]
    });
    let mut builder = AntigravityAgent::builder();
    let (opening, mut harness) = StandIn::open_with(&mut builder, response).await;
    let agent = builder.run(opening);
    assert_eq!(total(agent.total_usage()), Some(100));

    let turn = agent.start_turn("one");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.report_usage(used(107), used(97)).await;
    harness.finish("1").await;
    let response = turn.response().await.expect("turn");
    assert_eq!(total(response.usage().cloned()), Some(7));
    assert_eq!(total(agent.total_usage()), Some(107));
    let by_trajectory = agent.usage_by_trajectory();
    assert_eq!(total(by_trajectory.get(MAIN).cloned()), Some(97));
    assert_eq!(
        total(by_trajectory.get("earlier-subagent").cloned()),
        Some(10)
    );
}

#[tokio::test]
async fn test_a_failed_turns_usage_can_still_be_read() {
    let (agent, mut harness) = StandIn::spawn(AntigravityAgent::builder()).await;
    assert_eq!(agent.total_usage(), None);
    assert!(agent.usage_by_trajectory().is_empty());
    let turn = agent.start_turn("one");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.report_usage(used(31), used(31)).await;
    harness.fail_backend(400).await;
    turn.response().await.unwrap_err();
    assert!(!agent.is_alive());
    assert_eq!(total(agent.total_usage()), Some(31));
}

#[tokio::test]
async fn test_a_failing_tool_is_answered_with_an_error_not_a_result() {
    let body: Body = Box::new(|| {
        Box::pin(async { Err(crate::FunctionError::ArgumentMismatch("no-4410".into())) })
    });
    let builder = AntigravityAgent::builder()
        .add_tool(Tool("fails", body))
        .add_tool(Tool(
            "reports",
            Box::new(|| Box::pin(async { Ok(json!({"error": "found-4411"})) })),
        ));
    let (agent, mut harness) = StandIn::spawn(builder).await;
    let _turn = agent.start_turn("one");
    harness.expect("userInput").await;
    harness.echo_user().await;
    harness.call_tool("c1", "fails").await;
    let answer = harness.expect("toolResponse").await;
    let error = answer["errorMessage"].as_str().expect("an error");
    assert!(error.contains("no-4410"), "{error}");
    assert!(answer.get("responseJson").is_none(), "{answer}");
    // A result that speaks of an error is the tool's result.
    harness.call_tool("c2", "reports").await;
    let answer = harness.expect("toolResponse").await;
    assert!(answer.get("errorMessage").is_none(), "{answer}");
    assert_eq!(answer["responseJson"], r#"{"error":"found-4411"}"#);
}

#[path = "agent_stop_tests.rs"]
mod stop_tests;
