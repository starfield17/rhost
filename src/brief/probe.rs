//! The read-only shell probe: static host facts plus the remote AGENTS.md.
//!
//! Output is one `key=value` line per fact. Instruction bytes travel as standard
//! base64 so a non-UTF-8 boundary never becomes a replacement character on the
//! way home, and the local side still truncates at a real UTF-8 boundary.

use crate::remote::{Error, Observation};
use crate::transport::Client;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::time::Duration;

const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const PROBE_CAPTURE: usize = 512 * 1024;

/// The same capability names `doctor` answers about, in the order a human reads
/// them. The probe and the brief card share this contract.
const CAPABILITIES: [&str; 11] = [
    "bash",
    "tmux",
    "setsid",
    "ps",
    "rsync",
    "sha256sum",
    "base64",
    "stty",
    "flock",
    "python3",
    "realpath",
];

const BOOT_BLOCK: &str = r#"em() { printf '%s=%s\n' "$1" "$2"; }
boot=""
if [ "$(uname -s)" = FreeBSD ]; then
  boot=$(@FREEBSD_ID@)
elif [ "$(uname -s)" = Darwin ]; then
  boot=$(sysctl -n kern.bootsessionuuid 2>/dev/null | tr '[:upper:]' '[:lower:]')
  [ "$boot" = "00000000-0000-0000-0000-000000000000" ] && boot=""
else
  if [ -r /proc/sys/kernel/random/boot_id ]; then IFS= read -r boot < /proc/sys/kernel/random/boot_id; fi
  [ -n "$boot" ] || boot=$(sysctl -n kern.bootsessionuuid 2>/dev/null | tr '[:upper:]' '[:lower:]')
fi
em boot_id "$boot"
"#;

const STATIC_BLOCK: &str = r#"
os=""
if [ "$(uname -s 2>/dev/null)" = Darwin ]; then
  os=$(/usr/bin/sw_vers -productName 2>/dev/null || sw_vers -productName 2>/dev/null || printf Darwin)
elif [ -r /etc/os-release ]; then
  . /etc/os-release 2>/dev/null; os="${PRETTY_NAME:-}"
fi
em os "${os:-unknown}"
em kernel "$(uname -r 2>/dev/null)"
em arch "$(uname -m 2>/dev/null)"
cpus=$(getconf _NPROCESSORS_ONLN 2>/dev/null)
[ -n "$cpus" ] || cpus=$(nproc 2>/dev/null)
[ -n "$cpus" ] || cpus=$(sysctl -n hw.ncpu 2>/dev/null)
em cpus "${cpus:-0}"
mem=""
if [ "$(uname -s 2>/dev/null)" = Darwin ]; then
  mem=$(sysctl -n hw.memsize 2>/dev/null)
elif [ -r /proc/meminfo ]; then
  mem=$(awk '/^MemTotal:/ { printf "%.0f\n", $2 * 1024; exit }' /proc/meminfo 2>/dev/null)
fi
[ -n "$mem" ] || mem=$(sysctl -n hw.memsize 2>/dev/null)
[ -n "$mem" ] || mem=$(sysctl -n hw.physmem 2>/dev/null)
em mem_total_bytes "${mem:-0}"
for c in bash tmux setsid ps rsync sha256sum base64 stty flock python3 realpath; do
  if command -v "$c" >/dev/null 2>&1; then em "have_$c" yes; else em "have_$c" no; fi
done
"#;

pub(super) struct StaticFacts {
    pub os: String,
    pub kernel: String,
    pub arch: String,
    pub cpus: u64,
    pub mem_total_bytes: u64,
    pub boot_id: Option<String>,
    pub capabilities: Value,
}

pub(super) struct Observed {
    pub facts: StaticFacts,
    pub instructions: Value,
    pub cached: bool,
}

/// A cached card is reusable only when it is the same boot and still has the
/// shape this probe writes; a corrupt entry degrades to a fresh probe.
fn valid_cached(card: &Value) -> bool {
    ["os", "kernel", "arch"]
        .into_iter()
        .all(|key| card[key].is_string())
        && ["cpus", "mem_total_bytes"]
            .into_iter()
            .all(|key| card[key].is_u64())
        && card["capabilities"].as_object().is_some_and(|fields| {
            CAPABILITIES
                .iter()
                .all(|name| fields.get(*name).is_some_and(Value::is_boolean))
        })
}

fn cached_facts(card: &Value) -> StaticFacts {
    StaticFacts {
        os: card["os"].as_str().unwrap_or_default().to_owned(),
        kernel: card["kernel"].as_str().unwrap_or_default().to_owned(),
        arch: card["arch"].as_str().unwrap_or_default().to_owned(),
        cpus: card["cpus"].as_u64().unwrap_or(0),
        mem_total_bytes: card["mem_total_bytes"].as_u64().unwrap_or(0),
        boot_id: card["boot_id"]
            .as_str()
            .filter(|boot| !boot.is_empty())
            .map(str::to_owned),
        capabilities: card["capabilities"]
            .as_object()
            .cloned()
            .map_or_else(|| json!({}), Value::Object),
    }
}

