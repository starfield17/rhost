//! Exercise the generated session helper in bash with failing tmux commands.
//! This uses local stand-ins for tools; no SSH target or real pane is needed.

use super::{ReadOffset, SendKind, close, exec, read, send};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn executable(path: &Path, body: &str) -> Result<(), String> {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).map_err(|error| error.to_string())?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .map_err(|error| error.to_string())
}

fn run(script: &str, root: &Path, mode: &str) -> Result<String, String> {
    let output = Command::new("/bin/bash")
        .arg("-c")
        .arg(script)
        .env("RHOST_REMOTE_STATE", root.join("remote"))
        .env("RHOST_TEST_MODE", mode)
        .env("RHOST_TEST_TTY", root.join("tty"))
        .env("RHOST_TEST_KILLED", root.join("killed"))
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", root.join("bin").display()),
        )
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "helper exited {:?}: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    String::from_utf8(output.stdout).map_err(|error| error.to_string())
}

#[test]
fn send_and_close_refuse_unconfirmed_tmux_effects() -> Result<(), String> {
    let root = std::env::temp_dir().join(format!("rhost-session-helper-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let bin = root.join("bin");
    let session = root.join("remote/sessions/s_ab");
    std::fs::create_dir_all(&bin).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&session).map_err(|error| error.to_string())?;
    std::fs::write(root.join("tty"), b"").map_err(|error| error.to_string())?;
    std::fs::write(
        session.join("meta.json"),
        r#"{"schema_version":1,"id":"s_ab","name":"work","tmux_session":"rhost_s_ab","created_at":"now"}"#,
    )
    .map_err(|error| error.to_string())?;
    executable(
        &bin.join("tmux"),
        r#"case "$1" in
  has-session) [ -f "$RHOST_TEST_KILLED" ] && exit 1; exit 0 ;;
  display-message) printf '%s\n' "$RHOST_TEST_TTY"; exit 0 ;;
  load-buffer) [ "$RHOST_TEST_MODE" = loadfail ] && exit 1; cat >/dev/null; exit 0 ;;
  paste-buffer) [ "$RHOST_TEST_MODE" = pastefail ] && exit 1; exit 0 ;;
  send-keys) case "$RHOST_TEST_MODE" in keyfail|enterfail) exit 1;; esac; exit 0 ;;
  delete-buffer) exit 0 ;;
  kill-session) [ "$RHOST_TEST_MODE" = killfail ] && exit 1; : > "$RHOST_TEST_KILLED"; exit 0 ;;
esac
exit 2"#,
    )?;
    executable(&bin.join("flock"), "exit 0")?;
    executable(&bin.join("stty"), "exit 0")?;
    executable(
        &bin.join("rm"),
        "[ \"$RHOST_TEST_MODE\" = rmfail ] && exit 1\nexec /bin/rm \"$@\"",
    )?;

    for (mode, kind, wanted) in [
        ("loadfail", SendKind::Data, "RHOST_ERR=inputfailed"),
        ("pastefail", SendKind::Data, "RHOST_ERR=inputuncertain"),
        ("enterfail", SendKind::DataEnter, "RHOST_ERR=inputuncertain"),
        ("keyfail", SendKind::Key, "RHOST_ERR=inputuncertain"),
    ] {
        let stdout = run(&send("work", kind, "text"), &root, mode)?;
        assert!(
            stdout.lines().any(|line| line == wanted),
            "{mode}: {stdout}"
        );
        assert!(!stdout.contains("RHOST_OK=sent"), "{mode}: {stdout}");
    }
    let stdout = run(&close("work"), &root, "killfail")?;
    assert!(stdout.contains("RHOST_ERR=closefailed"), "{stdout}");
    assert!(
        session.join("meta.json").exists(),
        "failed kill keeps state"
    );
    let stdout = run(&close("work"), &root, "rmfail")?;
    assert!(stdout.contains("RHOST_ERR=closefailed"), "{stdout}");
    assert!(
        session.join("meta.json").exists(),
        "failed cleanup keeps its record"
    );
    let stdout = run(&close("work"), &root, "present")?;
    assert!(stdout.contains("RHOST_OK=closed"), "{stdout}");
    assert!(!session.exists(), "confirmed close removes state");
    std::fs::remove_dir_all(&root).map_err(|error| error.to_string())?;
    Ok(())
}

