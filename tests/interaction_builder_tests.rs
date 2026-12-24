//! Unit tests for InteractionBuilder (no API key required)
//!
//! This file contains tests for InteractionBuilder edge cases and validation.
//!
//! This file is organized by test category:
//!
//! - **basic**: Core builder functionality with inputs, models, functions
//! - **validation**: Input validation and error handling
//! - **tools**: Built-in tool tests (Google Search, Code Execution, URL Context)
//! - **edge_cases**: Overwrites, ordering, and boundary conditions
//! - **multimodal**: add_* methods for images, audio, video, documents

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
mod basic {
    use genai_rs::{
        Client, Content, FunctionDeclaration, GenerationConfig, InteractionInput, ThinkingLevel,
    };
    use serde_json::json;

    #[test]
    fn test_interaction_builder_with_complex_content_input() {
        // Test using InteractionInput::Content variant with multiple content items
        let client = Client::new("test-api-key".to_string());

        let complex_input = InteractionInput::Content(vec![
            Content::Text {
                text: Some("First message".to_string()),
                annotations: None,
                extra: Default::default(),
            },
            Content::Text {
                text: Some("Second message".to_string()),
                annotations: None,
                extra: Default::default(),
            },
            Content::image_data("base64data", "image/png"),
        ]);

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_input(complex_input);

        // Verify the builder stored the complex input correctly
        let request = builder
            .build()
            .expect("Builder should create valid request");

        // Verify the input is a Content variant with 3 items
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert_eq!(items.len(), 3, "Should have 3 content items");
            }
            _ => panic!("Expected InteractionInput::Content variant"),
        }
    }

    #[test]
    fn test_interaction_builder_with_both_model_and_agent_set() {
        // Test that setting both model AND agent fails validation
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_agent("my-agent")
            .with_text("Hello");

        // Builder validates that only one of model/agent can be set
        let result = builder.build();
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(err.contains("Cannot specify both model"));
    }

    fn text_input(request: &genai_rs::InteractionRequest) -> &str {
        match request.input.as_ref().expect("input") {
            InteractionInput::Text(text) => text,
            other => panic!("expected text input, got {other:?}"),
        }
    }

    #[test]
    fn test_interaction_builder_with_very_long_text() {
        // No client-side size limit: 12KB goes through unchanged.
        let client = Client::new("test-api-key".to_string());
        let long_text = "Lorem ipsum ".repeat(1000);

        let request = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text(&long_text)
            .build()
            .expect("long text should build");

        assert_eq!(text_input(&request), long_text);
    }

    #[test]
    fn test_interaction_builder_with_unicode_and_emojis() {
        let client = Client::new("test-api-key".to_string());
        let unicode_text = "Hello 世界 🌍 مرحبا Здравствуй \u{1F600} \u{1F44D}";

        let request = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text(unicode_text)
            .build()
            .expect("unicode text should build");

        let wire = serde_json::to_value(&request).expect("serialize");
        assert_eq!(wire["input"], unicode_text);
    }

    #[test]
    fn test_interaction_builder_with_empty_text() {
        // An empty string is still input; rejecting it is left to the API.
        let client = Client::new("test-api-key".to_string());

        let request = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("")
            .build()
            .expect("empty text should build");

        assert_eq!(text_input(&request), "");
    }

    #[test]
    fn test_interaction_builder_with_multiple_functions() {
        let client = Client::new("test-api-key".to_string());

        let mut builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Test");
        for i in 0..10 {
            let func = FunctionDeclaration::builder(format!("function_{i}"))
                .with_description(format!("Function number {i}"))
                .add_parameter("param", json!({"type": "string"}))
                .with_required(vec!["param".to_string()])
                .build();
            builder = builder.add_function(func);
        }

        let wire = serde_json::to_value(builder.build().expect("build")).expect("serialize");
        let names: Vec<&str> = wire["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .map(|t| t["name"].as_str().expect("function name"))
            .collect();
        let expected: Vec<String> = (0..10).map(|i| format!("function_{i}")).collect();
        assert_eq!(names, expected, "add_function accumulates in order");
    }

    #[test]
    fn test_interaction_builder_with_complex_generation_config() {
        let client = Client::new("test-api-key".to_string());

        let config = GenerationConfig {
            temperature: Some(2.0),
            max_output_tokens: Some(8192),
            top_p: Some(1.0),
            ..Default::default()
        };

        let request = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Test")
            .with_generation_config(config)
            .build()
            .expect("boundary values should build");

        let wire = serde_json::to_value(&request).expect("serialize");
        let config = &wire["generation_config"];
        assert_eq!(config["temperature"], json!(2.0));
        assert_eq!(config["max_output_tokens"], json!(8192));
        assert_eq!(config["top_p"], json!(1.0));
    }

    #[test]
    fn test_interaction_builder_with_response_format_json_schema() {
        let client = Client::new("test-api-key".to_string());

        let complex_schema = json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "age": {"type": "number"},
                "address": {
                    "type": "object",
                    "properties": {
                        "street": {"type": "string"},
                        "city": {"type": "string"},
                        "zipcode": {"type": "string"}
                    }
                },
                "hobbies": {
                    "type": "array",
                    "items": {"type": "string"}
                }
            },
            "required": ["name", "age"]
        });

        let request = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Generate a person")
            .with_response_format(complex_schema.clone())
            .build()
            .expect("schema should build");

        // A raw schema is wrapped in the typed JSON text format.
        let wire = serde_json::to_value(&request).expect("serialize");
        assert_eq!(
            wire["response_format"],
            json!({"type": "text", "mime_type": "application/json", "schema": complex_schema})
        );
    }

    #[test]
    fn test_interaction_builder_with_all_features_combined() {
        let client = Client::new("test-api-key".to_string());

        let func = FunctionDeclaration::builder("get_weather")
            .with_description("Get weather")
            .build();
        let config = GenerationConfig {
            temperature: Some(0.7),
            max_output_tokens: Some(1024),
            top_p: Some(0.95),
            thinking_level: Some(ThinkingLevel::Low),
            ..Default::default()
        };

        let request = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Complex query")
            .with_system_instruction("Be helpful")
            .add_function(func)
            .with_generation_config(config)
            .with_response_modalities(vec!["text".to_string()])
            .with_background(true)
            .with_store_enabled()
            .build()
            .expect("compatible features should build together");

        assert_eq!(request.system_instruction.as_deref(), Some("Be helpful"));
        assert_eq!(request.tools.as_ref().map(Vec::len), Some(1));
        assert_eq!(request.background, Some(true));
        assert_eq!(request.store, Some(true));
        assert_eq!(request.response_modalities, Some(vec!["text".to_string()]));
        let config = request.generation_config.expect("generation config");
        assert_eq!(config.temperature, Some(0.7));
        assert_eq!(config.thinking_level, Some(ThinkingLevel::Low));
    }

    #[test]
    fn test_interaction_builder_method_chaining() {
        // `with_*` replaces: the last call wins.
        let client = Client::new("test-api-key".to_string());

        let request = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Test 1")
            .with_text("Test 2")
            .with_system_instruction("Instruction 1")
            .with_system_instruction("Instruction 2")
            .with_background(false)
            .with_background(true)
            .with_store_enabled()
            .build()
            .expect("build");

        assert_eq!(text_input(&request), "Test 2");
        assert_eq!(request.system_instruction.as_deref(), Some("Instruction 2"));
        assert_eq!(request.background, Some(true));
    }

    #[test]
    fn test_with_deep_research_config_sets_agent_config() {
        let client = Client::new("test-api-key".to_string());

        let request = client
            .interaction()
            .with_agent(genai_rs::DEFAULT_DEEP_RESEARCH_AGENT)
            .with_text("Research")
            .with_deep_research_config(genai_rs::ThinkingSummaries::Auto)
            .with_background(true)
            .with_store_enabled()
            .build()
            .expect("build");

        let wire = serde_json::to_value(&request).expect("serialize");
        assert_eq!(
            wire["agent_config"],
            json!({"type": "deep-research", "thinking_summaries": "auto"})
        );
    }

    #[test]
    fn test_system_instruction_available_in_all_scenarios() {
        // system_instruction should be available in all builder configurations
        let client = Client::new("test-api-key".to_string());

        // Basic request
        let basic = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Hello")
            .with_system_instruction("Focus on Rust");

        let request = basic.build().expect("Should build successfully");
        assert_eq!(request.system_instruction.as_deref(), Some("Focus on Rust"));

        // With previous interaction (follow-up)
        let followup = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Continue")
            .with_previous_interaction("prev-id")
            .with_system_instruction("Focus on testing");

        let request = followup.build().expect("Should build successfully");
        assert_eq!(
            request.system_instruction.as_deref(),
            Some("Focus on testing")
        );

        // With store disabled
        let store_disabled = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Quick query")
            .with_store_disabled()
            .with_system_instruction("Be concise");

        let request = store_disabled.build().expect("Should build successfully");
        assert_eq!(request.system_instruction.as_deref(), Some("Be concise"));
    }

    #[test]
    fn test_system_instruction_with_previous_interaction() {
        // Verify system_instruction can be set alongside previous_interaction
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Continue")
            .with_previous_interaction("prev-id")
            .with_system_instruction("You are a helpful coding assistant");

        let request = builder.build().expect("Should build successfully");

        assert_eq!(
            request.system_instruction.as_deref(),
            Some("You are a helpful coding assistant")
        );
    }

    #[test]
    fn test_system_instruction_overwrite() {
        // Calling with_system_instruction multiple times should overwrite
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Hello")
            .with_system_instruction("First instruction")
            .with_system_instruction("Second instruction");

        let request = builder.build().expect("Should build successfully");

        assert_eq!(
            request.system_instruction.as_deref(),
            Some("Second instruction")
        );
    }
}

