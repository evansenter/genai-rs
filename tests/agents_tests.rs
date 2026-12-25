//! The agents resource: create, get, list, update and delete, and agent
//! templates.
//!
//! ```bash
//! cargo nextest run --test agents_tests --run-ignored all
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

use common::{get_client, test_resource_name, test_source_content};
use futures_util::TryStreamExt;
use genai_rs::{
    Agent, AgentTemplateRef, AgentTemplateUpdate, AgentUpdate, Client, CreateAgentTemplateRequest,
    EnvironmentSource, GenaiError, RemoteEnvironment, Tool,
};

// =============================================================================
// Agents resource: create / get / list / update / delete, and templates
// =============================================================================

#[tokio::test]
#[ignore = "Requires API key"]
async fn test_agent_crud_lifecycle() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    // Unique per run: an existing id is a 409 (verified 2026-10-30), so a
    // fixed id would fail after a run that died before cleanup, or alongside
    // a concurrent CI run on the same key. The name also dates the agent
    // for the leaked-resource janitor: agents carry no timestamp.
    let agent_id = test_resource_name("agent");
    let instruction = "You are a test agent that answers briefly.";
    let description = "Integration-test agent created by genai-rs";
    // Verified live 2026-10-30: `base_agent` is required and only the
    // Antigravity agent is accepted. Through 2026-10-08 every create on a
    // standard key was refused with a generic 400; it now succeeds.
    let agent = Agent::new(&agent_id, genai_rs::DEFAULT_ANTIGRAVITY_AGENT)
        .with_system_instruction(instruction)
        .with_description(description)
        .with_agent_config(
            genai_rs::AntigravityConfig::new()
                .with_model(genai_rs::DEFAULT_MODEL)
                .with_max_total_tokens(50_000),
        )
        .add_tool(Tool::code_execution());

    // Not retried: a retry after a lost response would 409 on the id.
    let created = client.agents().create(&agent).await.expect("agents.create");
    println!("Created agent: id={:?}", created.id);

    let checks = async {
        // Create echoes the agent.
        assert_eq!(created.id.as_deref(), Some(agent_id.as_str()));
        assert_eq!(
            created.base_agent.as_deref(),
            Some(genai_rs::DEFAULT_ANTIGRAVITY_AGENT)
        );

        // Get: the tools subset must round-trip intact.
        let fetched = client.agents().get(&agent_id).await.expect("agents.get");
        assert_eq!(fetched.id.as_deref(), Some(agent_id.as_str()));
        assert_eq!(
            fetched.base_agent.as_deref(),
            Some(genai_rs::DEFAULT_ANTIGRAVITY_AGENT)
        );
        assert!(
            matches!(fetched.tools.as_deref(), Some([Tool::CodeExecution { .. }])),
            "agent tools must round-trip: {:?}",
            fetched.tools
        );
        assert_eq!(fetched.system_instruction.as_deref(), Some(instruction));
        assert_eq!(fetched.description.as_deref(), Some(description));
        // The config is stored, the token cap as a string int64 (live
        // 2026-11-05).
        let config = fetched.agent_config.as_ref().expect("agent_config");
        assert_eq!(config.config_type(), Some("antigravity"), "{config:?}");
        assert_eq!(
            config.as_value()["model"],
            genai_rs::DEFAULT_MODEL,
            "{config:?}"
        );
        assert_eq!(config.as_value()["max_total_tokens"], "50000", "{config:?}");

        // Every page: agents leaked by runs that died before cleanup can
        // push this one past the first.
        let listed: Vec<Agent> = client
            .agents()
            .list()
            .with_page_size(50)
            .items()
            .try_collect()
            .await
            .expect("agents.list");
        println!("Listed {} agents", listed.len());
        assert!(
            listed
                .iter()
                .any(|a| a.id.as_deref() == Some(agent_id.as_str())),
            "created agent should appear in list"
        );
    };
    let outcome = futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(checks)).await;

    let deleted = client.agents().delete(&agent_id).await;
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
    deleted.expect("agents.delete");

    // Deleted means gone.
    match client.agents().get(&agent_id).await {
        Err(genai_rs::GenaiError::Api {
            status_code: 404, ..
        }) => {}
        other => panic!("expected 404 after delete, got {other:?}"),
    }
}

