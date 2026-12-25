//! Agent templates: versioned agent definitions, and agents that stay on one
//! version or follow the newest.
//!
//! 1. Create a template, and two agents from it: one pinned to version 1,
//!    one following `@latest`.
//! 2. Update the template, which makes version 2: only the second agent
//!    changes.
//! 3. Move the pinned agent to version 2.
//!
//! An existing agent does not get a new version's environment; see
//! "Agent templates" in `docs/AGENTS_AND_BACKGROUND.md`.
//!
//! A templated agent takes everything but its description from the template,
//! and a template cannot be deleted while an agent refers to it, so the
//! agents go first. Everything created is deleted again, including when a
//! step fails.
//!
//! Run with: `cargo run --example agent_templates`

use genai_rs::{
    Agent, AgentTemplateUpdate, AgentUpdate, Client, CreateAgentTemplateRequest,
    DEFAULT_ANTIGRAVITY_AGENT,
};
use std::env;
use std::error::Error;
use std::time::{SystemTime, UNIX_EPOCH};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let client = Client::new(env::var("GEMINI_API_KEY")?);
    // IDs are unique per key, so a fixed one would fail beside another run.
    let run = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let template_id = format!("genai-rs-example-reviewer-{run}");
    let stable_id = format!("{template_id}-stable");
    let canary_id = format!("{template_id}-canary");

    client
        .agents()
        .templates()
        .create(
            &CreateAgentTemplateRequest::new(DEFAULT_ANTIGRAVITY_AGENT)
                .with_id(&template_id)
                .with_system_instruction("Review the code for bugs."),
        )
        .await?;
    let result = roll_out(&client, &template_id, &stable_id, &canary_id).await;

    // Every delete runs, and one that fails is printed rather than returned,
    // so it hides neither the run's own error nor the deletes after it.
    // Deleting an agent that was never made succeeds.
    for agent_id in [&stable_id, &canary_id] {
        match client.agents().delete(agent_id).await {
            Ok(()) => println!("Deleted agent {agent_id}"),
            Err(e) => eprintln!("cleanup failed for {agent_id}: {}", chain(&e)),
        }
    }
    match client.agents().templates().delete(&template_id).await {
        Ok(()) => println!("Deleted template {template_id}"),
        Err(e) => eprintln!("cleanup failed for {template_id}: {}", chain(&e)),
    }
    result
}

async fn roll_out(
    client: &Client,
    template_id: &str,
    stable_id: &str,
    canary_id: &str,
) -> Result<(), Box<dyn Error>> {
    let agents = client.agents();
    let v1 = agents.templates().get(template_id).await?;
    let pinned = v1.pinned().ok_or("the template has no version")?;
    let latest = v1.latest().ok_or("the template has no ID")?;
    agents
        .create(&Agent::from_template(stable_id, pinned))
        .await?;
    agents
        .create(&Agent::from_template(canary_id, latest))
        .await?;
    show(client, template_id).await?;

    let update =
        AgentTemplateUpdate::new().with_system_instruction("Review the code for bugs and style.");
    let v2 = agents.templates().update(template_id, &update).await?;
    println!("\nThe template is at version {:?}", v2.version());
    show(client, template_id).await?;

    let stable = agents.get(stable_id).await?;
    let canary = agents.get(canary_id).await?;
    if stable.system_instruction != v1.system_instruction
        || canary.system_instruction != v2.system_instruction
    {
        return Err("the pinned agent moved, or the following one did not".into());
    }

    let v2_ref = v2.pinned().ok_or("the template has no version")?;
    let update = AgentUpdate::new().with_template(v2_ref);
    let stable = agents.update(stable_id, &update).await?;
    if stable.system_instruction != v2.system_instruction {
        return Err("the pinned agent did not move to version 2".into());
    }
    println!("\nThe pinned agent was moved");
    show(client, template_id).await
}

/// Prints every agent made from the template, which must be the two made here.
async fn show(client: &Client, template_id: &str) -> Result<(), Box<dyn Error>> {
    let page = client
        .agents()
        .list()
        .with_template(template_id)
        .send()
        .await?;
    if page.agents.len() != 2 {
        return Err(format!("listed {} agents, not the 2 made", page.agents.len()).into());
    }
    for agent in page.agents {
        let template = agent.template.ok_or("a templated agent has no template")?;
        let uses = match template.version() {
            Some(version) => format!("version {version}"),
            None => "the newest version".to_string(),
        };
        println!(
            "{}: {uses}, {:?}",
            agent.id.ok_or("an agent has no ID")?,
            agent
                .system_instruction
                .ok_or("an agent has no system instruction")?
        );
    }
    Ok(())
}

/// The error and each `source()` below it: `GenaiError::Http`'s `Display`
/// leaves the transport error to its source.
fn chain(e: &(dyn Error + 'static)) -> String {
    std::iter::successors(Some(e), |&e| e.source())
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ")
}
