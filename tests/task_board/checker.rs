//! The checker itself: each rule, broken by hand in a log no board would
//! write, has to be caught, or a green replay proves nothing.

use std::path::Path;
use std::time::Duration;

use super::board::{Citation, Event, EventKind, Limits, TaskId};
use super::checks::{IncidentReport, Replay, check_citation, check_report, replay};
use super::{T1, T2, T3, agent, board_with, review, submit};

fn event(at: u64, task: TaskId, by: &str, kind: EventKind) -> Event {
    Event {
        at: Duration::from_secs(at),
        task,
        by: (by != "board").then(|| agent(by)),
        kind,
    }
}

fn filed(at: u64, task: TaskId, deps: &[TaskId]) -> Event {
    let title = String::new();
    let deps = deps.to_vec();
    event(at, task, "lead", EventKind::Filed { title, deps })
}

fn ready(at: u64, task: TaskId) -> Event {
    event(at, task, "board", EventKind::Ready)
}

fn claimed(at: u64, task: TaskId, by: &str, token: u64, attempt: u32) -> Event {
    event(at, task, by, EventKind::Claimed { token, attempt })
}

fn submitted(at: u64, task: TaskId, by: &str, token: u64) -> Event {
    event(
        at,
        task,
        by,
        EventKind::Submitted {
            token,
            citations: 1,
        },
    )
}

fn renewed(at: u64, task: TaskId, by: &str, token: u64) -> Event {
    event(at, task, by, EventKind::Renewed { token })
}

fn reviewing(at: u64, task: TaskId, by: &str, token: u64) -> Event {
    event(at, task, by, EventKind::ReviewStarted { token })
}

fn accepted(at: u64, task: TaskId, by: &str, token: u64) -> Event {
    let reason = String::new();
    event(at, task, by, EventKind::Accepted { token, reason })
}

fn released(at: u64, task: TaskId, by: &str, token: u64) -> Event {
    let reason = String::new();
    event(at, task, by, EventKind::Released { token, reason })
}

fn expired(at: u64, task: TaskId, holder: &str, token: u64) -> Event {
    let holder = agent(holder);
    event(at, task, "board", EventKind::ClaimExpired { token, holder })
}

fn review_released(at: u64, task: TaskId, by: &str, token: u64) -> Event {
    let reason = String::new();
    event(at, task, by, EventKind::ReviewReleased { token, reason })
}

fn review_expired(at: u64, task: TaskId, holder: &str, token: u64) -> Event {
    let holder = agent(holder);
    event(
        at,
        task,
        "board",
        EventKind::ReviewExpired { token, holder },
    )
}

fn failed(at: u64, task: TaskId) -> Event {
    let reason = String::new();
    event(at, task, "board", EventKind::Failed { reason })
}

fn check(log: &[Event]) -> Result<Replay, String> {
    replay(log, &Limits::default()).map_err(|violation| violation.to_string())
}