/// Deletes the agents, then the template: a template with agents cannot go.
/// An agent that was never made deletes as cleanly as one that was.
async fn delete_agents_and_template(
    client: &Client,
    agents: &[&str],
    template_id: &str,
) -> Result<(), GenaiError> {
    for agent in agents {
        client.agents().delete(agent).await?;
    }
    client.agents().templates().delete(template_id).await
}

fn assert_not_found<T: std::fmt::Debug>(result: Result<T, GenaiError>, what: &str) {
    match result {
        Err(GenaiError::Api {
            status_code: 404, ..
        }) => {}
        other => panic!("expected a 404 for {what}, got {other:?}"),
    }
}

/// The agent reports the new file in its definition, and still has the
/// environment it was created with, holding the old one.
async fn assert_kept_environment(
    client: &Client,
    agent: &Agent,
    created_with: Option<String>,
    old_file: &str,
    new_file: &str,
) {
    let definition = serde_json::to_value(&agent.base_environment).unwrap();
    assert_eq!(
        definition["sources"][0]["content"], new_file,
        "{definition}"
    );
    assert!(created_with.is_some(), "{agent:?}");
    assert_eq!(agent.environment_id, created_with);
    let file = client
        .environments()
        .files()
        .download(created_with.as_deref().unwrap(), "workspace/a.txt")
        .await
        .expect("environments.files.download");
    assert_eq!(String::from_utf8_lossy(&file.data), old_file);
}

