//! Resolve optional caller state before handing an explicit request to the helper.
use super::{Target, execute_explicit, request};
use crate::{
    caller::{self, HostMeta, Intent},
    domain::Recovery,
    remote::Error,
};
use serde::de::{MapAccess, Visitor};
use serde_json::{Value, json, value::RawValue};
use std::{collections::BTreeMap, fmt};

type Fields = BTreeMap<String, Box<RawValue>>;
const PLACEHOLDER_GENERATION: &str = "00000000000000000000000000000000";
const PLACEHOLDER_KEY: &str = "1-0000000000000000000000000000000000000000000000000000000000000000";

struct Unique;
impl<'de> Visitor<'de> for Unique {
    type Value = Fields;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a Run parameter object with unique fields")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Fields, A::Error> {
        let mut fields = Fields::new();
        while let Some((key, value)) = map.next_entry::<String, Box<RawValue>>()? {
            if fields.insert(key.clone(), value).is_some() {
                return Err(serde::de::Error::custom(format!("duplicate field {key}")));
            }
        }
        Ok(fields)
    }
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new("CONFIG_INVALID", message).with_recovery(Recovery::invalid())
}

fn get<T: serde::de::DeserializeOwned>(fields: &Fields, key: &str) -> Result<Option<T>, Error> {
    fields
        .get(key)
        .map(|raw| serde_json::from_str(raw.get()).map_err(|e| invalid(e.to_string())))
        .transpose()
}

fn set(fields: &mut Fields, key: &str, val: impl serde::Serialize) -> Result<(), Error> {
    let raw = serde_json::value::to_raw_value(&val).map_err(|e| invalid(e.to_string()))?;
    fields.insert(key.to_owned(), raw);
    Ok(())
}

fn serialize(fields: &Fields) -> Result<String, Error> {
    serde_json::to_string(fields).map_err(|e| invalid(e.to_string()))
}

struct Start {
    tag: Option<String>,
    key: Option<String>,
    expiry: Option<u64>,
    ttl: u64,
    payload: String,
}

impl Start {
    fn parse(target: &Target<'_>, fields: &mut Fields) -> Result<Self, Error> {
        if get::<String>(fields, "lazy")?
            .is_some_and(|root| root.is_empty() || fields.contains_key("cwd"))
        {
            return Err(invalid("lazy supplies the working directory"));
        }
        let until_match: Option<String> = get(fields, "until_match")?;
        let match_mode: Option<String> = get(fields, "match_mode")?;
        let match_stream: Option<String> = get(fields, "match_stream")?;
        if until_match.is_none() && (match_mode.is_some() || match_stream.is_some()) {
            return Err(super::matcher::usage(
                "match_mode and match_stream require until_match",
            ));
        }
        if let Some(pattern) = until_match.as_deref() {
            let wait_ms = get::<u32>(fields, "wait_ms")?.unwrap_or(0);
            if wait_ms == 0 {
                return Err(super::matcher::usage(
                    "until_match requires a positive wait_ms on run.start",
                ));
            }
            if fields.contains_key("lazy")
                || get::<bool>(fields, "egress_via_local")?.unwrap_or(false)
            {
                return Err(super::matcher::usage(
                    "until_match cannot be combined with lazy or egress_via_local",
                ));
            }
            super::matcher::MatchSpec::parse(
                pattern,
                match_mode.as_deref(),
                match_stream.as_deref(),
            )?;
        }
        fields.remove("until_match");
        fields.remove("match_mode");
        fields.remove("match_stream");
        let tag: Option<String> = get(fields, "idempotency_tag")?;
        let ttl = get(fields, "ttl_s")?.unwrap_or(3600);
        if tag
            .as_ref()
            .is_some_and(|tag| tag.is_empty() || tag.len() > 128)
            || !(60..=86400).contains(&ttl)
        {
            return Err(invalid("invalid Run tag or TTL"));
        }
        fields.remove("idempotency_tag");
        fields.remove("ttl_s");
        let key: Option<String> = get(fields, "key")?;
        let key_expiry = key.as_deref().map(request::key).transpose()?;
        let expiry = get::<u64>(fields, "expires_unix")?;
        if key_expiry.zip(expiry).is_some_and(|(a, b)| a != b)
            || expiry.is_some_and(|expiry| expiry == 0 || expiry > 999_999_999_999)
        {
            return Err(invalid("invalid Run expiry"));
        }
        for (name, default) in [
            ("cwd", json!("~")),
            ("environment", json!({"inherit":true,"values":{}})),
            ("containment", json!("pgid")),
            ("network", json!("inherit")),
            ("stdin_base64", json!("")),
        ] {
            if !fields.contains_key(name) {
                set(fields, name, default)?;
            }
        }
        set(fields, "key", key.as_deref().unwrap_or(PLACEHOLDER_KEY))?;
        set(fields, "expires_unix", key_expiry.unwrap_or(1))?;
        request::prepare("run.start", target.host, &serialize(fields)?)?;
        let mut intent: BTreeMap<_, _> = [
            "cwd",
            "program",
            "environment",
            "deadline_ms",
            "containment",
            "network",
            "memory_max_bytes",
            "cpu_max_percent",
            "pids_max",
            "lazy",
            "ephemeral",
            "egress_via_local",
            "egress_allow",
            "stdin_base64",
        ]
        .into_iter()
        .filter_map(|name| fields.get(name).map(|raw| (name, raw)))
        .map(|(name, raw)| serde_json::from_str::<Value>(raw.get()).map(|v| (name, v)))
        .collect::<Result<_, _>>()
        .map_err(|e| invalid(e.to_string()))?;
        // Preserve the canonical payload used before network isolation existed.
        if intent.get("network").and_then(Value::as_str) == Some("inherit") {
            intent.remove("network");
        }
        let bytes = serde_json::to_vec(&intent).map_err(|e| invalid(e.to_string()))?;
        Ok(Self {
            tag,
            key,
            expiry: expiry.or(key_expiry),
            ttl,
            payload: caller::digest(&bytes),
        })
    }

