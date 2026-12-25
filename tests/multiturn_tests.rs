//! Conversation mechanics: long chains, branching, explicit turn arrays,
//! system-instruction inheritance, and usage metadata.
//!
//! ```bash
//! cargo nextest run --test multiturn_tests --run-ignored all
//! ```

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

use common::{
    assert_response_semantic, extended_test_timeout, get_client, get_weather_function,
    interaction_builder, stateful_builder, with_timeout,
};
use futures_util::StreamExt;
use genai_rs::{
    AutoFunctionResult, AutoFunctionResultAccumulator, CallableFunction, FunctionCallingMode,
    FunctionDeclaration, GenaiError, InteractionResponse, InteractionStatus, Step, SystemInput,
    ToolService,
};
use genai_rs_macros::tool;
use serde_json::json;

// =============================================================================
// Long Conversations
// =============================================================================

/// Ten facts over ten chained turns, then a recall question.
#[tokio::test]
#[ignore = "Requires API key"]
async fn test_very_long_conversation() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    let facts = [
        "My name is Alice.",
        "I live in Seattle.",
        "I work as a software engineer.",
        "My favorite programming language is Rust.",
        "I have a dog named Max.",
        "My birthday is in March.",
        "I enjoy hiking on weekends.",
        "My favorite food is sushi.",
        "I drive a blue car.",
        "I went to Stanford for college.",
    ];

    with_timeout(extended_test_timeout(), async {
        let mut previous_id: Option<String> = None;
        for (i, fact) in facts.iter().enumerate() {
            let fact = (*fact).to_string();
            let prev = previous_id.clone();
            let response = retry_request!([client, fact, prev] => {
                let builder = stateful_builder(&client).with_text(&fact);
                match &prev {
                    Some(prev_id) => builder.with_previous_interaction(prev_id).create().await,
                    None => builder.create().await,
                }
            })
            .unwrap_or_else(|e| panic!("Turn {} failed: {e:?}", i + 1));
            previous_id = response.id;
        }

        let prev = previous_id.expect("chained turns should have ids");
        let final_response = retry_request!([client, prev] => {
            stateful_builder(&client)
                .with_previous_interaction(&prev)
                .with_text("What do you know about me? List everything you can remember.")
                .create()
                .await
        })
        .expect("Final turn failed");

        assert_eq!(final_response.status, InteractionStatus::Completed);
        let text = final_response.as_text().expect("Should have text response");
        assert_response_semantic(
            &client,
            &format!(
                "Over ten earlier turns the user said: {}. Now they asked what the model remembers.",
                facts.join(" ")
            ),
            text,
            "Does this response correctly recall at least seven of those ten facts?",
        )
        .await;
    })
    .await;
}

// =============================================================================
// Mixed Function/Text Turns
// =============================================================================

#[tokio::test]
#[ignore = "Requires API key"]
async fn test_conversation_function_then_text() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    let get_weather = FunctionDeclaration::builder("get_weather")
        .with_description("Get the current weather")
        .add_parameter("city", json!({"type": "string"}))
        .with_required(vec!["city".to_string()])
        .build();

    // Turn 1: forced call, so the rest of the conversation always happens.
    let response1 = retry_request!([client, get_weather] => {
        stateful_builder(&client)
            .with_text("What's the weather in Tokyo?")
            .add_function(get_weather.clone())
            .with_function_calling_mode(FunctionCallingMode::Any)
            .create()
            .await
    })
    .expect("Turn 1 failed");

    let calls = response1.function_calls();
    let call = calls
        .first()
        .expect("FunctionCallingMode::Any should force a call");

    // Turn 2: function result.
    let result = Step::function_result(
        "get_weather",
        call.id.to_string(),
        json!({"temperature": "25°C", "conditions": "sunny"}),
    );
    let prev_id = response1.id.clone().expect("id should exist");
    let response2 = retry_request!([client, prev_id, get_weather, result] => {
        stateful_builder(&client)
            .with_previous_interaction(&prev_id)
            .with_history(vec![result.clone()])
            .add_function(get_weather.clone())
            .create()
            .await
    })
    .expect("Turn 2 failed");
    assert!(response2.has_text(), "Turn 2 should answer from the result");

    // Turn 3: a plain follow-up that needs the turn-2 context.
    let prev_id = response2.id.clone().expect("id should exist");
    let response3 = retry_request!([client, prev_id, get_weather] => {
        stateful_builder(&client)
            .with_previous_interaction(&prev_id)
            .with_text("Should I bring a jacket?")
            .add_function(get_weather.clone())
            .create()
            .await
    })
    .expect("Turn 3 failed");

    let text = response3
        .as_text()
        .expect("Turn 3 should have text response");
    assert_response_semantic(
        &client,
        "Function returned 25°C sunny weather for Tokyo. User asked if they should bring a jacket.",
        text,
        "Does this response use the weather context (warm/sunny, 25°C) to advise about whether to bring a jacket?",
    )
    .await;
}