pub(super) fn observe(
    client: &Client,
    host: &str,
    limit: usize,
    cached: Option<&Value>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Observed, Error> {
    let cached = cached.filter(|card| valid_cached(card));
    let desired = cached
        .and_then(|card| card["boot_id"].as_str())
        .filter(|boot| !boot.is_empty());
    let values = run(client, host, &script(limit, desired), cancelled)?;
    let matched =
        desired.is_some_and(|boot| values.get("boot_id").is_some_and(|seen| seen == boot));
    let reuse = cached.filter(|_| matched);
    Ok(Observed {
        facts: reuse.map_or_else(|| facts(&values), cached_facts),
        instructions: instructions(&values, limit)?,
        cached: reuse.is_some(),
    })
}

fn facts(values: &BTreeMap<String, String>) -> StaticFacts {
    let capabilities = CAPABILITIES
        .iter()
        .map(|name| {
            (
                (*name).to_owned(),
                Value::Bool(values.get(&format!("have_{name}")).map(String::as_str) == Some("yes")),
            )
        })
        .collect::<Map<String, Value>>();
    StaticFacts {
        os: values
            .get("os")
            .cloned()
            .unwrap_or_else(|| "unknown".into()),
        kernel: values.get("kernel").cloned().unwrap_or_default(),
        arch: values.get("arch").cloned().unwrap_or_default(),
        cpus: number(values, "cpus"),
        mem_total_bytes: number(values, "mem_total_bytes"),
        boot_id: values
            .get("boot_id")
            .filter(|boot| !boot.is_empty())
            .cloned(),
        capabilities: Value::Object(capabilities),
    }
}

fn number(values: &BTreeMap<String, String>, key: &str) -> u64 {
    values
        .get(key)
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

fn instructions(values: &BTreeMap<String, String>, limit: usize) -> Result<Value, Error> {
    // The schema fixes the reported path; the probe still expands it remotely
    // so it reads the account's own file.
    let path = "~/.config/rhost/AGENTS.md";
    let present = values.get("instr_present").map(String::as_str) == Some("yes");
    let encoded = values.get("instr_encoding").map(String::as_str) == Some("base64");
    let mut truncated = false;
    let content = if !present {
        String::new()
    } else if !encoded {
        truncated = true;
        String::new()
    } else {
        let bytes = crate::base64::decode(values.get("instr_data").map_or("", String::as_str))
            .ok_or_else(|| {
                Error::new(
                    "INTERNAL",
                    "brief probe returned invalid instruction encoding",
                )
            })?;
        let observed = bytes.len();
        let (text, cut) = utf8_prefix(&bytes, limit);
        truncated |= cut || observed > limit;
        text.to_owned()
    };
    Ok(json!({
        "present": present,
        "path": path,
        "content": content,
        "truncated": truncated,
    }))
}

/// The longest valid UTF-8 prefix of `bytes` that is at most `max` bytes, and
/// whether anything was dropped. Decoding stops at the first invalid sequence,
/// so an invalid file degrades to its readable prefix rather than failing the
/// whole brief.
fn utf8_prefix(bytes: &[u8], max: usize) -> (&str, bool) {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => std::str::from_utf8(&bytes[..error.valid_up_to()]).unwrap_or_default(),
    };
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], end < bytes.len())
}

