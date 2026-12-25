//! Tool search: the model finds the function it needs among many, and only
//! that declaration enters the prompt.
//!
//! Functions marked `with_defer_loading(true)` stay out of the prompt until
//! the search picks them, so a large tool set costs few input tokens. The
//! search runs server-side; the function call it leads to is answered as any
//! other.
//!
//! Send the tool search and the same deferred functions on every turn: the
//! API refuses a turn that continues a search without them.
//!
//! The functions here are stubs.
//!
//! Run with: `cargo run --example tool_search`

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "an example may stop on a missing key or a poisoned lock; the library may not"
)]

use genai_rs::{Client, FunctionDeclaration, Step};
use serde_json::json;
use std::env;
use std::error::Error;

fn catalog() -> Vec<FunctionDeclaration> {
    [
        ("get_weather", "Gets the current weather in a city", "city"),
        ("lookup_order", "Looks up a customer order", "order_number"),
        ("book_table", "Books a table at a restaurant", "restaurant"),
        ("convert_currency", "Converts an amount of money", "amount"),
        ("track_flight", "Tracks a flight by its number", "flight"),
    ]
    .into_iter()
    .map(|(name, description, parameter)| {
        FunctionDeclaration::builder(name)
            .with_description(description)
            .add_parameter(parameter, json!({"type": "string"}))
            .with_required(vec![parameter.to_string()])
            .build()
            .with_defer_loading(true)
    })
    .collect()
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let api_key = env::var("GEMINI_API_KEY").expect("GEMINI_API_KEY must be set");
    let client = Client::builder(api_key).build()?;

    println!("Declared: {} functions, all deferred", catalog().len());
    let first = client
        .interaction()
        .with_model(genai_rs::DEFAULT_MODEL)
        .with_text("What is the weather in Paris right now?")
        .with_tool_search()
        .add_functions(catalog())
        .create()
        .await?;

    let picked: Vec<&String> = first
        .steps
        .iter()
        .filter_map(|step| match step {
            Step::ToolSearchCall { function_names, .. } => Some(function_names),
            _ => None,
        })
        .flatten()
        .collect();
    if picked.is_empty() {
        return Err("the model did not search the tools".into());
    }
    println!("Search picked: {picked:?}");

    let calls = first.function_calls();
    if calls.is_empty() {
        return Err("the model called no function".into());
    }
    let mut results = Vec::new();
    for call in &calls {
        println!("Call: {}({})", call.name, call.args);
        results.push(Step::function_result(
            call.name,
            call.id,
            json!({"temperature_c": 18, "sky": "clear"}),
        ));
    }

    let second = client
        .interaction()
        .with_model(genai_rs::DEFAULT_MODEL)
        .with_previous_interaction(first.id.as_deref().ok_or("no interaction id")?)
        .with_history(results)
        .with_tool_search()
        .add_functions(catalog())
        .create()
        .await?;
    println!("\n{}", second.as_text().ok_or("no text in response")?);

    Ok(())
}
