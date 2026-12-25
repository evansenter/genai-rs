//! What a hand-written `Debug` prints in place of a secret (D-067).
//!
//! A type that holds a secret prints it as [`REDACTED`] and keeps the names
//! around it: the field's, and a header's or an environment variable's. The
//! secrets are the ones the `LOUD_WIRE` printer redacts on the wire
//! (`crate::wire`): an API key, a webhook signing secret, credential
//! material, an environment variable's value, every header value under
//! an MCP server's `headers` or an allowlist entry's `transform`, a
//! self-hosted environment's key, and a replicated voice's key, wherever it
//! is sent. So
//! `dbg!(request)` or `tracing::debug!(?request)` cannot undo the wire's
//! redaction.
//!
//! A modeled secret field is redacted by its type's impl. JSON a type
//! carries where these secrets travel (a `WireEvent`'s bodies, a retrieval
//! config's `custom_config`, the `extra` of a type with a hand-written
//! `Debug` and an unknown tool's payload) goes through the wire's own walk
//! ([`json`], [`map`]), so there the two share one list, and so does the
//! copy of an outgoing harness message an Antigravity session hands its
//! inspectors.
//!
//! Each impl destructures its type without `..`, so a field added later
//! fails to compile until the impl prints it, or redacts it. This module
//! holds the crate's one placeholder and its helpers: a `"[REDACTED]"`
//! written anywhere else outside test code fails `tests/redaction_guards.rs`,
//! which also fails on a derived `Debug` over a field the wire redacts.

use std::borrow::Cow;
use std::collections::BTreeMap;

/// What a secret prints as: the wire printer's placeholder too.
pub(crate) const REDACTED: &str = "[REDACTED]";

/// `Some("[REDACTED]")` for a secret that is set and `None` for one that
/// is not, so `Debug` still shows which.
pub(crate) fn optional<T>(secret: Option<&T>) -> Option<&'static str> {
    secret.map(|_| REDACTED)
}

/// A voice name with a replicated voice's key, which a request sends as a
/// voice name (`crate::wire::is_voice_key`), redacted, and any other name as
/// it is.
pub(crate) fn voice_name(name: Option<&str>) -> Option<&str> {
    name.map(|name| {
        if crate::wire::is_voice_key(name) {
            REDACTED
        } else {
            name
        }
    })
}

/// A header (or environment) map with its names kept and every value
/// redacted, ordered by name, so the output does not depend on a
/// `HashMap`'s order.
pub(crate) fn values<'a, I>(map: I) -> BTreeMap<&'a str, &'static str>
where
    I: IntoIterator<Item = (&'a String, &'a String)>,
{
    map.into_iter()
        .map(|(name, _)| (name.as_str(), REDACTED))
        .collect()
}

/// A JSON value with the secrets `LOUD_WIRE` redacts replaced, by the
/// wire's own walk (`crate::wire::redact_secrets`); nothing is truncated.
/// The value is cloned only to be printed.
pub(crate) fn json(value: &serde_json::Value) -> serde_json::Value {
    let mut value = value.clone();
    crate::wire::redact_secrets(&mut value);
    value
}

/// [`json`] for a payload carried as text (an error body, an SSE frame's
/// `data`): JSON with a secret prints redacted and re-serialized, and any
/// other text as it is.
pub(crate) fn raw_json(raw: &str) -> Cow<'_, str> {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(value) => {
            let redacted = json(&value);
            if redacted == value {
                Cow::Borrowed(raw)
            } else {
                Cow::Owned(redacted.to_string())
            }
        }
        Err(_) => Cow::Borrowed(raw),
    }
}

/// [`json`] for a JSON object held as a map (an `extra`), keeping the map's
/// own `Debug` form.
pub(crate) fn map(
    map: &serde_json::Map<String, serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut map = map.clone();
    crate::wire::redact_map_secrets(&mut map);
    map
}

/// A map's keys alone, in its order: for unmodeled fields on a type that
/// holds a secret, where any value may be one.
pub(crate) fn keys(map: &serde_json::Map<String, serde_json::Value>) -> Vec<&str> {
    map.keys().map(String::as_str).collect()
}

/// A JSON value with every string replaced and the keys kept: for a map the
/// crate could not read, where a secret cannot be told from a name.
pub(crate) fn json_strings(value: &serde_json::Value) -> serde_json::Value {
    let mut value = value.clone();
    crate::wire::redact_strings(&mut value);
    value
}

#[cfg(test)]
#[path = "redact_tests.rs"]
mod tests;
