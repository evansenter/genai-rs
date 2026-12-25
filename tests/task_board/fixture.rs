//! The outage in the fixture: the logs agree with each other, the planted
//! cause explains every failure but one, and no single file gives the answer.

use std::collections::{BTreeMap, BTreeSet};

pub const DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/examples/antigravity/task_board/fixture"
);

const LOGS: [&str; 4] = ["gateway.log", "orders.log", "payments.log", "inventory.log"];

fn read(file: &str) -> String {
    std::fs::read_to_string(format!("{DIR}/{file}")).unwrap()
}

/// One log line: when, how severe, and what it says.
struct Line {
    at: jiff::Timestamp,
    level: String,
    text: String,
}

impl Line {
    /// The value of a `key=value` field.
    fn field(&self, key: &str) -> Option<&str> {
        self.text
            .split_whitespace()
            .find_map(|word| word.strip_prefix(key)?.strip_prefix('='))
            .map(|value| value.trim_end_matches(':'))
    }

    fn took_ms(&self) -> i64 {
        self.field("took_ms").unwrap().parse().unwrap()
    }
}

fn log(file: &str) -> Vec<Line> {
    read(file)
        .lines()
        .map(|line| {
            let (at, rest) = line.split_once(' ').unwrap();
            let (level, text) = rest.split_at(5);
            Line {
                at: at.parse().unwrap(),
                level: level.trim().to_owned(),
                text: text.trim().to_owned(),
            }
        })
        .collect()
}

/// The lines about requests, by request id.
fn by_request(file: &str, containing: &str) -> BTreeMap<String, Line> {
    log(file)
        .into_iter()
        .filter(|line| line.text.contains(containing))
        .map(|line| (line.field("request").unwrap().to_owned(), line))
        .collect()
}

