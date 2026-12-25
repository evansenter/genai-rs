//! Native client for Google's Antigravity `localharness` agent runtime.
//!
//! The [`google-antigravity` Python SDK](https://pypi.org/project/google-antigravity/)
//! ships a Go binary (`localharness`) that *is* the agent runtime: model
//! calls, streaming, history/compaction, built-in tool execution (shell,
//! file edits, web search), MCP, and trajectory persistence all live inside
//! it. This module speaks the harness's protocol directly — a stdio
//! handshake plus proto-JSON over a localhost WebSocket — so Rust
//! applications get the full agent runtime with **Rust-native tools, hooks,
//! and policies** and no Python in the loop.
//!
//! Enable with the `antigravity` cargo feature. See `docs/ANTIGRAVITY.md`
//! for the full guide, and [`SUPPORTED_HARNESS_VERSION`] for the pinned
//! harness version.
//!
//! # Quick start
//!
//! ```rust,no_run
//! use genai_rs::antigravity::{AntigravityAgent, policy};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let agent = AntigravityAgent::builder()
//!     .with_api_key(std::env::var("GEMINI_API_KEY")?)
//!     .with_model(genai_rs::DEFAULT_MODEL)
//!     .with_system_instructions("You are a code-review assistant.")
//!     .add_workspace("/path/to/repo")
//!     .add_policy(policy::deny_all())
//!     .add_policy(policy::allow("view_file"))
//!     .spawn()
//!     .await?;
//!
//! let response = agent.chat("Summarize src/lib.rs").await?;
//! println!("{}", response.text());
//! agent.shutdown().await?;
//! # Ok(())
//! # }
//! ```

mod agent;
mod agent_turn;
mod builder;
mod config;
mod driver;
mod error;
mod handshake;
mod harness_stderr;
mod hook_mapping;
mod hooks;
mod instructions;
mod lifecycle;
mod mcp;
mod options;
mod policies;
mod process;
#[cfg(unix)]
mod process_tree;
mod prompt;
pub mod protocol;
#[cfg(test)]
#[path = "redact_tests.rs"]
mod redact_tests;
mod session;
#[cfg(test)]
#[path = "stand_in_tests.rs"]
mod stand_in;
mod streaming;
mod subagent;
mod tools;
pub mod triggers;
mod turn;
mod turn_requests;
mod usage;

pub use agent::AntigravityAgent;
pub use agent_turn::{AgentTurn, BackgroundTurns, CancelHandle, TurnOrigin};
pub use builder::{AgentBuilder, DEFAULT_TURN_TIMEOUT};
pub use config::{AgentBehavior, BuiltinTool, Capabilities, SUPPORTED_HARNESS_VERSION};
pub use error::{AntigravityError, TurnFailure};
pub use hooks::{
    AgentQuestion, CompactionEvent, PostToolHook, PreToolDecision, PreToolHook, QuestionAnswer,
    QuestionHook, QuestionReply, StopDecision, StopRequest, ToolFailure, ToolInvocation,
    ToolOutcome, TurnDecision, TurnEnd, TurnStart,
};
pub use instructions::SystemInstructions;
pub use mcp::McpServer;
pub use options::{
    Budget, BudgetScope, InlineSkill, RetryConfig, RunCommandOptions, SessionContinuation,
    SubagentSkills,
};
pub use policies::{AskUserHandler, Policy, PolicyCondition, PolicyDecision, policy};
pub use prompt::{Media, Prompt, SlashCommand};
pub use streaming::{AgentEvent, ErrorSeverity, ToolAction, ToolDecision, TrajectoryRef};
pub use subagent::Subagent;
pub use triggers::{TriggerConfig, TriggerContext};
pub use turn::ChatResponse;
