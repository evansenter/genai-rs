//! # Proactive Agent — work that starts without a user turn
//!
//! Every other example is request/response: you call `chat`, the agent
//! answers. Triggers invert that. `add_trigger` injects a message on a
//! fixed interval with no user turn behind it, which is the shape you want
//! for a watcher — poll a queue, re-check a build, summarize what changed.
//!
//! A trigger's turn runs whether or not anything reads it, with its tools,
//! hooks and policies. `background_turns` is a stream of the turns the agent
//! starts itself, each with its origin, its events and its response. A
//! `chat` sent meanwhile waits for the turn at work and gets its own answer.
//!
//! What this example demonstrates that the others don't:
//!
//! - **`add_trigger` / `TriggerConfig`** with a real interval.
//! - **`background_turns` beside `chat`**: one task reads the agent's own
//!   turns while another talks to it.
//! - **Idle-only delivery**: a firing due mid-turn is deferred, and missed
//!   intervals collapse rather than queueing a backlog.
//! - **Why the example opens with a turn**: on harness 0.1.10 and 0.1.18
//!   a trigger that fires into a conversation with no history kills the
//!   session outright (0.1.23 runs it normally). See the comment on the
//!   opening `chat` below.
//!
//! ## Things to know
//!
//! - The first firing is one interval after spawn, not at spawn. Do the first
//!   pass yourself if the work is needed immediately.
//! - Intervals must be non-zero; `spawn()` validates this.
//! - Trigger tasks stop on `shutdown()` and on drop, so no timer outlives the
//!   agent.
//!
//! ## Requirements
//!
//! ```bash
//! pip install google-antigravity==0.1.24   # or set ANTIGRAVITY_HARNESS_PATH
//! export GEMINI_API_KEY=...
//! cargo run --example proactive_agent --features antigravity
//! LOUD_WIRE=automatedTrigger,summary cargo run --example proactive_agent --features antigravity
//! ```
//!
//! ## Expected output
//!
//! ```text
//! === Proactive Agent ===
//!
//! Opening turn: "Ready."
//!
//! Trigger registered: every 2s, "Check the sensor log..."
//! [trigger] There is no real sensor log to check.
//!
//! You: Ignore the sensor log. In one sentence: what are you for?
//! Agent: I watch for anomalies and tell you about them.
//!
//! The agent ran 2 turns of its own meanwhile.
//! ```

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "an example may stop on a missing key or a poisoned lock; the library may not"
)]

use futures_util::StreamExt;
use genai_rs::antigravity::{AntigravityAgent, Capabilities, TriggerConfig, TurnOrigin};
use std::time::Duration;

/// The trigger's message. Distinct from anything the user says, so the
/// two turns can be told apart in the transcript.
const TRIGGER_MESSAGE: &str = "Check the sensor log for anomalies and note anything unusual.";

/// How often the trigger fires. Short so the example finishes quickly; a
/// real watcher would use minutes, not seconds.
const TRIGGER_INTERVAL: Duration = Duration::from_secs(2);

const QUESTION: &str = "Ignore the sensor log. In one sentence: what are you for?";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let api_key = match std::env::var("GEMINI_API_KEY") {
        Ok(key) if !key.trim().is_empty() => key,
        _ => {
            // Empty counts as absent: a fork push gets the secret as ""
            // rather than unset, and spawning with it fails mid-turn
            // instead of skipping.
            println!("Skipping: GEMINI_API_KEY not set");
            return Ok(());
        }
    };

    println!("=== Proactive Agent ===\n");

    let agent = AntigravityAgent::builder()
        // Tighter than the 300s DEFAULT_TURN_TIMEOUT an unset budget now
        // resolves to: this example should fail fast, not sit for five
        // minutes. `without_turn_timeout()` is what opts out entirely.
        .with_turn_timeout(Duration::from_secs(120))
        .with_api_key(api_key)
        .with_model(genai_rs::DEFAULT_MODEL)
        .with_system_instructions(
            "You are a terse monitoring assistant. There is no real sensor \
             log — say so plainly rather than inventing readings.",
        )
        .with_capabilities(Capabilities::none())
        .add_trigger(TriggerConfig::new(TRIGGER_MESSAGE, TRIGGER_INTERVAL))
        .spawn()
        .await?;

    // An opening turn BEFORE any trigger can fire. Harness 0.1.23 handles a
    // trigger as the first activity, but 0.1.10 crashes on it and 0.1.18
    // fails the run and closes the WebSocket: its pre-invocation hook asks
    // for "tokens since
    // the last checkpoint", finds no steps, and dies with
    //
    //     hook_utils.go:94] error getting tokens since last checkpoint:
    //       earliest step index is out of bounds: 0 vs 0
    //     Agent run failed: executor run failed
    //
    // which kills the harness process and takes the session with it (the
    // next send fails with a closed socket or a broken pipe). One real
    // turn first is enough to give the hook something to measure.
    let opening = agent
        .chat("You are now monitoring. Reply with just: ready.")
        .await?;
    println!("Opening turn: {:?}\n", opening.text().trim());

    println!(
        "Trigger registered: every {}s, {:?}",
        TRIGGER_INTERVAL.as_secs(),
        TRIGGER_MESSAGE
    );

    // Reads every turn the agent starts itself, for as long as the session
    // lasts, and says when each one ended.
    let mut turns = agent.background_turns();
    let (ended, mut endings) = tokio::sync::mpsc::unbounded_channel();
    let reader = tokio::spawn(async move {
        let mut finished = 0;
        while let Some(turn) = turns.next().await {
            let from_trigger = *turn.origin() == TurnOrigin::Trigger;
            // The last one may be cut off by the shutdown below.
            let Ok(response) = turn.response().await else {
                break;
            };
            println!("[trigger] {}", response.text().trim());
            finished += 1;
            let _ = ended.send(from_trigger && !response.text().trim().is_empty());
        }
        finished
    });

    let first = tokio::time::timeout(Duration::from_secs(60), endings.recv()).await;
    if !matches!(first, Ok(Some(true))) {
        agent.shutdown().await?;
        return Err("no trigger's turn came back with an answer within 60s".into());
    }

    // The trigger keeps firing. The question waits for a turn at work, and
    // its answer is its own.
    println!("\nYou: {QUESTION}");
    let response = agent.chat(QUESTION).await?;
    let answer = response.text().trim();
    println!("Agent: {answer}");

    // shutdown() stops the trigger and ends the stream of turns; so does
    // dropping the agent.
    agent.shutdown().await?;
    let finished = reader.await?;
    if answer.is_empty() {
        return Err("the user's turn returned no text".into());
    }
    println!("\nThe agent ran {finished} turns of its own meanwhile.");
    Ok(())
}
