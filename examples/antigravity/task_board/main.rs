//! # Task Board: a team of agents that shares its work
//!
//! A lead, workers and reviewers investigate an outage from four services'
//! logs and a list of deploys. Each is an agent of its own, a harness process
//! with its own conversation, and all they share is a task board. The lead
//! decides what the tasks are, workers which to take, and reviewers whether a
//! finding holds. The Rust code runs the board's rules, hires an agent when
//! there is work for one, and assigns nothing.
//!
//! ## What this exercises
//!
//! - **Many agents at once**, each with its own policies and tools
//! - **`background_turns` with a custom trigger**: each accepted finding is a
//!   turn of the lead's own, in which it may file more tasks or report
//! - **One `ToolService` per agent**, which knows whose it is: no tool takes a
//!   name, so no model can act as another agent
//! - **Leases kept by `AgentEvent`s**: an agent that shows no sign of life
//!   loses its task to the next one
//! - **`on_stop`**: a worker or reviewer may not leave with work in its hands,
//!   nor the lead without a report
//! - **`Budget` and `total_usage`**: ceilings per session and for the team
//!
//! **One fault is injected**, once per run, and labelled in the output: a
//! worker is dropped, and its process killed, while it works on a task.
//! Nothing cleans up after it. Its lease runs out and another worker takes
//! the task. Anything else that goes wrong in a run was not planned: a worker
//! or reviewer that fails to start, fails at work or exits badly is reported
//! and replaced.
//!
//! ## Things to know
//!
//! - It fails unless its claims hold: every task accepted by someone other
//!   than its author, two workers at work at once, the lost task recovered,
//!   and a report that matches an answer key. `checks.rs` replays the board's
//!   event log under rules of its own rather than trusting the board.
//! - The logs lead to the wrong service if only some are read. No prompt
//!   hints at the answer, and agents see a copy of `fixture/` and nothing
//!   else. They cannot run commands or write files.
//! - Cost: about 0.7M tokens and two to three minutes, of which at least 45
//!   seconds is the lost worker's lease. `CEILINGS` stops a run that needs far more.
//! - Ctrl-C or a SIGTERM stops it as a failure, and leaves no process and no
//!   temporary file behind.
//!
//! ## Running
//!
//! ```bash
//! pip install google-antigravity==0.1.24   # or set ANTIGRAVITY_HARNESS_PATH
//! export GEMINI_API_KEY=your_api_key
//! cargo run --example task_board --features antigravity
//! ```
//!
//! On a terminal the board is a table redrawn in place. Elsewhere each change
//! is a line, as below.
//!
//! ## Sample output (trimmed from a real run)
//!
//! ```text
//! === Task Board ===
//!
//!    5.3s  T1  lead        filed: Inspect deploys.txt
//!    5.3s  T1  board       ready
//!    6.1s  T2  lead        filed: Analyze gateway.log
//!    6.1s  T2  board       ready
//! ...
//!    8.7s  T1  worker-1    claimed, attempt 1
//!    9.5s  T2  worker-2    claimed, attempt 1
//!          lead: I listed the workspace (`deploys.txt`, `gateway.log`, `in...
//! INJECTED FAULT: killing worker-2 while it works on T2
//! ...
//!   15.0s  T1  worker-1    submitted for review
//!   17.0s  T1  reviewer-1  review started
//! ...
//!   20.9s  T1  reviewer-1  accepted: All seven...
//! ...
//!          lead: Task 1 (`deploys.txt`) is accepted; notable deploys aroun...
//! ...
//!          lead: Task 3 (`inventory.log`) is accepted: after the `13:57:26...
//!          lead: Task 4 (`orders.log`) is accepted: it shows one pre-deplo...
//! ...
//!          lead: Task 5 (`payments.log`) is accepted: the pre-deploy timeo...
//!   55.9s  T2  board       claim by worker-2 expired
//!   58.9s  T2  worker-6    claimed, attempt 2
//!   72.3s  T2  worker-6    submitted for review
//!   75.0s  T2  reviewer-5  review started
//!   89.6s  T2  reviewer-5  accepted: All 114 entries, timestamps, request ...
//!   99.3s  T6  lead        filed: Cross-check request timelines (after T1,...
//!   99.3s  T6  board       ready
//!          lead: All five log/deploy tasks are accepted; I filed Task 6 (d...
//!  101.9s  T6  worker-7    claimed, attempt 1
//!  127.7s  T6  worker-7    submitted for review
//!  128.7s  T6  reviewer-6  review started
//!  145.4s  T6  reviewer-6  accepted: All timestamps, request IDs, SKUs, au...
//!          lead: The incident report is filed: `inventory` deploy `d-2291`...
//!
//! Tokens by agent (refused tool calls):
//!   lead            97268  (0)
//!   worker-1        27906  (0)
//!   ...
//!   reviewer-1      22242  (0)
//!   ...
//!   total          725432
//!
//! Report: inventory by deploy d-2291, first failure at 2026-11-17T14:00:10.060Z
//! Deploy d-2291 (inventory 5.18.0, "audit: count stock and open reservatio...
//!
//! Task  attempts  filed to accepted
//! T1           1              15.5s
//! T2           2              83.5s
//! ...
//!
//! 145s on the board for 136s of agents' work; up to 3 claims at once; 0 sent
//! back; the lead reacted 6 times
//!
//! [ok] all 53 logged events obey the board's rules
//! [ok] every task was accepted by someone other than its author
//! [ok] at least two workers were at work at once
//! [ok] a worker was dropped mid-task
//! [ok] another worker finished the dropped worker's task
//! [ok] the lead was woken by the board
//! [ok] the report matches the answer key
//! ```

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "an example may stop on a missing key or a poisoned lock; the library may not"
)]

