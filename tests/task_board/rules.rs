//! The board's rules, one operation at a time.

use std::collections::BTreeSet;
use std::sync::{Arc, Barrier};
use std::time::Duration;

use tokio::time::{Instant, advance};

use super::board::{Board, EventKind, Limits, Refusal, State, TaskId};
use super::{T1, T2, T3, agent, board_with, evidence, replayed, review, submit};

const LEASE: Duration = Duration::from_secs(45);

fn state(board: &Board, id: TaskId) -> &'static str {
    board.task(id).unwrap().state.name()
}

#[test]
fn a_task_goes_from_filed_to_done() {
    let board = board_with(&[&[]]);
    assert_eq!(state(&board, T1), "ready");
    let claim = board.claim(&agent("ann"), T1).unwrap();
    assert_eq!((claim.task(), claim.token()), (T1, 1));
    assert_eq!(state(&board, T1), "claimed");
    board.submit(&claim, "a finding", evidence()).unwrap();
    assert_eq!(state(&board, T1), "waiting for review");
    let ticket = review(&board, "bob", T1);
    assert_eq!(state(&board, T1), "under review");
    board.accept(&ticket, "it holds up").unwrap();

    let task = board.task(T1).unwrap();
    assert_eq!(
        task.state,
        State::Done {
            author: agent("ann"),
            reviewer: agent("bob")
        }
    );
    assert_eq!(task.brief, "what to find out");
    let verdict = task.submissions[0].verdict.as_ref().unwrap();
    assert!(verdict.accepted);
    assert_eq!(
        (&verdict.by, verdict.notes.as_str()),
        (&agent("bob"), "it holds up")
    );
    assert!(replayed(&board).all_done());
}

/// Every operation against every state it is not allowed in. A refusal must
/// also leave the board as it was.
#[tokio::test(start_paused = true)]
async fn every_illegal_transition_is_refused_and_changes_nothing() {
    /// Brings task 1 to a state, and returns the board with every ticket for
    /// task 1 that is no longer good there.
    async fn stage(name: &str) -> (Board, Vec<super::Ticket>) {
        let limits = Limits {
            attempts: if name == "failed" { 1 } else { 3 },
            ..Limits::default()
        };
        let board = Board::new(limits);
        let lead = agent("lead");
        if name == "blocked" {
            // Tasks are numbered as filed, so here the blocked one is T2.
            board.file_task(&lead, "first", "", &[]).unwrap();
            board.file_task(&lead, "second", "", &[T1]).unwrap();
            return (board, Vec::new());
        }
        board.file_task(&lead, "only", "", &[]).unwrap();
        if name == "ready" {
            return (board, Vec::new());
        }
        let claim = board.claim(&agent("ann"), T1).unwrap();
        if name == "claimed" {
            return (board, Vec::new());
        }
        if name == "failed" {
            board.release(&claim, "no idea").unwrap();
            return (board, vec![claim]);
        }
        board.submit(&claim, "a finding", evidence()).unwrap();
        if name == "waiting for review" {
            return (board, vec![claim]);
        }
        let ticket = review(&board, "bob", T1);
        if name == "under review" {
            return (board, vec![claim]);
        }
        board.accept(&ticket, "fine").unwrap();
        (board, vec![claim, ticket])
    }

    for name in [
        "blocked",
        "ready",
        "claimed",
        "waiting for review",
        "under review",
        "done",
        "failed",
    ] {
        let (board, dead) = stage(name).await;
        let id = if name == "blocked" { T2 } else { T1 };
        assert_eq!(state(&board, id), name);
        let before = (board.tasks(), board.log());

        let not_available = |needed| Refusal::NotAvailable {
            task: id,
            state: name,
            needed,
        };
        let cat = agent("cat");
        if name != "ready" {
            assert_eq!(
                board.claim(&cat, id).unwrap_err(),
                not_available("ready"),
                "claim while {name}"
            );
        }
        if name != "waiting for review" {
            assert_eq!(
                board.begin_review(&cat, id).unwrap_err(),
                not_available("waiting for review"),
                "review while {name}"
            );
        }
        for ticket in &dead {
            let stale = Err(Refusal::StaleTicket(id));
            assert_eq!(board.submit(ticket, "again", evidence()), stale, "{name}");
            assert_eq!(board.release(ticket, "never mind"), stale, "{name}");
            assert_eq!(board.accept(ticket, "fine"), stale, "{name}");
            assert_eq!(board.send_back(ticket, "redo"), stale, "{name}");
            assert_eq!(board.renew(ticket), stale, "{name}");
        }
        assert_eq!((board.tasks(), board.log()), before, "{name}");
    }
}

