use super::*;
use serde_json;

#[test]
fn test_tool_google_search_roundtrip() {
    let tool = Tool::GoogleSearch {
        search_types: None,
        extra: Default::default(),
    };
    let json = serde_json::to_string(&tool).expect("Serialization failed");
    assert!(json.contains("\"type\":\"google_search\""));
    assert!(!json.contains("search_types"));

    let parsed: Tool = serde_json::from_str(&json).expect("Deserialization failed");
    assert!(matches!(parsed, Tool::GoogleSearch { .. }));
}

#[test]
fn test_tool_google_search_with_search_types_roundtrip() {
    let tool = Tool::GoogleSearch {
        search_types: Some(vec![SearchType::WebSearch, SearchType::ImageSearch]),
        extra: Default::default(),
    };
    let json = serde_json::to_string(&tool).expect("Serialization failed");
    assert!(json.contains("\"search_types\""));
    assert!(json.contains("\"web_search\""));
    assert!(json.contains("\"image_search\""));

    let parsed: Tool = serde_json::from_str(&json).expect("Deserialization failed");
    match parsed {
        Tool::GoogleSearch { search_types, .. } => {
            let types = search_types.expect("Should have search_types");
            assert_eq!(types.len(), 2);
            assert_eq!(types[0], SearchType::WebSearch);
            assert_eq!(types[1], SearchType::ImageSearch);
        }
        other => panic!("Expected GoogleSearch variant, got {other:?}"),
    }
}

#[test]
fn test_tool_google_maps_roundtrip() {
    let tool = Tool::GoogleMaps {
        enable_widget: None,
        latitude: None,
        longitude: None,
        extra: Default::default(),
    };
    let json = serde_json::to_string(&tool).expect("Serialization failed");
    assert!(json.contains("\"type\":\"google_maps\""));
    assert!(!json.contains("enable_widget"));

    let parsed: Tool = serde_json::from_str(&json).expect("Deserialization failed");
    match parsed {
        Tool::GoogleMaps { enable_widget, .. } => assert_eq!(enable_widget, None),
        other => panic!("Expected GoogleMaps variant, got {other:?}"),
    }
}

#[test]
fn test_tool_google_maps_with_widget_roundtrip() {
    let tool = Tool::GoogleMaps {
        enable_widget: Some(true),
        latitude: Some(40.758),
        longitude: Some(-73.9855),
        extra: Default::default(),
    };
    let json = serde_json::to_string(&tool).expect("Serialization failed");
    assert!(json.contains("\"enable_widget\":true"));
    assert!(json.contains("\"latitude\":40.758"));
    assert!(json.contains("\"longitude\":-73.9855"));

    let parsed: Tool = serde_json::from_str(&json).expect("Deserialization failed");
    match parsed {
        Tool::GoogleMaps {
            enable_widget,
            latitude,
            longitude,
            ..
        } => {
            assert_eq!(enable_widget, Some(true));
            assert_eq!(latitude, Some(40.758));
            assert_eq!(longitude, Some(-73.9855));
        }
        other => panic!("Expected GoogleMaps variant, got {other:?}"),
    }
}

#[test]
fn test_tool_function_roundtrip() {
    let tool = Tool::Function {
        name: "get_weather".to_string(),
        description: Some("Get weather".to_string()),
        parameters: Some(FunctionParameters::new(
            "object".to_string(),
            serde_json::json!({}),
            vec![],
        )),
        defer_loading: None,
        short_description: None,
        extra: Default::default(),
    };
    let json = serde_json::to_string(&tool).expect("Serialization failed");
    let parsed: Tool = serde_json::from_str(&json).expect("Deserialization failed");

    match parsed {
        Tool::Function { name, .. } => assert_eq!(name, "get_weather"),
        other => panic!("Expected Function variant, got {other:?}"),
    }
}

