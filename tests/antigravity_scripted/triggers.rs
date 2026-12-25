//! Triggers (#493 item 7): custom and file-change triggers, the stream of
//! background turns, and the turn-timeout and trigger wire discipline
//! (moved here from `antigravity_harness.rs`, where they called the real
//! endpoint with a placeholder key).

use super::*;
use genai_rs::antigravity::{
    AgentTurn, BackgroundTurns, RetryConfig, StopDecision, TurnDecision, TurnOrigin, triggers,
};

/// Records every message this client sends the harness, and the lines the
/// harness writes to its stderr.
#[derive(Default)]
pub(super) struct WireCapture {
    sends: Mutex<Vec<Value>>,
    stderr: Mutex<Vec<String>>,
}

impl genai_rs::wire::WireInspector for WireCapture {
    fn on_event(&self, event: &genai_rs::wire::WireEvent) {
        match event {
            genai_rs::wire::WireEvent::WsSend { payload, .. } => {
                self.sends.lock().unwrap().push(payload.clone());
            }
            genai_rs::wire::WireEvent::HarnessStderr { line, .. } => {
                self.stderr.lock().unwrap().push(line.clone());
            }
            _ => {}
        }
    }
}

/// The next turn the agent starts itself.
async fn next_turn(turns: &mut BackgroundTurns) -> AgentTurn {
    tokio::time::timeout(Duration::from_secs(20), turns.next())
        .await
        .expect("a turn starts within 20s")
        .expect("the session goes on")
}

impl WireCapture {
    /// The index of the first send carrying `key`.
    fn first(&self, key: &str) -> Option<usize> {
        self.sends
            .lock()
            .unwrap()
            .iter()
            .position(|p| p.get(key).is_some())
    }

    /// How many messages this client has sent.
    fn sent(&self) -> usize {
        self.sends.lock().unwrap().len()
    }

    /// How many of the messages this client has sent carry `key`.
    pub(super) fn count(&self, key: &str) -> usize {
        self.sends
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.get(key).is_some())
            .count()
    }

    /// Waits up to `timeout` for a stderr line containing `needle`.
    async fn wait_for_stderr(&self, needle: &str, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        while !self
            .stderr
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.contains(needle))
        {
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        true
    }
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_custom_triggers_turn_is_a_background_turn() {
    let fake = FakeGemini::start(vec![
        ModelTurn::text("trigger-reply-3411"),
        ModelTurn::text("user-reply-3412"),
    ])
    .await;
    let agent = scripted_agent(&fake)
        .add_custom_trigger(|ctx| async move { ctx.send("custom-trigger-3410").await })
        .spawn()
        .await
        .expect("spawn");

    let mut turns = agent.background_turns();
    let turn = next_turn(&mut turns).await;
    assert_eq!(turn.origin(), &TurnOrigin::Trigger);
    let response = turn.response().await.expect("trigger turn");
    assert_eq!(response.text(), "trigger-reply-3411");
    assert!(
        fake.request_json(0)
            .unwrap()
            .to_string()
            .contains("custom-trigger-3410")
    );
    // A user turn still works after a trigger's, and is not one of the
    // agent's own.
    let next = agent.chat("hello").await.expect("turn");
    assert_eq!(next.text(), "user-reply-3412");
    let more = tokio::time::timeout(Duration::from_millis(500), turns.next()).await;
    assert!(more.is_err(), "{more:?}");
    agent.shutdown().await.expect("shutdown");
}

/// Harness 0.1.24 ends the session on an empty message, so it is not sent.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_triggers_empty_message_is_refused_and_the_session_goes_on() {
    let fake = FakeGemini::start(vec![ModelTurn::text("trigger-reply-3421")]).await;
    let refused: Arc<Mutex<Option<AntigravityError>>> = Arc::default();
    let told = Arc::clone(&refused);
    let agent = scripted_agent(&fake)
        .add_custom_trigger(move |ctx| async move {
            *told.lock().unwrap() = ctx.send("").await.err();
            ctx.send("custom-trigger-3420").await
        })
        .spawn()
        .await
        .expect("spawn");
    let mut turns = agent.background_turns();
    let response = next_turn(&mut turns).await.response().await;
    assert_eq!(response.expect("trigger turn").text(), "trigger-reply-3421");
    let refused = refused.lock().unwrap().take();
    assert!(
        matches!(&refused, Some(AntigravityError::Config(m)) if m.contains("must not be empty")),
        "{refused:?}"
    );
    agent.shutdown().await.expect("shutdown");
}