#[test]
fn a_claim_is_not_a_review_and_a_review_is_not_a_claim() {
    let board = board_with(&[&[], &[]]);
    let claim = board.claim(&agent("ann"), T1).unwrap();
    let wrong = |task, held, needed| Err(Refusal::WrongTicket { task, held, needed });
    assert_eq!(board.accept(&claim, ""), wrong(T1, "claim", "review"));
    assert_eq!(board.send_back(&claim, ""), wrong(T1, "claim", "review"));

    submit(&board, "bob", T2);
    let ticket = review(&board, "cat", T2);
    assert_eq!(
        board.submit(&ticket, "mine", evidence()),
        wrong(T2, "review", "claim")
    );
    assert_eq!(
        board
            .submit(&ticket, "mine", evidence())
            .unwrap_err()
            .to_string(),
        "what you hold on T2 is a review, and this takes a claim"
    );
}

#[test]
fn a_review_given_up_goes_to_another_reviewer() {
    let board = board_with(&[&[], &[]]);
    submit(&board, "ann", T1);
    let ticket = review(&board, "bob", T1);
    // What the refusal tells an agent to do has to work.
    assert_eq!(
        board.claim(&agent("bob"), T2).unwrap_err().to_string(),
        "you already hold T1; finish it or give it up first"
    );
    board.release(&ticket, "cannot tell").unwrap();
    assert_eq!(state(&board, T1), "waiting for review");
    let released = EventKind::ReviewReleased {
        token: ticket.token(),
        reason: "cannot tell".to_owned(),
    };
    assert_eq!(board.log().last().unwrap().kind, released);
    assert_eq!(
        board.accept(&ticket, "after all"),
        Err(Refusal::StaleTicket(T1))
    );
    board.claim(&agent("bob"), T2).unwrap();
    board.accept(&review(&board, "cat", T1), "").unwrap();
    let task = board.task(T1).unwrap();
    assert_eq!((task.attempts, task.submissions.len()), (1, 1));
    replayed(&board);
}

/// However late the board notices, the log has each lease ending when it ran
/// out, in that order.
#[tokio::test(start_paused = true)]
async fn an_expiry_is_logged_at_the_moment_the_lease_ran_out() {
    let board = Board::new(Limits {
        attempts: 1,
        ..Limits::default()
    });
    for _ in 0..2 {
        board.file_task(&agent("lead"), "a task", "", &[]).unwrap();
    }
    board.claim(&agent("ann"), T2).unwrap();
    advance(Duration::from_secs(5)).await;
    board.claim(&agent("bob"), T1).unwrap();
    advance(LEASE * 3).await;
    let ended: Vec<(TaskId, u64)> = board
        .log()
        .iter()
        .filter(|event| event.at >= LEASE)
        .map(|event| (event.task, event.at.as_secs()))
        .collect();
    // Each expiry, then the failure it leads to.
    assert_eq!(ended, [(T2, 45), (T2, 45), (T1, 50), (T1, 50)]);
    replayed(&board);
}