#[test]
fn test_tool_mcp_server_roundtrip() {
    let tool = Tool::McpServer {
        name: "my-server".to_string(),
        url: "https://mcp.example.com/api".to_string(),
        allowed_tools: None,
        headers: None,
        defer_loading: None,
        extra: Default::default(),
    };
    let json = serde_json::to_string(&tool).expect("Serialization failed");
    assert!(json.contains("\"type\":\"mcp_server\""));
    assert!(json.contains("\"name\":\"my-server\""));
    assert!(json.contains("\"url\":\"https://mcp.example.com/api\""));
    assert!(!json.contains("allowed_tools"));
    assert!(!json.contains("headers"));

    let parsed: Tool = serde_json::from_str(&json).expect("Deserialization failed");
    match parsed {
        Tool::McpServer {
            name,
            url,
            allowed_tools,
            headers,
            ..
        } => {
            assert_eq!(name, "my-server");
            assert_eq!(url, "https://mcp.example.com/api");
            assert_eq!(allowed_tools, None);
            assert_eq!(headers, None);
        }
        other => panic!("Expected McpServer variant, got {other:?}"),
    }
}

#[test]
fn test_tool_mcp_server_with_optional_fields_roundtrip() {
    let tool = Tool::McpServer {
        name: "my-server".to_string(),
        url: "https://mcp.example.com/api".to_string(),
        allowed_tools: Some(vec![
            AllowedTools::new(vec!["read_file".to_string(), "list_dir".to_string()])
                .with_mode(FunctionCallingMode::Auto),
        ]),
        headers: Some(HashMap::from([(
            "Authorization".to_string(),
            "Bearer token".to_string(),
        )])),
        defer_loading: None,
        extra: Default::default(),
    };
    let json = serde_json::to_string(&tool).expect("Serialization failed");
    assert!(json.contains("\"allowed_tools\""));
    assert!(json.contains("\"headers\""));

    let parsed: Tool = serde_json::from_str(&json).expect("Deserialization failed");
    match parsed {
        Tool::McpServer {
            allowed_tools,
            headers,
            ..
        } => {
            let tools = allowed_tools.expect("Should have allowed_tools");
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[0].tools.len(), 2);
            assert_eq!(tools[0].mode, Some(FunctionCallingMode::Auto));
            let hdrs = headers.expect("Should have headers");
            assert_eq!(hdrs.get("Authorization").unwrap(), "Bearer token");
        }
        other => panic!("Expected McpServer variant, got {other:?}"),
    }
}

#[test]
fn test_tool_unknown_deserialization() {
    // Simulate an unknown tool type from the API
    let json = r#"{"type": "future_tool", "some_field": "value", "number": 42}"#;
    let parsed: Tool = serde_json::from_str(json).expect("Deserialization failed");

    match parsed {
        Tool::Unknown { tool_type, data } => {
            assert_eq!(tool_type, "future_tool");
            assert_eq!(data.get("some_field").unwrap(), "value");
            assert_eq!(data.get("number").unwrap(), 42);
        }
        _ => panic!("Expected Unknown variant"),
    }
}

#[test]
fn test_tool_unknown_roundtrip() {
    let tool = Tool::Unknown {
        tool_type: "new_tool".to_string(),
        data: serde_json::json!({"type": "new_tool", "config": {"enabled": true}}),
    };
    let json = serde_json::to_string(&tool).expect("Serialization failed");

    // Should contain the type and config, but not duplicate "type"
    assert!(json.contains("\"type\":\"new_tool\""));
    assert!(json.contains("\"config\""));

    let parsed: Tool = serde_json::from_str(&json).expect("Deserialization failed");
    match parsed {
        Tool::Unknown { tool_type, .. } => assert_eq!(tool_type, "new_tool"),
        _ => panic!("Expected Unknown variant"),
    }
}

#[test]
fn test_tool_unknown_helper_methods() {
    // Test Unknown variant
    let unknown_tool = Tool::Unknown {
        tool_type: "future_tool".to_string(),
        data: serde_json::json!({"type": "future_tool", "setting": 123}),
    };

    assert!(unknown_tool.is_unknown());
    assert_eq!(unknown_tool.unknown_tool_type(), Some("future_tool"));
    let data = unknown_tool.unknown_data().expect("Should have data");
    assert_eq!(data.get("setting").unwrap(), 123);
}