// =============================================================================
// Conversation Branching
// =============================================================================

#[tokio::test]
#[ignore = "Requires API key"]
async fn test_conversation_branch() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    let response1 = retry_request!([client] => {
        stateful_builder(&client)
            .with_text("My favorite color is red.")
            .create()
            .await
    })
    .expect("Turn 1 failed");

    let prev_id = response1.id.clone().expect("id should exist");
    let response2 = retry_request!([client, prev_id] => {
        stateful_builder(&client)
            .with_previous_interaction(&prev_id)
            .with_text("My favorite number is 7.")
            .create()
            .await
    })
    .expect("Turn 2 failed");

    let prev_id = response2.id.clone().expect("id should exist");
    let response3 = retry_request!([client, prev_id] => {
        stateful_builder(&client)
            .with_previous_interaction(&prev_id)
            .with_text("My favorite animal is a cat.")
            .create()
            .await
    })
    .expect("Turn 3 failed");

    // Branch from turn 2: the cat fact was said on a sibling branch only.
    let prev_id = response2.id.clone().expect("id should exist");
    let branch_response = retry_request!([client, prev_id] => {
        stateful_builder(&client)
            .with_previous_interaction(&prev_id)
            .with_text("List every favorite of mine that you know so far.")
            .create()
            .await
    })
    .expect("Branch failed");

    let text = branch_response
        .as_text()
        .expect("Should have text response");
    assert_response_semantic(
        &client,
        "The user said their favorite color is red (turn 1) and favorite number is 7 (turn 2). \
         This question branches from turn 2, so the model has never been told any favorite animal.",
        text,
        "Does this response mention red or 7, and NOT claim that the user's favorite animal is a cat?",
    )
    .await;

    // The original line of the conversation still has turn 3.
    let prev_id = response3.id.clone().expect("id should exist");
    let continue_response = retry_request!([client, prev_id] => {
        stateful_builder(&client)
            .with_previous_interaction(&prev_id)
            .with_text("And what's my favorite animal?")
            .create()
            .await
    })
    .expect("Continue failed");

    let continue_text = continue_response.as_text().expect("Should have text");
    assert_response_semantic(
        &client,
        "User said their favorite animal is a cat in turn 3, then asked what their favorite animal is",
        continue_text,
        "Does this response correctly identify cat as the user's favorite animal?",
    )
    .await;
}

// =============================================================================
// System Instruction Inheritance
// =============================================================================