fn run(
    client: &Client,
    host: &str,
    script: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<BTreeMap<String, String>, Error> {
    let observation = Observation::new(client, cancelled);
    observation.check()?;
    let run = observation.partial(host, script, PROBE_TIMEOUT, PROBE_CAPTURE)?;
    if let Some(error) = run.failure {
        return Err(error);
    }
    if run.status != Some(0) {
        return Err(Error::new(
            "INTERNAL",
            "brief probe did not return completion evidence",
        ));
    }
    Ok(parse(&run.stdout))
}

fn parse(stdout: &str) -> BTreeMap<String, String> {
    stdout
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

fn script(limit: usize, cached_boot: Option<&str>) -> String {
    let mut script = BOOT_BLOCK.replace("@FREEBSD_ID@", crate::transport::boot::FREEBSD_ID);
    if let Some(boot) = cached_boot {
        script.push_str(&format!(
            "if [ \"$boot\" != {} ]; then\n",
            crate::shell::quote(boot)
        ));
    }
    script.push_str(STATIC_BLOCK);
    if cached_boot.is_some() {
        script.push_str("fi\n");
    }
    script.push_str(&instructions_block(limit));
    script
}

fn instructions_block(limit: usize) -> String {
    format!(
        r#"p="$HOME/.config/rhost/AGENTS.md"
em instr_present no
em instr_encoding none
em instr_data ""
if [ -f "$p" ] && [ ! -L "$p" ]; then
  em instr_present yes
  if [ -r "$p" ] && command -v base64 >/dev/null 2>&1; then
    (
      exec 9< "$p" || exit 0
      if [ "$(uname -s)" = FreeBSD ]; then
        # Base systems without fdescfs can stat the open descriptor via stdin.
        opened=$(LC_ALL=C stat -f '%d:%i:%HT' <&9) || exit 0
        case "$opened" in *":Regular File") ;; *) exit 0 ;; esac
        current=$(LC_ALL=C stat -f '%d:%i:%HT' "$p") || exit 0
        [ "$opened" = "$current" ] || exit 0
      else
        [ -f /dev/fd/9 ] && [ ! -L "$p" ] && [ "$p" -ef /dev/fd/9 ] || exit 0
      fi
      data=$(set -o pipefail; head -c {read} <&9 | base64 | tr -d '\n') || exit 0
      em instr_encoding base64
      em instr_data "$data"
    ) 2>/dev/null
  fi
fi
"#,
        read = limit + 1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_value_lines_keep_every_character_after_the_first_equals() {
        let values = parse("os=Example Linux\ninstr_data=YWJjZA==\n\nignored\n");
        assert_eq!(values.get("os").map(String::as_str), Some("Example Linux"));
        assert_eq!(
            values.get("instr_data").map(String::as_str),
            Some("YWJjZA==")
        );
        assert_eq!(values.len(), 2);
    }

    #[test]
    fn utf8_truncation_never_splits_a_character() {
        let text = "ab\u{00e9}\u{1f600}z";
        let bytes = text.as_bytes();
        let (prefix, cut) = utf8_prefix(bytes, 3);
        assert_eq!(prefix, "ab");
        assert!(cut);
        let (prefix, cut) = utf8_prefix(bytes, 4);
        assert_eq!(prefix, "ab\u{00e9}");
        assert!(cut);
        let (prefix, cut) = utf8_prefix(bytes, bytes.len());
        assert_eq!(prefix, text);
        assert!(!cut);
    }

    #[test]
    fn an_invalid_tail_degrades_to_the_readable_prefix() {
        let bytes = b"hello\xff";
        let (prefix, cut) = utf8_prefix(bytes, 32);
        assert_eq!(prefix, "hello");
        assert!(cut);
    }

    #[test]
    fn instructions_are_bounded_and_report_truncation() -> Result<(), Error> {
        let mut values = BTreeMap::new();
        values.insert("instr_present".into(), "yes".into());
        values.insert("instr_encoding".into(), "base64".into());
        values.insert(
            "instr_data".into(),
            crate::base64::encode("h\u{00e9}llo".as_bytes()),
        );
        let full = instructions(&values, 16)?;
        assert_eq!(full["present"], true);
        assert_eq!(full["content"], "h\u{00e9}llo");
        assert_eq!(full["truncated"], false);

        let short = instructions(&values, 2)?;
        assert_eq!(short["content"], "h");
        assert_eq!(short["truncated"], true);

        values.insert("instr_data".into(), "not base64".into());
        assert!(instructions(&values, 16).is_err());
        Ok(())
    }

    #[test]
    fn an_unreadable_or_absent_file_never_claims_empty_content() -> Result<(), Error> {
        let mut values = BTreeMap::new();
        values.insert("instr_present".into(), "yes".into());
        values.insert("instr_encoding".into(), "none".into());
        let card = instructions(&values, 16)?;
        assert_eq!(card["present"], true);
        assert_eq!(card["content"], "");
        assert_eq!(card["truncated"], true);

        values.insert("instr_present".into(), "no".into());
        let card = instructions(&values, 16)?;
        assert_eq!(card["present"], false);
        assert_eq!(card["content"], "");
        assert_eq!(card["truncated"], false);
        Ok(())
    }

    #[test]
    fn a_cached_card_must_have_the_probe_shape() {
        let capabilities = CAPABILITIES
            .iter()
            .map(|name| ((*name).to_owned(), Value::Bool(true)))
            .collect::<Map<String, Value>>();
        let card = json!({
            "boot_id": "00000000-0000-0000-0000-000000000001",
            "os": "Example Linux",
            "kernel": "1.0",
            "arch": "x86_64",
            "cpus": 4,
            "mem_total_bytes": 1024,
            "capabilities": capabilities,
        });
        assert!(valid_cached(&card));
        assert!(!valid_cached(&Value::Null));
        assert!(!valid_cached(&json!({
            "os": "x",
            "kernel": "",
            "arch": "",
            "cpus": 0,
            "mem_total_bytes": 0,
            "capabilities": {},
        })));
        let facts = cached_facts(&card);
        assert_eq!(facts.cpus, 4);
        assert_eq!(
            facts.boot_id.as_deref(),
            Some("00000000-0000-0000-0000-000000000001")
        );
    }
}
