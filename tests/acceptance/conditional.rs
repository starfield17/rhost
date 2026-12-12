use crate::support::{Harness, envelope};
#[test]
fn cursor_and_geometry_are_checked_after_locking_before_input() -> Result<(), String> {
    let h = Harness::open("pane-guards")?;
    h.stub(
        "ssh",
        "for argument in \"$@\"; do remote=\"$argument\"; done\nexec /bin/bash -c \"$remote\"",
    )?;
    h.stub(
        "setsid",
        "if [ \"$1\" = bash ] && [ \"$2\" = -lc ]; then shift 2; exec /bin/bash -c \"$@\"; fi\nexec \"$@\"",
    )?;
    let remote = h.path("remote");
    let session = remote.join("sessions/s_ab");
    std::fs::create_dir_all(&session).map_err(|e| e.to_string())?;
    std::fs::write(
        session.join("meta.json"),
        r#"{"name":"work","tmux_session":"rhost_s_ab"}"#,
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(session.join("pty.log"), "hello\n>>> ").map_err(|e| e.to_string())?;
    let h = h.env("RHOST_REMOTE_STATE", remote.to_str().ok_or("path")?);
    h.stub("base64", "if [ \"$1\" = -w0 ]; then /usr/bin/base64 | tr -d '\\n'; else exec /usr/bin/base64 \"$@\"; fi")?;
    h.stub("flock",r#"if [ -f "$RHOST_REMOTE_STATE/append" ]; then printf x >> "$RHOST_REMOTE_STATE/sessions/s_ab/pty.log"; fi
exit 0"#)?;
    h.stub("stty", "exit 0")?;
    h.stub(
        "tmux",
        r#"
case "$1" in
  has-session|delete-buffer) exit 0;;
  display-message)
    case "$*" in
      *pane_tty*) echo /dev/null;;
      *pane_id*) echo "%1@80x24";;
      *) echo '24 80';;
    esac;;
  capture-pane) echo 'fresh screen';;
  send-keys) echo sent >> "$RHOST_REMOTE_STATE/input";;
  *) exit 2;;
esac"#,
    )?;
    let (_, page) = envelope(
        &h,
        &[
            "session",
            "read",
            "gpu",
            "work",
            "--contains",
            ">>>",
            "--timeout",
            "3s",
            "--json",
        ],
    )?;
    let cursor = page["data"]["cursor"]
        .as_str()
        .ok_or_else(|| page.to_string())?;
    assert_eq!(cursor, "s_ab@%1@80x24:10");
    let send = |token: &str| {
        envelope(
            &h,
            &[
                "session",
                "send",
                "gpu",
                "work",
                "--key",
                "Enter",
                "--if-cursor",
                token,
                "--if-tail-contains",
                ">>>",
                "--json",
            ],
        )
    };
    let (_, ok) = send(cursor)?;
    assert_eq!(ok["data"]["sent"], true, "{ok}");
    let (_, changed) = send("s_ab@%1@90x24:10")?;
    assert_eq!(changed["error"]["code"], "SESSION_CONFLICT", "{changed}");
    std::fs::write(remote.join("append"), "").map_err(|e| e.to_string())?;
    let (_, stale) = send(cursor)?;
    assert_eq!(stale["error"]["code"], "SESSION_CONFLICT", "{stale}");
    assert_eq!(stale["error"]["retryable"], false);
    assert_eq!(stale["error"]["recovery"]["submission"], "not_submitted");
    assert_eq!(stale["data"]["next"], 11);
    assert_eq!(stale["data"]["content"], "fresh screen\n");
    assert_eq!(
        std::fs::read_to_string(remote.join("input")).map_err(|e| e.to_string())?,
        "sent\n"
    );
    Ok(())
}