/// Harness 0.1.23 never asks the pre-turn hook about a trigger turn: a
/// gate there does not see it, though the turn's other hooks run. `spawn()`
/// warns about the pair for that reason. This fails the day the harness
/// starts asking, and the docs saying it does not must change with it.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_trigger_turn_skips_the_pre_turn_hook() {
    let fake = FakeGemini::start(vec![
        ModelTurn::text("trigger-reply-3451"),
        ModelTurn::text("user-reply-3452"),
    ])
    .await;
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let (pre, post, stop) = (Arc::clone(&log), Arc::clone(&log), Arc::clone(&log));
    let agent = scripted_agent(&fake)
        .add_custom_trigger(|ctx| async move { ctx.send("custom-trigger-3450").await })
        .on_pre_turn(move |turn| {
            pre.lock().unwrap().push(format!("pre_turn:{}", turn.text));
            // A gate that refuses everything, so a call would show twice.
            TurnDecision::deny("PRE-TURN-GATE-3453")
        })
        .on_post_turn(move |turn| {
            post.lock()
                .unwrap()
                .push(format!("post_turn:{}", turn.response_text));
        })
        .on_stop(move |_| {
            stop.lock().unwrap().push("stop".to_string());
            StopDecision::Stop
        })
        .spawn()
        .await
        .expect("spawn");

    let mut turns = agent.background_turns();
    let response = next_turn(&mut turns)
        .await
        .response()
        .await
        .expect("the gate is not consulted, so the trigger turn runs");
    assert_eq!(response.text(), "trigger-reply-3451");
    assert_eq!(
        log.lock().unwrap().as_slice(),
        ["stop", "post_turn:trigger-reply-3451"],
        "a trigger turn runs the stop and post-turn hooks but not the pre-turn hook"
    );

    // A turn of the caller's own is asked about, and refused.
    let err = agent.chat("a user turn").await.unwrap_err();
    let AntigravityError::Turn { kind, message } = &err else {
        panic!("the pre-turn hook refuses a user turn: {err:?}");
    };
    assert_eq!(*kind, TurnFailure::Denied);
    assert!(message.contains("PRE-TURN-GATE-3453"), "{message}");
    assert_eq!(
        log.lock().unwrap().last().map(String::as_str),
        Some("pre_turn:a user turn")
    );
    assert_eq!(fake.requests().len(), 1, "the refused turn called no model");
    agent.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_file_change_trigger_delivers_the_callbacks_message() {
    let watched = scratch_dir("agy-scripted-watch");
    let fake = FakeGemini::start(vec![ModelTurn::text("saw-it-3421")]).await;
    let agent = scripted_agent(&fake)
        .add_custom_trigger(triggers::on_file_change(
            watched.path(),
            Duration::from_millis(100),
            |changes| {
                Some(format!(
                    "file-change-3420: {}",
                    changes
                        .iter()
                        .map(|c| c.path.file_name().unwrap().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join(",")
                ))
            },
        ))
        .spawn()
        .await
        .expect("spawn");
    let mut turns = agent.background_turns();
    // No wait: the watch's baseline was taken when it was declared.
    write_file(&watched, "notes.md", "new");
    let response = next_turn(&mut turns)
        .await
        .response()
        .await
        .expect("trigger turn");
    assert_eq!(response.text(), "saw-it-3421");
    assert!(
        fake.request_json(0)
            .unwrap()
            .to_string()
            .contains("file-change-3420: notes.md")
    );
    agent.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_turn_timeout_halts_the_harness_turn() {
    // The model answers after a minute; the 1s budget fires first, and the
    // recovery must halt the harness's still-running turn so the next turn
    // cannot consume its output.
    let fake = FakeGemini::start(vec![
        ModelTurn::text("too-late-3431").delayed(Duration::from_secs(60)),
        ModelTurn::text("next-turn-3432"),
    ])
    .await;
    let inspector = Arc::new(WireCapture::default());
    let agent = scripted_agent(&fake)
        .with_turn_timeout(Duration::from_secs(1))
        .add_wire_inspector(inspector.clone())
        .spawn()
        .await
        .expect("spawn");
    let err = agent.chat("this turn cannot finish").await.unwrap_err();
    assert!(
        matches!(err, AntigravityError::Timeout { .. }),
        "expected Timeout, got {err:?}"
    );
    let user_input = inspector.first("userInput").expect("userInput was sent");
    let halt = inspector
        .first("haltRequest")
        .expect("the timed-out turn must be halted");
    assert!(halt > user_input);

    let next = agent.chat("again").await.expect("next turn");
    assert_eq!(next.text(), "next-turn-3432");
    agent.shutdown().await.expect("shutdown");
}

/// A chat sent during a trigger's turn waits for it, and stops nothing:
/// the trigger's turn, which nobody subscribed to, runs to its end.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_chat_behind_a_triggers_turn_waits_without_a_halt() {
    let fake = Arc::new(
        FakeGemini::start(vec![
            ModelTurn::text("trigger-reply-3441").delayed(Duration::from_secs(3)),
            ModelTurn::text("user-turn-3442"),
        ])
        .await,
    );
    let inspector = Arc::new(WireCapture::default());
    let agent = scripted_agent(&fake)
        .add_custom_trigger(|ctx| async move { ctx.send("tick-3440").await })
        .add_wire_inspector(inspector.clone())
        .spawn()
        .await
        .expect("spawn");
    assert!(
        fake.wait_for_requests(1, Duration::from_secs(20)).await,
        "the trigger's turn never reached the model"
    );

    let response = agent.chat("hello after the trigger").await.expect("turn");
    assert_eq!(response.text(), "user-turn-3442");
    assert!(response.shared_with().is_empty());
    assert_eq!(inspector.count("haltRequest"), 0);
    // The trigger's reply is part of the conversation the user's turn saw.
    let request = fake.request_json(1).unwrap().to_string();
    assert!(request.contains("trigger-reply-3441"), "{request}");
    agent.shutdown().await.expect("shutdown");
}

/// A trigger's turn that ends the session (K-3, #504): a 400, and a 503
/// with no retries left. Each later chat fails with `ConnectionClosed`,
/// why, and the harness's stderr, without sending its message. Both used to
/// send theirs into the closed connection and fail with a `WebSocket`
/// error.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_trigger_turn_that_ends_the_session_fails_the_next_chat_unsent() {
    for status in [400, 503] {
        let fake = FakeGemini::start(vec![ModelTurn::error(status, "scripted-3460")]).await;
        let inspector = Arc::new(WireCapture::default());
        let agent = scripted_agent(&fake)
            .add_custom_trigger(|ctx| async move { ctx.send("custom-trigger-3461").await })
            // No retries, which a 400 never gets: the first 503 ends it.
            .with_retry(RetryConfig::new().with_max_api_retries(0))
            .add_wire_inspector(inspector.clone())
            .spawn()
            .await
            .expect("spawn");
        assert!(
            inspector
                .wait_for_stderr("executor run failed", Duration::from_secs(20))
                .await,
            "the trigger's turn never failed (HTTP {status})"
        );
        wait_until_over(&agent).await;
        let delivered = inspector.sent();
        for (n, prompt) in ["first-chat-3462", "second-chat-3463"]
            .into_iter()
            .enumerate()
        {
            let err = agent.chat(prompt).await.unwrap_err();
            let AntigravityError::ConnectionClosed { message, stderr } = &err else {
                panic!("chat {n} after a trigger turn that ended the session: {err:?}");
            };
            let cause = format!("ended the session (model backend error, HTTP {status})");
            assert!(message.contains(&cause), "{message}");
            assert!(stderr.contains("executor run failed"), "{stderr}");
        }
        assert_eq!(inspector.sent(), delivered, "nothing was sent");
        assert_eq!(
            fake.requests().len(),
            1,
            "the trigger's turn made the one call"
        );
        drop(agent);
    }
}

/// Waits for the agent to notice that its session is over, with no call
/// made on it.
async fn wait_until_over(agent: &AntigravityAgent) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while agent.is_alive() {
        assert!(Instant::now() < deadline, "the session never ended");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// As above, with an interval trigger (#504): it used to keep delivering
/// after the session ended, into the closed connection.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_an_interval_trigger_stops_when_the_session_ends() {
    let fake = FakeGemini::start(vec![ModelTurn::error(400, "scripted-3470")]).await;
    let inspector = Arc::new(WireCapture::default());
    let agent = scripted_agent(&fake)
        .add_trigger(TriggerConfig::new("tick-3471", Duration::from_millis(500)))
        .add_wire_inspector(inspector.clone())
        .spawn()
        .await
        .expect("spawn");
    wait_until_over(&agent).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(inspector.count("automatedTrigger"), 1);
    let err = agent.chat("chat-3472").await.unwrap_err();
    let AntigravityError::ConnectionClosed { message, .. } = &err else {
        panic!("a chat in the ended session: {err:?}");
    };
    assert!(message.contains("ended the session"), "{message}");
    assert_eq!(inspector.first("userInput"), None);
    assert_eq!(fake.requests().len(), 1);
    drop(agent);
}
