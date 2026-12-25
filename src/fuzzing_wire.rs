//! The wire-faithfulness half of the fuzz round trip (D-070): a type
//! that promises to write back the JSON it read is checked against its
//! input, not only against its own later writes, so a value lost on the
//! first read is caught too.
//!
//! Both sides go through [`canonical`], the forms every type treats as one,
//! and the input through the type's own documented normalizations
//! ([`super::WireForm::faithful_wire`]).

use serde_json::{Map, Value};

use crate::{Agent, EnvironmentSpec, NetworkConfig, RemoteEnvironment, Tool};

/// The keys of the `f32` fields: `GenerationConfig`'s `temperature` and
/// `top_p`, and the retrieval tool's hybrid-search `alpha`.
const F32_KEYS: &[&str] = &["temperature", "top_p", "alpha"];

/// The keys of the Antigravity harness fields that read a protobuf int64 as
/// a string or a number and write the number: `OutputEvent`'s own two, and
/// every field read through `flex_num` (a test holds this list to the
/// protocol's source).
pub(super) const PROTO3_INT64_KEYS: &[&str] = &[
    "seqNum",
    "timestampMicros",
    "stepIndex",
    "continuationCount",
    "tokenCount",
    "promptTokenCount",
    "cachedContentTokenCount",
    "candidatesTokenCount",
    "thoughtsTokenCount",
    "totalTokenCount",
    "depth",
    "fileSize",
    "numResults",
    "startLine",
    "endLine",
    "contentOffset",
    "exitCode",
    "httpCode",
];

/// The harness's scalar fields with no presence in proto3 that its types
/// write at their default when the input left them out, as `(message key,
/// field key)`: a `toolResponse`'s `id`, the one such field an
/// `OutputEvent` reaches (its first fuzz run found it).
const PROTO3_DEFAULTED: &[(&str, &str)] = &[("toolResponse", "id")];

/// `value` in the form a comparison of written JSON with its input uses:
///
/// - A member that is `null`, `[]` or `{}` is left out: an `Option` reads
///   `null` as absent, and a field skips an empty collection on write. (So
///   an empty value lost on the first read is not seen here.)
/// - A number that is a whole `f64` in `i64`'s range is that integer: an
///   `f64` field writes `1` as `1.0`.
/// - A number under an `f32` field's key is what that field holds: rounded
///   to an `f32`, or left out beyond its range.
/// - With `proto3`, for the Antigravity harness's protobuf JSON, and only
///   where its types do so: a string under a [`PROTO3_INT64_KEYS`] key that
///   spells an `i64` or `u64` is that number (protobuf JSON writes an int64
///   as a string, and the harness types read either and write the number),
///   and a [`PROTO3_DEFAULTED`] field at its scalar default (`""`, `0`,
///   `false`) is left out. Anywhere else, a oneof member or an unknown or
///   `extra` value among them, a scalar default and a numeric string are
///   kept as they are: they have presence, or are JSON kept as it came.
pub(super) fn canonical(value: &Value, proto3: bool) -> Value {
    canonical_member(None, value, proto3)
}

fn canonical_member(key: Option<&str>, value: &Value, proto3: bool) -> Value {
    match value {
        Value::Object(members) => Value::Object(
            members
                .iter()
                .filter(|(field, value)| {
                    !(proto3
                        && key.is_some_and(|message| {
                            PROTO3_DEFAULTED.contains(&(message, field.as_str()))
                        })
                        && is_scalar_default(value))
                })
                .map(|(key, value)| (key.clone(), canonical_member(Some(key), value, proto3)))
                .filter(|(_, value)| !is_empty(value))
                .collect(),
        ),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| canonical_member(None, item, proto3))
                .collect(),
        ),
        Value::Number(number) if key.is_some_and(|key| F32_KEYS.contains(&key)) => {
            number.as_f64().map_or(Value::Null, |wide| {
                // What the field holds: `as` rounds to the nearest `f32`.
                let narrow = wide as f32;
                if narrow.is_finite() {
                    canonical_number(f64::from(narrow))
                } else {
                    Value::Null
                }
            })
        }
        Value::Number(number) => match number.as_f64() {
            Some(float) if number.is_f64() => canonical_number(float),
            _ => value.clone(),
        },
        Value::String(text)
            if proto3 && key.is_some_and(|key| PROTO3_INT64_KEYS.contains(&key)) =>
        {
            text.parse::<i64>()
                .map(Value::from)
                .or_else(|_| text.parse::<u64>().map(Value::from))
                .unwrap_or_else(|_| value.clone())
        }
        _ => value.clone(),
    }
}