mod board;
mod checks;
mod crew;
mod roles;
mod tools;
mod view;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use genai_rs::antigravity::AntigravityAgent;

use board::{Board, Limits};
use crew::{BoxError, Ceilings, Crew, Outcome};
use view::View;

/// What the run may use. An ordinary one needs about a quarter of the tokens
/// and the time, and some 14 sessions.
const CEILINGS: Ceilings = Ceilings {
    workers: 3,
    reviewers: 2,
    sessions: 24,
    tokens: 3_000_000,
    time: Duration::from_secs(480),
};

#[tokio::main]
async fn main() -> Result<(), BoxError> {
    let api_key = match std::env::var("GEMINI_API_KEY") {
        Ok(key) if !key.trim().is_empty() => key,
        _ => {
            // Empty counts as absent: a fork push gets the secret as ""
            // rather than unset, and spawning with it fails mid-turn
            // instead of skipping.
            println!("Skipping: GEMINI_API_KEY not set");
            return Ok(());
        }
    };

    println!("=== Task Board ===\n");

    // The agents work on a copy, so that nothing of this example but the
    // logs is within their reach. Removed when dropped, which a return, an
    // error and an interrupt all come to.
    let scratch = tempfile::Builder::new().prefix("task-board-").tempdir()?;
    let root = scratch.path().canonicalize()?;
    let logs = root.join("logs");
    copy_logs(&logs)?;
    let harness_files = root.join("harness").to_string_lossy().into_owned();

    let limits = Limits::default();
    let board = Arc::new(Board::new(limits));
    let base = |_: &board::AgentId| {
        AntigravityAgent::builder()
            .with_api_key(api_key.as_str())
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_app_data_dir(harness_files.as_str())
    };
    let crew = Crew::new(Arc::clone(&board), logs, CEILINGS, base, View::stdout());

    // Handled, a signal no longer ends the process on the spot. It drops the
    // run instead, and with it every agent's process.
    let ended = tokio::select! {
        ended = crew.run() => ended,
        signal = interrupted() => Err(format!("stopped by {}", signal?).into()),
    };
    print_costs(&crew.bills());
    let outcome = ended?;
    let report = &outcome.conclusion.report;
    println!(
        "\nReport: {} by deploy {}, first failure at {}\n{}",
        report.root_service,
        report.deploy_id,
        report.first_failure_at,
        outcome.conclusion.explanation.trim()
    );
    verify(&outcome, &board, &limits, crew.dropped())
}

/// Waits for Ctrl-C or, where there is one, a SIGTERM, and names it.
async fn interrupted() -> std::io::Result<&'static str> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminated = signal(SignalKind::terminate())?;
        tokio::select! {
            pressed = tokio::signal::ctrl_c() => pressed.map(|()| "Ctrl-C"),
            _ = terminated.recv() => Ok("SIGTERM"),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await.map(|()| "Ctrl-C")
}

fn copy_logs(to: &Path) -> std::io::Result<()> {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/antigravity/task_board/fixture");
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(fixture)? {
        let entry = entry?;
        std::fs::copy(entry.path(), to.join(entry.file_name()))?;
    }
    Ok(())
}

fn print_costs(bills: &[crew::Bill]) {
    println!("\nTokens by agent (refused tool calls):");
    for bill in bills {
        println!("  {:<12}{:>9}  ({})", bill.agent, bill.tokens, bill.refused);
    }
    let total: u64 = bills.iter().map(|bill| bill.tokens).sum();
    println!("  total       {total:>9}");
}

/// Checks everything the run claims, from the event log and the answer key.
fn verify(
    outcome: &Outcome,
    board: &Board,
    limits: &Limits,
    dropped: Option<&board::AgentId>,
) -> Result<(), BoxError> {
    let log = board.log();
    let replay = checks::replay(&log, limits)?;

    println!("\nTask  attempts  filed to accepted");
    for (id, task) in &replay.tasks {
        let accepted = task.accepted_at.ok_or("a task was never accepted")?;
        let took = (accepted - task.filed_at).as_secs_f64();
        let id = id.to_string();
        println!("{id:<6}{:>8}{took:>18.1}s", task.attempts);
    }
    let wall = log.last().map_or(0.0, |event| event.at.as_secs_f64());
    println!(
        "\n{wall:.0}s on the board for {:.0}s of agents' work; up to {} claims at once; {} sent \
         back; the lead reacted {} times",
        replay.busy.as_secs_f64(),
        replay.peak_claims,
        replay.send_backs,
        outcome.reactions
    );

    let recovered = dropped.is_some_and(|agent| replay.recovered_from(agent));
    let report = checks::check_report(&outcome.conclusion.report);
    let mut failed = Vec::new();
    let mut check = |claim: &str, holds: bool| {
        println!("[{}] {claim}", if holds { "ok" } else { "FAILED" });
        if !holds {
            failed.push(claim.to_owned());
        }
    };
    println!();
    check(
        &format!("all {} logged events obey the board's rules", log.len()),
        true,
    );
    check(
        "every task was accepted by someone other than its author",
        replay.all_done(),
    );
    check(
        "at least two workers were at work at once",
        replay.peak_claims >= 2,
    );
    check("a worker was dropped mid-task", dropped.is_some());
    check(
        "another worker finished the dropped worker's task",
        recovered,
    );
    check("the lead was woken by the board", outcome.reactions > 0);
    check("the report matches the answer key", report.is_ok());
    if failed.is_empty() {
        return Ok(());
    }
    let detail = report.err().map(|e| format!(" ({e})")).unwrap_or_default();
    Err(format!("not shown: {}{detail}", failed.join("; ")).into())
}