/// The whole template lifecycle: a template update moves the agent that
/// follows `@latest` and leaves the pinned one where it was, until the
/// pinned one is moved. Neither gets the new version's environment: the
/// agent reports the new definition and keeps the old files.
#[tokio::test]
#[ignore = "Requires API key"]
async fn test_agent_template_lifecycle_pins_and_follows() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };
    let template_id = test_resource_name("template");
    let pinned_id = test_resource_name("pinned");
    let following_id = test_resource_name("following");
    let (first, second) = ("Answer in French.", "Answer in Spanish.");
    let (old_file, new_file) = (test_source_content("a"), test_source_content("b"));
    let environment = |content: &str| {
        RemoteEnvironment::new().add_source(EnvironmentSource::inline("/workspace/a.txt", content))
    };

    // Not retried: a retry after a lost response would 409 on the id.
    let v1 = client
        .agents()
        .templates()
        .create(
            &CreateAgentTemplateRequest::new(genai_rs::DEFAULT_ANTIGRAVITY_AGENT)
                .with_id(&template_id)
                .with_system_instruction(first)
                .with_description("A template test")
                .with_agent_config(genai_rs::AntigravityConfig::new().with_max_total_tokens(50_000))
                .with_environment(environment(&old_file))
                .add_tool(Tool::code_execution()),
        )
        .await
        .expect("templates.create");

    let checks = async {
        assert_eq!(v1.template_id(), Some(template_id.as_str()));
        assert_eq!(v1.version(), Some(1));
        assert!(v1.create_time.is_some(), "{v1:?}");
        assert_eq!(v1.description.as_deref(), Some("A template test"));
        assert!(
            v1.environment.is_some() && v1.agent_config.is_some(),
            "{v1:?}"
        );
        assert!(v1.extra.is_empty(), "{:?}", v1.extra);

        let pinned = client
            .agents()
            .create(&Agent::from_template(&pinned_id, v1.pinned().unwrap()))
            .await
            .expect("agents.create (pinned)");
        assert_eq!(
            pinned.template,
            Some(AgentTemplateRef::pinned(&template_id, 1))
        );
        assert!(pinned.environment_id.is_some(), "{pinned:?}");
        assert!(pinned.base_environment.is_some(), "{pinned:?}");
        assert!(pinned.extra.is_empty(), "{:?}", pinned.extra);
        let following = client
            .agents()
            .create(&Agent::from_template(&following_id, v1.latest().unwrap()))
            .await
            .expect("agents.create (following)");
        assert_eq!(
            following.template,
            Some(AgentTemplateRef::latest(&template_id))
        );
        for agent in [&pinned, &following] {
            assert_eq!(agent.system_instruction.as_deref(), Some(first));
        }

        let v2 = client
            .agents()
            .templates()
            .update(
                &template_id,
                &AgentTemplateUpdate::new()
                    .with_system_instruction(second)
                    .with_environment(environment(&new_file)),
            )
            .await
            .expect("templates.update");
        assert_eq!(v2.version(), Some(2));
        assert_eq!(v2.system_instruction.as_deref(), Some(second));
        // What the update did not set is kept.
        assert_eq!(v2.description, v1.description);
        assert_eq!(v2.tools, v1.tools);

        let newest = client
            .agents()
            .templates()
            .get(&template_id)
            .await
            .expect("templates.get");
        assert_eq!(newest.version(), Some(2));
        let old = client
            .agents()
            .templates()
            .get_version(&template_id, 1)
            .await
            .expect("templates.get_version");
        assert_eq!(old, v1);

        // The point of the reference: one agent stayed, one moved.
        let (pinned_env, following_env) = (pinned.environment_id, following.environment_id);
        let pinned = client.agents().get(&pinned_id).await.expect("agents.get");
        assert_eq!(pinned.system_instruction.as_deref(), Some(first));
        assert_eq!(pinned.template.as_ref().unwrap().version(), Some(1));
        let following = client
            .agents()
            .get(&following_id)
            .await
            .expect("agents.get");
        assert_eq!(following.system_instruction.as_deref(), Some(second));
        assert!(following.template.as_ref().unwrap().is_latest());
        assert_kept_environment(&client, &following, following_env, &old_file, &new_file).await;

        // The template list holds the newest version only.
        let listed: Vec<_> = client
            .agents()
            .templates()
            .list()
            .with_page_size(50)
            .items()
            .try_collect()
            .await
            .expect("templates.list");
        let versions: Vec<_> = listed
            .iter()
            .filter(|t| t.template_id() == Some(template_id.as_str()))
            .map(genai_rs::AgentTemplate::version)
            .collect();
        assert_eq!(versions, [Some(2)]);

        // The agent list's filter: every agent of the template, or those
        // holding one reference.
        for (filter, expected) in [
            (template_id.clone(), vec![&following_id, &pinned_id]),
            (v1.pinned().unwrap().into(), vec![&pinned_id]),
            (v1.latest().unwrap().into(), vec![&following_id]),
            (v2.pinned().unwrap().into(), vec![]),
        ] {
            let agents: Vec<Agent> = client
                .agents()
                .list()
                .with_template(filter.as_str())
                .items()
                .try_collect()
                .await
                .expect("agents.list by template");
            let mut ids: Vec<_> = agents.iter().filter_map(|a| a.id.as_ref()).collect();
            ids.sort();
            assert_eq!(ids, expected, "filter {filter}");
        }

        // The pinned agent moves when told to.
        let moved = client
            .agents()
            .update(
                &pinned_id,
                &AgentUpdate::new().with_template(v2.pinned().unwrap()),
            )
            .await
            .expect("agents.update (template)");
        assert_eq!(moved.system_instruction.as_deref(), Some(second));
        assert_eq!(moved.template, v2.pinned());
        assert_kept_environment(&client, &moved, pinned_env, &old_file, &new_file).await;

        match client.agents().templates().delete(&template_id).await {
            Err(GenaiError::Api {
                status_code: 400,
                message,
                ..
            }) if message.contains("still referenced") => {}
            other => panic!("a template with agents must not delete: {other:?}"),
        }
    };
    let outcome = futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(checks)).await;

    let deleted =
        delete_agents_and_template(&client, &[&pinned_id, &following_id], &template_id).await;
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
    deleted.expect("cleanup");
    assert_not_found(
        client.agents().templates().get(&template_id).await,
        "a deleted template",
    );
}

