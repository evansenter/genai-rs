//! A log line names an error's cause (#568). `AntigravityError::WebSocket`
//! and `reqwest::Error` leave the transport error to their `source()`, so a
//! line that prints one with `{e}` drops why it failed. The files that log
//! such an error go through `errors::ErrorChain` instead.
//!
//! A narrow check: it reads names, not types, so it sees an inline `{e}`,
//! `{err}`, `{error}` or a name ending in `_err` or `_error`, with or
//! without a format spec, and not an error passed as an argument.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    reason = "a test reports a failure by panicking"
)]

#[path = "common/source_scan.rs"]
mod source_scan;

use syn::visit::{self, Visit};

/// The files whose log lines carry a transport error.
const FILES: [&str; 6] = [
    "src/antigravity/agent.rs",
    "src/antigravity/agent/session_lifecycle.rs",
    "src/antigravity/agent/trigger_turn.rs",
    "src/antigravity/session.rs",
    "src/antigravity/triggers.rs",
    "src/http/interactions.rs",
];

/// Whether a format string in `tokens` prints a variable named like an error.
fn prints_an_error(tokens: &str) -> bool {
    tokens.split('{').skip(1).any(|rest| {
        let name = rest.split([':', '}']).next().unwrap_or_default();
        ["e", "err", "error"].contains(&name)
            || (name.chars().all(|c| c.is_alphanumeric() || c == '_')
                && (name.ends_with("_err") || name.ends_with("_error")))
    })
}

/// The log macros in `file` that print an error without its cause.
fn bare_errors(file: &syn::File) -> Vec<String> {
    #[derive(Default)]
    struct Scan(Vec<String>);
    impl<'ast> Visit<'ast> for Scan {
        fn visit_macro(&mut self, mac: &'ast syn::Macro) {
            let name = mac.path.segments.last().unwrap().ident.to_string();
            let tokens = mac.tokens.to_string();
            let logs = ["trace", "debug", "info", "warn", "error"].contains(&name.as_str());
            if logs && prints_an_error(&tokens) {
                self.0.push(format!("{name}!({tokens})"));
            }
            visit::visit_macro(self, mac);
        }
    }
    let mut scan = Scan::default();
    scan.visit_file(file);
    scan.0
}

#[test]
fn log_lines_name_an_errors_cause() {
    let sources = source_scan::library_sources();
    let mut hits = Vec::new();
    for wanted in FILES {
        let (_, file) = sources
            .iter()
            .find(|(rel, _)| rel == wanted)
            .unwrap_or_else(|| panic!("{wanted} is not among the library's sources"));
        hits.extend(
            bare_errors(file)
                .into_iter()
                .map(|hit| format!("{wanted}: {hit}")),
        );
    }
    assert!(
        hits.is_empty(),
        "a log line prints an error without its cause; pass `ErrorChain(&e)`:\n  {}",
        hits.join("\n  ")
    );
}

#[test]
fn the_scan_finds_a_bare_error() {
    let file = syn::parse_str(
        r#"
        fn f() {
            tracing::warn!("failed: {e}");
            spawn(async { if x { debug!("ignored {why}: {error}") } });
            tracing::warn!("failed: {}", ErrorChain(&e));
            tracing::warn!("failed: {e:?}, {close_err:#}");
            tracing::warn!("sent {error_count} of {e2e}");
            let text = format!("{e}");
        }
        "#,
    )
    .unwrap();
    assert_eq!(bare_errors(&file).len(), 3);
}
