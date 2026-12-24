//! The environment description: the `environment` request field and the
//! Agents resource's `base_environment`. See the [parent module](super).

use crate::redact;
use crate::wire_enum::wire_enum;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, HashMap};

wire_enum! {
    /// The type of a source mounted into an environment.
    ///
    /// # Wire Format
    ///
    /// Serializes as lowercase snake_case strings: `"gcs"`, `"inline"`,
    /// `"repository"`, `"skill_registry"`.
    pub enum SourceType {
        /// Google Cloud Storage path.
        Gcs = "gcs",
        /// Inline content provided in the request.
        Inline = "inline",
        /// A source-code repository (e.g., GitHub path).
        Repository = "repository",
        /// A skill registry entry.
        SkillRegistry = "skill_registry",
    }
    unknown(source_type, unknown_source_type)
}

/// A source to be mounted into an environment.
///
/// # Example
///
/// ```
/// use genai_rs::EnvironmentSource;
///
/// // Mount a GCS bucket at /data
/// let gcs = EnvironmentSource::gcs("gs://my-bucket/data", "/data");
///
/// // Provide an inline file
/// let inline = EnvironmentSource::inline("/workspace/config.toml", "verbose = true");
/// ```
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EnvironmentSource {
    /// The kind of source (wire: `type`).
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub source_type: Option<SourceType>,
    /// The source location. For GCS this is the GCS path; for repositories
    /// this is the repository path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Where the source should appear in the environment. The API refuses a
    /// path under `/etc` with a generic `400 Request contains an invalid
    /// argument`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// The inline content when `source_type` is [`SourceType::Inline`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Optional encoding for inline content (e.g., `base64`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoding: Option<String>,
    /// Additional fields not yet modeled (Evergreen forward compatibility)
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl EnvironmentSource {
    /// Creates a GCS source mounted at `target`.
    #[must_use]
    pub fn gcs(source: impl Into<String>, target: impl Into<String>) -> Self {
        Self {
            source_type: Some(SourceType::Gcs),
            source: Some(source.into()),
            target: Some(target.into()),
            ..Default::default()
        }
    }

    /// Creates an inline source placed at `target` with the given content.
    #[must_use]
    pub fn inline(target: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            source_type: Some(SourceType::Inline),
            target: Some(target.into()),
            content: Some(content.into()),
            ..Default::default()
        }
    }

    /// Creates a repository source mounted at `target`.
    #[must_use]
    pub fn repository(source: impl Into<String>, target: impl Into<String>) -> Self {
        Self {
            source_type: Some(SourceType::Repository),
            source: Some(source.into()),
            target: Some(target.into()),
            ..Default::default()
        }
    }

    /// Creates a skill-registry source.
    #[must_use]
    pub fn skill_registry(source: impl Into<String>) -> Self {
        Self {
            source_type: Some(SourceType::SkillRegistry),
            source: Some(source.into()),
            ..Default::default()
        }
    }

    /// Sets the encoding for inline content (e.g., `base64`).
    #[must_use]
    pub fn with_encoding(mut self, encoding: impl Into<String>) -> Self {
        self.encoding = Some(encoding.into());
        self
    }
}

/// A single domain allowlist rule with optional header injection.
///
/// `domain` supports wildcards (e.g. `*.googleapis.com`); use `*` to allow
/// all domains while still injecting headers on specific ones. Each
/// `transform` entry is a flat `{header_name: header_value}` map injected on
/// matching outbound requests by the egress proxy.
///
/// `Debug` prints the header names with every value as `[REDACTED]`, as
/// `LOUD_WIRE` does.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AllowlistEntry {
    /// Domain to allow outbound requests to.
    ///
    /// Required on send. An empty domain is not written, so an entry read
    /// without one (the `{"mode": "disabled"}` a GET echoes for
    /// [`NetworkConfig::AllowlistDisabled`], beside another key or entry) is
    /// written back as it was read, and one read with `"domain": ""` is
    /// written back without it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub domain: String,
    /// Headers to inject on outbound requests matching this domain.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transform: Option<Vec<HashMap<String, String>>>,
    /// ID of a [`Credential`](crate::Credential) to inject on requests to
    /// this domain (an unknown ID is a 404). A bearer credential arrives as
    /// `Authorization: Bearer <token>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// Additional fields not yet modeled (Evergreen forward compatibility)
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