fn deployed(id: &str) -> jiff::Timestamp {
    let text = read("deploys.txt");
    let line = text.lines().find(|line| line.starts_with(id)).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[test]
fn the_logs_tell_one_story() {
    for file in LOGS {
        let lines = log(file);
        assert!(lines.is_sorted_by_key(|line| line.at), "{file}");
    }
    let started = by_request("orders.log", "checkout started");
    let reserved = by_request("inventory.log", "reserved");
    let paying = by_request("orders.log", "authorizing payment");
    let paid = by_request("payments.log", "request=");
    let ended = by_request("orders.log", "order placed")
        .into_iter()
        .chain(by_request("orders.log", "checkout rejected"))
        .chain(by_request("orders.log", "checkout failed"))
        .collect::<BTreeMap<_, _>>();
    let answered = by_request("gateway.log", "POST /checkout");

    assert!(started.len() > 50);
    for steps in [&reserved, &paying, &paid, &ended, &answered] {
        assert!(steps.keys().eq(started.keys()), "a checkout skips a step");
    }
    for (request, start) in &started {
        let steps = [&reserved, &paying, &paid, &ended, &answered].map(|step| &step[request]);
        let times = std::iter::once(start).chain(steps).map(|line| line.at);
        assert!(times.is_sorted(), "{request} is out of order");
        assert_eq!(start.field("sku"), reserved[request].field("sku"));
        let status = match &ended[request].text {
            text if text.starts_with("order placed") => "200",
            text if text.contains("declined") => "402",
            _ => "504",
        };
        assert!(answered[request].text.starts_with(status), "{request}");
        assert_eq!(paid[request].level == "ERROR", status == "504");
    }
}

/// The key's three facts follow from the files taken together.
#[test]
fn the_planted_cause_explains_the_outage() {
    let failed: Vec<(String, Line)> = by_request("gateway.log", "504 POST").into_iter().collect();
    let reserved = by_request("inventory.log", "reserved");
    let audits: Vec<Line> = log("inventory.log")
        .into_iter()
        .filter(|line| line.text.starts_with("audit batch"))
        .collect();
    let (change, blamed, rolled_back) =
        (deployed("d-2291"), deployed("d-2292"), deployed("d-2293"));

    // The audit is harmless until the inventory deploy, and slow ever after.
    for batch in &audits {
        assert_eq!(batch.took_ms() > 4_000, batch.at > change, "{}", batch.text);
        assert!(batch.took_ms() < 300 || batch.took_ms() > 4_000);
    }
    // A reservation is slow exactly when the audit is busy with its product.
    for line in reserved.values() {
        let sku: u32 = line.field("sku").unwrap().parse().unwrap();
        let waited_for_audit = audits.iter().any(|batch| {
            let (low, high) = batch.field("skus").unwrap().split_once('-').unwrap();
            let range = low.parse().unwrap()..=high.parse::<u32>().unwrap();
            // The reservation gets through as the batch ends.
            let gap = line.at.as_millisecond() - batch.at.as_millisecond();
            range.contains(&sku) && (0..50).contains(&gap) && batch.at > change
        });
        assert_eq!(line.took_ms() > 1_000, waited_for_audit, "{}", line.text);
    }

    // All but one failure waited for the audit first.
    let (outage, other): (Vec<_>, Vec<_>) = failed
        .iter()
        .partition(|(request, _)| reserved[request].took_ms() > 4_000);
    assert_eq!(other.len(), 1);
    assert!(other[0].1.at < change, "the unrelated failure comes first");
    let mut times: Vec<_> = outage.iter().map(|(_, line)| line.at).collect();
    times.sort();
    super::checks::check_report(&super::checks::IncidentReport {
        root_service: "inventory".to_owned(),
        deploy_id: "d-2291".to_owned(),
        first_failure_at: times[0].to_string(),
    })
    .unwrap();

    // The misleading part: payments shipped last before it began. What clears
    // it is that rolling it back changed nothing, and that its successful
    // calls are as fast as before.
    assert!(change < blamed && blamed < times[0]);
    assert!(times.iter().any(|at| *at < rolled_back));
    assert!(times.iter().any(|at| *at > rolled_back));
    let authorized = by_request("payments.log", "authorized");
    assert!(authorized.values().all(|line| line.took_ms() < 1_400));
    assert!(
        authorized
            .values()
            .any(|line| line.at > blamed && line.at < rolled_back)
    );
}

/// The answer has three parts. For each file: which parts it cannot give.
#[test]
fn no_single_file_gives_the_answer() {
    let ids = |text: &str| -> BTreeSet<String> {
        text.split_whitespace()
            .filter(|word| word.starts_with("d-"))
            .map(str::to_owned)
            .collect()
    };
    // No log names a deploy or a version, so none can name the one at fault.
    for file in LOGS {
        assert!(ids(&read(file)).is_empty(), "{file} names a deploy");
        assert!(!read(file).contains("version"), "{file} names a version");
    }

    // The deploy list has several candidates, and blames the wrong one. It
    // knows nothing about when a request failed.
    let deploys = read("deploys.txt");
    assert_eq!(ids(&deploys).len(), 7);
    assert!(deploys.contains("roll back 3.9.2, checkouts are failing on payment timeouts"));
    assert!(!deploys.contains("14:00:"));

    // The gateway shows the unrelated failure and the outage alike, and sees
    // inventory only answering well.
    let gateway = log("gateway.log");
    for line in gateway.iter().filter(|line| line.level == "ERROR") {
        assert!(line.text.starts_with("504 POST /checkout request="));
        assert_eq!(line.field("upstream"), Some("orders"));
        assert!((5_000..5_020).contains(&line.took_ms()));
    }
    let slow_inventory =
        |line: &&Line| line.field("upstream") == Some("inventory") && line.took_ms() > 50;
    assert_eq!(gateway.iter().filter(slow_inventory).count(), 0);

    // Orders blames payments, in the same words each time.
    let orders = log("orders.log");
    assert!(
        orders
            .iter()
            .filter(|line| line.level == "ERROR")
            .all(|line| line.text.ends_with(": payments: deadline exceeded"))
    );
    // Neither side of the payment mentions the service at fault.
    assert!(!read("orders.log").contains("inventory"));
    assert!(!read("payments.log").contains("inventory"));

    // Inventory shows what is slow, and that nothing it did ever failed.
    let inventory = log("inventory.log");
    assert!(inventory.iter().all(|line| line.level == "INFO"));
    let text = read("inventory.log");
    for word in ["fail", "error", "timeout", "deadline", "checkout"] {
        assert!(!text.contains(word), "inventory.log says {word}");
    }
}

/// Agents are given `fixture/`, so what is in it is all they can read.
#[test]
fn the_answer_key_is_outside_the_fixture() {
    let mut files: Vec<String> = std::fs::read_dir(DIR)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert_eq!(
        files,
        [
            "deploys.txt",
            "gateway.log",
            "inventory.log",
            "orders.log",
            "payments.log"
        ]
    );
    for file in &files {
        let text = read(file).to_lowercase();
        for word in ["root cause", "planted", "misleading", "outage"] {
            assert!(!text.contains(word), "{file} says {word}");
        }
    }
}
