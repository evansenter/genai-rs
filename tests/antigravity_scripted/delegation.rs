//! When a turn that delegated ends: with the last of its own subagents that
//! owes it a report, whatever another turn's subagents do, and whatever its
//! own subagents fail with. And that stopping one, or shutting down during
//! one, leaves the harness whole.

use super::background::{delegate, last_content};
use super::*;
use genai_rs::antigravity::{AgentTurn, ErrorSeverity, RetryConfig, protocol::TrajectoryState};

/// How long the second turn's subagent works: past anything the first does.
const LONG: Duration = Duration::from_secs(20);

/// The `send_message` call to whoever sent the prompt `first`.
fn message_to_sender(first: &str, message: &str) -> ModelTurn {
    let sender = first
        .split_once("sender=")
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .expect("the prompt names its sender");
    ModelTurn::call(
        "send_message",
        json!({
            "Recipient": sender, "Message": message,
            "toolSummary": "Report", "toolAction": "Reporting"
        }),
    )
}

async fn delegating_agent(fake: &FakeGemini) -> AntigravityAgent {
    scripted_agent(fake)
        .with_capabilities(Capabilities::all())
        .add_policy(policy::allow_all())
        .with_max_subagent_depth(2)
        .with_retry(
            RetryConfig::new()
                .with_max_api_retries(1)
                .with_initial_backoff(Duration::from_millis(100)),
        )
        .spawn()
        .await
        .expect("spawn")
}

/// The id of the subagent the turn delegates to.
async fn subagent_of(turn: &mut AgentTurn) -> String {
    while let Some(event) = turn.next().await {
        if let AgentEvent::SubagentState { id, .. } = event.expect("event") {
            return id;
        }
    }
    panic!("the turn delegated to nobody");
}

// =============================================================================
// A turn is not held for a report nobody will make
// =============================================================================

/// What becomes of the first turn's subagent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// It delegates to one of its own, and reports.
    Delegates,
    /// The model stops it, at the second chat.
    Stopped,
    /// It sends the agent a message, and ends without a report.
    Writes,
}