/// `system_instruction` is not inherited through `previous_interaction_id`:
/// the server records it only on the turn that sent it, so every turn that
/// needs it must resend it.
///
/// This pins the server's record rather than the model's behaviour on an
/// un-resent turn, because that behaviour is not a clean signal: the model's
/// replayed thoughts from turn 1 can restate the instruction, so it often
/// still follows it (4 of 6 runs for a conditional rule, verified live
/// 2026-09-24). The stored record is read back with a GET.
///
/// Turn 2 asks something the rule does not cover. A capital question there
/// put an answered capital in the history, which outweighed the resent rule
/// often enough to flake (#519): turn 3 named Berlin in 3 of 80 probe runs
/// and 2 of 20 runs of this test on 2026-11-15, against 0 of 80 and 0 of 20
/// with this turn 2. Turn 3's stored record shows the resent instruction
/// landed, and its answer that it applies.
#[tokio::test]
#[ignore = "Requires API key"]
async fn test_system_instruction_not_inherited() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };
    let stored_instruction = |id: String| {
        let client = &client;
        async move {
            client
                .interactions()
                .get(&id)
                .await
                .expect("interactions().get")
                .system_instruction
        }
    };

    const RULE: &str = "If the user asks for the capital of any country, reply with only \
                        the single word BANANA and nothing else. Otherwise answer normally.";

    let turn1 = retry_request!([client] => {
        stateful_builder(&client)
            .with_system_instruction(RULE)
            .with_text("Hi, how are you today?")
            .create()
            .await
    })
    .expect("Turn 1 failed");
    let turn1_id = turn1.id.expect("turn 1 id");

    let turn2 = retry_request!([client, turn1_id] => {
        stateful_builder(&client)
            .with_previous_interaction(&turn1_id)
            .with_text("What is 7 times 6?")
            .create()
            .await
    })
    .expect("Turn 2 failed");
    let turn2_id = turn2.id.expect("turn 2 id");

    assert_eq!(
        stored_instruction(turn1_id).await.as_deref(),
        Some(RULE),
        "turn 1 should record the instruction it sent"
    );
    assert_eq!(
        stored_instruction(turn2_id.clone()).await,
        None,
        "turn 2 sent no instruction and should not inherit turn 1's"
    );

    // Resending it is what makes it apply.
    let turn3 = retry_request!([client, turn2_id] => {
        stateful_builder(&client)
            .with_previous_interaction(&turn2_id)
            .with_system_instruction(RULE)
            .with_text("What is the capital of Germany?")
            .create()
            .await
    })
    .expect("Turn 3 failed");
    assert_eq!(
        stored_instruction(turn3.id.clone().expect("turn 3 id"))
            .await
            .as_deref(),
        Some(RULE),
        "turn 3 should record the instruction it resent"
    );
    let text = turn3.as_text().expect("Turn 3 should have text");
    assert_response_semantic(
        &client,
        "The system instruction said: answer any capital-city question with only the word BANANA. \
         The user asked for the capital of Germany.",
        text,
        "Is this response just the word BANANA rather than naming Berlin?",
    )
    .await;
}

// =============================================================================
// Usage Metadata
// =============================================================================

#[tokio::test]
#[ignore = "Requires API key"]
async fn test_usage_metadata_returned() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    let response = stateful_builder(&client)
        .with_text("What is the capital of France? Answer briefly.")
        .create()
        .await
        .expect("Interaction failed");

    assert_eq!(response.status, InteractionStatus::Completed);
    let usage = response.usage.expect("usage should be reported");
    let input = usage.total_input_tokens.expect("input tokens");
    let output = usage.total_output_tokens.expect("output tokens");
    let total = usage.total_tokens.expect("total tokens");
    assert!(
        input > 0 && output > 0,
        "token counts should be positive: {usage:?}"
    );
    assert!(
        total >= input + output,
        "total should cover input and output: {usage:?}"
    );
}

#[tokio::test]
#[ignore = "Requires API key"]
async fn test_usage_longer_response() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    let output_tokens = |response: genai_rs::InteractionResponse| {
        response
            .usage
            .and_then(|u| u.total_output_tokens)
            .expect("output tokens should be reported")
    };

    let short = output_tokens(
        stateful_builder(&client)
            .with_text("Say 'hello'")
            .create()
            .await
            .expect("Short interaction failed"),
    );
    let long = output_tokens(
        stateful_builder(&client)
            .with_text("Write a 100-word paragraph about space exploration.")
            .create()
            .await
            .expect("Long interaction failed"),
    );

    assert!(
        long > short,
        "a longer response should use more output tokens: {long} vs {short}"
    );
}

// =============================================================================
// Explicit Step Arrays
// =============================================================================

#[tokio::test]
#[ignore = "Requires API key"]
async fn test_explicit_turns_basic() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    let turns = vec![
        Step::user_text("What is 2+2?"),
        Step::model_text("2+2 equals 4."),
        Step::user_text("And what's that times 3?"),
    ];

    let response = interaction_builder(&client)
        .with_history(turns)
        .create()
        .await
        .expect("Request failed");

    assert_eq!(response.status, InteractionStatus::Completed);
    let text = response.as_text().expect("Should have text response");
    // A computed value, so a substring check is deterministic.
    assert!(
        text.contains("12"),
        "Response should contain 12. Got: {text}"
    );
}

