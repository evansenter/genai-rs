//! The task board example's team (`examples/antigravity/task_board/`), run
//! whole with a scripted model for each agent: its supervisor, tools, gates
//! and hooks, loaded by path. The board and its checker alone are tested in
//! `task_board_tests.rs`.

use std::collections::HashMap;
use std::path::PathBuf;

use super::*;
use board::{AgentId, Board, EventKind, Limits, State, TaskId};
use crew::{Ceilings, Crew, Outcome};
use tools::Seat;
use view::{Style, View};

#[allow(dead_code, reason = "its own tests use the rest")]
#[path = "../../examples/antigravity/task_board/board.rs"]
mod board;
#[allow(dead_code, reason = "its own tests use the rest")]
#[path = "../../examples/antigravity/task_board/checks.rs"]
mod checks;
#[path = "../../examples/antigravity/task_board/crew.rs"]
mod crew;
#[path = "../../examples/antigravity/task_board/roles.rs"]
mod roles;
#[path = "../../examples/antigravity/task_board/tools.rs"]
mod tools;
#[allow(dead_code, reason = "its own tests use the rest")]
#[path = "../../examples/antigravity/task_board/view.rs"]
mod view;

const LOG: &str = "12:00:01 checkout r-1 started and waited for the stock\n\
                   12:00:06 checkout r-1 failed: deadline exceeded in payments\n";

const CEILINGS: Ceilings = Ceilings {
    workers: 3,
    reviewers: 2,
    sessions: 12,
    tokens: 1_000_000,
    time: Duration::from_secs(60),
};

/// Leases short enough to wait for one to run out.
fn limits() -> Limits {
    Limits {
        lease: Duration::from_secs(4),
        ..Limits::default()
    }
}

/// A run's logs, and beside them a file the agents may not read.
struct Scene {
    dir: tempfile::TempDir,
    models: HashMap<String, FakeGemini>,
}