mod validation {
    use genai_rs::Client;

    #[test]
    fn test_interaction_builder_validation_missing_input() {
        // Verify that build fails when no input is provided
        let client = Client::new("test-api-key".to_string());

        let builder = client.interaction().with_model(genai_rs::DEFAULT_MODEL);

        let result = builder.build();

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(matches!(err, genai_rs::GenaiError::InvalidInput(_)));

        // Verify error message mentions input requirement
        if let genai_rs::GenaiError::InvalidInput(msg) = err {
            assert!(msg.contains("Input is required"));
        }
    }

    #[test]
    fn test_interaction_builder_validation_missing_model_and_agent() {
        // Verify that build fails when neither model nor agent is specified
        let client = Client::new("test-api-key".to_string());

        let builder = client.interaction().with_text("Hello"); // Has input but no model/agent

        let result = builder.build();

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(matches!(err, genai_rs::GenaiError::InvalidInput(_)));

        // Verify error message mentions model/agent requirement
        if let genai_rs::GenaiError::InvalidInput(msg) = err {
            assert!(msg.contains("model or agent"));
        }
    }

    #[test]
    fn test_interaction_builder_validation_success_with_model() {
        // Verify that build succeeds when model and input are provided
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Hello");

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        assert_eq!(request.model.as_deref(), Some(genai_rs::DEFAULT_MODEL));
        assert!(request.agent.is_none());
    }
}