#[test]
fn test_tool_computer_use_roundtrip() {
    let tool = Tool::ComputerUse {
        environment: "browser".to_string(),
        excluded_predefined_functions: vec!["submit_form".to_string(), "download".to_string()],
        enable_prompt_injection_detection: Some(true),
        disabled_safety_policies: vec!["data_modification".to_string()],
        extra: Default::default(),
    };
    let json = serde_json::to_string(&tool).expect("Serialization failed");
    assert!(json.contains("\"type\":\"computer_use\""));
    assert!(json.contains("\"environment\":\"browser\""));
    assert!(json.contains("\"excluded_predefined_functions\""));
    assert!(!json.contains("excludedPredefinedFunctions"));
    assert!(json.contains("\"enable_prompt_injection_detection\":true"));
    assert!(json.contains("\"disabled_safety_policies\""));

    let parsed: Tool = serde_json::from_str(&json).expect("Deserialization failed");
    match parsed {
        Tool::ComputerUse {
            environment,
            excluded_predefined_functions,
            enable_prompt_injection_detection,
            disabled_safety_policies,
            ..
        } => {
            assert_eq!(environment, "browser");
            assert_eq!(excluded_predefined_functions.len(), 2);
            assert!(excluded_predefined_functions.contains(&"submit_form".to_string()));
            assert_eq!(enable_prompt_injection_detection, Some(true));
            assert_eq!(
                disabled_safety_policies,
                vec!["data_modification".to_string()]
            );
        }
        other => panic!("Expected ComputerUse variant, got {other:?}"),
    }
}

#[test]
fn test_tool_computer_use_empty_exclusions() {
    // Test that empty exclusions don't serialize the field
    let tool = Tool::ComputerUse {
        environment: "browser".to_string(),
        excluded_predefined_functions: vec![],
        enable_prompt_injection_detection: None,
        disabled_safety_policies: vec![],
        extra: Default::default(),
    };
    let json = serde_json::to_string(&tool).expect("Serialization failed");
    assert!(json.contains("\"type\":\"computer_use\""));
    assert!(json.contains("\"environment\":\"browser\""));
    assert!(!json.contains("excluded_predefined_functions"));

    let parsed: Tool = serde_json::from_str(&json).expect("Deserialization failed");
    match parsed {
        Tool::ComputerUse {
            excluded_predefined_functions,
            ..
        } => {
            assert!(excluded_predefined_functions.is_empty());
        }
        other => panic!("Expected ComputerUse variant, got {other:?}"),
    }
}

#[test]
fn test_tool_known_types_helper_methods() {
    // Test known types return None for unknown helpers
    let google_search = Tool::GoogleSearch {
        search_types: None,
        extra: Default::default(),
    };
    assert!(!google_search.is_unknown());
    assert_eq!(google_search.unknown_tool_type(), None);
    assert_eq!(google_search.unknown_data(), None);

    let google_maps = Tool::GoogleMaps {
        enable_widget: None,
        latitude: None,
        longitude: None,
        extra: Default::default(),
    };
    assert!(!google_maps.is_unknown());
    assert_eq!(google_maps.unknown_tool_type(), None);
    assert_eq!(google_maps.unknown_data(), None);

    let code_execution = Tool::code_execution();
    assert!(!code_execution.is_unknown());
    assert_eq!(code_execution.unknown_tool_type(), None);
    assert_eq!(code_execution.unknown_data(), None);

    let url_context = Tool::url_context();
    assert!(!url_context.is_unknown());
    assert_eq!(url_context.unknown_tool_type(), None);
    assert_eq!(url_context.unknown_data(), None);

    let computer_use = Tool::ComputerUse {
        environment: "browser".to_string(),
        excluded_predefined_functions: vec![],
        enable_prompt_injection_detection: None,
        disabled_safety_policies: vec![],
        extra: Default::default(),
    };
    assert!(!computer_use.is_unknown());
    assert_eq!(computer_use.unknown_tool_type(), None);
    assert_eq!(computer_use.unknown_data(), None);

    let function = Tool::Function {
        name: "test".to_string(),
        description: Some("Test function".to_string()),
        parameters: Some(FunctionParameters::new(
            "object".to_string(),
            serde_json::json!({}),
            vec![],
        )),
        defer_loading: None,
        short_description: None,
        extra: Default::default(),
    };
    assert!(!function.is_unknown());
    assert_eq!(function.unknown_tool_type(), None);
    assert_eq!(function.unknown_data(), None);
}