#[test]
fn filing_is_refused_when_the_task_could_not_run() {
    let lead = agent("lead");
    let board = Board::new(Limits {
        tasks: 2,
        attempts: 1,
        ..Limits::default()
    });
    // A task cannot name itself or a later one, so no cycle can be written.
    assert_eq!(
        board.file_task(&lead, "loop", "", &[T1]),
        Err(Refusal::UnknownTask(T1))
    );
    board.file_task(&lead, "first", "", &[]).unwrap();
    let claim = board.claim(&agent("ann"), T1).unwrap();
    board.release(&claim, "no idea").unwrap();
    assert_eq!(
        board.file_task(&lead, "next", "", &[T1]),
        Err(Refusal::DependencyFailed(T1))
    );
    board.file_task(&lead, "second", "", &[]).unwrap();
    assert_eq!(
        board.file_task(&lead, "third", "", &[]),
        Err(Refusal::BoardFull(2))
    );
    assert_eq!(board.tasks().len(), 2);
    assert_eq!(
        board.claim(&agent("ann"), T3).unwrap_err(),
        Refusal::UnknownTask(T3)
    );
}

#[test]
fn a_task_is_ready_only_when_every_dependency_is_done() {
    let board = board_with(&[&[], &[], &[T1, T2]]);
    submit(&board, "ann", T1);
    board.accept(&review(&board, "bob", T1), "").unwrap();
    assert_eq!(state(&board, T3), "blocked");
    submit(&board, "ann", T2);
    assert_eq!(state(&board, T3), "blocked", "submitted is not done");
    board.accept(&review(&board, "bob", T2), "").unwrap();
    assert_eq!(state(&board, T3), "ready");
    replayed(&board);
}

#[test]
fn one_claim_wins_a_race() {
    const RACERS: usize = 8;
    for _ in 0..200 {
        let board = Arc::new(board_with(&[&[]]));
        let start = Arc::new(Barrier::new(RACERS));
        let racers: Vec<_> = (0..RACERS)
            .map(|n| {
                let (board, start) = (board.clone(), start.clone());
                std::thread::spawn(move || {
                    start.wait();
                    board.claim(&agent(&format!("worker-{n}")), T1)
                })
            })
            .collect();
        let results: Vec<_> = racers.into_iter().map(|r| r.join().unwrap()).collect();

        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        let lost = Refusal::NotAvailable {
            task: T1,
            state: "claimed",
            needed: "ready",
        };
        assert!(
            results
                .iter()
                .flat_map(|r| r.as_ref().err())
                .all(|e| *e == lost)
        );
        assert_eq!(board.task(T1).unwrap().attempts, 1);
        replayed(&board);
    }
}

#[tokio::test(start_paused = true)]
async fn a_worker_whose_lease_expired_cannot_touch_the_task() {
    let board = board_with(&[&[]]);
    let stale = board.claim(&agent("ann"), T1).unwrap();
    advance(LEASE).await;
    assert_eq!(state(&board, T1), "ready");

    let fresh = board.claim(&agent("bob"), T1).unwrap();
    assert_ne!(stale.token(), fresh.token());
    let refused = Err(Refusal::StaleTicket(T1));
    assert_eq!(board.submit(&stale, "late", evidence()), refused);
    assert_eq!(board.release(&stale, "late"), refused);
    assert_eq!(board.renew(&stale), refused);

    board.submit(&fresh, "in time", evidence()).unwrap();
    board.accept(&review(&board, "cat", T1), "").unwrap();
    assert!(replayed(&board).recovered_from(&agent("ann")));
    assert!(!replayed(&board).recovered_from(&agent("bob")));
}