/// SESSION-005: append after the size probe, before the page is read. This
/// forces the race without a timing assumption or a real terminal.
#[test]
fn read_pages_preserve_raw_bytes_and_snapshot_cursors() -> Result<(), String> {
    let root = std::env::temp_dir().join(format!("rhost-read-helper-{}", std::process::id()));
    let bin = root.join("bin");
    let session = root.join("remote/sessions/s_ab");
    std::fs::create_dir_all(&bin).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&session).map_err(|error| error.to_string())?;
    std::fs::write(session.join("meta.json"), r#"{"name":"work"}"#)
        .map_err(|error| error.to_string())?;
    executable(
        &bin.join("base64"),
        "if [ \"$1\" = -w0 ]; then /usr/bin/base64 | tr -d '\\n'; else exec /usr/bin/base64 \"$@\"; fi",
    )?;
    // Simulate BSD/macOS wc leading-space padding so RHOST_FROM normalization is tested on Linux too.
    executable(
        &bin.join("wc"),
        "size=$(/usr/bin/wc \"$@\")\nprintf '      %s\\n' \"$((size))\"",
    )?;
    executable(
        &bin.join("wc"),
        r#"size=$(/usr/bin/wc "$@")
if [ "$RHOST_TEST_MODE" = append ] && [ ! -f "$RHOST_REMOTE_STATE/appended" ]; then
  printf KLMNO >> "$RHOST_REMOTE_STATE/sessions/s_ab/pty.log"
  : > "$RHOST_REMOTE_STATE/appended"
fi
printf '%s\n' "$((size))""#,
    )?;
    for (body, offset, limit, mode, from, next, expected) in [
        (
            b"abcdefghij".as_slice(),
            ReadOffset::Tail(3),
            0,
            "static",
            7,
            10,
            b"hij".as_slice(),
        ),
        (
            b"abcdefghij",
            ReadOffset::Tail(20),
            4,
            "static",
            0,
            4,
            b"abcd",
        ),
        (b"", ReadOffset::Tail(3), 0, "static", 0, 0, b""),
        (
            b"abcdefghij",
            ReadOffset::Since(99),
            0,
            "static",
            10,
            10,
            b"",
        ),
        (
            b"a\0b\n\n",
            ReadOffset::Since(0),
            0,
            "static",
            0,
            5,
            b"a\0b\n\n",
        ),
        (
            b"abcdefghij",
            ReadOffset::Tail(3),
            0,
            "append",
            7,
            10,
            b"hij",
        ),
        (b"abcdefghij", ReadOffset::Tail(0), 0, "append", 10, 10, b""),
        (
            b"abcdefghij",
            ReadOffset::Since(7),
            0,
            "append",
            7,
            10,
            b"hij",
        ),
    ] {
        let appended = root.join("remote/appended");
        if appended.exists() {
            std::fs::remove_file(appended).map_err(|error| error.to_string())?;
        }
        std::fs::write(session.join("pty.log"), body).map_err(|error| error.to_string())?;
        let stdout = run(&read("work", offset, limit), &root, mode)?;
        let page = crate::session::parse_read(&stdout)
            .map_err(|error| format!("{offset:?} {mode}: {error:?}: {stdout}"))?;
        assert_eq!(
            (page.from, page.next, page.size),
            (from, next, body.len() as u64)
        );
        assert_eq!(page.data, expected, "{offset:?} {mode}");
    }
    std::fs::remove_dir_all(root).map_err(|error| error.to_string())?;
    Ok(())
}