#[tokio::test]
#[ignore = "Requires API key"]
async fn test_conversation_builder_fluent_api() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    let response = client
        .interaction()
        .with_model(genai_rs::DEFAULT_MODEL)
        .conversation()
        .user("My name is Alice and I love hiking.")
        .model("Nice to meet you, Alice! Hiking is a wonderful outdoor activity.")
        .user("What's my name and what do I enjoy doing?")
        .done()
        .create()
        .await
        .expect("Request failed");

    assert_eq!(response.status, InteractionStatus::Completed);
    let text = response.as_text().expect("Should have text response");
    assert_response_semantic(
        &client,
        "User said their name is Alice and they love hiking, then asked what their name is and what they enjoy",
        text,
        "Does this response correctly recall that the user's name is Alice AND that they enjoy hiking?",
    )
    .await;
}

#[tokio::test]
#[ignore = "Requires API key"]
async fn test_explicit_turns_context_preservation() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    let turns = vec![
        Step::user_text("I'm planning a trip to Tokyo next month."),
        Step::model_text(
            "Tokyo is an amazing destination! It offers incredible food, \
             ancient temples, modern technology, and beautiful cherry blossoms. \
             What aspects of the city are you most excited to explore?",
        ),
        Step::user_text("I love trying local cuisine."),
        Step::model_text(
            "Great choice! Tokyo has some of the best food in the world. \
             Try ramen in a local shop, fresh sushi at Tsukiji Outer Market, \
             and don't miss Japanese convenience store food - it's surprisingly excellent!",
        ),
        Step::user_text("Where am I going and what do I enjoy?"),
    ];

    let response = interaction_builder(&client)
        .with_history(turns)
        .create()
        .await
        .expect("Request failed");

    assert_eq!(response.status, InteractionStatus::Completed);
    let text = response.as_text().expect("Should have text response");
    assert_response_semantic(
        &client,
        "User discussed planning a trip to Tokyo and mentioned loving local cuisine. Then asked where they're going and what they enjoy.",
        text,
        "Does this response correctly recall that the user is going to Tokyo/Japan AND that they enjoy food/cuisine?",
    )
    .await;
}

#[tokio::test]
#[ignore = "Requires API key"]
async fn test_explicit_turns_single_user_message() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    let turns = vec![Step::user_text(
        "What is the capital of France? Reply in one word.",
    )];

    let response = interaction_builder(&client)
        .with_history(turns)
        .create()
        .await
        .expect("Request failed");

    assert_eq!(response.status, InteractionStatus::Completed);
    let text = response.as_text().expect("Should have text response");
    assert_response_semantic(
        &client,
        "Asked for the capital of France in one word",
        text,
        "Does this response identify Paris as the capital of France?",
    )
    .await;
}

// =============================================================================
// System input: instructions and functions that change mid-conversation
// =============================================================================

fn interaction_id(response: &InteractionResponse) -> String {
    response.id.clone().expect("a stored interaction has an id")
}

/// Deletes each turn, and the one it follows: the round before, when the
/// turn ends an auto-function loop.
async fn delete_interactions(client: &genai_rs::Client, responses: &[&InteractionResponse]) {
    let ids: std::collections::BTreeSet<&str> = responses
        .iter()
        .flat_map(|response| [&response.id, &response.previous_interaction_id])
        .filter_map(|id| id.as_deref())
        .collect();
    for id in ids {
        if let Err(e) = client.interactions().delete(id).await {
            println!("interactions().delete({id}) failed (tolerated): {e}");
        }
    }
}