// A transform's header values are secrets, such as an injected API key
// (D-067). `extra` goes through the wire's walk.
impl std::fmt::Debug for AllowlistEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            domain,
            transform,
            credential,
            extra,
        } = self;
        let transform = transform
            .as_ref()
            .map(|maps| maps.iter().map(redact::values).collect::<Vec<_>>());
        f.debug_struct("AllowlistEntry")
            .field("domain", domain)
            .field("transform", &transform)
            .field("credential", credential)
            .field("extra", &redact::map(extra))
            .finish()
    }
}

impl AllowlistEntry {
    /// Creates an allowlist rule for the given domain.
    #[must_use]
    pub fn new(domain: impl Into<String>) -> Self {
        Self {
            domain: domain.into(),
            ..Default::default()
        }
    }

    /// Sets header-injection transforms for this domain.
    #[must_use]
    pub fn with_transform(mut self, transform: Vec<HashMap<String, String>>) -> Self {
        self.transform = Some(transform);
        self
    }

    /// References a stored credential to inject on requests to this domain.
    #[must_use]
    pub fn with_credential(mut self, credential_id: impl Into<String>) -> Self {
        self.credential = Some(credential_id.into());
        self
    }
}

/// An environment variable set in a remote environment's sandbox: a plain
/// value, or a reference to a stored [`Credential`](crate::Credential).
///
/// A plain value is visible in the sandbox as-is. A credential-backed variable
/// holds only a placeholder there; the egress proxy substitutes the secret
/// into outbound requests the credential trusts.
///
/// `Debug` prints a plain value as `[REDACTED]`, as `LOUD_WIRE` does; the
/// credential's ID is not a secret and prints as it is.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct EnvVar {
    /// A plain value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// ID of a stored credential supplying the value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// Additional fields not yet modeled (Evergreen forward compatibility)
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

// A plain value is often a secret: a key the sandbox's code reads
// (D-067). `extra` goes through the wire's walk.
impl std::fmt::Debug for EnvVar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            value,
            credential,
            extra,
        } = self;
        f.debug_struct("EnvVar")
            .field("value", &redact::optional(value.as_ref()))
            .field("credential", credential)
            .field("extra", &redact::map(extra))
            .finish()
    }
}

impl EnvVar {
    /// A plain value.
    #[must_use]
    pub fn value(value: impl Into<String>) -> Self {
        Self {
            value: Some(value.into()),
            ..Default::default()
        }
    }

