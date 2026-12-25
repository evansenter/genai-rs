//! Agents: every endpoint's request and the responses.

use super::*;

#[tokio::test]
async fn agent_endpoints_send_the_documented_requests() {
    let stub = ok_stub().await;
    let client = stub.client();
    let c = &client;
    assert_wire(
        &stub,
        vec![
            wire(
                "POST",
                "/v1beta/agents",
                Some(json!({
                    "id": "my-agent",
                    "base_agent": "agents/base",
                    "system_instruction": "Be brief.",
                    "description": "A test agent",
                    "tools": [{"type": "code_execution"}],
                    "base_environment": "env-1"
                })),
                async move {
                    let agent = Agent::new("my-agent", "agents/base")
                        .with_system_instruction("Be brief.")
                        .with_description("A test agent")
                        .add_tool(Tool::code_execution())
                        .with_base_environment("env-1");
                    c.agents().create(&agent).await
                },
            ),
            wire(
                "GET",
                "/v1beta/agents/my-agent",
                None,
                c.agents().get("my-agent"),
            ),
            wire("GET", "/v1beta/agents", None, c.agents().list().send()),
            wire(
                "GET",
                "/v1beta/agents?page_size=5&page_token=t%2F1",
                None,
                c.agents()
                    .list()
                    .with_page_size(5)
                    .with_page_token("t/1")
                    .send(),
            ),
            wire(
                "DELETE",
                "/v1beta/agents/my-agent",
                None,
                c.agents().delete("my-agent"),
            ),
        ],
    )
    .await;
}

#[tokio::test]
async fn agent_responses_parse_tools_and_preserve_unknown_environments() {
    let agent = json!({
        "id": "my-agent",
        "base_agent": "agents/base",
        "tools": [{"type": "code_execution"}, {"type": "url_context"}],
        "base_environment": {"type": "gpu_sandbox", "accelerator": "l4"},
        "state": "ready"
    });
    let stub = Stub::replying(vec![
        Reply::json(200, agent.clone()),
        Reply::json(
            200,
            json!({"agents": [agent, {"id": "other", "base_environment": "env-9"}], "next_page_token": "p2"}),
        ),
    ])
    .await;
    let client = stub.client();

    let fetched = client.agents().get("my-agent").await.unwrap();
    assert!(matches!(
        fetched.tools.as_deref(),
        Some([Tool::CodeExecution { .. }, Tool::UrlContext { .. }])
    ));
    let env = fetched.base_environment.as_ref().unwrap();
    assert_eq!(env.unknown_environment_type(), Some("gpu_sandbox"));
    assert_eq!(fetched.extra["state"], "ready");
    let back = serde_json::to_value(&fetched).unwrap();
    assert_eq!(
        back["base_environment"],
        json!({"type": "gpu_sandbox", "accelerator": "l4"})
    );

    let list = client.agents().list().send().await.unwrap();
    assert_eq!(list.agents.len(), 2);
    assert_eq!(
        list.agents[1].base_environment,
        Some(EnvironmentSpec::Id("env-9".to_string()))
    );
    assert_eq!(list.next_page_token.as_deref(), Some("p2"));
}