/// Being the one who claims again does not bring an old ticket back.
#[tokio::test(start_paused = true)]
async fn an_old_ticket_stays_dead_when_its_holder_claims_again() {
    let board = board_with(&[&[]]);
    let old = board.claim(&agent("ann"), T1).unwrap();
    advance(LEASE).await;
    let new = board.claim(&agent("ann"), T1).unwrap();
    assert_eq!(board.renew(&old), Err(Refusal::StaleTicket(T1)));
    board.renew(&new).unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_lease_lasts_exactly_until_its_end_and_renewing_moves_it() {
    let board = board_with(&[&[]]);
    let claim = board.claim(&agent("ann"), T1).unwrap();
    advance(LEASE - Duration::from_millis(1)).await;
    board.renew(&claim).unwrap();
    advance(LEASE - Duration::from_millis(1)).await;
    assert_eq!(state(&board, T1), "claimed");
    advance(Duration::from_millis(1)).await;
    assert_eq!(board.renew(&claim), Err(Refusal::StaleTicket(T1)));
    assert_eq!(state(&board, T1), "ready");
}

#[tokio::test(start_paused = true)]
async fn a_lost_reviewer_returns_the_submission_without_costing_an_attempt() {
    let board = board_with(&[&[]]);
    submit(&board, "ann", T1);
    let lost = review(&board, "bob", T1);
    advance(LEASE).await;
    assert_eq!(state(&board, T1), "waiting for review");
    assert_eq!(board.accept(&lost, "late"), Err(Refusal::StaleTicket(T1)));
    let ticket = review(&board, "cat", T1);
    board.renew(&ticket).unwrap();
    board.accept(&ticket, "").unwrap();
    assert_eq!(board.task(T1).unwrap().attempts, 1);
    replayed(&board);
}

#[test]
fn work_sent_back_is_reworked_with_the_notes_and_accepted() {
    let board = board_with(&[&[]]);
    submit(&board, "ann", T1);
    let ticket = review(&board, "bob", T1);
    board.send_back(&ticket, "which deploy?").unwrap();
    assert_eq!(state(&board, T1), "ready");
    let verdict = board.task(T1).unwrap().submissions[0]
        .verdict
        .clone()
        .unwrap();
    assert_eq!(
        (verdict.accepted, verdict.notes.as_str()),
        (false, "which deploy?")
    );

    submit(&board, "cat", T1);
    board
        .accept(&review(&board, "bob", T1), "clear now")
        .unwrap();
    let task = board.task(T1).unwrap();
    assert_eq!((task.attempts, task.submissions.len()), (2, 2));
    assert_eq!(task.submissions[1].by, agent("cat"));
    let replay = replayed(&board);
    assert!(replay.all_done());
    assert_eq!(replay.send_backs, 1);
}

#[test]
fn an_author_cannot_review_its_own_work() {
    let board = board_with(&[&[]]);
    submit(&board, "ann", T1);
    assert_eq!(
        board.begin_review(&agent("ann"), T1).unwrap_err(),
        Refusal::OwnWork(T1)
    );
    assert_eq!(state(&board, T1), "waiting for review");
    review(&board, "bob", T1);
}

#[tokio::test(start_paused = true)]
async fn a_task_fails_when_its_attempts_run_out_whatever_used_them() {
    let board = board_with(&[&[], &[T1], &[T2]]);
    let released = board.claim(&agent("ann"), T1).unwrap();
    board.release(&released, "no idea").unwrap();
    board.claim(&agent("ann"), T1).unwrap();
    advance(LEASE).await;
    submit(&board, "ann", T1);
    board.send_back(&review(&board, "bob", T1), "no").unwrap();

    let failed = |reason: &str| State::Failed {
        reason: reason.to_owned(),
    };
    let states: Vec<State> = board.tasks().into_iter().map(|task| task.state).collect();
    assert_eq!(
        states,
        [
            failed("nothing accepted in 3 attempts"),
            failed("T1 failed"),
            failed("T2 failed"),
        ],
        "a task that can never start fails too"
    );
    assert!(!replayed(&board).all_done());
}

/// T3 depends on T1 both directly and through T2, and still fails once.
#[test]
fn a_failure_reaches_each_dependent_once() {
    let board = Board::new(Limits {
        attempts: 1,
        ..Limits::default()
    });
    for deps in [&[][..], &[T1], &[T1, T2]] {
        board.file_task(&agent("lead"), "a task", "", deps).unwrap();
    }
    let claim = board.claim(&agent("ann"), T1).unwrap();
    board.release(&claim, "no idea").unwrap();
    let failed: Vec<TaskId> = board
        .log()
        .iter()
        .filter(|event| matches!(event.kind, EventKind::Failed { .. }))
        .map(|event| event.task)
        .collect();
    assert_eq!(failed, [T1, T2, T3]);
    replayed(&board);
}

#[test]
fn claims_stop_while_submissions_pile_up() {
    let board = board_with(&[&[], &[], &[]]);
    submit(&board, "ann", T1);
    submit(&board, "bob", T2);
    let refused = Refusal::ReviewQueueFull(2);
    assert_eq!(board.claim(&agent("cat"), T3).unwrap_err(), refused);
    let ticket = review(&board, "cat", T1);
    assert_eq!(
        board.claim(&agent("ann"), T3).unwrap_err(),
        refused,
        "a submission under review still counts"
    );
    board.accept(&ticket, "").unwrap();
    board.claim(&agent("ann"), T3).unwrap();
    replayed(&board);
}

#[test]
fn an_agent_holds_one_thing_at_a_time() {
    let board = board_with(&[&[], &[], &[]]);
    submit(&board, "ann", T1);
    let claim = board.claim(&agent("bob"), T2).unwrap();
    let busy = |id| Refusal::AlreadyHolding(id);
    assert_eq!(board.claim(&agent("bob"), T3).unwrap_err(), busy(T2));
    assert_eq!(board.begin_review(&agent("bob"), T1).unwrap_err(), busy(T2));
    board.release(&claim, "swapping").unwrap();
    review(&board, "bob", T1);
    assert_eq!(board.claim(&agent("bob"), T2).unwrap_err(), busy(T1));
}

#[test]
fn a_finding_without_evidence_can_be_corrected() {
    let board = board_with(&[&[]]);
    let claim = board.claim(&agent("ann"), T1).unwrap();
    assert_eq!(
        board.submit(&claim, "trust me", Vec::new()),
        Err(Refusal::NoEvidence)
    );
    board.submit(&claim, "see the log", evidence()).unwrap();
}

#[tokio::test(start_paused = true)]
async fn waiting_ends_with_the_next_change() {
    let board = Arc::new(board_with(&[&[]]));
    let seen = board.log().len();
    let waiter = tokio::spawn({
        let board = board.clone();
        async move { board.events_after(seen).await }
    });
    tokio::task::yield_now().await;
    board.claim(&agent("ann"), T1).unwrap();
    let events = waiter.await.unwrap();
    let attempt = EventKind::Claimed {
        token: 1,
        attempt: 1,
    };
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, attempt);
    assert_eq!(
        board.events_after(0).await,
        board.log(),
        "no wait for the past"
    );
}