/// A standalone agent with an environment of its own: updates with and
/// without a mask, and a template made from it.
#[tokio::test]
#[ignore = "Requires API key"]
async fn test_agent_update_mask_and_own_environment() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };
    let agent_id = test_resource_name("agent");
    let template_id = test_resource_name("copied-template");
    let created =
        client
            .agents()
            .create(
                &Agent::new(&agent_id, genai_rs::DEFAULT_ANTIGRAVITY_AGENT)
                    .with_system_instruction("one")
                    .with_description("before")
                    .with_environment(RemoteEnvironment::new().add_source(
                        EnvironmentSource::inline("/workspace/a.txt", test_source_content("a")),
                    )),
            )
            .await
            .expect("agents.create");

    let checks = async {
        let environment_id = created.environment_id.as_deref().expect("environment_id");
        client
            .environments()
            .get(environment_id)
            .await
            .expect("the agent's environment");

        // Only the set field changes.
        let updated = client
            .agents()
            .update(
                &agent_id,
                &AgentUpdate::new().with_system_instruction("two"),
            )
            .await
            .expect("agents.update");
        assert_eq!(updated.system_instruction.as_deref(), Some("two"));
        assert_eq!(updated.description.as_deref(), Some("before"));

        // With a mask, a field left out of it is ignored, and one named in
        // it but unset is cleared.
        let masked = client
            .agents()
            .update(
                &agent_id,
                &AgentUpdate::new()
                    .with_system_instruction("masked out")
                    .add_tool(Tool::code_execution())
                    .with_update_mask("tools,description"),
            )
            .await
            .expect("agents.update (mask)");
        assert_eq!(masked.system_instruction.as_deref(), Some("two"));
        assert_eq!(masked.description, None);
        assert!(
            matches!(masked.tools.as_deref(), Some([Tool::CodeExecution { .. }])),
            "{:?}",
            masked.tools
        );
        let fetched = client.agents().get(&agent_id).await.expect("agents.get");
        assert_eq!(fetched, masked);

        let template = client
            .agents()
            .templates()
            .create(
                &CreateAgentTemplateRequest::from_agent(&agent_id)
                    .with_id(&template_id)
                    .with_description("copied"),
            )
            .await
            .expect("templates.create (from_agent)");
        assert_eq!(template.system_instruction.as_deref(), Some("two"));
        assert_eq!(template.description.as_deref(), Some("copied"));
        assert_eq!(template.tools, masked.tools);
        client
            .agents()
            .templates()
            .delete(&template_id)
            .await
            .expect("templates.delete");
    };
    let outcome = futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(checks)).await;

    if outcome.is_err() {
        // Usually a 404: the checks delete it themselves when they pass.
        let _ = client.agents().templates().delete(&template_id).await;
    }
    let deleted = client.agents().delete(&agent_id).await;
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
    deleted.expect("agents.delete");
    // The agent's environment goes with it.
    let environment_id = created.environment_id.expect("environment_id");
    assert_not_found(
        client.environments().get(&environment_id).await,
        "a deleted agent's environment",
    );
}

#[tokio::test]
#[ignore = "Requires API key"]
async fn test_agent_list_streams_end_on_the_last_page() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    // The test key usually holds no agents (`{"agents": []}`, verified
    // 2026-10-30), so this pins the end-of-list rule on a real response.
    // Following several pages is covered offline in http_mock_resources.rs.
    let pages: Vec<_> = client
        .agents()
        .list()
        .with_page_size(2)
        .pages()
        .try_collect()
        .await
        .expect("agents.list pages");
    println!(
        "Listed {} page(s), {} agent(s)",
        pages.len(),
        pages.iter().map(|p| p.agents.len()).sum::<usize>()
    );
    let last = pages.last().expect("at least one page");
    assert!(
        last.next_page_token.as_deref().is_none_or(str::is_empty),
        "the stream must end on a page without a token: {:?}",
        last.next_page_token
    );

    let agents: Vec<_> = client
        .agents()
        .list()
        .with_page_size(2)
        .items()
        .try_collect()
        .await
        .expect("agents.list items");
    println!("Streamed {} agent(s)", agents.len());
}
