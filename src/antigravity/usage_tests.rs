use super::*;
use serde_json::{Value, json};

fn usage(prompt: u64, candidates: u64) -> Value {
    json!({
        "promptTokenCount": prompt.to_string(),
        "candidatesTokenCount": candidates.to_string(),
        "totalTokenCount": (prompt + candidates).to_string()
    })
}

fn report(total: &Value, agents: &[(&str, Value)]) -> OutputEvent {
    let agents: Vec<Value> = agents
        .iter()
        .map(|(id, usage)| json!({"trajectoryId": id, "usage": usage}))
        .collect();
    serde_json::from_value(json!({"usageUpdate": {"total": total, "agents": agents}}))
        .expect("a usage report")
}

fn metadata(value: Value) -> UsageMetadata {
    serde_json::from_value(value).expect("usage")
}

#[test]
fn test_a_report_adds_what_the_counts_grew_by() {
    let ledger = UsageLedger::default();
    assert_eq!(ledger.total(), None);
    let first = ledger
        .record(&report(&usage(10, 1), &[("main", usage(10, 1))]))
        .expect("a report");
    assert_eq!(first.total, metadata(usage(10, 1)));

    let second = ledger
        .record(&report(
            &usage(37, 4),
            &[("main", usage(25, 3)), ("sub", usage(12, 1))],
        ))
        .expect("a report");
    assert_eq!(second.total, metadata(usage(27, 3)));
    assert_eq!(
        second.by_trajectory,
        [
            ("main".to_string(), metadata(usage(15, 2))),
            ("sub".to_string(), metadata(usage(12, 1))),
        ]
    );
    assert_eq!(ledger.total(), Some(metadata(usage(37, 4))));
    assert_eq!(ledger.by_trajectory()["main"], metadata(usage(25, 3)));
    assert_eq!(ledger.by_trajectory()["sub"], metadata(usage(12, 1)));
}

#[test]
fn test_a_resumed_session_grows_from_its_saved_counts() {
    let opened = InitializeConversationResponse {
        cumulative_usage: Some(metadata(usage(100, 10))),
        trajectory_usage: vec![TrajectoryUsageEntry {
            trajectory_id: Some("main".to_string()),
            usage: Some(metadata(usage(90, 9))),
            ..Default::default()
        }],
        ..Default::default()
    };
    let ledger = UsageLedger::opened(&opened);
    assert_eq!(ledger.total(), Some(metadata(usage(100, 10))));
    let growth = ledger
        .record(&report(&usage(103, 11), &[("main", usage(93, 10))]))
        .expect("a report");
    assert_eq!(growth.total, metadata(usage(3, 1)));
    assert_eq!(growth.by_trajectory[0].1, metadata(usage(3, 1)));
}

#[test]
fn test_a_message_without_usage_reports_none() {
    let ledger = UsageLedger::default();
    let event: OutputEvent =
        serde_json::from_value(json!({"trajectoryStateUpdate": {"state": "STATE_RUNNING"}}))
            .expect("an event");
    assert!(ledger.record(&event).is_none());
    assert!(ledger.by_trajectory().is_empty());
}

#[test]
fn test_growth_adds_up_with_its_modalities() {
    let detailed = |text: u64, audio: u64| {
        let mut details = vec![json!({"modality": "TEXT", "tokenCount": text})];
        if audio > 0 {
            details.push(json!({"modality": "AUDIO", "tokenCount": audio}));
        }
        metadata(json!({
            "promptTokenCount": text + audio, "serviceTier": "standard",
            "promptTokensDetails": details, "someNewField": 7
        }))
    };
    let growth = difference(&detailed(30, 5), Some(&detailed(10, 0)));
    assert_eq!(growth.prompt_token_count, Some(25));
    let counts: Vec<_> = growth
        .prompt_tokens_details
        .iter()
        .map(|d| d.token_count)
        .collect();
    assert_eq!(counts, [Some(20), Some(5)]);
    assert!(growth.extra.is_empty(), "not known to be a count");

    let mut sum = None;
    add(&mut sum, &UsageMetadata::default());
    assert_eq!(sum, None, "nothing used is not a usage");
    add(&mut sum, &difference(&detailed(10, 0), None));
    add(&mut sum, &growth);
    let mut expected = detailed(30, 5);
    expected.extra.clear();
    assert_eq!(sum, Some(expected));
}