mod tools {
    use genai_rs::{Client, FunctionDeclaration, Tool};

    #[test]
    fn test_interaction_builder_with_google_search() {
        // Test that with_google_search adds the GoogleSearch tool
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("What's the weather today?")
            .with_google_search();

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();

        // Verify GoogleSearch tool was added
        assert!(request.tools.is_some());
        let tools = request.tools.unwrap();
        assert_eq!(tools.len(), 1);
        assert!(matches!(tools[0], Tool::GoogleSearch { .. }));
    }

    #[test]
    fn test_interaction_builder_with_google_search_and_functions() {
        // Test that with_google_search can be combined with function declarations
        let client = Client::new("test-api-key".to_string());

        let func = FunctionDeclaration::builder("get_temperature")
            .with_description("Get temperature")
            .build();

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("What's the weather today?")
            .add_function(func)
            .with_google_search();

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();

        // Verify both tools were added
        assert!(request.tools.is_some());
        let tools = request.tools.unwrap();
        assert_eq!(tools.len(), 2);
        assert!(matches!(tools[0], Tool::Function { .. }));
        assert!(matches!(tools[1], Tool::GoogleSearch { .. }));
    }

    #[test]
    fn test_interaction_builder_with_code_execution() {
        // Test that with_code_execution adds the CodeExecution tool
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Calculate the factorial of 10")
            .with_code_execution();

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();

        // Verify CodeExecution tool was added
        assert!(request.tools.is_some());
        let tools = request.tools.unwrap();
        assert_eq!(tools.len(), 1);
        assert!(matches!(tools[0], Tool::CodeExecution { .. }));
    }