/// The first chat's subagent meets its `fate` while the second chat's works
/// on, which keeps the main trajectory from going idle. The first chat ends
/// with `reply` all the same.
async fn assert_not_held(fate: Fate, reply: &str) {
    let long_started = Started::default();
    let marks = long_started.clone();
    let stopped = Arc::new(Mutex::new(String::new()));
    let to_stop = Arc::clone(&stopped);
    let fake = FakeGemini::routed(move |request, _| {
        let request = request.json();
        let first = request["contents"][0].to_string();
        let last = last_content(&request);
        let contents = request["contents"].to_string();
        if first.contains("chat-8101") {
            return if last.contains("chat-8101") {
                delegate(&[("helper", "part-8102")])
            } else if last.contains("chat-8103") {
                delegate(&[("helper", "long-8104")])
            } else if last.contains("word-8105") {
                ModelTurn::text("heard-8106")
            } else if last.contains("gone idle") {
                ModelTurn::text("reported-8107")
            } else if fate == Fate::Stopped
                && contents.contains("chat-8103")
                && !contents.contains("manage_subagents")
            {
                ModelTurn::call(
                    "manage_subagents",
                    json!({
                        "Action": "kill", "ConversationIds": [*to_stop.lock().unwrap()],
                        "toolSummary": "Stop", "toolAction": "Stopping"
                    }),
                )
            } else {
                ModelTurn::text("interim-8108")
            };
        }
        if first.contains("long-8104") {
            marks.mark();
            return ModelTurn::text("long-done-8109").delayed(LONG);
        }
        match fate {
            Fate::Delegates if last.contains("part-8102") => delegate(&[("helper", "nested-8110")]),
            Fate::Delegates if first.contains("nested-8110") => {
                ModelTurn::text("nested-done-8111").delayed(Duration::from_secs(3))
            }
            Fate::Delegates => ModelTurn::text("part-done-8112"),
            Fate::Stopped => ModelTurn::text("part-done-8112").delayed(LONG),
            Fate::Writes if !last.contains("functionResponse") => {
                message_to_sender(&first, "word-8105").delayed(Duration::from_secs(1))
            }
            // Once the main trajectory waits for the long one again.
            Fate::Writes => ModelTurn::text("part-done-8112").delayed(Duration::from_secs(2)),
        }
    })
    .await;
    let agent = delegating_agent(&fake).await;
    let mut one = agent.start_turn("chat-8101");
    let id = subagent_of(&mut one).await;
    *stopped.lock().unwrap() = id;
    let asked = Instant::now();
    let two = agent.start_turn("chat-8103");
    let response = one.response().await.expect("the first turn");
    let took = asked.elapsed();
    assert_eq!(response.text(), reply, "{fate:?}");
    assert!(
        took < LONG / 2,
        "{fate:?}: held for the long subagent: {took:?}"
    );
    // The first turn can end before the long one's first model call.
    let has_started = async {
        while long_started.at().is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(LONG / 2, has_started)
        .await
        .expect("the long subagent works");
    two.cancel();
    assert!(
        two.response()
            .await
            .expect("the second turn")
            .was_cancelled()
    );
    agent.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_nested_subagent_does_not_hold_a_finished_turn() {
    assert_not_held(Fate::Delegates, "reported-8107").await;
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_stopped_subagent_does_not_hold_a_finished_turn() {
    assert_not_held(Fate::Stopped, "interim-8108").await;
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_subagent_that_wrote_does_not_hold_a_finished_turn() {
    assert_not_held(Fate::Writes, "heard-8106").await;
}

// =============================================================================
// A subagent's failed model call
// =============================================================================

/// The harness tells the main trajectory's model of the failure, and goes
/// on. The turn shows it as an event, and its outcome is that model's.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_subagents_failed_model_call_is_an_event_of_its_turn() {
    for (status, expected) in [
        (400, ErrorSeverity::Severe),
        (401, ErrorSeverity::Severe),
        (403, ErrorSeverity::Severe),
        // Retried once, in vain.
        (503, ErrorSeverity::Transient),
    ] {
        let fake = FakeGemini::routed(move |request, _| {
            let request = request.json();
            let last = last_content(&request);
            if !request["contents"][0].to_string().contains("chat-8201") {
                ModelTurn::error(status, "refused-8202").delayed(Duration::from_millis(500))
            } else if last.contains("chat-8201") {
                delegate(&[("helper", "part-8203")])
            } else if last.contains("encountered an error") {
                ModelTurn::text("without-it-8204")
            } else if last.contains("chat-8205") {
                ModelTurn::text("next-8206")
            } else {
                ModelTurn::text("interim-8207")
            }
        })
        .await;
        let agent = delegating_agent(&fake).await;
        let mut turn = agent.start_turn("chat-8201");
        let mut errors = Vec::new();
        let mut ended = false;
        while let Some(event) = turn.next().await {
            match event.expect("no failure of the turn's own") {
                AgentEvent::Error {
                    severity,
                    trajectory,
                    ..
                } => errors.push((severity, trajectory)),
                AgentEvent::SubagentState { state, .. } => ended |= state == TrajectoryState::Idle,
                _ => {}
            }
        }
        let response = turn.response().await.expect("the turn goes on");
        assert_eq!(response.text(), "without-it-8204", "{status}");
        assert!(ended, "{status}: the subagent's end is an event");
        assert!(
            errors
                .iter()
                .any(|(severity, trajectory)| *severity == expected
                    && trajectory.is_subagent == Some(true)),
            "{status}: {errors:?}"
        );
        assert!(!response.errors().is_empty(), "{status}");
        let next = agent.chat("chat-8205").await.expect("the session goes on");
        assert_eq!(next.text(), "next-8206", "{status}");
        agent.shutdown().await.expect("shutdown");
    }
}

// =============================================================================
// Stopping a turn that waits on a subagent
// =============================================================================

/// The hooks a test sets, by name, as they run.
type Calls = Arc<Mutex<Vec<String>>>;

/// An agent with a post-turn and a session-end hook, whose first turn, on
/// "chat-8301", waits for a subagent that works for [`LONG`]. Any other chat
/// is answered with "next-8302".
async fn hooked_delegation(turn_timeout: Duration) -> (FakeGemini, AntigravityAgent, Calls) {
    let fake = FakeGemini::routed(|request, _| {
        let request = request.json();
        let last = last_content(&request);
        if !request["contents"][0].to_string().contains("chat-8301") {
            ModelTurn::text("part-done-8303").delayed(LONG)
        } else if last.contains("chat-8301") {
            delegate(&[("helper", "part-8304")])
        } else if last.contains("functionResponse") {
            ModelTurn::text("interim-8305")
        } else {
            ModelTurn::text("next-8302")
        }
    })
    .await;
    let calls = Calls::default();
    let (post, end) = (Arc::clone(&calls), Arc::clone(&calls));
    let agent = scripted_agent(&fake)
        .with_capabilities(Capabilities::all())
        .add_policy(policy::allow_all())
        .with_turn_timeout(turn_timeout)
        .on_post_turn(move |turn| post.lock().unwrap().push(turn.response_text.clone()))
        .on_session_end(move || end.lock().unwrap().push("session-end".to_string()))
        .spawn()
        .await
        .expect("spawn");
    (fake, agent, calls)
}

/// Reads the turn until its agent has said that it waits for the subagent.
async fn until_waiting(turn: &mut AgentTurn) {
    while let Some(event) = turn.next().await {
        if let AgentEvent::TextDelta { text, .. } = event.expect("event")
            && text.contains("interim-8305")
        {
            // The harness reports the text just before it comes to rest.
            tokio::time::sleep(Duration::from_millis(200)).await;
            return;
        }
    }
    panic!("the turn ended before its subagent");
}

/// Halted while it waits for a subagent, harness 0.1.24 makes the post-turn
/// call and hangs for good. This client does not have it make that call.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_cancelling_a_delegating_turn_with_a_post_turn_hook_keeps_the_session() {
    let (_fake, agent, calls) = hooked_delegation(Duration::from_secs(60)).await;
    let mut turn = agent.start_turn("chat-8301");
    until_waiting(&mut turn).await;
    let cancelled = Instant::now();
    turn.cancel();
    let response = turn.response().await.expect("what it had");
    assert!(response.was_cancelled());
    assert_eq!(response.text(), "interim-8305");
    // The client gives a halted harness five seconds.
    let took = cancelled.elapsed();
    assert!(took < Duration::from_secs(4), "{took:?}");
    let next = agent.chat("chat-8306").await.expect("the session goes on");
    assert_eq!(next.text(), "next-8302");
    assert_eq!(*calls.lock().unwrap(), ["next-8302"]);
    agent.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_timing_out_a_delegating_turn_with_a_post_turn_hook_keeps_the_session() {
    // Room for the turn to get to its subagent on a slow runner, and for the
    // next turn.
    let (_fake, agent, calls) = hooked_delegation(Duration::from_secs(5)).await;
    let mut turn = agent.start_turn("chat-8301");
    until_waiting(&mut turn).await;
    let failed = turn.response().await.expect_err("the subagent works on");
    assert!(
        matches!(failed, AntigravityError::Timeout { .. }),
        "{failed:?}"
    );
    let next = agent.chat("chat-8306").await.expect("the session goes on");
    assert_eq!(next.text(), "next-8302");
    assert_eq!(*calls.lock().unwrap(), ["next-8302"]);
    agent.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_shutdown_during_a_delegation_runs_the_session_end_hook_promptly() {
    for is_dropped_first in [false, true] {
        let (_fake, agent, calls) = hooked_delegation(Duration::from_secs(60)).await;
        let mut turn = agent.start_turn("chat-8301");
        until_waiting(&mut turn).await;
        let turn = if is_dropped_first {
            drop(turn);
            None
        } else {
            Some(turn)
        };
        let began = Instant::now();
        agent.shutdown().await.expect("shutdown");
        // The client gives the hook thirty seconds.
        let took = began.elapsed();
        assert!(took < Duration::from_secs(10), "{took:?}");
        assert_eq!(*calls.lock().unwrap(), ["session-end"]);
        if let Some(turn) = turn {
            let failed = turn.response().await.expect_err("it was still at work");
            assert!(
                matches!(failed, AntigravityError::ConnectionClosed { .. }),
                "{failed:?}"
            );
        }
    }
}

/// The harness goes idle once for the two turns, and the hook runs for each.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_the_post_turn_hook_runs_for_a_turn_that_ends_amid_a_delegation() {
    let fake = FakeGemini::routed(|request, _| {
        let request = request.json();
        let last = last_content(&request);
        if !request["contents"][0].to_string().contains("chat-8401") {
            ModelTurn::text("part-done-8403").delayed(Duration::from_secs(4))
        } else if last.contains("chat-8401") {
            delegate(&[("helper", "part-8404")])
        } else if last.contains("chat-8406") {
            ModelTurn::text("next-8402")
        } else if last.contains("gone idle") {
            ModelTurn::text("reported-8407")
        } else {
            ModelTurn::text("interim-8305")
        }
    })
    .await;
    let calls = Calls::default();
    let post = Arc::clone(&calls);
    let agent = scripted_agent(&fake)
        .with_capabilities(Capabilities::all())
        .add_policy(policy::allow_all())
        .on_post_turn(move |turn| post.lock().unwrap().push(turn.response_text.clone()))
        .spawn()
        .await
        .expect("spawn");
    let mut one = agent.start_turn("chat-8401");
    until_waiting(&mut one).await;
    let two = agent.chat("chat-8406").await.expect("the second turn");
    assert_eq!(two.text(), "next-8402");
    assert_eq!(*calls.lock().unwrap(), ["next-8402"]);
    let one = one.response().await.expect("the first turn");
    assert_eq!(one.text(), "reported-8407");
    assert_eq!(*calls.lock().unwrap(), ["next-8402", "reported-8407"]);
    agent.shutdown().await.expect("shutdown");
}
