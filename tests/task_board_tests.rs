//! The task board example's own parts, tested without an agent or a key: the
//! board's rules, the checker that replays its log, the view, the tools where
//! no harness is needed, and the claims the fixture makes. The files are the
//! example's, loaded by path.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    reason = "a test reports a failure by panicking"
)]

#[path = "../examples/antigravity/task_board/board.rs"]
mod board;
#[path = "../examples/antigravity/task_board/checks.rs"]
mod checks;
#[allow(
    dead_code,
    reason = "`antigravity_scripted/task_board.rs` tests the rest"
)]
#[path = "../examples/antigravity/task_board/tools.rs"]
mod tools;
#[path = "../examples/antigravity/task_board/view.rs"]
mod view;

#[path = "task_board/checker.rs"]
mod checker;
#[path = "task_board/fixture.rs"]
mod fixture;
#[path = "task_board/properties.rs"]
mod properties;
#[path = "task_board/rules.rs"]
mod rules;
#[path = "task_board/seats.rs"]
mod seats;
#[path = "task_board/views.rs"]
mod views;

use board::{AgentId, Board, Citation, Limits, TaskId, Ticket};

const T1: TaskId = TaskId(1);
const T2: TaskId = TaskId(2);
const T3: TaskId = TaskId(3);

fn agent(name: &str) -> AgentId {
    AgentId::new(name)
}

/// A board with one task per entry, each with the dependencies listed.
fn board_with(deps: &[&[TaskId]]) -> Board {
    let board = Board::new(Limits::default());
    for deps in deps {
        board
            .file_task(&agent("lead"), "a task", "what to find out", deps)
            .unwrap();
    }
    board
}

fn evidence() -> Vec<Citation> {
    vec![Citation {
        file: "orders.log".to_owned(),
        line: 1,
        quote: "checkout started".to_owned(),
    }]
}

/// Claims a task and submits a finding for it.
fn submit(board: &Board, by: &str, id: TaskId) {
    let claim = board.claim(&agent(by), id).unwrap();
    board.submit(&claim, "a finding", evidence()).unwrap();
}

fn review(board: &Board, by: &str, id: TaskId) -> Ticket {
    board.begin_review(&agent(by), id).unwrap()
}

/// Replays the board's log and panics if the rules forbid any of it.
fn replayed(board: &Board) -> checks::Replay {
    checks::replay(&board.log(), &board.limits()).unwrap()
}