    #[test]
    fn test_interaction_builder_with_code_execution_and_google_search() {
        // Test that with_code_execution can be combined with with_google_search
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Search for prime numbers and calculate the first 10")
            .with_code_execution()
            .with_google_search();

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();

        // Verify both tools were added
        assert!(request.tools.is_some());
        let tools = request.tools.unwrap();
        assert_eq!(tools.len(), 2);
        assert!(matches!(tools[0], Tool::CodeExecution { .. }));
        assert!(matches!(tools[1], Tool::GoogleSearch { .. }));
    }

    #[test]
    fn test_interaction_builder_with_url_context() {
        // Test that with_url_context adds the UrlContext tool
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Summarize the content from https://example.com")
            .with_url_context();

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        assert!(request.tools.is_some());

        let tools = request.tools.unwrap();
        assert_eq!(tools.len(), 1);
        assert!(matches!(tools[0], Tool::UrlContext { .. }));
    }

    #[test]
    fn test_interaction_builder_with_url_context_and_functions() {
        // Test that with_url_context can be combined with function declarations
        let client = Client::new("test-api-key".to_string());

        let func = FunctionDeclaration::builder("analyze_page")
            .with_description("Analyze web page content")
            .build();

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Fetch and analyze https://example.com")
            .add_function(func)
            .with_url_context();

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();

        // Verify both tools were added
        assert!(request.tools.is_some());
        let tools = request.tools.unwrap();
        assert_eq!(tools.len(), 2);
        assert!(matches!(tools[0], Tool::Function { .. }));
        assert!(matches!(tools[1], Tool::UrlContext { .. }));
    }

    #[test]
    fn test_interaction_builder_all_three_tools_combined() {
        // Verify all three built-in tools can be combined
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Use all tools")
            .with_google_search()
            .with_code_execution()
            .with_url_context();

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        assert!(request.tools.is_some());

        let tools = request.tools.unwrap();
        assert_eq!(tools.len(), 3);
        assert!(matches!(tools[0], Tool::GoogleSearch { .. }));
        assert!(matches!(tools[1], Tool::CodeExecution { .. }));
        assert!(matches!(tools[2], Tool::UrlContext { .. }));
    }
}

mod edge_cases {
    use genai_rs::{Client, FunctionDeclaration};

    #[test]
    fn test_interaction_builder_model_overwrites_previous_model() {
        // Verify that calling with_model twice overwrites the first value
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model("first-model")
            .with_model("second-model")
            .with_text("Hello");

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        // Second model should win
        assert_eq!(request.model.as_deref(), Some("second-model"));
    }

    #[test]
    fn test_interaction_builder_agent_overwrites_previous_agent() {
        // Verify that calling with_agent twice overwrites the first value
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_agent("first-agent")
            .with_agent("second-agent")
            .with_text("Hello");

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        // Second agent should win
        assert_eq!(request.agent.as_deref(), Some("second-agent"));
    }

    // NOTE: test_interaction_builder_model_and_agent_both_set was removed
    // Setting both model and agent is now an error - tested in basic::test_interaction_builder_with_both_model_and_agent_set

    #[test]
    fn test_interaction_builder_empty_text_allowed() {
        // Verify that empty text is allowed (API will validate)
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("");

        let result = builder.build();
        // Empty text should be accepted at builder level
        assert!(result.is_ok());
    }

    #[test]
    fn test_interaction_builder_previous_interaction_id() {
        // Verify that previous_interaction_id is set correctly
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Continue conversation")
            .with_previous_interaction("prev-interaction-123");

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        assert_eq!(
            request.previous_interaction_id.as_deref(),
            Some("prev-interaction-123")
        );
    }

    #[test]
    fn test_interaction_builder_max_function_call_loops() {
        // Verify that max_function_call_loops is set correctly
        let client = Client::new("test-api-key".to_string());

        let func = FunctionDeclaration::builder("test_fn")
            .with_description("Test function")
            .build();

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Call functions")
            .add_function(func)
            .with_max_function_call_loops(5);

        // The max_function_call_loops is stored in the builder, verified by integration tests
        let result = builder.build();
        assert!(result.is_ok());
    }
}

