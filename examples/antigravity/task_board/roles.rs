//! Who is on the team: what each role is told, may use and must do before
//! it stops.
//!
//! Every role starts from `deny_all()` and is allowed its own tools by name.
//! None can run a command or write a file. The lead cannot even read the
//! logs: all it knows is what the workers found and the reviewers accepted.
//!
//! The prompts state the rules and the question. What the tasks are, and
//! what the logs mean, is up to the agents.

use std::path::{Component, Path};
use std::sync::Arc;
use std::time::Duration;

use genai_rs::antigravity::{
    AgentBuilder, AntigravityError, Budget, BuiltinTool, Capabilities, PreToolDecision,
    StopDecision, StopRequest, TriggerContext, policy,
};
use genai_rs::{ThinkingLevel, ToolService};

use super::board::{Board, Event, EventKind};
use super::tools::{LeadTools, ReviewerTools, Seat, WorkerTools, accepted};

const LEAD: &str = "You lead the investigation of a production outage. You plan and conclude; \
    other agents do the work, through a shared task board. A worker claims a task, reads the logs \
    and submits a finding with the lines that show it; a reviewer checks it and accepts it or \
    sends it back. You cannot read the logs yourself, so ask for everything you need to know. \
    \n\nA worker sees only the brief of its task and the findings of the tasks it depends on. \
    Write each brief so that it stands alone, and ask for exact timestamps, durations and ids. \
    Tasks that do not depend on each other are worked on at the same time; a task that has to \
    compare or combine findings should depend on the tasks they come from. \
    \n\nYou are told about each finding as it is accepted. Reconsider the plan each \
    time: a cause comes before its effect and explains all of it. File another task when \
    something is unexplained or contradictory. When it is settled, file the report. Keep your \
    messages to a sentence or two.";

/// The lead's opening message.
pub const PLAN: &str = "On 2026-11-17, at around 14:00 UTC, customers of our web shop could not \
    check out. The workspace holds each service's log of that time and the day's deploys. Find \
    out which service's change caused the outage, which deploy shipped that change, and when the \
    first checkout that failed because of it was answered. List the workspace to see which files \
    there are, file the tasks to start with, and end your turn.";

const WORKER: &str = "You investigate one task of a production outage. List the tasks, claim one \
    that is ready, answer its brief from the log files in the workspace, and submit your finding. \
    If a claim is refused, try another ready task, or stop if there is none. \
    \n\nThe files are short: read them whole, with line numbers, before you conclude. State exact \
    timestamps, durations and ids. Separate what the lines show from what you infer from them, \
    say what you could not tell, and do not name a cause that the lines do not show. If you find \
    something odd that the brief did not ask about, add it. Keep the \
    finding under 200 words, and cite the lines it rests on, ten at most. After you have \
    submitted, stop.";

/// A worker's only message.
pub const WORK: &str = "Take a task and finish it.";

const REVIEWER: &str = "You review one finding about a production outage that another agent wrote. \
    Take a submission, then open the files it is about and check it yourself: that the times, ids \
    and numbers are right, that nothing in the files contradicts it, and that it answers the \
    brief. Accept it if so. A slip that changes no conclusion is no reason to send it back: accept \
    it, and put the correction in your reason, which is passed on with the finding. Send it back \
    if something in it is wrong or unsupported, or if it leaves out an answer the brief asked \
    for, and say exactly what to correct. Keep the reason under 80 words, and cite the lines you \
    read that it rests on, five at most. After your verdict, stop.";

/// A reviewer's only message.
pub const REVIEW: &str = "Take a submission and judge it.";

/// How often a stop hook may keep one turn going.
const CONTINUATIONS: u32 = 3;

/// The lead: one session for the whole run, woken by what happens on the
/// board.
pub fn lead(base: AgentBuilder, lead: &LeadTools, board: &Arc<Board>, logs: &Path) -> AgentBuilder {
    let (stopping, board) = (lead.clone(), Arc::clone(board));
    role(base, LEAD, lead.clone(), logs, &[BuiltinTool::ListDir])
        .with_budget(Budget::new().with_max_model_calls(60))
        .add_custom_trigger(move |ctx| bring_news(ctx, board))
        // Nobody else will move once the board is finished, so the lead may
        // not leave it at that.
        .on_stop(move |stop| {
            insist(stop, stopping.owes_a_move(), || {
                "Every task on the board is done and there is no report. File the report, or \
                 file another task if something is still unexplained."
                    .to_owned()
            })
        })
}

