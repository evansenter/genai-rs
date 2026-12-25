//! System instructions: personas and behavioral constraints.
//!
//! A system instruction applies only to the request that carries it. It is
//! **not** inherited through `previous_interaction_id` (conversation history
//! is), so a multi-turn conversation must send it on every turn.
//!
//! A *system input* does stay in the conversation: `with_system_input()` gives
//! new instructions, or adds and removes functions, from that turn on. Newer
//! models take it, directly before a user input.
//!
//! For guaranteed JSON, use `with_response_format` (see `structured_output`)
//! rather than asking for JSON in the instruction.
//!
//! Run with: `cargo run --example system_instructions`

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "an example may stop on a missing key or a poisoned lock; the library may not"
)]

use genai_rs::{Client, FunctionDeclaration, SystemInput};
use std::env;
use std::error::Error;

const TUTOR: &str = "You are a math tutor for a 10-year-old. Explain step by step in \
                     simple language, in at most four sentences.";

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let api_key = env::var("GEMINI_API_KEY").expect("GEMINI_API_KEY must be set");
    let client = Client::builder(api_key).build()?;
    let model = genai_rs::DEFAULT_MODEL;

    println!("--- Persona ---");
    let response = client
        .interaction()
        .with_model(model)
        .with_system_instruction(
            "You are a friendly pirate captain. Speak in pirate dialect and keep it brief.",
        )
        .with_text("What's the best way to learn a new skill?")
        .create()
        .await?;
    println!("{}\n", response.as_text().ok_or("no text in response")?);

    println!("--- Behavioral constraint ---");
    let response = client
        .interaction()
        .with_model(model)
        .with_system_instruction(
            "You only help with Rust programming. If asked about anything else, \
             politely redirect to Rust in one sentence.",
        )
        .with_text("What's a good recipe for banana bread?")
        .create()
        .await?;
    println!("{}\n", response.as_text().ok_or("no text in response")?);

    println!("--- Multi-turn: resend the instruction on every turn ---");
    let first = client
        .interaction()
        .with_model(model)
        .with_system_instruction(TUTOR)
        .with_text("What is multiplication?")
        .create()
        .await?;
    println!(
        "Turn 1: {}\n",
        first.as_text().ok_or("no text in response")?
    );

    let second = client
        .interaction()
        .with_model(model)
        .with_previous_interaction(first.id.as_deref().ok_or("stored interaction has no ID")?)
        // Dropping this line would lose the tutor persona: only the
        // conversation history carries over from the previous turn.
        .with_system_instruction(TUTOR)
        .with_text("Can you give me an example with cookies?")
        .create()
        .await?;
    println!(
        "Turn 2: {}\n",
        second.as_text().ok_or("no text in response")?
    );

    println!("--- Mid-conversation: new instructions and a function ---");
    let award_star = FunctionDeclaration::builder("award_star")
        .with_description("Gives the student a gold star")
        .add_parameter("reason", serde_json::json!({"type": "string"}))
        .with_required(vec!["reason".to_string()])
        .build();
    let third = client
        .interaction()
        .with_model(model)
        .with_previous_interaction(second.id.as_deref().ok_or("stored interaction has no ID")?)
        .with_system_input(
            SystemInput::new()
                .with_text("You can now award gold stars. Award one for each correct answer.")
                .add_function(award_star),
        )
        .with_text("3 plates with 4 cookies each is 12 cookies!")
        .create()
        .await?;
    let calls = third.function_calls();
    if calls.is_empty() {
        return Err("the model did not call the function the system input added".into());
    }
    for call in calls {
        println!("Turn 3 calls {}({})", call.name, call.args);
    }

    Ok(())
}