#[tokio::test]
async fn agent_updates_and_template_endpoints_send_the_documented_requests() {
    let stub = ok_stub().await;
    let client = stub.client();
    let c = &client;
    assert_wire(
        &stub,
        vec![
            wire(
                "POST",
                "/v1beta/agents",
                Some(json!({"id": "a", "template": "reviewer@v2"})),
                async move {
                    let template = AgentTemplateRef::pinned("reviewer", 2);
                    c.agents()
                        .create(&Agent::from_template("a", template))
                        .await
                },
            ),
            wire(
                "PATCH",
                "/v1beta/agents/a",
                Some(json!({"template": "reviewer@latest"})),
                async move {
                    let update =
                        AgentUpdate::new().with_template(AgentTemplateRef::latest("reviewer"));
                    c.agents().update("a", &update).await
                },
            ),
            // The mask goes in the query, and a field named there but unset
            // (the clearing form) is absent from the body.
            wire(
                "PATCH",
                "/v1beta/agents/a?update_mask=description%2Ctools",
                Some(json!({"tools": [{"type": "url_context"}]})),
                async move {
                    let update = AgentUpdate::new()
                        .add_tool(Tool::url_context())
                        .with_update_mask("description,tools");
                    c.agents().update("a", &update).await
                },
            ),
            wire(
                "GET",
                "/v1beta/agents?template=reviewer",
                None,
                c.agents().list().with_template("reviewer").send(),
            ),
            wire(
                "GET",
                "/v1beta/agents?template=reviewer%40v2&page_size=5",
                None,
                c.agents()
                    .list()
                    .with_template(AgentTemplateRef::pinned("reviewer", 2))
                    .with_page_size(5)
                    .send(),
            ),
            wire(
                "POST",
                "/v1beta/agents/templates",
                Some(json!({
                    "id": "reviewer",
                    "base_agent": "base",
                    "system_instruction": "Be brief."
                })),
                async move {
                    let request = CreateAgentTemplateRequest::new("base")
                        .with_id("reviewer")
                        .with_system_instruction("Be brief.");
                    c.agents().templates().create(&request).await
                },
            ),
            wire(
                "GET",
                "/v1beta/agents/templates/reviewer",
                None,
                c.agents().templates().get("reviewer"),
            ),
            wire(
                "GET",
                "/v1beta/agents/templates/reviewer%40v1",
                None,
                c.agents().templates().get_version("reviewer", 1),
            ),
            wire(
                "GET",
                "/v1beta/agents/templates?page_size=5&page_token=t%2F1",
                None,
                c.agents()
                    .templates()
                    .list()
                    .with_page_size(5)
                    .with_page_token("t/1")
                    .send(),
            ),
            wire(
                "PATCH",
                "/v1beta/agents/templates/reviewer?update_mask=description",
                Some(json!({"description": "d"})),
                async move {
                    let update = AgentTemplateUpdate::new()
                        .with_description("d")
                        .with_update_mask("description");
                    c.agents().templates().update("reviewer", &update).await
                },
            ),
            wire(
                "DELETE",
                "/v1beta/agents/templates/reviewer",
                None,
                c.agents().templates().delete("reviewer"),
            ),
        ],
    )
    .await;
}

/// The template filter goes with every page, and a template read back gives
/// the reference an agent is made with.
#[tokio::test]
async fn agent_template_responses_and_pages_are_read() {
    let stub = Stub::replying(vec![
        Reply::json(
            200,
            json!({"agent_templates": [{"id": "a@v3"}], "next_page_token": "p2"}),
        ),
        Reply::json(
            200,
            json!({"agent_templates": [{"id": "b@v1", "future": 1}]}),
        ),
        Reply::json(
            200,
            json!({"agents": [{"id": "x", "template": "a@v3", "environment_id": "e"}],
                   "next_page_token": "p2"}),
        ),
        Reply::json(200, json!({"agents": []})),
    ])
    .await;
    let client = stub.client();

    let templates: Vec<_> = client
        .agents()
        .templates()
        .list()
        .items()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(templates[0].template_id(), Some("a"));
    assert_eq!(templates[0].version(), Some(3));
    assert_eq!(templates[1].extra["future"], 1);

    let pinned = templates[0].pinned().unwrap();
    let agents: Vec<Agent> = client
        .agents()
        .list()
        .with_template(pinned.clone())
        .items()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(agents[0].template.as_ref(), Some(&pinned));
    assert_eq!(agents[0].environment_id.as_deref(), Some("e"));
    let targets: Vec<String> = stub.requests().into_iter().map(|r| r.target).collect();
    assert_eq!(
        targets,
        [
            "/v1beta/agents/templates",
            "/v1beta/agents/templates?page_token=p2",
            "/v1beta/agents?template=a%40v3",
            "/v1beta/agents?template=a%40v3&page_token=p2",
        ]
    );
}