    fn active(&self, host: &str, meta: &HostMeta) -> Result<Option<Intent>, Error> {
        let intent = self
            .tag
            .as_deref()
            .filter(|_| self.key.is_none())
            .and_then(|tag| caller::intent(host, tag))
            .filter(|intent| {
                meta.remote_now()
                    .is_some_and(|now| now < intent.expires_unix)
            });
        intent.map(|intent| self.check(intent)).transpose()
    }

    fn check(&self, intent: Intent) -> Result<Intent, Error> {
        if intent.payload_sha256 != self.payload
            || self
                .expiry
                .is_some_and(|expiry| expiry != intent.expires_unix)
        {
            return Err(Error::new(
                "RUN_CONFLICT",
                "Run tag already identifies a different launch",
            )
            .with_recovery(Recovery::invalid()));
        }
        Ok(intent)
    }

    fn bind(
        &self,
        host: &str,
        fields: &mut Fields,
        generation: &str,
        explicit: bool,
        meta: &HostMeta,
        active: Option<Intent>,
    ) -> Result<bool, Error> {
        if let Some(key) = &self.key {
            set(fields, "key", key)?;
            set(fields, "expires_unix", request::key(key)?)?;
            return Ok(false);
        }
        let (intent, fresh) = if let Some(intent) = active {
            (intent, false)
        } else {
            let now = meta
                .remote_now()
                .ok_or_else(|| invalid("remote clock is unavailable"))?;
            let expiry = self.expiry.unwrap_or_else(|| now.saturating_add(self.ttl));
            let random =
                crate::random::hex(32).map_err(|e| Error::new("INTERNAL", e.to_string()))?;
            let intent = Intent {
                generation: generation.to_owned(),
                key: format!("{expiry}-{random}"),
                expires_unix: expiry,
                payload_sha256: self.payload.clone(),
                run_id: None,
            };
            if let Some(tag) = &self.tag {
                let candidate = intent.key.clone();
                let reserved = self.check(caller::reserve_intent(host, tag, now, intent))?;
                let fresh = reserved.key == candidate;
                (reserved, fresh)
            } else {
                (intent, false)
            }
        };
        if !explicit {
            set(fields, "generation", &intent.generation)?;
        }
        set(fields, "key", &intent.key)?;
        set(fields, "expires_unix", intent.expires_unix)?;
        Ok(fresh)
    }
}

fn refresh(target: &Target<'_>, op: &str, start: bool) -> Result<HostMeta, Error> {
    let data = execute_explicit(
        target,
        if start { "helper.prepare" } else { "metadata" },
        "{}",
    )
    .map_err(|error| {
        if op == "run.list"
            && matches!(
                error.code,
                "STATE_UNAVAILABLE" | "HELPER_PREPARATION_FAILED"
            )
        {
            Error::new("HELPER_UNREADY", error.message).with_recovery(Recovery::preparation())
        } else {
            error
        }
    })?;
    Ok(caller::observe_host(target.host, &data))
}

