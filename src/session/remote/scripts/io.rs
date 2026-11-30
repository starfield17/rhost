//! `io`: raw input into a pane, and the pane log read back out.

use super::shared::{FLOCK_PREFLIGHT, RESOLVE_FUNC, TMUX_PREFLIGHT, preamble};
use crate::base64;
use crate::shell;

/// What `send` injects: raw text, raw text followed by Enter, or one key name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SendKind {
    Data,
    DataEnter,
    Key,
}

/// Injects raw input into the pane. No completion boundary is expected: this is
/// the path for REPLs, debuggers and control keys.
pub fn send(name_or_id: &str, kind: SendKind, payload: &str) -> String {
    let mut out = String::new();
    out.push_str(&preamble());
    out.push_str(RESOLVE_FUNC);
    out.push_str(&format!(
        "RHOST_RESOLVE {} || {{ echo RHOST_ERR=nosession; exit 0; }}\n",
        shell::quote(name_or_id)
    ));
    out.push_str(TMUX_PREFLIGHT);
    out.push_str(FLOCK_PREFLIGHT);
    out.push_str("DIR=\"$RHOST_DIR\"; TMUX=\"$RHOST_TMUX\"; LOCK=\"$DIR/lock\"\n");
    out.push_str("exec 9>\"$LOCK\" || { echo RHOST_ERR=nosession; exit 0; }\n");
    out.push_str("flock -n 9 || { echo RHOST_ERR=locked; exit 0; }\n");
    out.push_str(
        "tmux has-session -t \"$TMUX\" 2>/dev/null || { echo RHOST_ERR=nosession; exit 0; }\n",
    );
    out.push_str("BUF=rhost_send_$$\n");
    out.push_str("cleanup() { tmux delete-buffer -b \"$BUF\" 2>/dev/null; }\n");
    out.push_str("trap cleanup EXIT; trap 'exit 1' HUP INT TERM\n");
    out.push_str("TTY=$(tmux display-message -p -t \"$TMUX:0.0\" '#{pane_tty}' 2>/dev/null)\n");
    out.push_str("[ -n \"$TTY\" ] || { echo RHOST_ERR=notty; exit 0; }\n");
    out.push_str("stty -echo < \"$TTY\" 2>/dev/null || { echo RHOST_ERR=notty; exit 0; }\n");
    if kind == SendKind::Key {
        out.push_str(&format!(
            "tmux send-keys -t \"$TMUX:0.0\" {} || {{ echo RHOST_ERR=inputuncertain; exit 0; }}\n",
            shell::quote(payload)
        ));
    } else {
        out.push_str(&format!(
            "printf '%s' '{}' | base64 -d | tmux load-buffer -b \"$BUF\" - || {{ echo RHOST_ERR=inputfailed; exit 0; }}\n",
            base64::encode(payload.as_bytes())
        ));
        out.push_str("tmux paste-buffer -b \"$BUF\" -t \"$TMUX:0.0\" 2>/dev/null || { echo RHOST_ERR=inputuncertain; exit 0; }\n");
        out.push_str("tmux delete-buffer -b \"$BUF\" 2>/dev/null || { echo RHOST_ERR=inputuncertain; exit 0; }\n");
        if kind == SendKind::DataEnter {
            out.push_str("tmux send-keys -t \"$TMUX:0.0\" Enter || { echo RHOST_ERR=inputuncertain; exit 0; }\n");
        }
    }
    out.push_str("echo RHOST_OK=sent\n");
    out
}
/// Resolves a caller-supplied name or id to the canonical session id. This is
/// what lets a local caller cursor be keyed by identity even when the caller
/// typed a name.
pub fn resolve(name_or_id: &str) -> String {
    let mut out = String::new();
    out.push_str(&preamble());
    out.push_str(RESOLVE_FUNC);
    out.push_str(&format!(
        "RHOST_RESOLVE {} || {{ echo RHOST_ERR=nosession; exit 0; }}\n",
        shell::quote(name_or_id)
    ));
    out.push_str("echo \"RHOST_ID=$RHOST_ID\"\n");
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadOffset {
    Since(u64),
    Tail(u64),
}

/// Returns the raw pane log from byte offset `since` or tail bytes, base64-encoded, with
/// explicit cursors so a caller can poll incrementally.
pub fn read(name_or_id: &str, offset: ReadOffset, max_bytes: usize) -> String {
    let max_bytes = if max_bytes == 0 {
        crate::session::MAX_READ_BYTES
    } else {
        max_bytes
    };
    let mut out = String::new();
    out.push_str(&preamble());
    out.push_str(RESOLVE_FUNC);
    out.push_str(&format!(
        "RHOST_RESOLVE {} || {{ echo RHOST_ERR=nosession; exit 0; }}\n",
        shell::quote(name_or_id)
    ));
    out.push_str("echo \"RHOST_ID=$RHOST_ID\"\n");
    out.push_str("DIR=\"$RHOST_DIR\"; LOG=\"$DIR/pty.log\"\n");
    out.push_str("LOG=$(printf '%s' \"$LOG\" | sed 's#/$##')\n");
    out.push_str("size=$(wc -c < \"$LOG\" 2>/dev/null || echo 0)\n");
    out.push_str("size=$((size))\n");
    match offset {
        ReadOffset::Since(since) => {
            out.push_str(&format!("since={since}\n"));
            out.push_str("[ \"$since\" -gt \"$size\" ] && since=$size\n");
        }
        ReadOffset::Tail(tail) => {
            out.push_str(&format!("tail={tail}\n"));
            out.push_str(
                "if [ \"$size\" -gt \"$tail\" ]; then since=$((size - tail)); else since=0; fi\n",
            );
        }
    }
    // Hold one bounded page in base64: raw shell substitution would discard
    // trailing newlines and NUL bytes. Counting and delivering the same page
    // also prevents appends between reads from contradicting the cursors.
    out.push_str(&format!(
        "page=$(tail -c +$((since+1)) \"$LOG\" 2>/dev/null | head -c \"$((size - since))\" | head -c {max_bytes} | base64 -w0)\n"
    ));
    out.push_str("inc=$(printf '%s' \"$page\" | base64 -d | wc -c)\ninc=$((inc))\n");
    out.push_str("echo \"RHOST_FROM=$since\"\n");
    out.push_str("echo \"RHOST_NEXT=$((since + inc))\"\n");
    out.push_str("echo \"RHOST_SIZE=$size\"\n");
    out.push_str("printf '%s\\n' \"$page\"\n");
    out
}

/// Returns the rendered pane, its dimensions, and whether the byte bound held
/// back content. Unlike `read`, this is a snapshot: there is no cursor and no
/// append race to reconcile.
pub fn read_screen(name_or_id: &str, max_bytes: usize) -> String {
    let max_bytes = if max_bytes == 0 {
        crate::session::DEFAULT_SCREEN_READ_BYTES
    } else {
        max_bytes
    };
    let mut out = String::new();
    out.push_str(&preamble());
    out.push_str(RESOLVE_FUNC);
    out.push_str(&format!(
        "RHOST_RESOLVE {} || {{ echo RHOST_ERR=nosession; exit 0; }}\n",
        shell::quote(name_or_id)
    ));
    out.push_str("echo \"RHOST_ID=$RHOST_ID\"\n");
    out.push_str(TMUX_PREFLIGHT);
    out.push_str("TMUX=\"$RHOST_TMUX\"\n");
    out.push_str(
        "tmux has-session -t \"$TMUX\" 2>/dev/null || { echo RHOST_ERR=nosession; exit 0; }\n",
    );
    out.push_str("dims=$(tmux display-message -p -t \"$TMUX:0.0\" '#{pane_height} #{pane_width}' 2>/dev/null)\n");
    out.push_str("rows=${dims%% *}; cols=${dims#* }\n");
    out.push_str("case \"$rows\" in ''|*[!0-9]*) echo RHOST_ERR=protocol; exit 0;; esac\n");
    out.push_str("case \"$cols\" in ''|*[!0-9]*) echo RHOST_ERR=protocol; exit 0;; esac\n");
    out.push_str(&format!("lim={max_bytes}\n"));
    out.push_str(
        r#"page=$(set -o pipefail
  tmux capture-pane -t "$TMUX:0.0" -p -J 2>/dev/null |
    { head -c "$((lim + 1))" && cat >/dev/null; } | base64 -w0
) || { echo RHOST_ERR=protocol; exit 0; }
total=$((${#page} / 4 * 3))
case "$page" in *==) total=$((total - 2));; *=) total=$((total - 1));; esac
truncated=0
if [ "$total" -gt "$lim" ]; then
  truncated=1
  page=$(printf '%s' "$page" | base64 -d | head -c "$lim" | base64 -w0)
fi
"#,
    );
    out.push_str("echo \"RHOST_ROWS=$rows\"\n");
    out.push_str("echo \"RHOST_COLS=$cols\"\n");
    out.push_str("echo \"RHOST_TRUNCATED=$truncated\"\n");
    out.push_str("printf '%s\\n' \"$page\"\n");
    out
}