mod multimodal {
    use genai_rs::{
        Client, Content, FunctionDeclaration, GenerationConfig, InteractionInput, Tool,
        detect_mime_type,
    };
    use std::path::Path;

    #[test]
    fn test_detect_mime_type_basic() {
        // Test MIME type detection for common file types
        assert_eq!(detect_mime_type(Path::new("photo.jpg")), Some("image/jpeg"));
        assert_eq!(detect_mime_type(Path::new("photo.png")), Some("image/png"));
        assert_eq!(detect_mime_type(Path::new("audio.mp3")), Some("audio/mp3"));
        assert_eq!(detect_mime_type(Path::new("video.mp4")), Some("video/mp4"));
        assert_eq!(
            detect_mime_type(Path::new("doc.pdf")),
            Some("application/pdf")
        );
        assert_eq!(detect_mime_type(Path::new("unknown.xyz")), None);
    }

    #[test]
    fn test_with_content_image_data() {
        // with_content() with image data should create Content variant
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![Content::image_data("base64data", "image/jpeg")]);

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert_eq!(items.len(), 1, "Should have 1 content item");
                // Verify it's an Image with data
                assert!(matches!(
                    &items[0],
                    Content::Image { mime_type, data, .. }
                    if mime_type.as_deref() == Some("image/jpeg") && data.is_some()
                ));
            }
            _ => panic!("Expected InteractionInput::Content variant"),
        }
    }

    #[test]
    fn test_with_content_text_and_image() {
        // with_content() with text and image should contain both
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![
                Content::text("Analyze this image"),
                Content::image_data("base64data", "image/png"),
            ]);

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert_eq!(items.len(), 2, "Should have 2 content items");
                // First should be text
                assert!(matches!(
                    &items[0],
                    Content::Text { text, .. }
                    if text.as_deref() == Some("Analyze this image")
                ));
                // Second should be image with data
                assert!(matches!(
                    &items[1],
                    Content::Image { mime_type, data, .. }
                    if mime_type.as_deref() == Some("image/png") && data.is_some()
                ));
            }
            _ => panic!("Expected InteractionInput::Content variant"),
        }
    }

    #[test]
    fn test_with_content_multiple_items() {
        // with_content() should accumulate multiple content items
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![
                Content::image_data("img1", "image/jpeg"),
                Content::image_data("img2", "image/png"),
                Content::audio_data("audio1", "audio/mp3"),
            ]);

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert_eq!(items.len(), 3, "Should have 3 content items");
            }
            _ => panic!("Expected InteractionInput::Content variant"),
        }
    }

    #[test]
    fn test_with_content_image_uri() {
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![
                Content::text("Describe this image"),
                Content::from_uri_and_mime("gs://bucket/image.jpg", "image/jpeg"),
            ]);

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert_eq!(items.len(), 2, "Should have 2 content items");
                // Second should be an Image with URI
                assert!(matches!(
                    &items[1],
                    Content::Image { uri, mime_type, .. }
                    if uri.is_some() && mime_type.as_deref() == Some("image/jpeg")
                ));
            }
            _ => panic!("Expected InteractionInput::Content variant"),
        }
    }

    #[test]
    fn test_with_content_audio_data() {
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![Content::audio_data("audiodata", "audio/wav")]);

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert_eq!(items.len(), 1);
                assert!(matches!(
                    &items[0],
                    Content::Audio { mime_type, data, .. }
                    if mime_type.as_deref() == Some("audio/wav") && data.is_some()
                ));
            }
            _ => panic!("Expected InteractionInput::Content variant"),
        }
    }

    #[test]
    fn test_with_content_video_data() {
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![Content::video_data("videodata", "video/mp4")]);

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert_eq!(items.len(), 1);
                assert!(matches!(
                    &items[0],
                    Content::Video { mime_type, data, .. }
                    if mime_type.as_deref() == Some("video/mp4") && data.is_some()
                ));
            }
            _ => panic!("Expected InteractionInput::Content variant"),
        }
    }

    #[test]
    fn test_with_content_document_data() {
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![Content::document_data("pdfdata", "application/pdf")]);

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert_eq!(items.len(), 1);
                assert!(matches!(
                    &items[0],
                    Content::Document { mime_type, data, .. }
                    if mime_type.as_deref() == Some("application/pdf") && data.is_some()
                ));
            }
            _ => panic!("Expected InteractionInput::Content variant"),
        }
    }

    #[test]
    fn test_with_content_document_uri() {
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![
                Content::text("Summarize this document"),
                Content::from_uri_and_mime("gs://bucket/report.pdf", "application/pdf"),
            ]);

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert_eq!(items.len(), 2);
                assert!(matches!(
                    &items[1],
                    Content::Document { uri, mime_type, .. }
                    if uri.is_some() && mime_type.as_deref() == Some("application/pdf")
                ));
            }
            _ => panic!("Expected InteractionInput::Content variant"),
        }
    }

    #[test]
    fn test_with_content_audio_uri() {
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![
                Content::text("Describe this audio"),
                Content::from_uri_and_mime("gs://bucket/audio.mp3", "audio/mp3"),
            ]);

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert_eq!(items.len(), 2, "Should have 2 content items");
                // Second should be an Audio with URI
                assert!(matches!(
                    &items[1],
                    Content::Audio { uri, mime_type, .. }
                    if uri.is_some() && mime_type.as_deref() == Some("audio/mp3")
                ));
            }
            _ => panic!("Expected InteractionInput::Content variant"),
        }
    }

    #[test]
    fn test_with_content_video_uri() {
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![
                Content::text("Describe this video"),
                Content::from_uri_and_mime("gs://bucket/video.mp4", "video/mp4"),
            ]);

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert_eq!(items.len(), 2, "Should have 2 content items");
                // Second should be a Video with URI
                assert!(matches!(
                    &items[1],
                    Content::Video { uri, mime_type, .. }
                    if uri.is_some() && mime_type.as_deref() == Some("video/mp4")
                ));
            }
            _ => panic!("Expected InteractionInput::Content variant"),
        }
    }

    #[test]
    fn test_add_methods_combine_with_all_builder_features() {
        // Verify add_* methods work with other builder features
        let client = Client::new("test-api-key".to_string());

        let func = FunctionDeclaration::builder("analyze_image")
            .with_description("Analyze an image")
            .build();

        let config = GenerationConfig {
            temperature: Some(0.7),
            max_output_tokens: Some(1024),
            top_p: None,
            thinking_level: None,
            ..Default::default()
        };

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![
                Content::text("Analyze this image and describe it"),
                Content::image_data("imagedata", "image/jpeg"),
            ])
            .with_system_instruction("Be descriptive")
            .add_function(func)
            .with_generation_config(config)
            .with_google_search();

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();

        // Verify input has both text and image
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert_eq!(items.len(), 2);
            }
            _ => panic!("Expected InteractionInput::Content variant"),
        }

        // Verify tools are set
        assert!(request.tools.is_some());
        let tools = request.tools.unwrap();
        assert_eq!(tools.len(), 2);
        assert!(matches!(tools[0], Tool::Function { .. }));
        assert!(matches!(tools[1], Tool::GoogleSearch { .. }));

        // Verify generation config
        assert!(request.generation_config.is_some());

        // Verify system instruction
        assert!(request.system_instruction.is_some());
    }

    #[test]
    fn test_with_content_preserves_order() {
        // Content should appear in the order it was added
        let client = Client::new("test-api-key".to_string());

        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![
                Content::text("First"),
                Content::image_data("second", "image/jpeg"),
                Content::audio_data("third", "audio/mp3"),
                Content::video_data("fourth", "video/mp4"),
            ]);

        let result = builder.build();
        assert!(result.is_ok());

        let request = result.unwrap();
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert_eq!(items.len(), 4);

                // First: text
                assert!(matches!(&items[0], Content::Text { .. }));

                // Second: image
                assert!(matches!(
                    &items[1],
                    Content::Image { mime_type, .. }
                    if mime_type.as_deref() == Some("image/jpeg")
                ));

                // Third: audio
                assert!(matches!(
                    &items[2],
                    Content::Audio { mime_type, .. }
                    if mime_type.as_deref() == Some("audio/mp3")
                ));

                // Fourth: video
                assert!(matches!(
                    &items[3],
                    Content::Video { mime_type, .. }
                    if mime_type.as_deref() == Some("video/mp4")
                ));
            }
            _ => panic!("Expected InteractionInput::Content variant"),
        }
    }

    /// Test Content::from_uri_and_mime creates correct content variants based on MIME type.
    #[test]
    fn test_from_uri_and_mime_creates_correct_content_type() {
        let client = Client::new("test-api-key".to_string());

        // Test image MIME type
        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![Content::from_uri_and_mime(
                "https://example.com/image.png",
                "image/png",
            )]);

        let request = builder.build().expect("Should build valid request");

        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert_eq!(items.len(), 1);
                assert!(matches!(
                    &items[0],
                    Content::Image { uri, mime_type, .. }
                    if uri.as_deref() == Some("https://example.com/image.png")
                        && mime_type.as_deref() == Some("image/png")
                ));
            }
            _ => panic!("Expected InteractionInput::Content variant"),
        }

        // Test video MIME type
        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![Content::from_uri_and_mime(
                "https://example.com/video.mp4",
                "video/mp4",
            )]);

        let request = builder.build().unwrap();
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert!(matches!(
                    &items[0],
                    Content::Video { uri, mime_type, .. }
                    if uri.as_deref() == Some("https://example.com/video.mp4")
                        && mime_type.as_deref() == Some("video/mp4")
                ));
            }
            _ => panic!("Expected Video variant"),
        }

        // Test document MIME type (application/pdf)
        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![Content::from_uri_and_mime(
                "https://example.com/doc.pdf",
                "application/pdf",
            )]);

        let request = builder.build().unwrap();
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert!(matches!(
                    &items[0],
                    Content::Document { uri, mime_type, .. }
                    if uri.as_deref() == Some("https://example.com/doc.pdf")
                        && mime_type.as_deref() == Some("application/pdf")
                ));
            }
            _ => panic!("Expected Document variant"),
        }

        // Test text/* routes to Document
        let builder = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![Content::from_uri_and_mime(
                "https://example.com/file.txt",
                "text/plain",
            )]);

        let request = builder.build().unwrap();
        match request.input.as_ref().expect("input") {
            InteractionInput::Content(items) => {
                assert!(matches!(
                    &items[0],
                    Content::Document { uri, mime_type, .. }
                    if uri.as_deref() == Some("https://example.com/file.txt")
                        && mime_type.as_deref() == Some("text/plain")
                ));
            }
            _ => panic!("Expected Document variant for text/plain"),
        }
    }
}

