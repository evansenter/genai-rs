use super::*;
use serde_json::json;

#[test]
fn constructors_write_the_version_the_caller_chose() {
    assert_eq!(AgentTemplateRef::pinned("t", 3).as_str(), "t@v3");
    assert_eq!(AgentTemplateRef::latest("t").as_str(), "t@latest");
    // A suffix already on the ID gives way to the one asked for.
    assert_eq!(AgentTemplateRef::pinned("t@v1", 3).as_str(), "t@v3");
    assert_eq!(AgentTemplateRef::pinned("t@latest", 3).as_str(), "t@v3");
    assert_eq!(AgentTemplateRef::latest("t@v1").as_str(), "t@latest");
}

#[test]
fn the_wire_form_reads_into_its_parts_and_writes_back_unchanged() {
    // (wire, version, follows the newest)
    for (wire, version, latest) in [
        ("t@v1", Some(1), false),
        ("t@v12", Some(12), false),
        ("t@latest", None, true),
        // The API takes a bare ID as `@latest`.
        ("t", None, true),
        // Suffixes the crate does not know claim neither.
        ("t@stable", None, false),
        ("t@v", None, false),
        ("t@v99999999999", None, false),
    ] {
        let read: AgentTemplateRef = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(read.id(), "t", "{wire}");
        assert_eq!(read.version(), version, "{wire}");
        assert_eq!(read.is_latest(), latest, "{wire}");
        assert_eq!(read.to_string(), wire);
        assert_eq!(serde_json::to_value(&read).unwrap(), json!(wire));
        assert_eq!(String::from(read), wire);
    }
}
