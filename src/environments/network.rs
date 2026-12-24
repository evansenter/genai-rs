//! [`NetworkConfig`]: an environment sandbox's outbound network rules.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::AllowlistEntry;
use crate::redact;

/// Outbound network configuration for an environment sandbox.
///
/// The wire union accepts the string `"disabled"` (all network off) or an
/// object `{"allowlist": [...]}` restricting outbound domains. Omit the
/// field entirely to allow all outbound traffic.
///
/// This enum is marked `#[non_exhaustive]` for forward compatibility.
///
/// # Evergreen Pattern
///
/// Unknown shapes from the API deserialize into the `Unknown` variant,
/// preserving the original data for debugging and roundtrip serialization.
///
/// `Debug` prints an unknown config with its keys kept and every string as
/// `[REDACTED]`, since a header value in it cannot be told from a name; read
/// it whole with [`unknown_data`](Self::unknown_data).
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub enum NetworkConfig {
    /// Turns all network access off (wire: `"disabled"`).
    Disabled,
    /// Turns all network access off through the allowlist (wire:
    /// `{"allowlist": "disabled"}`, the bindings' `Disabled` arm of the
    /// allowlist). A GET echoes it as `{"allowlist": [{"mode":
    /// "disabled"}]}`, which reads as this variant too. It blocks egress
    /// exactly as [`Disabled`](Self::Disabled) does (an agent's `curl` gets
    /// the egress proxy's 403 under either), so prefer that; check either with
    /// [`is_disabled`](Self::is_disabled) (#489).
    AllowlistDisabled,
    /// Restricts outbound traffic to the listed domains
    /// (wire: `{"allowlist": [{domain, transform}]}`).
    ///
    /// Construct with [`NetworkConfig::allowlist`].
    Allowlist {
        /// The allowlist rules.
        entries: Vec<AllowlistEntry>,
        /// Sibling fields next to `allowlist` not yet modeled (Evergreen
        /// forward compatibility), preserved on roundtrip.
        extra: serde_json::Map<String, serde_json::Value>,
    },
    /// Unknown variant for forward compatibility (Evergreen pattern)
    Unknown {
        /// A short descriptor of the unrecognized shape
        network_type: String,
        /// The raw JSON value, preserved for debugging and roundtrip
        data: serde_json::Value,
    },
}

impl std::fmt::Debug for NetworkConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disabled => f.write_str("Disabled"),
            Self::AllowlistDisabled => f.write_str("AllowlistDisabled"),
            Self::Allowlist { entries, extra } => f
                .debug_struct("Allowlist")
                .field("entries", entries)
                .field("extra", &redact::map(extra))
                .finish(),
            Self::Unknown { network_type, data } => {
                let printed = redact::json_strings(data);
                let printed_type = if network_type.starts_with(UNRECOGNIZED) {
                    unrecognized_network(&printed)
                } else {
                    network_type.clone()
                };
                f.debug_struct("Unknown")
                    .field("network_type", &printed_type)
                    .field("data", &printed)
                    .finish()
            }
        }
    }
}

/// How a descriptor that holds JSON starts; any other holds none.
const UNRECOGNIZED: &str = "<unrecognized: ";

/// The type a network config is read with when its JSON has no shape this
/// crate knows.
fn unrecognized_network(value: &serde_json::Value) -> String {
    format!("{UNRECOGNIZED}{value}>")
}

impl NetworkConfig {
    /// Creates an allowlist config from the given rules (with no extra
    /// sibling fields).
    #[must_use]
    pub fn allowlist(entries: Vec<AllowlistEntry>) -> Self {
        Self::Allowlist {
            entries,
            extra: serde_json::Map::new(),
        }
    }

    /// Returns true if this config turns all network access off, in either
    /// form ([`Disabled`](Self::Disabled) or
    /// [`AllowlistDisabled`](Self::AllowlistDisabled)).
    #[must_use]
    pub const fn is_disabled(&self) -> bool {
        matches!(self, Self::Disabled | Self::AllowlistDisabled)
    }

    /// Returns true if this is an unknown network config.
    #[must_use]
    pub const fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown { .. })
    }

    /// Returns the descriptor if this is an unknown network config.
    #[must_use]
    pub fn unknown_network_type(&self) -> Option<&str> {
        match self {
            Self::Unknown { network_type, .. } => Some(network_type),
            _ => None,
        }
    }

    /// Returns the preserved data if this is an unknown network config.
    #[must_use]
    pub fn unknown_data(&self) -> Option<&serde_json::Value> {
        match self {
            Self::Unknown { data, .. } => Some(data),
            _ => None,
        }
    }
}

impl Serialize for NetworkConfig {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        use serde::ser::SerializeMap;
        match self {
            Self::Disabled => serializer.serialize_str("disabled"),
            Self::AllowlistDisabled => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("allowlist", "disabled")?;
                map.end()
            }
            Self::Allowlist { entries, extra } => {
                let mut map = serializer.serialize_map(Some(1 + extra.len()))?;
                map.serialize_entry("allowlist", entries)?;
                for (key, value) in extra {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
            Self::Unknown { data, .. } => data.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for NetworkConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        match &value {
            serde_json::Value::String(s) if s == "disabled" => Ok(Self::Disabled),
            serde_json::Value::Object(obj) if is_disabled_allowlist(obj) => {
                Ok(Self::AllowlistDisabled)
            }
            serde_json::Value::Object(obj) if obj.contains_key("allowlist") => {
                match serde_json::from_value::<Vec<AllowlistEntry>>(obj["allowlist"].clone()) {
                    Ok(entries) => Ok(Self::Allowlist {
                        entries,
                        // Preserve sibling keys next to `allowlist` for
                        // Evergreen roundtrip (mirrors RemoteEnvironment's
                        // flattened `extra`).
                        extra: obj
                            .iter()
                            .filter(|(key, _)| key.as_str() != "allowlist")
                            .map(|(key, value)| (key.clone(), value.clone()))
                            .collect(),
                    }),
                    // Without serde's error: its text quotes the value it
                    // stopped at, which can be a header's.
                    Err(_) => {
                        tracing::warn!(
                            "Failed to parse network allowlist: {}. \
                             Preserving in Unknown variant.",
                            redact::json_strings(&value)
                        );
                        Ok(Self::Unknown {
                            network_type: "allowlist".to_string(),
                            data: value,
                        })
                    }
                }
            }
            _ => {
                tracing::warn!(
                    "Encountered unknown NetworkConfig shape: {}. \
                     Preserving in Unknown variant.",
                    redact::json_strings(&value)
                );
                Ok(Self::Unknown {
                    network_type: unrecognized_network(&value),
                    data: value,
                })
            }
        }
    }
}

/// `{"allowlist": "disabled"}`, or the `{"allowlist": [{"mode": "disabled"}]}`
/// a GET echoes it as, with nothing beside it.
fn is_disabled_allowlist(obj: &serde_json::Map<String, serde_json::Value>) -> bool {
    obj.len() == 1
        && obj.get("allowlist").is_some_and(|allowlist| {
            allowlist == "disabled" || *allowlist == serde_json::json!([{"mode": "disabled"}])
        })
}