#[test]
fn test_tool_file_search_roundtrip() {
    let tool = Tool::FileSearch {
        store_names: vec!["store1".to_string(), "store2".to_string()],
        top_k: Some(5),
        metadata_filter: Some("category:technical".to_string()),
        extra: Default::default(),
    };
    let json = serde_json::to_string(&tool).expect("Serialization failed");
    assert!(json.contains("\"type\":\"file_search\""));
    assert!(json.contains("\"file_search_store_names\"")); // Wire format uses full name
    assert!(json.contains("\"top_k\":5"));
    assert!(json.contains("\"metadata_filter\":\"category:technical\""));

    let parsed: Tool = serde_json::from_str(&json).expect("Deserialization failed");
    match parsed {
        Tool::FileSearch {
            store_names,
            top_k,
            metadata_filter,
            ..
        } => {
            assert_eq!(store_names, vec!["store1", "store2"]);
            assert_eq!(top_k, Some(5));
            assert_eq!(metadata_filter, Some("category:technical".to_string()));
        }
        other => panic!("Expected FileSearch variant, got {other:?}"),
    }
}

#[test]
fn test_tool_file_search_minimal() {
    // Test with only required field (store names)
    let tool = Tool::FileSearch {
        store_names: vec!["my-store".to_string()],
        top_k: None,
        metadata_filter: None,
        extra: Default::default(),
    };
    let json = serde_json::to_string(&tool).expect("Serialization failed");
    assert!(json.contains("\"type\":\"file_search\""));
    assert!(json.contains("\"file_search_store_names\"")); // Wire format uses full name
    // Optional fields should not appear
    assert!(!json.contains("\"top_k\""));
    assert!(!json.contains("\"metadata_filter\""));

    let parsed: Tool = serde_json::from_str(&json).expect("Deserialization failed");
    match parsed {
        Tool::FileSearch {
            store_names,
            top_k,
            metadata_filter,
            ..
        } => {
            assert_eq!(store_names, vec!["my-store"]);
            assert_eq!(top_k, None);
            assert_eq!(metadata_filter, None);
        }
        other => panic!("Expected FileSearch variant, got {other:?}"),
    }
}

#[test]
fn test_tool_file_search_helper_methods() {
    let file_search = Tool::FileSearch {
        store_names: vec!["store".to_string()],
        top_k: None,
        metadata_filter: None,
        extra: Default::default(),
    };
    assert!(!file_search.is_unknown());
    assert_eq!(file_search.unknown_tool_type(), None);
    assert_eq!(file_search.unknown_data(), None);
}

