//! Streaming with automatic function execution.
//!
//! `create_stream_with_auto_functions()` streams model output as it arrives,
//! pauses to run the requested `#[tool]` functions between rounds, and
//! resumes streaming the model's answer.
//!
//! `with_stream_function_call_arguments(true)` streams a call's arguments too,
//! as `StepDelta::ArgumentsDelta` pieces, so the note below shows as the model
//! writes it. A piece is raw JSON text split anywhere, so it does not parse
//! alone; the loop runs the function on the whole.
//!
//! The tools are stubs; a real one would call a weather API or save a file.
//!
//! Run with: `cargo run --example streaming_auto_functions`

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "an example may stop on a missing key or a poisoned lock; the library may not"
)]

use futures_util::StreamExt;
use genai_rs::{AutoFunctionStreamChunk, CallableFunction, Client};
use genai_rs_macros::tool;
use std::env;
use std::error::Error;
use std::io::{Write, stdout};

/// Gets the current weather for a city
#[tool(city(description = "The city to get weather for"))]
fn get_weather(city: String) -> serde_json::Value {
    serde_json::json!({"city": city, "temperature_c": 22, "conditions": "partly cloudy"})
}

/// Saves a travel note
#[tool(text(description = "The note's full text"))]
fn save_note(text: String) -> serde_json::Value {
    serde_json::json!({"saved": true, "characters": text.chars().count()})
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let api_key = env::var("GEMINI_API_KEY").expect("GEMINI_API_KEY must be set");
    let client = Client::builder(api_key).build()?;

    let prompt = "Check the weather in Tokyo, then save a 100-word note on what to pack for it.";
    println!("User: {prompt}\n");

    let mut stream = client
        .interaction()
        .with_model(genai_rs::DEFAULT_MODEL)
        .with_text(prompt)
        .add_functions(vec![
            GetWeatherCallable.declaration(),
            SaveNoteCallable.declaration(),
        ])
        .with_stream_function_call_arguments(true)
        .create_stream_with_auto_functions();

    let (mut pieces, mut executed) = (0, 0);
    while let Some(event) = stream.next().await {
        match event?.chunk {
            AutoFunctionStreamChunk::Delta { delta, .. } => {
                if let Some(text) = delta.as_text() {
                    print!("{text}");
                } else if let Some(piece) = delta.as_arguments_delta() {
                    print!("{piece}|");
                    pieces += 1;
                }
                stdout().flush()?;
            }
            AutoFunctionStreamChunk::ExecutingFunctions { pending_calls, .. } => {
                for call in &pending_calls {
                    eprintln!("\n[executing {}]", call.name);
                }
            }
            AutoFunctionStreamChunk::FunctionResults(results) => {
                for result in &results {
                    eprintln!(
                        "[{} -> {} in {:?}]",
                        result.name, result.result, result.duration
                    );
                }
                executed += results.len();
            }
            AutoFunctionStreamChunk::Complete { response, .. } => {
                eprintln!("\n[complete] status={:?}", response.status);
            }
            AutoFunctionStreamChunk::MaxLoopsReached(_) => {
                return Err("model was still calling functions when the loop limit hit".into());
            }
            // Non-exhaustive: new event types land here.
            other => eprintln!("[unrecognized event] {:?}", other.unknown_chunk_type()),
        }
    }

    if executed == 0 {
        return Err("the model answered without calling either tool".into());
    }
    if pieces <= executed {
        return Err(format!("{executed} calls streamed in only {pieces} pieces").into());
    }
    Ok(())
}
