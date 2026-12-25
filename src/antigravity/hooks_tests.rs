use super::*;
use serde_json::json;

#[test]
fn test_command_line_is_the_run_command_argument_only() {
    let call = ToolInvocation::new("run_command", json!({"CommandLine": "ls -a", "Cwd": "/"}));
    assert_eq!(call.command_line(), Some("ls -a"));
    // A confirmation's spelling, from the action record.
    let call = ToolInvocation::new("run_command", json!({"commandLine": "ls"}));
    assert_eq!(call.command_line(), Some("ls"));
    for args in [
        json!({}),
        json!({"CommandLine": 7}),
        json!({"CommandLine": " "}),
    ] {
        let call = ToolInvocation::new("run_command", args);
        assert_eq!(call.command_line(), None, "{:?}", call.args);
    }
    let call = ToolInvocation::new("my_tool", json!({"CommandLine": "ls"}));
    assert_eq!(call.command_line(), None);
}

#[test]
fn test_path_reads_each_file_tools_own_argument() {
    for (tool, key) in [
        ("view_file", "AbsolutePath"),
        ("edit_file", "TargetFile"),
        ("create_file", "TargetFile"),
        ("list_directory", "DirectoryPath"),
        ("find_file", "SearchDirectory"),
        ("search_directory", "SearchPath"),
    ] {
        let call = ToolInvocation::new(tool, json!({key: "/repo/a"}));
        assert_eq!(call.path(), Some(Path::new("/repo/a")), "{tool}");
        let call = ToolInvocation::new(tool, json!({"Unknown": "/repo/a"}));
        assert_eq!(call.path(), None, "{tool}");
    }
    let record = ToolInvocation::new("view_file", json!({"filePath": "file:///repo/a"}));
    assert_eq!(record.path(), Some(Path::new("/repo/a")));
    let other = ToolInvocation::new("run_command", json!({"AbsolutePath": "/repo/a"}));
    assert_eq!(other.path(), None);
}

#[test]
fn test_an_argument_is_read_as_the_harness_reads_it() {
    let view = |args| ToolInvocation::new("view_file", args);
    let path = |call: &ToolInvocation| call.path().map(|p| p.display().to_string());
    // Go's JSON decoder ignores case, `ſ` for `s` included.
    for name in ["absolutepath", "ABSOLUTEPATH", "Ab\u{17f}olutePath"] {
        let call = view(json!({name: "/repo/a"}));
        assert_eq!(path(&call).as_deref(), Some("/repo/a"), "{name}");
    }
    // Two spellings of one name: a gate must not be shown the harmless one.
    let call = view(json!({"AbsolutePath": "/repo/a", "absolutepath": "/etc/passwd"}));
    assert_eq!(path(&call), None);
    let call = ToolInvocation::new(
        "run_command",
        json!({"CommandLine": "ls", "commandline": "rm -rf /"}),
    );
    assert_eq!(call.command_line(), None);
}
