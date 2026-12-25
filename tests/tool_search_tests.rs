//! Live tests for server-side tool search: the model finds a deferred
//! function, calls it, and the turn continues with the search steps in its
//! history, stored or replayed.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    reason = "a test reports a failure by panicking"
)]

mod common;

use common::{extended_test_timeout, get_client, with_timeout};
use futures_util::StreamExt;
use genai_rs::{
    CallableFunction, Client, FunctionDeclaration, InteractionBuilder, InteractionResponse, Step,
    StreamChunk, Tool,
};
use genai_rs_macros::tool;
use serde_json::json;

const PROMPT: &str = "What is the weather in Paris right now?";

/// Three functions, all deferred: one that answers [`PROMPT`], two that do
/// not.
fn deferred_functions() -> Vec<FunctionDeclaration> {
    [
        ("get_weather", "Gets the current weather in a city", "city"),
        (
            "lookup_order",
            "Looks up a customer order by number",
            "order",
        ),
        ("book_table", "Books a table at a restaurant", "restaurant"),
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

fn search_turn(client: &Client) -> InteractionBuilder<'_> {
    client
        .interaction()
        .with_model(genai_rs::DEFAULT_MODEL)
        .with_tool_search()
        .add_functions(deferred_functions())
}

/// Asserts the response searched, loaded `get_weather` alone and called it,
/// and returns the call's id.
fn assert_searched_and_called(response: &InteractionResponse) -> String {
    let summary = response.step_summary();
    assert!(summary.tool_search_call_count >= 1, "{summary}");
    assert_eq!(
        summary.tool_search_call_count, summary.tool_search_result_count,
        "{summary}"
    );

    let mut picked = Vec::new();
    let mut loaded = Vec::new();
    for step in &response.steps {
        match step {
            Step::ToolSearchCall {
                function_names,
                signature,
                ..
            } => {
                assert!(signature.as_deref().is_some_and(|s| !s.is_empty()));
                picked.extend(function_names.iter().map(String::as_str));
            }
            Step::ToolSearchResult {
                result, signature, ..
            } => {
                assert!(signature.as_deref().is_some_and(|s| !s.is_empty()));
                for tool in result {
                    let Tool::Function { name, .. } = tool else {
                        panic!("a tool search loaded something else: {tool:?}");
                    };
                    loaded.push(name.as_str());
                }
            }
            _ => {}
        }
    }
    assert!(picked.contains(&"get_weather"), "{picked:?}");
    assert!(
        loaded.iter().any(|name| name.ends_with("get_weather")),
        "{loaded:?}"
    );

    let calls = response.function_calls();
    assert_eq!(calls.len(), 1, "{summary}");
    assert_eq!(calls[0].name, "get_weather");
    calls[0].id.to_string()
}

fn weather_result(call_id: String) -> Step {
    Step::function_result(
        "get_weather",
        call_id,
        json!({"temperature_c": 18, "sky": "clear"}),
    )
}

#[tokio::test]
#[ignore = "Requires API key"]
async fn test_tool_search_loads_and_calls_a_deferred_function() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    with_timeout(extended_test_timeout(), async {
        let first = search_turn(&client)
            .with_text(PROMPT)
            .create()
            .await
            .expect("tool search request failed");
        let call_id = assert_searched_and_called(&first);

        let second = search_turn(&client)
            .with_previous_interaction(first.id.as_deref().expect("a stored interaction's id"))
            .with_history(vec![weather_result(call_id)])
            .create()
            .await
            .expect("continuing after a tool search failed");
        assert!(second.has_text(), "{}", second.step_summary());
    })
    .await;
}

/// The streamed steps must carry the arguments, result and signatures the
/// API needs back: a replay without them is refused.
#[tokio::test]
#[ignore = "Requires API key"]
async fn test_streamed_tool_search_replays_statelessly() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    with_timeout(extended_test_timeout(), async {
        let mut stream = search_turn(&client)
            .with_text(PROMPT)
            .with_store_disabled()
            .create_stream();
        let mut completed = None;
        while let Some(event) = stream.next().await {
            if let StreamChunk::Completed { interaction, .. } =
                event.expect("tool search stream failed").chunk
            {
                completed = Some(*interaction);
            }
        }
        let first = completed.expect("the stream ended without a completed response");
        let call_id = assert_searched_and_called(&first);

        let mut history = vec![Step::user_text(PROMPT)];
        history.extend(first.steps);
        history.push(weather_result(call_id));

        let second = search_turn(&client)
            .with_history(history)
            .with_store_disabled()
            .create()
            .await
            .expect("stateless replay of a tool search was refused");
        assert!(second.has_text(), "{}", second.step_summary());
    })
    .await;
}

/// Gets the number of parcels waiting at a depot
#[tool(depot(description = "The depot's name"))]
fn count_waiting_parcels(depot: String) -> String {
    format!(r#"{{"depot": "{depot}", "parcels": 4127}}"#)
}

/// The auto-function loop sends the tool search and the deferred `#[tool]`
/// function on each round, and runs the function the search found.
#[tokio::test]
#[ignore = "Requires API key"]
async fn test_auto_functions_run_a_deferred_function() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    with_timeout(extended_test_timeout(), async {
        let result = search_turn(&client)
            .add_function(
                CountWaitingParcelsCallable
                    .declaration()
                    .with_defer_loading(true),
            )
            .with_text("How many parcels are waiting at the Leeds depot?")
            .create_with_auto_functions()
            .await
            .expect("auto functions with a tool search failed");
        assert!(
            result
                .executions
                .iter()
                .any(|run| run.name == "count_waiting_parcels"),
            "{:?}",
            result.executions
        );
        assert!(result.response.has_text());
    })
    .await;
}