/// Nobody calls the board after the claim: waiting alone has to notice.
#[tokio::test(start_paused = true)]
async fn waiting_ends_when_a_renewed_lease_runs_out() {
    let board = board_with(&[&[]]);
    let claim = board.claim(&agent("ann"), T1).unwrap();
    let start = Instant::now();
    let renewed_after = Duration::from_secs(30);
    let seen = board.log().len();
    let (renewed, ()) = tokio::join!(board.events_after(seen), async {
        tokio::time::sleep(renewed_after).await;
        board.renew(&claim).unwrap();
    });
    let token = claim.token();
    assert_eq!(renewed[0].kind, EventKind::Renewed { token });
    let events = board.events_after(seen + 1).await;
    let expired = EventKind::ClaimExpired {
        token: claim.token(),
        holder: agent("ann"),
    };
    assert_eq!(events[0].kind, expired);
    // Tokio's timer rounds up to the next millisecond.
    let waited = start.elapsed();
    let due = renewed_after + LEASE;
    assert!(
        waited >= due && waited <= due + Duration::from_millis(2),
        "{waited:?}"
    );
}

#[test]
fn tokens_are_never_used_twice() {
    let board = board_with(&[&[], &[]]);
    let mut tokens = BTreeSet::new();
    for (id, author) in [(T1, "ann"), (T2, "bob")] {
        let claim = board.claim(&agent(author), id).unwrap();
        board.submit(&claim, "a finding", evidence()).unwrap();
        let ticket = review(&board, "cat", id);
        assert!(tokens.insert(claim.token()) && tokens.insert(ticket.token()));
        board.accept(&ticket, "").unwrap();
    }
}