fn resolve_cursors(host: &str, op: &str, fields: &mut Fields) -> Result<(), Error> {
    let id = get::<String>(fields, "run_id")?.ok_or_else(|| invalid("run_id is required"))?;
    let cursor = caller::run_cursor(host, &id);
    if op == "run.wait" && fields.contains_key("from_offset") {
        if !fields.contains_key("until_match") {
            return Err(super::matcher::usage("from_offset requires until_match"));
        }
        if fields.contains_key("stdout_since") || fields.contains_key("stderr_since") {
            return Err(super::matcher::usage(
                "from_offset conflicts with stdout_since and stderr_since",
            ));
        }
        let stream = match get::<String>(fields, "match_stream")? {
            Some(raw) => super::matcher::MatchStream::parse(&raw)?,
            None => super::matcher::MatchStream::Both,
        };
        let raw = fields
            .remove("from_offset")
            .ok_or_else(|| invalid("missing from_offset"))?;
        if serde_json::from_str::<String>(raw.get()).ok().as_deref() == Some("last") {
            if stream.includes(1) {
                set(fields, "stdout_since", cursor.stdout_next)?;
            }
            if stream.includes(2) {
                set(fields, "stderr_since", cursor.stderr_next)?;
            }
        } else {
            let offset: u64 = serde_json::from_str(raw.get())
                .map_err(|_| super::matcher::usage("from_offset must be an integer or last"))?;
            if stream.includes(1) {
                set(fields, "stdout_since", offset)?;
            }
            if stream.includes(2) {
                set(fields, "stderr_since", offset)?;
            }
        }
    }
    if op == "run.wait"
        && fields.contains_key("until_match")
        && let Some(raw) = get::<String>(fields, "match_stream")?
    {
        let selected = super::matcher::MatchStream::parse(&raw)?;
        if !selected.includes(1) && !fields.contains_key("stdout_since") {
            set(fields, "stdout_since", cursor.stdout_next)?;
        }
        if !selected.includes(2) && !fields.contains_key("stderr_since") {
            set(fields, "stderr_since", cursor.stderr_next)?;
        }
    }
    for (key, offset) in [
        ("stdout_since", cursor.stdout_next),
        ("stderr_since", cursor.stderr_next),
    ] {
        if fields
            .get(key)
            .and_then(|raw| serde_json::from_str::<String>(raw.get()).ok())
            .as_deref()
            == Some("last")
        {
            set(fields, key, offset)?;
        }
    }
    Ok(())
}