#[test]
fn each_broken_rule_is_named() {
    let open = [filed(0, T1, &[]), ready(0, T1)];
    let two_open = [&open[..], &[filed(0, T2, &[]), ready(0, T2)]].concat();
    let in_review = [
        &open[..],
        &[claimed(1, T1, "ann", 1, 1), submitted(2, T1, "ann", 1)],
    ]
    .concat();

    let cases: Vec<(&[Event], Vec<Event>, &str)> = vec![
        (
            &[],
            vec![filed(0, T2, &[])],
            "event 0: T2 was filed out of order",
        ),
        (
            &[],
            vec![filed(0, T1, &[T1])],
            "event 0: T1 depends on T1, which is unknown or failed",
        ),
        (
            &[],
            vec![filed(0, T1, &[])],
            "event 1: the log ends before T1 became ready",
        ),
        (
            &[],
            vec![ready(0, T1)],
            "event 0: T1 became ready for no reason",
        ),
        (
            &open,
            vec![filed(0, T2, &[T1]), ready(0, T2)],
            "event 3: T2 became ready for no reason",
        ),
        (
            &open,
            vec![filed(0, T2, &[T1]), claimed(1, T2, "ann", 1, 1)],
            "event 3: ann claimed T2, which was not ready",
        ),
        (
            &two_open,
            vec![claimed(1, T1, "ann", 1, 1), claimed(1, T1, "bob", 2, 2)],
            "event 5: bob claimed T1, which was not ready",
        ),
        (
            &two_open,
            vec![claimed(1, T1, "ann", 1, 1), claimed(1, T2, "ann", 2, 1)],
            "event 5: ann held two things at once",
        ),
        (
            &two_open,
            vec![claimed(1, T1, "ann", 1, 1), claimed(1, T2, "bob", 1, 1)],
            "event 5: token #1 was reused",
        ),
        (
            &open,
            vec![claimed(1, T1, "ann", 1, 2)],
            "event 2: ann claimed T1 as attempt 2",
        ),
        (
            &open,
            vec![claimed(1, T1, "ann", 1, 1), submitted(2, T1, "bob", 1)],
            "event 3: bob used claim #1 on T1 without holding it",
        ),
        (
            &open,
            vec![
                claimed(1, T1, "ann", 1, 1),
                expired(46, T1, "ann", 1),
                claimed(47, T1, "bob", 2, 2),
                submitted(48, T1, "ann", 1),
            ],
            "event 5: ann used claim #1 on T1 without holding it",
        ),
        (
            &open,
            vec![claimed(1, T1, "ann", 1, 1), expired(45, T1, "ann", 1)],
            "event 3: the lease on T1 expired early",
        ),
        (
            &open,
            vec![
                claimed(1, T1, "ann", 1, 1),
                renewed(10, T1, "ann", 1),
                expired(46, T1, "ann", 1),
            ],
            "event 4: the lease on T1 expired early",
        ),
        (
            &open,
            vec![claimed(1, T1, "ann", 1, 1), expired(47, T1, "ann", 1)],
            "event 3: the lease on T1 should have ended at 46s",
        ),
        (
            &open,
            vec![claimed(1, T1, "ann", 1, 1), submitted(46, T1, "ann", 1)],
            "event 3: the lease on T1 should have ended at 46s",
        ),
        (
            &open,
            vec![claimed(1, T1, "ann", 1, 1), renewed(46, T1, "ann", 1)],
            "event 3: the lease on T1 should have ended at 46s",
        ),
        (
            &open,
            vec![
                claimed(1, T1, "ann", 1, 1),
                renewed(10, T1, "ann", 1),
                submitted(100_000, T1, "ann", 1),
            ],
            "event 4: the lease on T1 should have ended at 55s",
        ),
        (
            &two_open,
            vec![claimed(1, T1, "ann", 1, 1), claimed(60, T2, "bob", 2, 1)],
            "event 5: the lease on T1 should have ended at 46s",
        ),
        (
            &in_review,
            vec![reviewing(3, T1, "bob", 2), accepted(48, T1, "bob", 2)],
            "event 5: the lease on T1 should have ended at 48s",
        ),
        (
            &in_review,
            vec![reviewing(3, T1, "bob", 2), review_expired(47, T1, "bob", 2)],
            "event 5: the lease on T1 expired early",
        ),
        (
            &open,
            vec![claimed(1, T1, "ann", 1, 1), renewed(2, T1, "bob", 1)],
            "event 3: bob renewed #1 on T1 without holding it",
        ),
        (
            &in_review,
            vec![reviewing(3, T1, "bob", 2), renewed(4, T1, "bob", 1)],
            "event 5: bob renewed #1 on T1 without holding it",
        ),
        (
            &in_review,
            vec![renewed(3, T1, "ann", 1)],
            "event 4: ann renewed #1 on T1 without holding it",
        ),
        (
            &in_review,
            vec![review_released(3, T1, "bob", 2)],
            "event 4: bob used review #2 on T1 without holding it",
        ),
        (
            &open,
            vec![
                claimed(1, T1, "ann", 1, 1),
                event(
                    2,
                    T1,
                    "ann",
                    EventKind::Submitted {
                        token: 1,
                        citations: 0,
                    },
                ),
            ],
            "event 3: ann submitted T1 without evidence",
        ),
        (
            &in_review,
            vec![reviewing(3, T1, "ann", 2)],
            "event 4: ann reviewed its own work on T1",
        ),
        (
            &in_review,
            vec![accepted(3, T1, "bob", 2)],
            "event 4: bob used review #2 on T1 without holding it",
        ),
        (
            &open,
            vec![reviewing(3, T1, "bob", 1)],
            "event 2: bob reviewed T1, which was not waiting for it",
        ),
        (
            &in_review,
            vec![ready(1, T1)],
            "event 4: the log goes back in time",
        ),
        (
            &open,
            vec![failed(1, T1)],
            "event 2: T1 failed for no reason",
        ),
        (
            &open,
            vec![event(
                1,
                T1,
                "board",
                EventKind::Submitted {
                    token: 1,
                    citations: 1,
                },
            )],
            "event 2: nobody is named for a move of T1",
        ),
        (
            &[],
            vec![filed(0, T1, &[]), event(0, T1, "ann", EventKind::Ready)],
            "event 1: an agent moved T1 for the board",
        ),
    ];
    for (setup, then, problem) in cases {
        let log = [setup, &then].concat();
        assert_eq!(check(&log).unwrap_err(), problem);
    }
}

