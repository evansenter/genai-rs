//! Random operations, legal and not, never bring the board to a log that the
//! checker rejects.

use std::time::Duration;

use proptest::prelude::*;

use super::board::{Board, Limits, State, TaskId, Ticket};
use super::checks::{Stage, replay};
use super::{agent, evidence};

const AGENTS: usize = 4;

/// Tight enough that random calls run into every limit.
fn limits() -> Limits {
    Limits {
        tasks: 5,
        attempts: 2,
        ..Limits::default()
    }
}

/// One call to the board. Agents, tasks and tickets are picked by number,
/// whether or not the pick makes sense at the time.
#[derive(Clone, Debug)]
enum Op {
    File { deps: Vec<u32> },
    Claim { by: usize, task: u32 },
    BeginReview { by: usize, task: u32 },
    Submit { ticket: usize, cited: bool },
    Release { ticket: usize },
    Accept { ticket: usize },
    SendBack { ticket: usize },
    Renew { ticket: usize },
    Wait { seconds: u64 },
}

/// Counted back from the ticket issued last, so that live ones come up often
/// and dead ones still do.
fn ticket() -> impl Strategy<Value = usize> {
    prop_oneof![3 => 0..3usize, 1 => 0..40usize]
}

fn op() -> impl Strategy<Value = Op> {
    // One more than there can be of each, so that some do not exist.
    let task = || 1..7u32;
    prop_oneof![
        2 => prop::collection::vec(task(), 0..3).prop_map(|deps| Op::File { deps }),
        6 => (0..AGENTS, task()).prop_map(|(by, task)| Op::Claim { by, task }),
        5 => (0..AGENTS, task()).prop_map(|(by, task)| Op::BeginReview { by, task }),
        5 => (ticket(), prop::bool::weighted(0.9))
            .prop_map(|(ticket, cited)| Op::Submit { ticket, cited }),
        1 => ticket().prop_map(|ticket| Op::Release { ticket }),
        4 => ticket().prop_map(|ticket| Op::Accept { ticket }),
        2 => ticket().prop_map(|ticket| Op::SendBack { ticket }),
        1 => ticket().prop_map(|ticket| Op::Renew { ticket }),
        2 => (1..40u64).prop_map(|seconds| Op::Wait { seconds }),
    ]
}

/// Runs one operation, and says whether the board allowed it.
async fn run(board: &Board, tickets: &mut Vec<Ticket>, op: &Op) -> bool {
    let name = |n: usize| agent(&format!("agent-{n}"));
    let pick = |back: usize| tickets.iter().rev().nth(back);
    let taken = match op {
        Op::File { deps } => {
            let deps: Vec<TaskId> = deps.iter().copied().map(TaskId).collect();
            return board.file_task(&name(0), "a task", "", &deps).is_ok();
        }
        Op::Wait { seconds } => {
            tokio::time::advance(Duration::from_secs(*seconds)).await;
            return true;
        }
        Op::Claim { by, task } => board.claim(&name(*by), TaskId(*task)),
        Op::BeginReview { by, task } => board.begin_review(&name(*by), TaskId(*task)),
        Op::Submit { ticket, cited } => {
            let evidence = if *cited { evidence() } else { Vec::new() };
            return pick(*ticket).is_some_and(|t| board.submit(t, "a finding", evidence).is_ok());
        }
        Op::Release { ticket } => {
            return pick(*ticket).is_some_and(|t| board.release(t, "").is_ok());
        }
        Op::Accept { ticket } => {
            return pick(*ticket).is_some_and(|t| board.accept(t, "").is_ok());
        }
        Op::SendBack { ticket } => {
            return pick(*ticket).is_some_and(|t| board.send_back(t, "").is_ok());
        }
        Op::Renew { ticket } => return pick(*ticket).is_some_and(|t| board.renew(t).is_ok()),
    };
    match taken {
        Ok(ticket) => {
            tickets.push(ticket);
            true
        }
        Err(_) => false,
    }
}

/// Whether the checker, from the log alone, puts a task where the board has it.
fn agree(state: &State, stage: &Stage) -> bool {
    match (state, stage) {
        (State::Blocked, Stage::Blocked)
        | (State::Ready, Stage::Ready)
        | (State::Claimed(_), Stage::Claimed(_))
        | (State::Failed { .. }, Stage::Failed) => true,
        (State::InReview { author, review }, Stage::Waiting(by)) => {
            review.is_none() && author == by
        }
        (State::InReview { author, review }, Stage::Reviewing { author: by, .. }) => {
            review.is_some() && author == by
        }
        (
            State::Done { author, reviewer },
            Stage::Done {
                author: a,
                reviewer: r,
            },
        ) => author == a && reviewer == r,
        _ => false,
    }
}

proptest! {
    #[test]
    fn random_calls_never_break_the_rules(ops in prop::collection::vec(op(), 1..120)) {
        let limits = limits();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        runtime.block_on(async {
            let board = Board::new(limits);
            let mut tickets = Vec::new();
            for op in &ops {
                let before = (board.tasks(), board.log());
                let allowed = run(&board, &mut tickets, op).await;
                let after = (board.tasks(), board.log());
                prop_assert!(after.1.starts_with(&before.1), "the log was rewritten");
                if !allowed {
                    prop_assert_eq!(&before, &after, "a refused {:?} changed the board", op);
                }

                let replayed = replay(&after.1, &limits);
                prop_assert!(replayed.is_ok(), "after {op:?}: {}", replayed.unwrap_err());
                let replayed = replayed.unwrap();
                prop_assert_eq!(replayed.tasks.len(), after.0.len());
                for task in &after.0 {
                    let history = &replayed.tasks[&task.id];
                    prop_assert!(
                        agree(&task.state, &history.stage),
                        "{} is {:?}, replayed as {:?}", task.id, task.state, history.stage
                    );
                    prop_assert_eq!(task.attempts, history.attempts);
                }
            }
            Ok(())
        })?;
    }
}

/// The property means little if random calls never get far: over a fixed set
/// of runs, every kind of event has to turn up.
#[test]
fn random_calls_reach_every_transition() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    let mut runner = TestRunner::deterministic();
    let mut reached = std::collections::BTreeSet::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap();
    for _ in 0..200 {
        let ops = prop::collection::vec(op(), 120)
            .new_tree(&mut runner)
            .unwrap()
            .current();
        runtime.block_on(async {
            let board = Board::new(limits());
            let mut tickets = Vec::new();
            for op in &ops {
                run(&board, &mut tickets, op).await;
            }
            for event in board.log() {
                let kind = format!("{:?}", event.kind);
                reached.insert(kind.split([' ', '{']).next().unwrap().to_owned());
            }
        });
    }
    let every = [
        "Accepted",
        "ClaimExpired",
        "Claimed",
        "Failed",
        "Filed",
        "Ready",
        "Released",
        "Renewed",
        "ReviewExpired",
        "ReviewReleased",
        "ReviewStarted",
        "SentBack",
        "Submitted",
    ];
    assert_eq!(
        reached.iter().map(String::as_str).collect::<Vec<_>>(),
        every
    );
}