/// A worker: a fresh session for each claim.
pub fn worker(base: AgentBuilder, seat: &Arc<Seat>, logs: &Path) -> AgentBuilder {
    let stopping = Arc::clone(seat);
    investigator(base, WORKER, WorkerTools(Arc::clone(seat)), logs).on_stop(move |stop| {
        let held = stopping.holding();
        insist(stop, held.is_some(), || {
            "You still hold a task. Submit your finding with submit_finding, or give the task \
             back with release_task."
                .to_owned()
        })
    })
}

/// A reviewer: a fresh session for each submission. It is given the finding
/// and its evidence, not how the author got there.
pub fn reviewer(base: AgentBuilder, seat: &Arc<Seat>, logs: &Path) -> AgentBuilder {
    let stopping = Arc::clone(seat);
    investigator(base, REVIEWER, ReviewerTools(Arc::clone(seat)), logs).on_stop(move |stop| {
        let held = stopping.holding();
        insist(stop, held.is_some(), || {
            "You have not given your verdict. Call accept_finding or send_back.".to_owned()
        })
    })
}

/// Someone who reads the logs.
fn investigator(
    base: AgentBuilder,
    instructions: &str,
    tools: impl ToolService + 'static,
    logs: &Path,
) -> AgentBuilder {
    let files = [
        BuiltinTool::ListDir,
        BuiltinTool::ViewFile,
        BuiltinTool::SearchDir,
    ];
    role(base, instructions, tools, logs, &files)
        .with_budget(Budget::new().with_max_model_calls(40))
        // An agent shows no sign of life while the model thinks, and its
        // lease has to outlast that.
        .with_thinking_level(ThinkingLevel::Low)
        .with_turn_timeout(Duration::from_secs(240))
}

fn role(
    mut base: AgentBuilder,
    instructions: &str,
    tools: impl ToolService + 'static,
    logs: &Path,
    files: &[BuiltinTool],
) -> AgentBuilder {
    let mut capabilities = Capabilities::none();
    base = base.add_policy(policy::deny_all());
    for &file_tool in files {
        capabilities = capabilities.enable(file_tool);
        base = base.add_policy(policy::allow(file_tool));
    }
    for tool in tools.tools() {
        base = base.add_policy(policy::allow(tool.declaration().name()));
    }
    let root = logs.to_owned();
    let files: Vec<&str> = files.iter().map(|tool| tool.wire_name()).collect();
    base.with_system_instructions(instructions)
        .add_workspace(logs.to_string_lossy())
        .with_capabilities(capabilities)
        .add_tool_service(tools)
        // The harness confines file tools to the workspace and the system's
        // temporary directory; this leaves only the workspace.
        .on_pre_tool(move |call| {
            if !files.contains(&call.name.as_str()) || call.path().is_some_and(|p| inside(p, &root))
            {
                PreToolDecision::Allow
            } else {
                PreToolDecision::deny(format!("only {} can be read", root.display()))
            }
        })
}

/// Whether a path as the model wrote it is `root` or below it.
fn inside(path: &Path, root: &Path) -> bool {
    path.starts_with(root) && !path.components().any(|part| part == Component::ParentDir)
}

/// Keeps a turn going while its agent has something left to do, up to a
/// point, and unless the harness is ending it for a reason of its own.
fn insist(stop: &StopRequest, unfinished: bool, message: impl Fn() -> String) -> StopDecision {
    let forced = stop.stop_reason.is_some() || stop.error.is_some();
    if unfinished && !forced && stop.continuation_count < CONTINUATIONS {
        StopDecision::continue_with(message())
    } else {
        StopDecision::Stop
    }
}

/// Tells the lead about each accepted finding, in a turn of its own.
async fn bring_news(ctx: TriggerContext, board: Arc<Board>) -> Result<(), AntigravityError> {
    let mut seen = 0;
    loop {
        let events = board.events_after(seen).await;
        seen += events.len();
        let news: Vec<String> = events.iter().filter_map(|e| headline(e, &board)).collect();
        if !news.is_empty() {
            // Waits until the lead is between turns.
            ctx.send(news.join("\n\n")).await?;
        }
    }
}

fn headline(event: &Event, board: &Board) -> Option<String> {
    let EventKind::Accepted { .. } = event.kind else {
        return None;
    };
    let task = board.task(event.task).ok()?;
    let submission = accepted(&task)?;
    Some(format!(
        "Task {} ({}) is done. The finding: {}\nIts reviewer: {}",
        task.id.0,
        task.title,
        submission.finding,
        submission.verdict.as_ref()?.notes
    ))
}