    /// A value supplied by a stored credential.
    #[must_use]
    pub fn credential(credential_id: impl Into<String>) -> Self {
        Self {
            credential: Some(credential_id.into()),
            ..Default::default()
        }
    }
}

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
#[derive(Clone, Debug, PartialEq)]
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
                    Err(e) => {
                        tracing::warn!(
                            "Failed to parse network allowlist: {}. \
                             Preserving in Unknown variant.",
                            e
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
                    value
                );
                Ok(Self::Unknown {
                    network_type: format!("<unrecognized: {value}>"),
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

/// A typed remote environment definition (wire: `{"type": "remote", ...}`).
///
/// # Example
///
/// ```
/// use genai_rs::{AllowlistEntry, EnvironmentSource, NetworkConfig, RemoteEnvironment};
///
/// let env = RemoteEnvironment::new()
///     .add_source(EnvironmentSource::gcs("gs://my-bucket/data", "/data"))
///     .add_source(EnvironmentSource::inline("/workspace/motd", "hello"))
///     .with_network(NetworkConfig::allowlist(vec![
///         AllowlistEntry::new("*.googleapis.com"),
///     ]));
/// ```
#[derive(Clone, Default, PartialEq, Serialize)]
#[serde(tag = "type", rename = "remote")]
pub struct RemoteEnvironment {
    /// An existing environment to run in, by ID
    /// ([`Environment::id`](crate::Environment::id)).
    ///
    /// On an interaction's `environment`, the agent runs in that environment
    /// with its files: the interaction reports the ID as its
    /// `environment_id`, and an ID that does not exist is a 404. On an
    /// agent's [`base_environment`](crate::Agent::base_environment) it is
    /// accepted and dropped, unchecked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment_id: Option<String>,
    /// Sources mounted into the environment.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<EnvironmentSource>,
    /// Outbound network configuration. `None` allows all outbound traffic.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<NetworkConfig>,
    /// Environment variables for the sandbox (wire `env`, sent as a map).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, EnvVar>,
    /// Additional fields not yet modeled (Evergreen forward compatibility)
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

// An `env` the crate could not read (one entry not an `EnvVar`) is kept
// whole in `extra`, where its values are as secret as in `env`: every string
// beneath it prints redacted, since a value cannot be told from a name there
// (D-067). The rest of `extra` goes through the wire's walk.
impl std::fmt::Debug for RemoteEnvironment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            environment_id,
            sources,
            network,
            env,
            extra,
        } = self;
        let mut extra = redact::map(extra);
        if let Some(unread) = extra.get_mut("env") {
            let redacted = redact::json_strings(unread);
            *unread = redacted;
        }
        f.debug_struct("RemoteEnvironment")
            .field("environment_id", environment_id)
            .field("sources", sources)
            .field("network", network)
            .field("env", env)
            .field("extra", &extra)
            .finish()
    }
}

impl RemoteEnvironment {
    /// Creates an empty remote environment.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs in the existing environment with this ID (see
    /// [`environment_id`](Self::environment_id)).
    ///
    /// ```
    /// use genai_rs::RemoteEnvironment;
    ///
    /// let env = RemoteEnvironment::new().with_environment_id("4e0dd84a42d003f99a7f9b48810064eb");
    /// assert_eq!(
    ///     serde_json::to_value(&env).unwrap(),
    ///     serde_json::json!({"type": "remote", "environment_id": "4e0dd84a42d003f99a7f9b48810064eb"})
    /// );
    /// ```
    #[must_use]
    pub fn with_environment_id(mut self, environment_id: impl Into<String>) -> Self {
        self.environment_id = Some(environment_id.into());
        self
    }

    /// Adds a source to mount into the environment.
    #[must_use]
    pub fn add_source(mut self, source: EnvironmentSource) -> Self {
        self.sources.push(source);
        self
    }

    /// Sets the outbound network configuration.
    #[must_use]
    pub fn with_network(mut self, network: NetworkConfig) -> Self {
        self.network = Some(network);
        self
    }

    /// Adds an environment variable, replacing one of the same name.
    #[must_use]
    pub fn add_env_var(mut self, name: impl Into<String>, var: EnvVar) -> Self {
        self.env.insert(name.into(), var);
        self
    }
}

/// Reads `env` in the request's map form or the list of single-key maps the
/// API echoes back (`[{"NAME": {...}}, ...]`). Returns
/// `None` for any other shape so the caller can preserve it verbatim.
fn env_from_wire(value: &serde_json::Value) -> Option<BTreeMap<String, EnvVar>> {
    let entries: Vec<(&String, &serde_json::Value)> = match value {
        serde_json::Value::Object(map) => map.iter().collect(),
        serde_json::Value::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                out.extend(item.as_object()?.iter());
            }
            out
        }
        _ => return None,
    };
    entries
        .into_iter()
        .map(|(k, v)| Some((k.clone(), serde_json::from_value(v.clone()).ok()?)))
        .collect()
}

impl<'de> Deserialize<'de> for RemoteEnvironment {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Raw {
            #[serde(default)]
            environment_id: Option<String>,
            #[serde(default)]
            sources: Vec<EnvironmentSource>,
            #[serde(default)]
            network: Option<NetworkConfig>,
            #[serde(default)]
            env: Option<serde_json::Value>,
            /// Unknown fields, preserved for Evergreen roundtrip.
            #[serde(flatten)]
            extra: serde_json::Map<String, serde_json::Value>,
        }
        let mut raw = Raw::deserialize(deserializer)?;
        // The `type` discriminant is re-emitted by `Serialize`; keeping it in
        // `extra` would duplicate the key on roundtrip.
        raw.extra.shift_remove("type");
        let mut env = BTreeMap::new();
        if let Some(value) = raw.env {
            match env_from_wire(&value) {
                Some(parsed) => env = parsed,
                None => {
                    raw.extra.insert("env".into(), value);
                }
            }
        }
        Ok(Self {
            environment_id: raw.environment_id,
            sources: raw.sources,
            network: raw.network,
            env,
            extra: raw.extra,
        })
    }
}