mod new_request_options {
    use genai_rs::{Client, FunctionCallingMode, InteractionInput, ServiceTier, Step, ToolChoice};
    use serde_json::json;

    #[test]
    fn test_with_service_tier_sets_field_and_wire_format() {
        // ServiceTier serializes as a lowercase string on the wire
        let client = Client::new("test-api-key".to_string());

        for (tier, wire) in [
            (ServiceTier::Flex, "flex"),
            (ServiceTier::Standard, "standard"),
            (ServiceTier::Priority, "priority"),
        ] {
            let request = client
                .interaction()
                .with_model(genai_rs::DEFAULT_MODEL)
                .with_text("Hello")
                .with_service_tier(tier.clone())
                .build()
                .expect("Should build successfully");

            assert_eq!(request.service_tier, Some(tier));

            let value = serde_json::to_value(&request).expect("Should serialize");
            assert_eq!(value["service_tier"], json!(wire));
        }
    }

    #[test]
    fn test_with_tool_choice_mode_serializes_lowercase_string() {
        // ToolChoice::Mode serializes as a plain lowercase string on the wire
        let client = Client::new("test-api-key".to_string());

        for (mode, wire) in [
            (FunctionCallingMode::Auto, "auto"),
            (FunctionCallingMode::Any, "any"),
            (FunctionCallingMode::None, "none"),
            (FunctionCallingMode::Validated, "validated"),
        ] {
            let request = client
                .interaction()
                .with_model(genai_rs::DEFAULT_MODEL)
                .with_text("Hello")
                .with_tool_choice(ToolChoice::Mode(mode.clone()))
                .build()
                .expect("Should build successfully");

            let config = request
                .generation_config
                .as_ref()
                .expect("Should have generation config");
            assert_eq!(config.tool_choice, Some(ToolChoice::Mode(mode)));

            let value = serde_json::to_value(&request).expect("Should serialize");
            assert_eq!(value["generation_config"]["tool_choice"], json!(wire));
        }
    }