pub(super) fn execute(
    target: &Target<'_>,
    op: &str,
    raw: &str,
    mut action: impl FnMut(&str) -> Result<Value, Error>,
) -> Result<Value, Error> {
    if !op.starts_with("run.") {
        let data = action(raw)?;
        if matches!(op, "metadata" | "helper.prepare") {
            caller::observe_host(target.host, &data);
        }
        return Ok(data);
    }
    use serde::de::Deserializer;
    let mut deserializer = serde_json::Deserializer::from_str(raw);
    let mut fields = deserializer
        .deserialize_map(Unique)
        .map_err(|e| invalid(e.to_string()))?;
    deserializer.end().map_err(|e| invalid(e.to_string()))?;
    let explicit = get::<String>(&fields, "generation")?;
    if explicit.is_none() {
        let cursor = if op == "run.list" {
            get::<String>(&fields, "cursor")?
        } else {
            None
        };
        let placeholder = cursor
            .as_deref()
            .and_then(|cursor| cursor.split_once(':'))
            .map_or(PLACEHOLDER_GENERATION, |(generation, _)| generation);
        set(&mut fields, "generation", placeholder)?;
    }
    let start = if op == "run.start" {
        Some(Start::parse(target, &mut fields)?)
    } else {
        None
    };
    if matches!(op, "run.watch" | "run.wait") {
        resolve_cursors(target.host, op, &mut fields)?;
    }
    let validation = serialize(&fields)?;
    match op {
        "run.list" => {
            crate::helper::registry::validate(op, &validation)?;
        }
        "run.watch" | "run.wait" | "run.read" | "run.search" => {
            super::logs::validate(op, &validation)?
        }
        _ => {
            request::prepare(op, target.host, &validation)?;
        }
    }
    let mut meta = caller::host_meta(target.host);
    let mut active = start
        .as_ref()
        .map(|state| state.active(target.host, &meta))
        .transpose()?
        .flatten();
    let cached = meta.generation.as_deref();
    let auto_prepare =
        start.is_some() && explicit.is_none() && cached.is_none() && active.is_none();
    let needs_clock = start.as_ref().is_some_and(|state| state.key.is_none())
        && (meta.remote_now().is_none() || meta.elapsed().is_none_or(|elapsed| elapsed > 60));
    if auto_prepare || explicit.is_none() && cached.is_none() && active.is_none() || needs_clock {
        meta = refresh(target, op, auto_prepare)?;
        active = start
            .as_ref()
            .map(|state| state.active(target.host, &meta))
            .transpose()?
            .flatten();
    }
    let generation = explicit
        .as_deref()
        .or_else(|| active.as_ref().map(|intent| intent.generation.as_str()))
        .or(meta.generation.as_deref())
        .ok_or_else(|| invalid("remote namespace generation is unavailable"))?;
    let generation = generation.to_owned();
    set(&mut fields, "generation", &generation)?;
    let tagged = start
        .as_ref()
        .and_then(|state| state.tag.as_deref().filter(|_| state.key.is_none()));
    let fresh = if let Some(start) = &start {
        start.bind(
            target.host,
            &mut fields,
            &generation,
            explicit.is_some(),
            &meta,
            active,
        )?
    } else {
        false
    };
    let mut result = action(&serialize(&fields)?);
    if explicit.is_none()
        && result
            .as_ref()
            .is_err_and(|e| e.code == "NAMESPACE_MISMATCH")
    {
        if matches!(op, "run.signal" | "run.prune" | "run.apply" | "run.discard") {
            let _ = refresh(target, op, false);
            return result;
        }
        let current = refresh(target, op, op == "run.start")?;
        // A stored tag may refer to submitted work in a prior namespace.
        if tagged.is_none() || fresh {
            let current = current
                .generation
                .ok_or_else(|| invalid("remote generation is unavailable"))?;
            if let Some(tag) = tagged
                && let Some(key) = get::<String>(&fields, "key")?
            {
                caller::rebind_intent(target.host, tag, &key, &current);
            }
            set(&mut fields, "generation", current)?;
            result = action(&serialize(&fields)?);
        }
    }
    if let Ok(data) = &result
        && let Some((tag, id)) = tagged.zip(data["run"]["run_id"].as_str())
        && let Some(key) = get::<String>(&fields, "key")?
    {
        caller::observe_intent(target.host, tag, &key, id);
    }
    result
}

pub(super) fn start_fields(raw: &str) -> Result<Fields, Error> {
    use serde::de::Deserializer;
    let mut deserializer = serde_json::Deserializer::from_str(raw);
    let fields = deserializer
        .deserialize_map(Unique)
        .map_err(|e| invalid(e.to_string()))?;
    deserializer.end().map_err(|e| invalid(e.to_string()))?;
    Ok(fields)
}

pub(super) fn validate_start(target: &Target<'_>, raw: &str) -> Result<(), Error> {
    let mut fields = start_fields(raw)?;
    if !fields.contains_key("generation") {
        set(&mut fields, "generation", PLACEHOLDER_GENERATION)?;
    }
    Start::parse(target, &mut fields).map(|_| ())
}

#[test]
fn default_network_preserves_previous_tag_digest() -> Result<(), Error> {
    let client = crate::transport::Client::new(Default::default());
    let target = Target {
        client: &client,
        host: "gpu",
        cancelled: &|| false,
        boot_guard: None,
        pool: None,
    };
    let legacy = br#"{"containment":"pgid","cwd":"~","environment":{"inherit":true,"values":{}},"program":{"argv":["true"]},"stdin_base64":""}"#;
    let mut doc = json!({"generation":PLACEHOLDER_GENERATION,"program":{"argv":["true"]}});
    let digest =
        |v: &Value| Start::parse(&target, &mut start_fields(&v.to_string())?).map(|s| s.payload);
    assert_eq!(digest(&doc)?, caller::digest(legacy));
    doc["network"] = json!("inherit");
    assert_eq!(digest(&doc)?, caller::digest(legacy));
    doc["network"] = json!("none");
    assert_ne!(digest(&doc)?, caller::digest(legacy));
    doc["containment"] = json!("cgroup");
    let unlimited = digest(&doc)?;
    doc["pids_max"] = json!(10);
    assert_ne!(digest(&doc)?, unlimited);
    Ok(())
}