/// The `environment` union on an interaction request (and the Agents
/// resource's `base_environment`).
///
/// Either a string environment ID referencing an existing environment, or a
/// typed [`RemoteEnvironment`] object.
///
/// This enum is marked `#[non_exhaustive]` for forward compatibility.
///
/// # Wire form
///
/// An object whose `type` is `"remote"`, missing or null reads as
/// [`Remote`](Self::Remote), and is written with `"type": "remote"`. An
/// object of any other `type`, a non-string one included (typed
/// `<non-string: ...>`, as a string enum types it), any other JSON value, and
/// a remote object that does not read, are kept whole as
/// [`Unknown`](Self::Unknown) and written back as they came.
///
/// # Example
///
/// ```
/// use genai_rs::{EnvironmentSpec, EnvironmentSource, RemoteEnvironment};
///
/// // Reference an existing environment by ID
/// let by_id: EnvironmentSpec = "38aac1ae7f30fe9bd67afe42382ea041".into();
///
/// // Or define one inline
/// let inline: EnvironmentSpec = RemoteEnvironment::new()
///     .add_source(EnvironmentSource::gcs("gs://bucket", "/data"))
///     .into();
/// ```
///
/// `Debug` prints an `Unknown` spec's JSON with every string `[REDACTED]`
/// and its keys kept, as a remote environment's unread `env` prints. A type
/// that describes that JSON (`<non-string: ...>`, `<unrecognized: ...>`)
/// prints as described from the redacted JSON.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub enum EnvironmentSpec {
    /// A string ID referencing an existing environment.
    Id(String),
    /// A typed remote environment definition.
    Remote(RemoteEnvironment),
    /// Unknown variant for forward compatibility (Evergreen pattern)
    Unknown {
        /// The unrecognized environment type from the API
        environment_type: String,
        /// The raw JSON value, preserved for debugging and roundtrip
        data: serde_json::Value,
    },
}

impl std::fmt::Debug for EnvironmentSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Id(id) => f.debug_tuple("Id").field(id).finish(),
            Self::Remote(remote) => f.debug_tuple("Remote").field(remote).finish(),
            Self::Unknown {
                environment_type,
                data,
            } => {
                let printed = redact::json_strings(data);
                let describes = !data["type"].is_string() && *environment_type == spec_type(data);
                let printed_type = if describes {
                    spec_type(&printed)
                } else {
                    environment_type.clone()
                };
                f.debug_struct("Unknown")
                    .field("environment_type", &printed_type)
                    .field("data", &printed)
                    .finish()
            }
        }
    }
}

/// The type an environment is read with from `value`: `"remote"` for an
/// object with no `type` (or a `null` one), an object's string `type`, a
/// non-string one as `wire_enum!` types it (D-001), and `<unrecognized:
/// ...>` for JSON that is neither an object nor a string.
fn spec_type(value: &serde_json::Value) -> String {
    match value.get("type") {
        _ if !value.is_object() => format!("<unrecognized: {value}>"),
        None | Some(serde_json::Value::Null) => "remote".to_string(),
        Some(serde_json::Value::String(t)) => t.clone(),
        Some(other) => crate::wire_enum::non_string_descriptor(other),
    }
}

impl EnvironmentSpec {
    /// Returns true if this is an unknown environment spec.
    #[must_use]
    pub const fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown { .. })
    }

    /// Returns the environment type name if this is an unknown environment spec.
    #[must_use]
    pub fn unknown_environment_type(&self) -> Option<&str> {
        match self {
            Self::Unknown {
                environment_type, ..
            } => Some(environment_type),
            _ => None,
        }
    }

    /// Returns the preserved data if this is an unknown environment spec.
    #[must_use]
    pub fn unknown_data(&self) -> Option<&serde_json::Value> {
        match self {
            Self::Unknown { data, .. } => Some(data),
            _ => None,
        }
    }
}

impl From<String> for EnvironmentSpec {
    fn from(id: String) -> Self {
        Self::Id(id)
    }
}

impl From<&str> for EnvironmentSpec {
    fn from(id: &str) -> Self {
        Self::Id(id.to_string())
    }
}

impl From<RemoteEnvironment> for EnvironmentSpec {
    fn from(env: RemoteEnvironment) -> Self {
        Self::Remote(env)
    }
}