    #[test]
    fn test_with_tool_choice_allowed_tools_serializes_object() {
        // ToolChoice::AllowedTools serializes as {"allowed_tools": {"mode": ..., "tools": [...]}}
        let client = Client::new("test-api-key".to_string());

        let request = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Hello")
            .with_tool_choice(ToolChoice::allowed_tools(
                Some(FunctionCallingMode::Any),
                vec!["get_weather".to_string()],
            ))
            .build()
            .expect("Should build successfully");

        let value = serde_json::to_value(&request).expect("Should serialize");
        assert_eq!(
            value["generation_config"]["tool_choice"],
            json!({"allowed_tools": {"mode": "any", "tools": ["get_weather"]}})
        );
    }

    #[test]
    fn test_with_allowed_tools_sets_tool_choice_object() {
        // with_allowed_tools wraps the names in ToolChoice::AllowedTools with no mode
        let client = Client::new("test-api-key".to_string());

        let request = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_text("Hello")
            .with_allowed_tools(vec!["get_weather".to_string(), "get_time".to_string()])
            .build()
            .expect("Should build successfully");

        let config = request
            .generation_config
            .as_ref()
            .expect("Should have generation config");
        match &config.tool_choice {
            Some(ToolChoice::AllowedTools {
                allowed_tools: allowed,
                ..
            }) => {
                assert!(allowed.mode.is_none());
                assert_eq!(allowed.tools, vec!["get_weather", "get_time"]);
            }
            other => panic!("Expected ToolChoice::AllowedTools, got {other:?}"),
        }

        // No mode set: the "mode" key is omitted on the wire
        let value = serde_json::to_value(&request).expect("Should serialize");
        assert_eq!(
            value["generation_config"]["tool_choice"],
            json!({"allowed_tools": {"tools": ["get_weather", "get_time"]}})
        );
    }