impl Scene {
    fn new() -> Self {
        let dir = scratch_dir("agy-task-board");
        std::fs::create_dir(dir.path().join("logs")).unwrap();
        std::fs::write(dir.path().join("logs/orders.log"), LOG).unwrap();
        std::fs::write(dir.path().join("answer.txt"), "answer-key-4417").unwrap();
        Self {
            dir,
            models: HashMap::new(),
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn logs(&self) -> PathBuf {
        self.root().join("logs")
    }

    fn read(&self, name: &str) -> ModelTurn {
        view_file(&self.root().join(name).to_string_lossy())
    }

    async fn script(&mut self, agent: &str, turns: Vec<ModelTurn>) {
        let model = FakeGemini::start(turns).await;
        self.models.insert(agent.to_owned(), model);
    }

    /// Scripts the workers, or the reviewers, with these numbers to do their
    /// job right.
    async fn staff(&mut self, role: &str, numbers: std::ops::Range<usize>, board: &Arc<Board>) {
        for number in numbers {
            let (role, board) = (role.to_owned(), Arc::clone(board));
            let name = format!("{role}-{number}");
            let model = FakeGemini::routed(move |_, n| match role.as_str() {
                "worker" => able_worker(&board, n),
                _ => able_reviewer(n),
            });
            self.models.insert(name, model.await);
        }
    }

    fn builder(&self, agent: &AgentId) -> AgentBuilder {
        let model = self.models.get(agent.as_str());
        scripted_agent(model.unwrap_or_else(|| panic!("no script for {agent}")))
    }

    /// Everything the agent's tools have answered it, as text.
    fn told(&self, agent: &str) -> String {
        let model = &self.models[agent];
        function_response_text(model, model.requests().len() - 1)
    }
}

fn evidence(quote: &str) -> Value {
    json!([{"file": "orders.log", "line": 2, "quote": quote}])
}

fn good_evidence() -> Value {
    evidence(LOG.lines().nth(1).unwrap())
}

fn submit(evidence: Value) -> ModelTurn {
    let args = json!({"finding": "r-1 failed in payments", "evidence": evidence});
    ModelTurn::call("submit_finding", args)
}

fn claim(task: u32) -> ModelTurn {
    ModelTurn::call("claim_task", json!({"task": task}))
}

fn file_task(title: &str) -> ModelTurn {
    let args = json!({"title": title, "brief": "What failed?", "depends_on": []});
    ModelTurn::call("file_task", args)
}

fn report() -> ModelTurn {
    let args = json!({
        "root_service": "stock",
        "deploy_id": "d-1",
        "first_failure_at": "2026-01-01T12:00:06Z",
        "explanation": "It waited."
    });
    ModelTurn::call("report_incident", args)
}

/// Takes the first ready task and finishes it.
fn able_worker(board: &Board, n: usize) -> ModelTurn {
    match n {
        0 => {
            let mut tasks = board.tasks().into_iter();
            let ready = tasks.find(|task| task.state == State::Ready);
            ready.map_or_else(|| ModelTurn::text("nothing to do"), |task| claim(task.id.0))
        }
        1 => submit(good_evidence()),
        _ => ModelTurn::text("done"),
    }
}

fn able_reviewer(n: usize) -> ModelTurn {
    let verdict = json!({"reason": "It says so.", "evidence": good_evidence()});
    match n {
        0 => ModelTurn::call("take_submission", json!({})),
        1 => ModelTurn::call("accept_finding", verdict),
        _ => ModelTurn::text("done"),
    }
}

/// Runs a crew on the scene's models, and returns how it ended, what it
/// printed and who was dropped.
async fn run(
    scene: &Scene,
    board: &Arc<Board>,
    ceilings: Ceilings,
) -> (Result<Outcome, String>, String, Option<AgentId>) {
    let mut out = Vec::new();
    let (ended, dropped) = {
        let crew = Crew::new(
            Arc::clone(board),
            scene.logs(),
            ceilings,
            |agent: &AgentId| scene.builder(agent),
            View::new(&mut out, Style::Lines),
        );
        let ended = crew.run().await.map_err(|error| error.to_string());
        assert_eq!(crew.bills()[0].agent, AgentId::new("lead"));
        assert!(crew.bills()[0].tokens > 0 || ended.is_err());
        (ended, crew.dropped().cloned())
    };
    (ended, String::from_utf8(out).unwrap(), dropped)
}

/// One run with everything in it: refusals, a finding sent back and done
/// again, a worker dropped and its task recovered, a lead that is woken by
/// each finding and may not leave without a report.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_task_board_team_finishes_despite_a_lost_worker() {
    let board = Arc::new(Board::new(limits()));
    let mut scene = Scene::new();
    let lead = vec![
        file_task("Orders"),
        file_task("Orders again"),
        report(),
        ModelTurn::text("planned"),
        ModelTurn::text("one to go"),
        // Woken a second time, it stops short, and is told to go on.
        ModelTurn::text("that was all"),
        report(),
        ModelTurn::text("reported"),
    ];
    scene.script("lead", lead).await;
    let first = vec![
        ModelTurn::call("list_tasks", json!({})),
        claim(1),
        scene.read("answer.txt"),
        scene.read("logs/../answer.txt"),
        submit(evidence("something the log does not say, at length")),
        submit(json!([])),
        submit(good_evidence()),
        ModelTurn::text("done"),
    ];
    scene.script("worker-1", first).await;
    let second = vec![
        // Second to claim, whichever session starts first.
        claim(2).delayed(Duration::from_secs(2)),
        scene.read("logs/orders.log"),
        ModelTurn::text("never asked for").delayed(Duration::from_secs(30)),
    ];
    scene.script("worker-2", second).await;
    scene.staff("worker", 3..9, &board).await;
    let strict = vec![
        ModelTurn::call("take_submission", json!({})),
        ModelTurn::call(
            "send_back",
            json!({"reason": "It leaves out the wait.", "evidence": good_evidence()}),
        ),
        ModelTurn::text("done"),
    ];
    scene.script("reviewer-1", strict).await;
    scene.staff("reviewer", 2..9, &board).await;

    let (ended, printed, dropped) = run(&scene, &board, CEILINGS).await;
    let outcome = ended.unwrap_or_else(|error| panic!("{error}\n{printed}"));

    // The lead: refused while tasks were open, woken by each finding, and
    // held to its report.
    assert_eq!(outcome.conclusion.report.root_service, "stock");
    assert_eq!(outcome.conclusion.explanation, "It waited.");
    assert_eq!(outcome.reactions, 2, "{printed}");
    let lead = scene.told("lead");
    assert!(lead.contains("not yet: 0 of 2 tasks are done"), "{lead}");
    let insisted = scene.models["lead"].request_json(6).unwrap().to_string();
    assert!(insisted.contains("there is no report"), "{insisted}");
    assert!(insisted.contains("r-1 failed in payments"), "{insisted}");

    // The first worker: nothing outside the logs, and no made-up quotes.
    let worker = scene.told("worker-1");
    assert!(worker.contains("can be read"), "{worker}");
    assert!(!worker.contains("answer-key-4417"), "{worker}");
    assert!(
        worker.contains("orders.log:2 does not say that"),
        "{worker}"
    );
    assert!(worker.contains("at least one line"), "{worker}");

    // The board: one finding sent back, one worker lost, all of it by the
    // rules.
    let replay = checks::replay(&board.log(), &limits()).unwrap();
    assert!(replay.all_done(), "{printed}");
    assert_eq!(replay.send_backs, 1);
    assert_eq!(dropped, Some(AgentId::new("worker-2")));
    assert!(replay.recovered_from(&dropped.unwrap()), "{printed}");
    assert!(
        printed.contains("INJECTED FAULT: killing worker-2 while it works on T2"),
        "{printed}"
    );
    // Whoever took the first task again was told why it came back.
    let author = |id| match board.task(TaskId(id)).unwrap().state {
        State::Done { author, .. } => author,
        state => panic!("{state:?}"),
    };
    let rework = scene.told(author(1).as_str());
    assert!(
        rework.contains("It leaves out the wait. [orders.log:2]"),
        "{rework}"
    );
}

/// What a session that fails held goes straight back to the board, and the
/// next one hired takes it. That one is slow, but shows signs of life, so it
/// keeps its task for longer than a lease.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_task_board_session_that_fails_is_replaced() {
    let board = Arc::new(Board::new(limits()));
    let mut scene = Scene::new();
    let lead = vec![
        file_task("Orders"),
        ModelTurn::text("planned"),
        report(),
        ModelTurn::text("reported"),
    ];
    scene.script("lead", lead).await;
    let failing = vec![claim(1), ModelTurn::error(400, "no-such-thing-5120")];
    scene.script("worker-1", failing).await;
    let step = Duration::from_secs(2);
    // Not a file: that would make it the one to drop.
    let look = ModelTurn::call("list_tasks", json!({})).delayed(step);
    let slow = vec![
        claim(1),
        look.clone(),
        look,
        submit(good_evidence()).delayed(step),
        ModelTurn::text("done"),
    ];
    scene.script("worker-2", slow).await;
    scene.staff("reviewer", 1..5, &board).await;