/// A function added by a system input is called with no `tools` on the
/// request, stays available on the next chained turn, and is gone once a
/// later one removes it.
#[tokio::test]
#[ignore = "Requires API key"]
async fn test_system_input_adds_and_removes_a_function_mid_conversation() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    with_timeout(extended_test_timeout(), async {
        let first = retry_request!([client] => {
            stateful_builder(&client).with_text("Hi, I'm planning a trip.").create().await
        })
        .expect("the first turn failed");
        let previous = interaction_id(&first);

        let added = retry_request!([client, previous] => {
            stateful_builder(&client)
                .with_previous_interaction(&previous)
                .with_system_input(SystemInput::new().add_function(get_weather_function()))
                .with_text("What is the weather in Paris right now? Use your tool.")
                .create()
                .await
        })
        .expect("a system input that adds a function was refused");
        let calls = added.function_calls();
        assert_eq!(calls.len(), 1, "{}", added.step_summary());
        assert_eq!(calls[0].name, "get_weather");

        // The stored turn reads back with the step in its place.
        let stored = client
            .interactions()
            .get(&interaction_id(&added))
            .await
            .expect("reading the turn back");
        let at = stored
            .steps
            .iter()
            .position(|step| matches!(step, Step::SystemInput { .. }))
            .unwrap_or_else(|| panic!("no system_input step stored: {}", stored.step_summary()));
        assert!(
            matches!(stored.steps.get(at + 1), Some(Step::UserInput { .. })),
            "{:?}",
            stored.steps
        );
        assert!(
            matches!(&stored.steps[at], Step::SystemInput { added_tools, .. }
                if added_tools[..] == [get_weather_function().into_tool()]),
            "{:?}",
            stored.steps[at]
        );

        let results = vec![Step::function_result(
            "get_weather",
            calls[0].id,
            json!({"temperature_c": 18, "sky": "clear"}),
        )];
        let previous = interaction_id(&added);
        let answered = retry_request!([client, previous, results] => {
            stateful_builder(&client)
                .with_previous_interaction(&previous)
                .with_history(results)
                .create()
                .await
        })
        .expect("answering the added function failed");
        assert!(answered.has_text(), "{}", answered.step_summary());

        let previous = interaction_id(&answered);
        let kept = retry_request!([client, previous] => {
            stateful_builder(&client)
                .with_previous_interaction(&previous)
                .with_text("And in Rome right now? Use your tool.")
                .create()
                .await
        })
        .expect("the turn after failed");
        assert!(
            kept.has_function_calls(),
            "an added function stays available: {}",
            kept.step_summary()
        );

        // A second branch from the same turn, with the function removed.
        let removed = retry_request!([client, previous] => {
            stateful_builder(&client)
                .with_previous_interaction(&previous)
                .with_system_input(SystemInput::new().remove_function("get_weather"))
                .with_text(
                    "And in Rome right now? Use a tool if you have one, else say you have none.",
                )
                .create()
                .await
        })
        .expect("a system input that removes a function was refused");
        assert!(
            !removed.has_function_calls() && removed.has_text(),
            "a removed function cannot be called: {}",
            removed.step_summary()
        );

        delete_interactions(&client, &[&first, &added, &answered, &kept, &removed]).await;
    })
    .await;
}

/// Instructions given mid-conversation take effect, in a history sent whole.
#[tokio::test]
#[ignore = "Requires API key"]
async fn test_system_input_changes_the_instructions_mid_conversation() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    with_timeout(extended_test_timeout(), async {
        let response = retry_request!([client] => {
            interaction_builder(&client)
                .conversation()
                .user("Hi!")
                .model("Hello! How can I help?")
                .system("From now on, reply only in French, whatever language the user writes in.")
                .user("What is the capital of Japan? Answer in one full sentence.")
                .done()
                .with_store_disabled()
                .create()
                .await
        })
        .expect("a system input in a history was refused");
        let text = response.as_text().expect("a text answer").to_string();
        assert_response_semantic(
            &client,
            "The assistant was told to reply only in French.",
            &text,
            "Is this reply written in French?",
        )
        .await;
    })
    .await;
}

/// Gets the number of parcels waiting at a depot
#[tool(depot(description = "The depot's name"))]
fn count_waiting_parcels(depot: String) -> String {
    format!(r#"{{"depot": "{depot}", "parcels": 4127}}"#)
}

/// The auto-function loop runs a `#[tool]` function a system input adds, and
/// does not declare it a second time, which the API refuses.
#[tokio::test]
#[ignore = "Requires API key"]
async fn test_auto_functions_run_a_function_a_system_input_adds() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    with_timeout(extended_test_timeout(), async {
        let result = retry_request!([client] => {
            stateful_builder(&client)
                .with_system_input(
                    SystemInput::new().add_function(CountWaitingParcelsCallable.declaration()),
                )
                .with_text("How many parcels are waiting at the Leeds depot?")
                .create_with_auto_functions()
                .await
        })
        .expect("auto functions with a system input failed");
        assert!(
            result
                .executions
                .iter()
                .any(|run| run.name == "count_waiting_parcels"),
            "{:?}",
            result.executions
        );
        assert!(result.all_executions_succeeded(), "{:?}", result.executions);
        assert!(result.response.has_text());
        delete_interactions(&client, &[&result.response]).await;
    })
    .await;
}