/// A float as the integer it is, when it is a whole number in `i64`'s
/// range.
fn canonical_number(float: f64) -> Value {
    // `i64::MAX as f64` rounds up to 2^63, which is out of range: `<` keeps
    // the cast below exact.
    if float.fract() == 0.0 && float.abs() < i64::MAX as f64 {
        Value::from(float as i64)
    } else {
        Value::from(float)
    }
}

/// A proto3 scalar at its default value.
fn is_scalar_default(value: &Value) -> bool {
    match value {
        Value::String(text) => text.is_empty(),
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::Bool(flag) => !flag,
        _ => false,
    }
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        Value::Object(members) => members.is_empty(),
        _ => false,
    }
}

/// What an [`EnvironmentSpec`] read as `spec` from `input` writes back: an
/// ID or an unknown spec writes what it read, and a remote one is
/// [`remote_environment`].
pub(super) fn environment_spec(spec: &EnvironmentSpec, input: &Value) -> Value {
    match spec {
        EnvironmentSpec::Remote(environment) => remote_environment(environment, input),
        _ => input.clone(),
    }
}

/// What a [`RemoteEnvironment`] writes back for `input`, its documented
/// normalizations applied: the `type` is `"remote"` (a missing or null one
/// included), an `env` echoed as a list of single-key maps is the map a
/// request sends, and its `network` is [`network_config`].
fn remote_environment(environment: &RemoteEnvironment, input: &Value) -> Value {
    let mut object = input.as_object().cloned().unwrap_or_default();
    // Only these read as remote; any other `type` must be written back as
    // it came, which is what the comparison then checks.
    if object.get("type").is_none_or(serde_json::Value::is_null) {
        object.insert("type".into(), "remote".into());
    }
    // An `env` it could not read is kept in `extra`, as it came.
    if !environment.extra.contains_key("env")
        && let Some(Value::Array(items)) = object.get("env")
    {
        let merged: Map<String, Value> = items
            .iter()
            .filter_map(Value::as_object)
            .flatten()
            .map(|(name, var)| (name.clone(), var.clone()))
            .collect();
        object.insert("env".into(), Value::Object(merged));
    }
    if let (Some(network), Some(value)) = (&environment.network, object.get_mut("network")) {
        *value = network_config(network, value);
    }
    Value::Object(object)
}

/// What a [`NetworkConfig`] read as `network` from `input` writes back: the
/// disabled allowlist's echo goes out in the form a request sends, and an
/// allowlist entry's empty `domain` is not written.
pub(super) fn network_config(network: &NetworkConfig, input: &Value) -> Value {
    match network {
        NetworkConfig::AllowlistDisabled => serde_json::json!({"allowlist": "disabled"}),
        NetworkConfig::Allowlist { .. } => {
            let mut value = input.clone();
            if let Some(Value::Array(entries)) = value.get_mut("allowlist") {
                for entry in entries.iter_mut().filter_map(Value::as_object_mut) {
                    if entry.get("domain").is_some_and(|domain| domain == "") {
                        entry.remove("domain");
                    }
                }
            }
            value
        }
        _ => input.clone(),
    }
}

/// Takes out the `keys` of an object that hold `""`: a string the crate
/// reads as `""` when the wire has none, and does not write when empty.
fn drop_empty(value: &mut Value, keys: &[&str]) {
    if let Some(object) = value.as_object_mut() {
        object.retain(|key, value| !(keys.contains(&key.as_str()) && *value == ""));
    }
}

