use super::*;
use serde_json::json;

fn refund() -> FunctionDeclaration {
    FunctionDeclaration::builder("refund_order")
        .with_description("Refunds an order")
        .add_parameter("order_id", json!({"type": "string"}))
        .build()
}

/// The shape live requests and stored interactions carry. A list with
/// nothing in it is left out.
#[test]
fn a_full_system_input_has_the_wire_shape_and_round_trips() {
    let step = Step::system_input(
        SystemInput::new()
            .with_content(vec![Content::text("replaced")])
            .with_text("You may now issue refunds.")
            .add_function(refund())
            .remove_function("verify_customer"),
    );
    let wire = json!({
        "type": "system_input",
        "content": [{"type": "text", "text": "You may now issue refunds."}],
        "added_tools": [{
            "type": "function",
            "name": "refund_order",
            "description": "Refunds an order",
            "parameters": {
                "type": "object",
                "properties": {"order_id": {"type": "string"}},
            },
        }],
        "removed_tools": [{"type": "function", "name": "verify_customer"}],
    });
    assert_eq!(serde_json::to_value(&step).unwrap(), wire);
    assert_eq!(serde_json::from_value::<Step>(wire).unwrap(), step);
    assert_eq!(step.step_type(), "system_input");
    assert_eq!(step.as_text(), Some("You may now issue refunds."));
}

#[test]
fn text_converts_to_instructions_alone() {
    let wire = json!({
        "type": "system_input",
        "content": [{"type": "text", "text": "Reply in French."}],
    });
    for step in [
        Step::system_input("Reply in French."),
        Step::system_input("Reply in French.".to_string()),
    ] {
        assert_eq!(serde_json::to_value(&step).unwrap(), wire);
    }
}

#[test]
fn functions_accumulate_and_content_may_be_absent() {
    let step = Step::system_input(
        SystemInput::new()
            .remove_function("a")
            .remove_function("b")
            .add_function(refund())
            .add_function(FunctionDeclaration::builder("c").build()),
    );
    let wire = serde_json::to_value(&step).unwrap();
    assert!(wire.get("content").is_none(), "{wire}");
    let names = |key: &str| -> Vec<&str> {
        let tools = wire[key].as_array().unwrap();
        tools.iter().map(|t| t["name"].as_str().unwrap()).collect()
    };
    assert_eq!(names("added_tools"), ["refund_order", "c"]);
    assert_eq!(names("removed_tools"), ["a", "b"]);
}

#[test]
fn a_system_input_keeps_a_field_the_crate_does_not_model() {
    let wire = json!({
        "type": "system_input",
        "added_tools": [{"type": "function", "name": "f", "future": 1}],
        "priority": "high",
    });
    let step: Step = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(step.extra().unwrap()["priority"], "high");
    assert_eq!(serde_json::to_value(&step).unwrap(), wire);
}