/// SESSION-006 / SESSION-011: binary bytes before the completion marker, a
/// split-write flush between the marker prefix and `<exit>\007`, and a marker
/// arriving right on the deadline rollover must still decode cleanly.
#[test]
fn exec_handles_split_marker_flush_binary_output_and_settle() -> Result<(), String> {
    let root = std::env::temp_dir().join(format!("rhost-exec-helper-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let bin = root.join("bin");
    let session = root.join("remote/sessions/s_ex");
    std::fs::create_dir_all(&bin).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&session).map_err(|error| error.to_string())?;
    std::fs::write(root.join("tty"), b"").map_err(|error| error.to_string())?;
    std::fs::write(session.join("pty.log"), b"").map_err(|error| error.to_string())?;
    std::fs::write(
        session.join("meta.json"),
        r#"{"schema_version":1,"id":"s_ex","name":"work","tmux_session":"rhost_s_ex","shell":"bash","created_at":"now"}"#,
    )
    .map_err(|error| error.to_string())?;
    let token = "d".repeat(32);
    executable(
        &bin.join("tmux"),
        &format!(
            r#"log="$RHOST_REMOTE_STATE/sessions/s_ex/pty.log"
case "$1" in
  has-session) exit 0 ;;
  display-message)
    case "$*" in
      *pane_current_command*) printf 'bash\n' ;;
      *pane_tty*) printf '%s\n' "$RHOST_TEST_TTY" ;;
    esac
    exit 0 ;;
  send-keys)
    printf '\033]133;D;0\007' >> "$log"
    exit 0 ;;
  load-buffer)
    cat >/dev/null
    # Emit invalid UTF-8 + split completion marker prefix first, then code+BEL
    # and trailing PROMPT_COMMAND marker asynchronously.
    printf '\377\376hi\033]133;R;{token};' >> "$log"
    ( sleep 0.1; printf '4\007' >> "$log"; sleep 0.05; printf '\033]133;D;4\007' >> "$log" ) >/dev/null 2>&1 &
    exit 0 ;;
  delete-buffer) exit 0 ;;
esac
exit 2"#
        ),
    )?;
    executable(&bin.join("flock"), "exit 0")?;
    executable(&bin.join("stty"), "exit 0")?;
    executable(
        &bin.join("base64"),
        "if [ \"$1\" = -w0 ]; then /usr/bin/base64 | tr -d '\\n'; else exec /usr/bin/base64 \"$@\"; fi",
    )?;
    // Simulate BSD/macOS wc leading-space padding so RHOST_FROM normalization is tested on Linux too.
    executable(
        &bin.join("wc"),
        "size=$(/usr/bin/wc \"$@\")\nprintf '      %s\\n' \"$((size))\"",
    )?;
    let script = exec(
        "work",
        "sh -c 'exit 4'",
        std::time::Duration::from_secs(3),
        &token,
    );
    let stdout = run(&script, &root, "split")?;
    let parsed = crate::session::parse_exec(&stdout, &token);
    match parsed {
        crate::session::ExecResult::Completed {
            id,
            exit_code,
            output,
            range,
            ..
        } => {
            assert_eq!(id, "s_ex");
            assert_eq!(exit_code, 4);
            assert_eq!(output, b"\xff\xfehi");
            assert_eq!(range, Some((10, 14)));
        }
        other => {
            return Err(format!(
                "expected completed split marker, got {other:?}: {stdout}"
            ));
        }
    }
    // Post-exec settle waited for the trailing D;4 prompt marker before exiting.
    let log = std::fs::read(session.join("pty.log")).map_err(|e| e.to_string())?;
    assert!(
        log.windows(10).any(|w| w == b"\x1b]133;D;4\x07"),
        "expected post-exec settle to observe trailing prompt marker: {log:?}"
    );
    std::fs::remove_dir_all(&root).map_err(|error| error.to_string())?;
    Ok(())
}