#[test]
fn test_tool_retrieval_minimal_serializes_type_only() {
    let tool = Tool::Retrieval {
        retrieval_types: None,
        vertex_ai_search_config: None,
        exa_ai_search_config: None,
        parallel_ai_search_config: None,
        rag_store_config: None,
        extra: Default::default(),
    };
    let json = serde_json::to_string(&tool).expect("Serialization failed");
    assert_eq!(json, r#"{"type":"retrieval"}"#);

    let parsed: Tool = serde_json::from_str(&json).expect("Deserialization failed");
    assert!(matches!(parsed, Tool::Retrieval { .. }));
    assert!(!parsed.is_unknown());
}

// =============================================================================
// Exact serialized form: key order, skip rules, Unknown merging
// =============================================================================

fn to_json(tool: &Tool) -> String {
    serde_json::to_string(tool).expect("Serialization failed")
}

#[test]
fn test_tool_serializes_type_first_then_fields_in_order() {
    assert_eq!(
        to_json(&Tool::Function {
            name: "get_weather".to_string(),
            description: Some("Weather".to_string()),
            parameters: Some(FunctionParameters::new(
                "object".to_string(),
                serde_json::json!({}),
                vec![]
            )),
            defer_loading: None,
            short_description: None,
            extra: Default::default(),
        }),
        r#"{"type":"function","name":"get_weather","description":"Weather","parameters":{"type":"object","properties":{}}}"#
    );
    assert_eq!(
        to_json(&Tool::GoogleSearch {
            search_types: Some(vec![SearchType::WebSearch]),
            extra: Default::default(),
        }),
        r#"{"type":"google_search","search_types":["web_search"]}"#
    );
    assert_eq!(
        to_json(&Tool::GoogleMaps {
            enable_widget: Some(true),
            latitude: Some(1.5),
            longitude: Some(-2.25),
            extra: Default::default(),
        }),
        r#"{"type":"google_maps","enable_widget":true,"latitude":1.5,"longitude":-2.25}"#
    );
    assert_eq!(
        to_json(&Tool::code_execution()),
        r#"{"type":"code_execution"}"#
    );
    assert_eq!(to_json(&Tool::url_context()), r#"{"type":"url_context"}"#);
    assert_eq!(
        to_json(&Tool::ComputerUse {
            environment: "browser".to_string(),
            excluded_predefined_functions: vec!["drag".to_string()],
            enable_prompt_injection_detection: Some(false),
            disabled_safety_policies: vec!["account_creation".to_string()],
            extra: Default::default(),
        }),
        r#"{"type":"computer_use","environment":"browser","excluded_predefined_functions":["drag"],"enable_prompt_injection_detection":false,"disabled_safety_policies":["account_creation"]}"#
    );
    assert_eq!(
        to_json(&Tool::McpServer {
            name: "srv".to_string(),
            url: "https://mcp.example".to_string(),
            allowed_tools: Some(vec![AllowedTools {
                mode: None,
                tools: vec!["t".to_string()],
                ..Default::default()
            }]),
            headers: Some(HashMap::from([("X-Key".to_string(), "k".to_string())])),
            defer_loading: None,
            extra: Default::default(),
        }),
        r#"{"type":"mcp_server","name":"srv","url":"https://mcp.example","allowed_tools":[{"tools":["t"]}],"headers":{"X-Key":"k"}}"#
    );
    assert_eq!(
        to_json(&Tool::FileSearch {
            store_names: vec!["fileSearchStores/a".to_string()],
            top_k: Some(3),
            metadata_filter: Some("x = 1".to_string()),
            extra: Default::default(),
        }),
        r#"{"type":"file_search","file_search_store_names":["fileSearchStores/a"],"top_k":3,"metadata_filter":"x = 1"}"#
    );
    assert_eq!(
        to_json(&Tool::Retrieval {
            retrieval_types: Some(vec![RetrievalType::ExaAiSearch]),
            vertex_ai_search_config: None,
            exa_ai_search_config: Some(ExaAiSearchConfig::new("key")),
            parallel_ai_search_config: None,
            rag_store_config: None,
            extra: Default::default(),
        }),
        r#"{"type":"retrieval","retrieval_types":["exa_ai_search"],"exa_ai_search_config":{"api_key":"key"}}"#
    );
}

#[test]
fn test_tool_omits_none_and_empty_optional_fields() {
    // `Some(empty)` optional collections are omitted, not sent as [] or {}.
    assert_eq!(
        to_json(&Tool::GoogleSearch {
            search_types: Some(vec![]),
            extra: Default::default(),
        }),
        r#"{"type":"google_search"}"#
    );
    assert_eq!(
        to_json(&Tool::GoogleMaps {
            enable_widget: None,
            latitude: None,
            longitude: None,
            extra: Default::default(),
        }),
        r#"{"type":"google_maps"}"#
    );
    assert_eq!(
        to_json(&Tool::ComputerUse {
            environment: "browser".to_string(),
            excluded_predefined_functions: vec![],
            enable_prompt_injection_detection: None,
            disabled_safety_policies: vec![],
            extra: Default::default(),
        }),
        r#"{"type":"computer_use","environment":"browser"}"#
    );
    for (allowed_tools, headers) in [(None, None), (Some(vec![]), Some(HashMap::new()))] {
        assert_eq!(
            to_json(&Tool::McpServer {
                name: "srv".to_string(),
                url: "https://mcp.example".to_string(),
                allowed_tools,
                headers,
                defer_loading: None,
                extra: Default::default(),
            }),
            r#"{"type":"mcp_server","name":"srv","url":"https://mcp.example"}"#
        );
    }
    assert_eq!(
        to_json(&Tool::Retrieval {
            retrieval_types: Some(vec![]),
            vertex_ai_search_config: None,
            exa_ai_search_config: None,
            parallel_ai_search_config: None,
            rag_store_config: None,
            extra: Default::default(),
        }),
        r#"{"type":"retrieval"}"#
    );
}

#[test]
fn test_tool_file_search_leaves_out_an_empty_store_list() {
    // Optional in the bindings, like the other collections: an empty list is
    // not written, so a served tool without one round-trips.
    assert_eq!(
        to_json(&Tool::FileSearch {
            store_names: vec![],
            top_k: None,
            metadata_filter: None,
            extra: Default::default(),
        }),
        r#"{"type":"file_search"}"#
    );
}

#[test]
fn test_tool_unknown_serializes_type_merged_into_data() {
    let unknown = |data| Tool::Unknown {
        tool_type: "future_tool".to_string(),
        data,
    };
    // `tool_type` goes first and wins over a stale "type" inside `data`; the
    // other entries follow in the data map's order.
    assert_eq!(
        to_json(&unknown(serde_json::json!({
            "type": "stale",
            "zeta": 1,
            "alpha": {"on": true}
        }))),
        r#"{"type":"future_tool","zeta":1,"alpha":{"on":true}}"#
    );
    // A hand-built unknown tool without "type" in its data still sends one.
    assert_eq!(
        to_json(&unknown(serde_json::json!({"setting": 123}))),
        r#"{"type":"future_tool","setting":123}"#
    );
    // Non-object data nests under "data"; null data leaves just the type.
    assert_eq!(
        to_json(&unknown(serde_json::json!(["a", 1]))),
        r#"{"type":"future_tool","data":["a",1]}"#
    );
    assert_eq!(
        to_json(&unknown(serde_json::json!("raw"))),
        r#"{"type":"future_tool","data":"raw"}"#
    );
    assert_eq!(
        to_json(&unknown(serde_json::Value::Null)),
        r#"{"type":"future_tool"}"#
    );

    // A type-less object parses to Unknown with the "<missing type>"
    // sentinel, which the merge then writes back as the type.
    let parsed: Tool = serde_json::from_str(r#"{"setting":1}"#).expect("Deserialization failed");
    assert_eq!(parsed.unknown_tool_type(), Some("<missing type>"));
    assert_eq!(to_json(&parsed), r#"{"type":"<missing type>","setting":1}"#);
}

#[test]
fn a_tool_missing_its_optional_fields_reads_as_that_tool() {
    // Every field of a tool is optional in the google-genai 2.34.0
    // bindings. A stored interaction serves a function tool sent with only
    // a name as just that (live 2026-11-05); it used to read as Unknown.
    let cases = [
        r#"{"type":"function","name":"get_time"}"#,
        r#"{"type":"function"}"#,
        r#"{"type":"computer_use"}"#,
        r#"{"type":"mcp_server"}"#,
        r#"{"type":"file_search"}"#,
    ];
    for wire in cases {
        let tool: Tool = serde_json::from_str(wire).expect("Deserialization failed");
        assert!(!tool.is_unknown(), "{wire} read as {tool:?}");
        assert_eq!(to_json(&tool), wire, "round trip of {wire}");
    }
    let tool: Tool = serde_json::from_str(r#"{"type":"function","name":"get_time"}"#).unwrap();
    assert!(matches!(
        tool,
        Tool::Function { ref name, description: None, parameters: None, .. } if name == "get_time"
    ));
}

#[test]
fn function_parameters_keep_every_schema_keyword() {
    let wire = serde_json::json!({
        "type": "function",
        "name": "f",
        "parameters": {
            "type": "object",
            "properties": {"a": {"type": "string"}},
            "required": ["a"],
            "additionalProperties": false,
            "$defs": {"x": {"type": "integer"}}
        }
    });
    let tool: Tool = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&tool).unwrap(), wire);
    let Tool::Function {
        parameters: Some(parameters),
        ..
    } = &tool
    else {
        panic!("{tool:?}");
    };
    assert_eq!(parameters.extra()["additionalProperties"], false);

    // A function with no arguments may send a schema with no properties.
    let bare =
        serde_json::json!({"type": "function", "name": "f", "parameters": {"type": "object"}});
    let tool: Tool = serde_json::from_value(bare.clone()).unwrap();
    assert!(!tool.is_unknown());
    assert_eq!(serde_json::to_value(&tool).unwrap(), bare);
}

/// Every known tool keeps the fields it does not model and writes them back
/// after its own (D-001): a stored interaction's `tools` used to lose them.
#[test]
fn every_known_tool_keeps_unmodeled_fields() {
    for wire in [
        r#"{"type":"function","name":"f","future_knob":1}"#,
        r#"{"type":"google_search","search_types":["web_search"],"future_knob":1}"#,
        r#"{"type":"google_maps","enable_widget":true,"future_knob":1}"#,
        r#"{"type":"code_execution","future_knob":1}"#,
        r#"{"type":"url_context","future_knob":1}"#,
        r#"{"type":"computer_use","environment":"browser","future_knob":1}"#,
        r#"{"type":"mcp_server","name":"s","url":"https://example.com","future_knob":1}"#,
        r#"{"type":"file_search","file_search_store_names":["fileSearchStores/s"],"future_knob":1}"#,
        r#"{"type":"retrieval","retrieval_types":["vertex_ai_search"],"future_knob":1}"#,
    ] {
        let tool: Tool = serde_json::from_str(wire).unwrap();
        assert!(!tool.is_unknown(), "{wire} read as {tool:?}");
        assert_eq!(tool.extra().unwrap()["future_knob"], 1, "{wire}");
        assert_eq!(to_json(&tool), wire, "round trip of {wire}");
    }
    assert!(
        Tool::Unknown {
            tool_type: "zz".into(),
            data: serde_json::json!({}),
        }
        .extra()
        .is_none()
    );
}

/// A hand-set `extra` entry is written after the modeled fields, unless it
/// names one of them (set or not) or `type`.
#[test]
fn a_tool_extra_never_shadows_a_modeled_field_or_the_type() {
    let mut tool: Tool = FunctionDeclaration::builder("f").build().into_tool();
    let extra = tool.extra_mut().unwrap();
    extra.insert("name".into(), serde_json::json!("shadow"));
    extra.insert("type".into(), serde_json::json!("code_execution"));
    extra.insert("future_knob".into(), serde_json::json!(true));
    let wire: serde_json::Value = serde_json::from_str(&to_json(&tool)).unwrap();
    assert_eq!(wire["type"], "function");
    assert_eq!(wire["name"], "f");
    assert_eq!(wire["future_knob"], true);

    // `file_search_store_names` is the wire name of `store_names`, and a
    // `search_types` left out because it is empty still counts as modeled.
    let mut tool: Tool = crate::FileSearchConfig::new(vec![]).into();
    tool.extra_mut().unwrap().insert(
        "file_search_store_names".into(),
        serde_json::json!(["shadow"]),
    );
    assert_eq!(to_json(&tool), r#"{"type":"file_search"}"#);
    let mut tool: Tool = crate::GoogleSearchConfig::new().into();
    tool.extra_mut()
        .unwrap()
        .insert("search_types".into(), serde_json::json!(["shadow"]));
    assert_eq!(to_json(&tool), r#"{"type":"google_search"}"#);
}

#[test]
fn code_execution_and_url_context_constructors() {
    let code = Tool::code_execution();
    assert!(matches!(&code, Tool::CodeExecution { extra } if extra.is_empty()));
    assert_eq!(to_json(&code), r#"{"type":"code_execution"}"#);
    let url = Tool::url_context();
    assert!(matches!(&url, Tool::UrlContext { extra } if extra.is_empty()));
    assert_eq!(to_json(&url), r#"{"type":"url_context"}"#);
}

/// A known tool with a mistyped field is kept whole as `Unknown`.
#[test]
fn a_tool_with_a_malformed_field_is_kept_whole() {
    for wire in [
        r#"{"type":"function","name":7}"#,
        r#"{"type":"google_maps","latitude":"north"}"#,
        r#"{"type":"mcp_server","headers":{"a":1}}"#,
    ] {
        let tool: Tool = serde_json::from_str(wire).unwrap();
        assert!(tool.is_unknown(), "{wire} read as {tool:?}");
        assert_eq!(to_json(&tool), wire);
    }
}