#[test]
fn a_task_out_of_attempts_has_to_fail_with_its_dependents() {
    let mut log = vec![filed(0, T1, &[]), ready(0, T1), filed(0, T2, &[T1])];
    for attempt in 1..=3 {
        log.push(claimed(1, T1, "ann", attempt.into(), attempt));
        log.push(released(1, T1, "ann", attempt.into()));
    }
    let mut another = log.clone();
    another.push(claimed(2, T1, "ann", 4, 4));
    assert_eq!(
        check(&another).unwrap_err(),
        "event 9: T1 moved before T1 failed"
    );

    log.push(failed(1, T1));
    assert_eq!(
        check(&log).unwrap_err(),
        "event 10: the log ends before T2 failed"
    );
    log.push(failed(1, T2));
    assert!(!check(&log).unwrap().all_done());
}

#[test]
fn a_claim_past_the_review_limit_is_caught() {
    let mut log = Vec::new();
    for id in [T1, T2, T3] {
        log.extend([filed(0, id, &[]), ready(0, id)]);
    }
    for (id, by, token) in [(T1, "ann", 1), (T2, "bob", 2)] {
        log.extend([claimed(1, id, by, token, 1), submitted(1, id, by, token)]);
    }
    log.push(claimed(3, T3, "ann", 3, 1));
    assert_eq!(
        check(&log).unwrap_err(),
        "event 10: ann claimed T3 with 2 submissions in review"
    );
}

#[test]
fn a_ninth_task_is_caught() {
    let log: Vec<Event> = (1..=9)
        .flat_map(|n| [filed(0, TaskId(n), &[]), ready(0, TaskId(n))])
        .collect();
    assert_eq!(
        check(&log).unwrap_err(),
        "event 16: T9 is one task too many"
    );
}

#[test]
fn a_replay_adds_up_the_run() {
    let log = [
        filed(0, T1, &[]),
        ready(0, T1),
        filed(1, T2, &[]),
        ready(1, T2),
        claimed(2, T1, "ann", 1, 1),
        claimed(3, T2, "bob", 2, 1),
        submitted(12, T1, "ann", 1),
        reviewing(13, T1, "cat", 3),
        released(18, T2, "bob", 2),
        accepted(20, T1, "cat", 3),
    ];
    let replay = check(&log).unwrap();
    assert_eq!(replay.peak_claims, 2);
    assert_eq!(replay.busy, Duration::from_secs(10 + 15 + 7));
    let task = &replay.tasks[&T1];
    assert_eq!(task.filed_at, Duration::ZERO);
    assert_eq!(task.accepted_at, Some(Duration::from_secs(20)));
    assert!(!replay.all_done(), "T2 was given up");
    assert!(
        !check(&[]).unwrap().all_done(),
        "an empty board proves nothing"
    );
}

/// Two workers have to have been at it together. One that died holding a
/// claim was not, and neither was one that only followed another.
#[test]
fn an_expired_claim_is_not_a_worker_at_work() {
    let open = [
        filed(0, T1, &[]),
        ready(0, T1),
        filed(0, T2, &[]),
        ready(0, T2),
        claimed(1, T1, "ann", 1, 1),
    ];
    let peak = |then: &[Event]| check(&[&open, then].concat()).unwrap().peak_claims;
    let bob = [claimed(2, T2, "bob", 2, 1), submitted(20, T2, "bob", 2)];
    assert_eq!(
        peak(&[&bob[..], &[expired(46, T1, "ann", 1)]].concat()),
        1,
        "ann may have been dead all along"
    );
    assert_eq!(peak(&bob), 1, "and may yet turn out to be");
    assert_eq!(
        peak(&[&bob[..], &[submitted(20, T1, "ann", 1)]].concat()),
        2
    );
    let lost = [&open[..], &bob[..], &[expired(46, T1, "ann", 1)]].concat();
    let busy = check(&lost).unwrap().busy;
    assert_eq!(busy, Duration::from_secs(18), "nor is its time work");
    let after = [submitted(2, T1, "ann", 1), bob[0].clone(), bob[1].clone()];
    assert_eq!(peak(&after), 1, "one after the other");
}