    let (ended, printed, _) = run(&scene, &board, CEILINGS).await;
    ended.unwrap_or_else(|error| panic!("{error}\n{printed}"));
    assert!(printed.contains("worker-1 failed: "), "{printed}");
    let released = |kind: &EventKind| matches!(kind, EventKind::Released { reason, .. } if reason.contains("no-such-thing-5120"));
    assert!(board.log().iter().any(|e| released(&e.kind)), "{printed}");
}

#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_task_board_run_stops_at_its_ceilings() {
    let cases = [
        (
            "no report within 2s",
            Ceilings {
                time: Duration::from_secs(2),
                ..CEILINGS
            },
        ),
        (
            "no report after 3 sessions",
            Ceilings {
                sessions: 3,
                ..CEILINGS
            },
        ),
        (
            "over the ceiling",
            Ceilings {
                tokens: 1,
                ..CEILINGS
            },
        ),
    ];
    for (problem, ceilings) in cases {
        let board = Arc::new(Board::new(limits()));
        let mut scene = Scene::new();
        let slow = ModelTurn::text("planned").delayed(Duration::from_secs(30));
        scene.script("lead", vec![file_task("Orders"), slow]).await;
        for number in 1..=4 {
            // Turns up, and in a while leaves without taking anything.
            let idle = ModelTurn::text("no").delayed(Duration::from_secs(1));
            scene.script(&format!("worker-{number}"), vec![idle]).await;
        }
        let started = Instant::now();
        let (ended, printed, _) = run(&scene, &board, ceilings).await;
        let error = ended.expect_err(problem);
        assert!(error.contains(problem), "{error}\n{printed}");
        assert!(started.elapsed() < Duration::from_secs(20), "{problem}");
    }
}

/// A worker cannot leave with a task in its hands, and one that insists
/// gives it back.
#[tokio::test]
#[ignore = "Requires localharness binary"]
async fn test_scripted_a_task_board_worker_is_told_to_finish_what_it_holds() {
    let board = Arc::new(Board::new(limits()));
    let lead = AgentId::new("lead");
    let task = board
        .file_task(&lead, "Orders", "What failed?", &[])
        .unwrap();
    let mut scene = Scene::new();
    let script = vec![
        claim(task.0),
        ModelTurn::text("I am off"),
        ModelTurn::call("release_task", json!({"reason": "too hard"})),
        ModelTurn::text("done"),
    ];
    scene.script("worker-1", script).await;
    let id = AgentId::new("worker-1");
    let seat = Arc::new(Seat::new(id.clone(), Arc::clone(&board), scene.logs()));
    let agent = roles::worker(scene.builder(&id), &seat, &scene.logs());
    let agent = agent.spawn().await.expect("spawn");
    assert_eq!(agent.chat(roles::WORK).await.expect("turn").text(), "done");
    agent.shutdown().await.expect("shutdown");

    let asked = scene.models["worker-1"]
        .request_json(2)
        .unwrap()
        .to_string();
    assert!(asked.contains("You still hold a task"), "{asked}");
    let last = board.log().pop().unwrap();
    assert!(
        matches!(&last.kind, EventKind::Released { reason, .. } if reason == "too hard"),
        "{last:?}"
    );
}
