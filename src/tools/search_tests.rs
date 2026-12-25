//! Tool search on the request: the tool, and the `defer_loading` it needs
//! on functions and MCP servers.

use serde_json::{Value, json};

use crate::{
    Client, DEFAULT_MODEL, FunctionDeclaration, McpServerConfig, Tool, ToolSearchExecution,
};

fn assert_round_trips(wire: &Value) -> Tool {
    let tool: Tool = serde_json::from_value(wire.clone()).unwrap();
    assert!(!tool.is_unknown(), "{tool:?}");
    assert!(tool.extra().unwrap().is_empty(), "{tool:?}");
    assert_eq!(serde_json::to_value(&tool).unwrap(), *wire);
    tool
}

#[test]
fn server_side_tool_search_is_the_bare_type() {
    let wire = json!({"type": "tool_search"});
    assert_eq!(serde_json::to_value(Tool::tool_search()).unwrap(), wire);
    assert_eq!(assert_round_trips(&wire), Tool::tool_search());
}

#[test]
fn client_side_tool_search_keeps_its_function() {
    let tool = assert_round_trips(&json!({
        "type": "tool_search",
        "execution": "client",
        "name": "find_tools",
        "description": "Finds tools",
        "parameters": {"type": "object", "properties": {"query": {"type": "string"}}},
    }));
    assert!(matches!(
        tool,
        Tool::ToolSearch {
            execution: Some(ToolSearchExecution::Client),
            name: Some(name),
            ..
        } if name == "find_tools"
    ));
}

#[test]
fn a_deferred_function_says_so_on_the_wire() {
    let declaration = FunctionDeclaration::builder("get_weather")
        .with_description("Gets the weather")
        .build()
        .with_defer_loading(true)
        .with_short_description("weather");
    assert_eq!(declaration.defer_loading(), Some(true));
    assert_eq!(declaration.short_description(), Some("weather"));

    let serialized = serde_json::to_value(&declaration).unwrap();
    let read: FunctionDeclaration = serde_json::from_value(serialized).unwrap();
    assert_eq!(read.into_tool(), declaration.clone().into_tool());

    let wire = serde_json::to_value(declaration.into_tool()).unwrap();
    assert_eq!(wire["defer_loading"], true);
    assert_eq!(wire["short_description"], "weather");
    assert_round_trips(&wire);
}

#[test]
fn a_function_is_not_deferred_unless_asked() {
    let wire = serde_json::to_value(FunctionDeclaration::builder("f").build().into_tool()).unwrap();
    assert!(wire.get("defer_loading").is_none(), "{wire}");
    assert!(wire.get("short_description").is_none(), "{wire}");
}

#[test]
fn a_deferred_mcp_server_says_so_on_the_wire() {
    let tool: Tool = McpServerConfig::new("docs", "https://mcp.example.com")
        .with_defer_loading(true)
        .into();
    let wire = serde_json::to_value(tool).unwrap();
    assert_eq!(wire["defer_loading"], true);
    assert_round_trips(&wire);
}

#[test]
fn with_tool_search_adds_the_tool_once() {
    let client = Client::new("key".to_string());
    let request = client
        .interaction()
        .with_model(DEFAULT_MODEL)
        .with_text("hi")
        .with_tool_search()
        .with_tool_search()
        .add_function(
            FunctionDeclaration::builder("f")
                .build()
                .with_defer_loading(true),
        )
        .build()
        .unwrap();
    let tools = request.tools.unwrap();
    assert_eq!(tools.len(), 2, "{tools:?}");
    assert_eq!(tools[0], Tool::tool_search());
}