impl Serialize for EnvironmentSpec {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Id(id) => serializer.serialize_str(id),
            Self::Remote(env) => env.serialize(serializer),
            Self::Unknown { data, .. } => data.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for EnvironmentSpec {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        if let serde_json::Value::String(id) = &value {
            return Ok(Self::Id(id.clone()));
        }
        // Only an object whose `type` is "remote", missing or null reads as
        // remote. Anything else, a non-string `type` included, is kept whole,
        // so it is written back as it came (D-001).
        let environment_type = spec_type(&value);
        if environment_type == "remote" {
            match serde_json::from_value::<RemoteEnvironment>(value.clone()) {
                Ok(env) => return Ok(Self::Remote(env)),
                Err(e) => tracing::warn!(
                    "Failed to parse remote environment: {}. Preserving in Unknown variant.",
                    e
                ),
            }
        } else {
            tracing::warn!(
                "Encountered unknown EnvironmentSpec type '{}' - using Unknown variant (Evergreen)",
                environment_type
            );
        }
        Ok(Self::Unknown {
            environment_type,
            data: value,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_source_type_wire_roundtrip() {
        for (source_type, wire) in [
            (SourceType::Gcs, "\"gcs\""),
            (SourceType::Inline, "\"inline\""),
            (SourceType::Repository, "\"repository\""),
            (SourceType::SkillRegistry, "\"skill_registry\""),
        ] {
            assert_eq!(serde_json::to_string(&source_type).unwrap(), wire);
            let parsed: SourceType = serde_json::from_str(wire).unwrap();
            assert_eq!(parsed, source_type);
        }
    }

    #[cfg(not(genai_strict_unknown))]
    #[test]
    fn test_source_type_unknown_roundtrip() {
        let unknown: SourceType = serde_json::from_str("\"s3\"").unwrap();
        assert!(unknown.is_unknown());
        assert_eq!(unknown.unknown_source_type(), Some("s3"));
        assert!(unknown.unknown_data().is_some());
        assert_eq!(serde_json::to_string(&unknown).unwrap(), "\"s3\"");
    }

    #[test]
    fn test_environment_source_constructors() {
        let gcs = EnvironmentSource::gcs("gs://bucket/path", "/data");
        let value = serde_json::to_value(&gcs).unwrap();
        assert_eq!(
            value,
            json!({"type": "gcs", "source": "gs://bucket/path", "target": "/data"})
        );

        let inline =
            EnvironmentSource::inline("/workspace/motd", "aGVsbG8=").with_encoding("base64");
        let value = serde_json::to_value(&inline).unwrap();
        assert_eq!(
            value,
            json!({
                "type": "inline",
                "target": "/workspace/motd",
                "content": "aGVsbG8=",
                "encoding": "base64"
            })
        );

        let repo = EnvironmentSource::repository("github.com/org/repo", "/workspace");
        assert_eq!(repo.source_type, Some(SourceType::Repository));

        let skill = EnvironmentSource::skill_registry("skills/my-skill");
        assert_eq!(skill.source_type, Some(SourceType::SkillRegistry));
        assert_eq!(skill.target, None);
    }

    #[test]
    fn test_network_config_allowlist_disabled_forms() {
        // Sent as `{"allowlist": "disabled"}`, echoed by a GET as a one-entry
        // list (live 2026-11-05); both block egress like `"disabled"`.
        for wire in [
            json!({"allowlist": "disabled"}),
            json!({"allowlist": [{"mode": "disabled"}]}),
        ] {
            let parsed: NetworkConfig = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(parsed, NetworkConfig::AllowlistDisabled, "{wire}");
            assert!(parsed.is_disabled());
            assert_eq!(
                serde_json::to_value(&parsed).unwrap(),
                json!({"allowlist": "disabled"})
            );
        }
        assert!(NetworkConfig::Disabled.is_disabled());
        assert!(!NetworkConfig::allowlist(vec![]).is_disabled());
        // Anything beside it, or another entry, keeps the general reading.
        let mixed: NetworkConfig = serde_json::from_value(json!({
            "allowlist": [{"mode": "disabled"}, {"domain": "example.com"}]
        }))
        .unwrap();
        assert!(
            matches!(mixed, NetworkConfig::Allowlist { .. }),
            "{mixed:?}"
        );
    }

    /// A domain-less entry (the disabled echo's `{"mode": "disabled"}`, read
    /// as a plain entry once anything sits beside it) is written back without
    /// a domain, as it was read: an empty `domain` is never written.
    #[test]
    fn domain_less_allowlist_entries_are_written_back_as_read() {
        for wire in [
            json!({"allowlist": [{"mode": "disabled"}, {"domain": "example.com"}]}),
            json!({"allowlist": [{"mode": "disabled", "zz": 1}]}),
            json!({"allowlist": [{"mode": "disabled"}], "zz": 1}),
            json!({"allowlist": [{}]}),
        ] {
            let parsed: NetworkConfig = serde_json::from_value(wire.clone()).unwrap();
            assert!(
                matches!(parsed, NetworkConfig::Allowlist { .. }),
                "{wire} read as {parsed:?}"
            );
            assert_eq!(serde_json::to_value(&parsed).unwrap(), wire);
        }
        // Through the resource that reads it.
        let wire = json!({"id": "e", "network": {"allowlist": [{"mode": "disabled", "zz": 1}]}});
        let environment: crate::Environment = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&environment).unwrap(), wire);
        // A caller's empty domain is not sent either, and one read as `""`
        // is written back without it (D-071).
        assert_eq!(
            serde_json::to_value(AllowlistEntry::new("")).unwrap(),
            json!({})
        );
        let read: AllowlistEntry = serde_json::from_value(json!({"domain": ""})).unwrap();
        assert_eq!(read, AllowlistEntry::new(""));
        assert_eq!(serde_json::to_value(&read).unwrap(), json!({}));
    }

    #[test]
    fn test_network_config_disabled_roundtrip() {
        let network = NetworkConfig::Disabled;
        let json = serde_json::to_string(&network).unwrap();
        assert_eq!(json, "\"disabled\"");
        let parsed: NetworkConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, network);
    }

