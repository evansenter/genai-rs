use super::*;
use crate::environments::EnvironmentSource;
use serde_json::json;

/// A create response observed live (2026-12-25).
#[test]
fn a_template_reads_its_id_and_version_apart() {
    let wire = json!({
        "id": "reviewer@v2",
        "base_agent": crate::DEFAULT_ANTIGRAVITY_AGENT,
        "system_instruction": "Be brief.",
        "tools": [{"type": "code_execution"}],
        "description": "d",
        "create_time": "2026-12-25T12:41:24.144616Z",
        "agent_config": {"max_total_tokens": "50000", "type": "antigravity"},
        "environment": {"type": "remote", "sources": [
            {"type": "inline", "target": "/workspace/a", "content": "x"}
        ]}
    });
    let template: AgentTemplate = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(template.template_id(), Some("reviewer"));
    assert_eq!(template.version(), Some(2));
    assert_eq!(template.pinned().unwrap().as_str(), "reviewer@v2");
    assert_eq!(template.latest().unwrap().as_str(), "reviewer@latest");
    assert!(template.create_time.is_some());
    assert!(template.extra.is_empty(), "{:?}", template.extra);
    assert_eq!(serde_json::to_value(&template).unwrap(), wire);
}

#[test]
fn a_template_without_a_version_gives_no_pinned_reference() {
    let template: AgentTemplate = serde_json::from_value(json!({"id": "reviewer"})).unwrap();
    assert_eq!(template.template_id(), Some("reviewer"));
    assert_eq!(template.version(), None);
    assert_eq!(template.pinned(), None);
    assert_eq!(AgentTemplate::default().latest(), None);
}

#[test]
fn a_template_keeps_unknown_fields_through_a_list() {
    let wire = json!({"agent_templates": [{"id": "t@v1", "future": 1}], "next_page_token": "p"});
    let list: AgentTemplateListResponse = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(list.agent_templates[0].extra["future"], 1);
    assert_eq!(serde_json::to_value(&list).unwrap(), wire);
}

#[test]
fn create_requests_send_what_was_set() {
    let request = CreateAgentTemplateRequest::new("base")
        .with_id("t")
        .with_system_instruction("s")
        .with_description("d")
        .with_agent_config(AntigravityConfig::new().with_max_total_tokens(5))
        .add_tool(Tool::code_execution())
        .with_environment(
            RemoteEnvironment::new().add_source(EnvironmentSource::inline("/a", "x")),
        );
    assert_eq!(
        serde_json::to_value(&request).unwrap(),
        json!({
            "id": "t",
            "base_agent": "base",
            "system_instruction": "s",
            "description": "d",
            "agent_config": {"type": "antigravity", "max_total_tokens": 5},
            "tools": [{"type": "code_execution"}],
            "environment": {"type": "remote", "sources": [
                {"type": "inline", "target": "/a", "content": "x"}
            ]}
        })
    );
    assert_eq!(
        serde_json::to_value(CreateAgentTemplateRequest::from_agent("a")).unwrap(),
        json!({"from_agent": "a"})
    );
}

#[test]
fn updates_send_only_what_was_set_and_never_the_mask() {
    let update = AgentTemplateUpdate::new()
        .with_base_agent("base")
        .with_system_instruction("s")
        .with_description("d")
        .with_agent_config(AntigravityConfig::new().with_max_total_tokens(5))
        .add_tool(Tool::url_context())
        .with_environment(RemoteEnvironment::new())
        .with_update_mask("tools")
        .with_update_mask("description");
    assert_eq!(update.update_mask.as_deref(), Some("description"));
    assert_eq!(
        serde_json::to_value(&update).unwrap(),
        json!({
            "base_agent": "base",
            "system_instruction": "s",
            "description": "d",
            "agent_config": {"type": "antigravity", "max_total_tokens": 5},
            "tools": [{"type": "url_context"}],
            "environment": {"type": "remote"}
        })
    );
    assert_eq!(
        serde_json::to_value(AgentTemplateUpdate::new()).unwrap(),
        json!({})
    );
}

#[test]
fn templates_handle_and_list_debug_redact_the_api_key() {
    let client = Client::new("secret-api-key".to_string());
    let templates = client.agents().templates();
    for debug in [
        format!("{templates:?}"),
        format!("{:?}", templates.list().with_page_size(2)),
    ] {
        assert!(!debug.contains("secret-api-key"), "{debug}");
        assert!(debug.contains("[REDACTED]"), "{debug}");
    }
}