/// What an [`Agent`] read from `input` writes back: its
/// environments as [`environment_spec`] writes them, an unknown tool
/// with its type tag merged in, as every unknown tagged union does
/// ([`super::unknown_read_back`]), the strings a tool does not write when
/// empty left out ([`drop_empty`]), and a retrieval tool's backend configs as
/// they read: sent only, they keep no `extra` (D-034), so a key they do not
/// model is not written back.
pub(super) fn agent(agent: &Agent, input: &Value) -> Value {
    let mut object = input.as_object().cloned().unwrap_or_default();
    for (spec, key) in [
        (&agent.base_environment, "base_environment"),
        (&agent.environment, "environment"),
    ] {
        if let (Some(spec), Some(value)) = (spec, object.get_mut(key)) {
            *value = environment_spec(spec, value);
        }
    }
    if let (Some(tools), Some(Value::Array(values))) = (&agent.tools, object.get_mut("tools")) {
        for (tool, value) in tools.iter().zip(values) {
            match tool {
                Tool::Unknown { tool_type, .. } => super::unknown_read_back(tool_type, value),
                Tool::McpServer { .. } => drop_empty(value, &["name", "url"]),
                Tool::ComputerUse { .. } => drop_empty(value, &["environment"]),
                Tool::Function { .. } => {
                    drop_empty(value, &["name"]);
                    if let Some(parameters) = value.get_mut("parameters") {
                        drop_empty(parameters, &["type"]);
                    }
                }
                Tool::Retrieval {
                    vertex_ai_search_config,
                    exa_ai_search_config,
                    parallel_ai_search_config,
                    rag_store_config,
                    ..
                } => {
                    let configs = [
                        ("vertex_ai_search_config", to_value(vertex_ai_search_config)),
                        ("exa_ai_search_config", to_value(exa_ai_search_config)),
                        (
                            "parallel_ai_search_config",
                            to_value(parallel_ai_search_config),
                        ),
                        ("rag_store_config", to_value(rag_store_config)),
                    ];
                    if let Some(tool) = value.as_object_mut() {
                        for (key, config) in configs {
                            if let (Some(config), Some(read)) = (config, tool.get_mut(key)) {
                                *read = config;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Value::Object(object)
}

/// A config as it is written, when it was read.
fn to_value<T: serde::Serialize>(config: &Option<T>) -> Option<Value> {
    config
        .as_ref()
        .map(|config| serde_json::to_value(config).expect("a config serializes"))
}

/// The old spellings the harness enums still read, each with the one they
/// write (`wire_enum!`'s `Variant => "WRITTEN" | "OLD"`): reading an old
/// one writes the new, as the variant's rustdoc says. Only
/// `TrajectoryState::Idle` has one, harness 0.1.10's rename, and a
/// `trajectoryStateUpdate`'s `state` is the one field of that type (a test
/// holds this list to the protocol source).
#[cfg(feature = "antigravity")]
pub(super) const PROTO3_ALIASES: &[(&str, &str)] = &[("STATE_IDLE", "STATE_FULLY_IDLE")];

/// What an Antigravity `OutputEvent` read from `input` writes back: with
/// both spellings of its usage, the flat `usageMetadata` is the total of
/// the `usageUpdate` it is written as, and a trajectory state read by an
/// old spelling ([`PROTO3_ALIASES`]) is written by its new one.
#[cfg(feature = "antigravity")]
pub(super) fn output_event(input: &Value) -> Value {
    let mut object = input.as_object().cloned().unwrap_or_default();
    if let Some(Value::Object(update)) = object.get_mut("trajectoryStateUpdate")
        && let Some(Value::String(state)) = update.get_mut("state")
        && let Some((_, written)) = PROTO3_ALIASES.iter().find(|(old, _)| old == state)
    {
        *state = (*written).to_string();
    }
    let flat = object
        .get("usageMetadata")
        .filter(|flat| !flat.is_null())
        .cloned();
    if let (Some(flat), Some(Value::Object(update))) = (flat, object.get_mut("usageUpdate")) {
        update.insert("total".into(), flat);
        object.remove("usageMetadata");
    }
    Value::Object(object)
}