    #[test]
    fn test_network_config_allowlist_roundtrip() {
        let network = NetworkConfig::allowlist(vec![
            AllowlistEntry::new("*.googleapis.com"),
            AllowlistEntry::new("api.example.com").with_transform(vec![HashMap::from([(
                "Authorization".to_string(),
                "Bearer token".to_string(),
            )])]),
        ]);
        assert!(!network.is_unknown());

        let value = serde_json::to_value(&network).unwrap();
        assert_eq!(value["allowlist"][0]["domain"], "*.googleapis.com");
        assert!(value["allowlist"][0].get("transform").is_none());
        assert_eq!(
            value["allowlist"][1]["transform"][0]["Authorization"],
            "Bearer token"
        );

        let parsed: NetworkConfig = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, network);
    }

    #[test]
    fn test_network_config_allowlist_preserves_sibling_keys() {
        // Sibling keys next to `allowlist` (e.g. a future `default_policy`)
        // must survive the roundtrip (Evergreen), mirroring
        // RemoteEnvironment's flattened `extra`.
        let raw = json!({
            "allowlist": [{"domain": "*.googleapis.com"}],
            "default_policy": "deny"
        });
        let parsed: NetworkConfig = serde_json::from_value(raw.clone()).unwrap();
        let NetworkConfig::Allowlist { entries, extra } = &parsed else {
            panic!("expected Allowlist, got {parsed:?}");
        };
        assert_eq!(entries.len(), 1);
        assert_eq!(extra["default_policy"], "deny");
        assert_eq!(serde_json::to_value(&parsed).unwrap(), raw);
    }

    #[test]
    fn test_network_config_unknown_roundtrip() {
        let raw = json!({"proxy": "socks5://localhost"});
        let parsed: NetworkConfig = serde_json::from_value(raw.clone()).unwrap();
        assert!(parsed.is_unknown());
        assert!(parsed.unknown_network_type().is_some());
        assert_eq!(parsed.unknown_data(), Some(&raw));
        assert_eq!(serde_json::to_value(&parsed).unwrap(), raw);
    }

    #[test]
    fn test_remote_environment_serialization() {
        let env = RemoteEnvironment::new()
            .add_source(EnvironmentSource::gcs("gs://bucket", "/data"))
            .with_network(NetworkConfig::Disabled);

        let value = serde_json::to_value(&env).unwrap();
        assert_eq!(
            value,
            json!({
                "type": "remote",
                "sources": [{"type": "gcs", "source": "gs://bucket", "target": "/data"}],
                "network": "disabled"
            })
        );
    }

    #[test]
    fn test_remote_environment_empty_serializes_type_only() {
        let env = RemoteEnvironment::new();
        let value = serde_json::to_value(&env).unwrap();
        assert_eq!(value, json!({"type": "remote"}));
        assert_eq!(serde_json::to_string(&env).unwrap(), r#"{"type":"remote"}"#);
    }

    /// Exact bytes, since the request body goes out through `to_vec`: the
    /// `type` tag first, then `sources`, `network` and `env`, then every
    /// `extra` entry, including one that sorts before `env`.
    #[test]
    fn test_remote_environment_serialized_key_order() {
        let mut env = RemoteEnvironment::new()
            .add_source(EnvironmentSource::gcs("gs://bucket", "/data"))
            .with_network(NetworkConfig::Disabled)
            .add_env_var("PLAIN_VAR", EnvVar::value("hello"));
        env.extra.insert("a_first".into(), json!(1));
        env.extra.insert("zz_last".into(), json!(true));
        assert_eq!(
            serde_json::to_string(&env).unwrap(),
            concat!(
                r#"{"type":"remote","#,
                r#""sources":[{"type":"gcs","source":"gs://bucket","target":"/data"}],"#,
                r#""network":"disabled","#,
                r#""env":{"PLAIN_VAR":{"value":"hello"}},"#,
                r#""a_first":1,"zz_last":true}"#,
            )
        );
    }

    /// An `env` shape the typed map cannot hold is kept in `extra` on
    /// deserialize, so it goes back out from there, after the modeled keys.
    #[test]
    fn test_remote_environment_env_in_extra_serialized_position() {
        let env: RemoteEnvironment = serde_json::from_value(json!({
            "type": "remote",
            "a_first": 1,
            "env": "FOO=bar",
            "network": "disabled"
        }))
        .unwrap();
        assert!(env.env.is_empty());
        assert_eq!(
            serde_json::to_string(&env).unwrap(),
            r#"{"type":"remote","network":"disabled","a_first":1,"env":"FOO=bar"}"#
        );
    }

    #[test]
    fn test_remote_environment_preserves_unknown_fields() {
        // Unknown top-level fields must survive a deserialize/serialize
        // roundtrip (Evergreen), without duplicating the `type` discriminant.
        let raw = json!({
            "type": "remote",
            "sources": [{"type": "gcs", "source": "gs://bucket", "target": "/data"}],
            "timeout_seconds": 300,
            "region": "us-central1"
        });
        let env: RemoteEnvironment = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(env.sources.len(), 1);
        assert_eq!(env.extra["timeout_seconds"], json!(300));
        assert_eq!(env.extra["region"], json!("us-central1"));
        assert!(!env.extra.contains_key("type"));
        assert_eq!(serde_json::to_value(&env).unwrap(), raw);
    }

    #[test]
    fn test_environment_source_preserves_unknown_fields() {
        let raw = json!({
            "type": "repository",
            "source": "owner/repo",
            "target": "/workspace",
            "branch": "main"
        });
        let source: EnvironmentSource = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(source.extra["branch"], json!("main"));
        assert_eq!(serde_json::to_value(&source).unwrap(), raw);
    }

    #[test]
    fn test_allowlist_entry_preserves_unknown_fields() {
        let raw = json!({
            "domain": "*.googleapis.com",
            "max_requests": 10
        });
        let entry: AllowlistEntry = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(entry.domain, "*.googleapis.com");
        assert_eq!(entry.extra["max_requests"], json!(10));
        assert_eq!(serde_json::to_value(&entry).unwrap(), raw);
    }

    #[test]
    fn test_environment_spec_id_roundtrip() {
        let spec: EnvironmentSpec = "38aac1ae7f30fe9bd67afe42382ea041".into();
        let json = serde_json::to_string(&spec).unwrap();
        assert_eq!(json, "\"38aac1ae7f30fe9bd67afe42382ea041\"");
        let parsed: EnvironmentSpec = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, spec);
    }

    #[test]
    fn test_environment_spec_remote_roundtrip() {
        let spec: EnvironmentSpec = RemoteEnvironment::new()
            .add_source(EnvironmentSource::inline("/f.txt", "content"))
            .into();
        let json = serde_json::to_string(&spec).unwrap();
        let parsed: EnvironmentSpec = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, spec);
    }

    #[test]
    fn test_environment_spec_unknown_type_roundtrip() {
        let raw = json!({"type": "local", "path": "/tmp"});
        let parsed: EnvironmentSpec = serde_json::from_value(raw.clone()).unwrap();
        assert!(parsed.is_unknown());
        assert_eq!(parsed.unknown_environment_type(), Some("local"));
        assert_eq!(parsed.unknown_data(), Some(&raw));
        assert_eq!(serde_json::to_value(&parsed).unwrap(), raw);
    }

    /// D-001: a non-string `type` is an unrecognized type, kept whole as
    /// `Unknown` and written back as it came, not read as "remote".
    #[test]
    fn non_string_environment_type_is_kept_whole() {
        for wire in [
            json!({"type": 5, "environment_id": "e"}),
            json!({"type": true, "environment_id": "e"}),
            json!({"type": {"kind": "remote"}, "environment_id": "e"}),
            json!({"type": ["remote"], "environment_id": "e"}),
        ] {
            let first: EnvironmentSpec = serde_json::from_value(wire.clone()).unwrap();
            assert!(first.is_unknown(), "{wire} read as {first:?}");
            assert_eq!(
                first.unknown_environment_type(),
                Some(crate::wire_enum::non_string_descriptor(&wire["type"]).as_str())
            );
            let written = serde_json::to_value(&first).unwrap();
            assert_eq!(written, wire, "written JSON differs from the input");
            let second: EnvironmentSpec = serde_json::from_value(written).unwrap();
            assert_eq!(second, first);
        }
        // Through `Agent::base_environment`, which `Agents::create` re-sends.
        let wire = json!({"id": "a", "base_environment": {"type": 5}});
        let agent: crate::Agent = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&agent).unwrap(), wire);
    }

    /// A missing or null `type` reads as "remote", and is written as it.
    #[test]
    fn missing_or_null_environment_type_reads_as_remote() {
        for wire in [
            json!({"environment_id": "e"}),
            json!({"type": null, "environment_id": "e"}),
        ] {
            let spec: EnvironmentSpec = serde_json::from_value(wire).unwrap();
            assert_eq!(
                spec,
                EnvironmentSpec::Remote(RemoteEnvironment::new().with_environment_id("e"))
            );
            assert_eq!(
                serde_json::to_value(&spec).unwrap(),
                json!({"type": "remote", "environment_id": "e"})
            );
        }
    }

    #[test]
    fn test_environment_spec_known_not_unknown() {
        let spec: EnvironmentSpec = "env-1".into();
        assert!(!spec.is_unknown());
        assert_eq!(spec.unknown_environment_type(), None);
        assert_eq!(spec.unknown_data(), None);
    }

    // --- env vars and credential references (google-genai 2.24+) ---

    #[test]
    fn env_vars_serialize_as_a_map() {
        let env = RemoteEnvironment::new()
            .add_env_var("PLAIN_VAR", EnvVar::value("hello"))
            .add_env_var("SECRET_VAR", EnvVar::credential("cred-1"));
        assert_eq!(
            serde_json::to_value(&env).unwrap(),
            serde_json::json!({
                "type": "remote",
                "env": {
                    "PLAIN_VAR": {"value": "hello"},
                    "SECRET_VAR": {"credential": "cred-1"}
                }
            })
        );
    }

    /// The API echoes `env` as a list of single-key maps, not the map it
    /// accepts (live 2026-09-24).
    #[test]
    fn env_vars_deserialize_the_echoed_list_form() {
        let echoed: RemoteEnvironment = serde_json::from_value(serde_json::json!({
            "type": "remote",
            "env": [
                {"PLAIN_VAR": {"value": "hello123"}},
                {"SECRET_VAR": {"credential": "sweep-env-1"}}
            ]
        }))
        .unwrap();
        assert_eq!(echoed.env["PLAIN_VAR"], EnvVar::value("hello123"));
        assert_eq!(echoed.env["SECRET_VAR"], EnvVar::credential("sweep-env-1"));
        assert!(echoed.extra.is_empty());

        let as_map: RemoteEnvironment = serde_json::from_value(serde_json::json!({
            "type": "remote",
            "env": {"PLAIN_VAR": {"value": "hello123"}}
        }))
        .unwrap();
        assert_eq!(as_map.env.len(), 1);
    }

    #[test]
    fn unrecognized_env_shape_is_preserved_in_extra() {
        let wire = serde_json::json!({"type": "remote", "env": "FOO=bar"});
        let env: RemoteEnvironment = serde_json::from_value(wire.clone()).unwrap();
        assert!(env.env.is_empty());
        assert_eq!(serde_json::to_value(&env).unwrap(), wire);
    }

    #[test]
    fn allowlist_entry_credential_roundtrips() {
        let entry = AllowlistEntry::new("httpbin.org").with_credential("bearer-1");
        let wire = serde_json::json!({"domain": "httpbin.org", "credential": "bearer-1"});
        assert_eq!(serde_json::to_value(&entry).unwrap(), wire);
        let back: AllowlistEntry = serde_json::from_value(wire).unwrap();
        assert_eq!(back, entry);
    }

    /// A stored agent interaction serves its environment in this shape (live
    /// 2026-11-05); `environment_id` is modeled, not left in `extra`.
    #[test]
    fn environment_id_is_sent_and_read_back() {
        let wire = json!({"environment_id": "4e0dd84a42d003f99a7f9b48810064eb", "type": "remote"});
        let env: RemoteEnvironment = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(
            env.environment_id.as_deref(),
            Some("4e0dd84a42d003f99a7f9b48810064eb")
        );
        assert!(env.extra.is_empty(), "{:?}", env.extra);
        assert_eq!(serde_json::to_value(&env).unwrap(), wire);
        assert_eq!(
            env,
            RemoteEnvironment::new().with_environment_id("4e0dd84a42d003f99a7f9b48810064eb")
        );
    }
}