    #[test]
    fn test_with_history_steps_composes_input() {
        // with_history takes Vec<Step>; a trailing with_text becomes a final user_input step
        let client = Client::new("test-api-key".to_string());

        let request = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_history(vec![
                Step::user_text("What is the capital of France?"),
                Step::model_text("The capital of France is Paris."),
            ])
            .with_text("And of Germany?")
            .build()
            .expect("Should build successfully");

        match request.input.as_ref().expect("input") {
            InteractionInput::Steps(steps) => {
                assert_eq!(steps.len(), 3, "history + current message");
                assert!(matches!(steps[0], Step::UserInput { .. }));
                assert!(matches!(steps[1], Step::ModelOutput { .. }));
                assert!(matches!(steps[2], Step::UserInput { .. }));
            }
            _ => panic!("Expected InteractionInput::Steps variant"),
        }
    }
}

/// A schema's keys go out in the order the caller wrote them, at every depth:
/// a model answers worse when they are sorted (D-076). The keys here are out
/// of alphabetical order, so a sorted map fails this.
#[test]
fn schemas_keep_the_callers_key_order() {
    let schema = r#"{"type":"object","properties":{"zip":{"type":"string"},"address":{"type":"object","properties":{"street":{"type":"string"},"city":{"type":"string"}},"required":["street"]}},"required":["zip","address"]}"#;
    let schema_value: serde_json::Value = serde_json::from_str(schema).unwrap();
    let client = genai_rs::Client::new("test-api-key".to_string());

    let request = client
        .interaction()
        .with_model("test-model")
        .with_text("Hi")
        .with_response_format(schema_value.clone())
        .add_function(
            genai_rs::FunctionDeclaration::builder("lookup")
                .add_parameter("zip", serde_json::json!({"type": "string"}))
                .add_parameter("address", schema_value)
                .build(),
        )
        .build()
        .unwrap();
    let body = serde_json::to_string(&request).unwrap();

    assert!(body.contains(&format!(r#""schema":{schema}"#)), "{body}");
    assert!(
        body.contains(&format!(
            r#""properties":{{"zip":{{"type":"string"}},"address":{schema}}}"#
        )),
        "{body}"
    );
}