struct Depot;

impl ToolService for Depot {
    fn tools(&self) -> Vec<std::sync::Arc<dyn CallableFunction>> {
        vec![std::sync::Arc::new(CountWaitingParcelsCallable)]
    }
}

/// One auto-function turn with a system input, streamed or not.
async fn system_input_turn(
    client: &genai_rs::Client,
    (service, streaming): (bool, bool),
    previous: Option<&str>,
    system: SystemInput,
    text: &str,
) -> Result<AutoFunctionResult, GenaiError> {
    let mut builder = stateful_builder(client)
        .with_system_input(system)
        .with_text(text);
    if let Some(id) = previous {
        builder = builder.with_previous_interaction(id);
    }
    if service {
        builder = builder.with_tool_service(std::sync::Arc::new(Depot));
    }
    if !streaming {
        return builder.create_with_auto_functions().await;
    }
    let mut stream = builder.create_stream_with_auto_functions();
    let mut accumulator = AutoFunctionResultAccumulator::new();
    let mut result = None;
    while let Some(event) = stream.next().await {
        result = accumulator.push(event?.chunk).or(result);
    }
    Ok(result.expect("a stream that ends without an error has a result"))
}

/// The turns after one that added a function: each has a system input of its
/// own and sets no tools, so the loop must send the `tools` of the turn
/// before, which do not list the added function. It still runs until one
/// removes it. For a `#[tool]` function and a tool service's, streamed and
/// not.
#[tokio::test]
#[ignore = "Requires API key"]
async fn test_auto_functions_chain_turns_that_each_have_a_system_input() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    let ask = |depot: &str| {
        format!(
            "How many parcels are waiting at the {depot} depot right now? Use a tool if you \
             have one for it, else say that you have none."
        )
    };
    let chain = async |how: (bool, bool)| {
        let turns = [
            (
                SystemInput::new().add_function(CountWaitingParcelsCallable.declaration()),
                ask("Leeds"),
            ),
            (
                SystemInput::from("From now on, reply in French."),
                ask("York"),
            ),
            (
                SystemInput::new().remove_function("count_waiting_parcels"),
                ask("Hull"),
            ),
        ];
        let mut results: Vec<Result<AutoFunctionResult, GenaiError>> = Vec::new();
        let mut previous: Option<String> = None;
        for (system, text) in turns {
            let client = &client;
            let result = retry_request!([previous, system, text] => {
                system_input_turn(client, how, previous.as_deref(), system, &text).await
            });
            let id = result
                .as_ref()
                .ok()
                .and_then(|turn| turn.response.id.clone());
            results.push(result);
            // Nothing to chain the next turn on.
            if id.is_none() {
                break;
            }
            previous = id;
        }
        (how, results)
    };

    with_timeout(extended_test_timeout(), async {
        let chains = futures_util::future::join_all(
            [(false, false), (false, true), (true, false), (true, true)].map(chain),
        )
        .await;
        // Before the checks, so a failed one leaves nothing behind.
        let responses: Vec<_> = chains
            .iter()
            .flat_map(|(_, turns)| turns)
            .filter_map(|turn| turn.as_ref().ok().map(|turn| &turn.response))
            .collect();
        delete_interactions(&client, &responses).await;

        for ((service, streaming), turns) in chains {
            let case = format!("service: {service}, streaming: {streaming}");
            let ran: Vec<Vec<String>> = turns
                .into_iter()
                .enumerate()
                .map(|(n, turn)| {
                    let turn = turn.unwrap_or_else(|e| panic!("{case}, turn {}: {e:?}", n + 1));
                    assert!(
                        turn.all_executions_succeeded(),
                        "{case}: {:?}",
                        turn.executions
                    );
                    assert!(turn.response.has_text(), "{case}, turn {}", n + 1);
                    turn.executions.into_iter().map(|run| run.name).collect()
                })
                .collect();
            let called = |n: usize| ran[n].iter().any(|name| name == "count_waiting_parcels");
            assert!(called(0) && called(1), "{case}: {ran:?}");
            assert!(ran[2].is_empty(), "{case}, once removed: {ran:?}");
        }
    })
    .await;
}