/// Dropping any event but the last from a real run leaves a log that does
/// not add up.
#[test]
fn a_missing_event_is_noticed() {
    let board = board_with(&[&[], &[T1]]);
    submit(&board, "ann", T1);
    board.send_back(&review(&board, "bob", T1), "").unwrap();
    submit(&board, "ann", T1);
    board.accept(&review(&board, "bob", T1), "").unwrap();
    submit(&board, "bob", T2);
    board.accept(&review(&board, "ann", T2), "").unwrap();

    let log = board.log();
    check(&log).unwrap();
    for missing in 0..log.len() - 1 {
        let mut log = log.clone();
        let event = log.remove(missing);
        assert!(check(&log).is_err(), "not missed: {event:?}");
    }
}

#[test]
fn the_report_is_compared_with_the_answer_key() {
    let right = IncidentReport {
        root_service: "inventory".to_owned(),
        deploy_id: "d-2291".to_owned(),
        first_failure_at: "2026-11-17T14:00:10.057Z".to_owned(),
    };
    check_report(&right).unwrap();

    let misled = IncidentReport {
        root_service: "payments".to_owned(),
        deploy_id: "d-2292".to_owned(),
        first_failure_at: "2026-11-17T13:54:24.817Z".to_owned(),
    };
    let wrong = check_report(&misled).unwrap_err();
    assert_eq!(wrong.matches("; ").count(), 2, "{wrong}");

    // The end of the slow reservation, just before the failure.
    let close = IncidentReport {
        first_failure_at: "2026-11-17T14:00:09.671Z".to_owned(),
        ..right.clone()
    };
    assert_eq!(
        check_report(&close).unwrap_err(),
        "the first failure was not at 2026-11-17T14:00:09.671Z"
    );

    let vague = IncidentReport {
        first_failure_at: "about two".to_owned(),
        ..right
    };
    assert!(
        check_report(&vague)
            .unwrap_err()
            .contains("not a timestamp")
    );
}

const FIRST_RESERVATION: &str = "2026-11-17T13:53:33.028Z INFO  reserved request=r-5787 sku=3123";

#[test]
fn a_citation_has_to_be_on_its_line() {
    let dir = Path::new(super::fixture::DIR);
    let cite = |file: &str, line, quote: &str| {
        let (file, quote) = (file.to_owned(), quote.to_owned());
        check_citation(dir, &Citation { file, line, quote })
    };
    cite("deploys.txt", 1, "  all times UTC. A rollback is a deploy ").unwrap();
    cite("inventory.log", 1, FIRST_RESERVATION).unwrap();
    // A whole line will do however short it is, and part of one will not.
    let short = std::env::temp_dir().join(format!("task-board-{}", std::process::id()));
    std::fs::create_dir_all(&short).unwrap();
    std::fs::write(short.join("a.txt"), "  it is down \n").unwrap();
    let whole = |quote: &str| {
        let (file, quote) = ("a.txt".to_owned(), quote.to_owned());
        check_citation(
            &short,
            &Citation {
                file,
                line: 1,
                quote,
            },
        )
    };
    let (all, part) = (whole("it is down"), whole("is down"));
    std::fs::remove_dir_all(&short).unwrap();
    all.unwrap();
    assert!(part.unwrap_err().contains("too short"));
    for (file, line, quote, problem) in [
        (
            "deploys.txt",
            2,
            "all times UTC",
            "does not say that; it reads: # id",
        ),
        ("deploys.txt", 0, "all times UTC", "has no line 0"),
        ("deploys.txt", 999, "all times UTC", "has no line 999"),
        ("deploys.txt", 1, "  ", "is empty"),
        ("gateway.log", 1, "0", "too short to show anything"),
        ("gateway.log", 1, "INFO", "too short to show anything"),
        (
            "inventory.log",
            1,
            FIRST_RESERVATION.split_at(30).0,
            "give the whole line, or at least 32 characters of it",
        ),
        ("missing.log", 1, "x", "cannot read missing.log"),
        (
            "../checks.rs",
            1,
            "What a run has to prove",
            "not a plain file name",
        ),
        ("..", 1, "x", "not a plain file name"),
        ("/etc/hosts", 1, "x", "not a plain file name"),
    ] {
        let error = cite(file, line, quote).unwrap_err();
        assert!(error.contains(problem), "{file}:{line}: {error}");
    }
}
