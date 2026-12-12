//! Bind cursors to the canonical session, tmux pane and its geometry.
//! No client-side state is required to verify a token.
use super::{ScreenResult, parse_screen};
use crate::remote::Error;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Default, PartialEq, Eq)]
pub struct Guard {
    pub cursor: Option<String>,
    pub screen: Option<String>,
    pub tail: Option<String>,
}
impl Guard {
    pub(super) fn validate(&self) -> Result<(), Error> {
        for token in [&self.cursor, &self.screen].into_iter().flatten() {
            if token.is_empty() || token.len() > 512 || token.contains(['\n', '\r', '\0']) {
                return Err(Error::new("CONFIG_INVALID", "invalid pane guard"));
            }
        }
        if let Some(text) = &self.tail {
            literal(text, 4096)?;
        }
        Ok(())
    }
}
pub(super) fn literal(text: &str, limit: usize) -> Result<(), Error> {
    if text.is_empty() || text.len() > limit || text.contains(['\0', '\r', '\n']) {
        return Err(Error::new(
            "CONFIG_INVALID",
            "expected a nonempty single-line pattern within the byte budget",
        ));
    }
    Ok(())
}
fn malformed() -> Error {
    Error::new("SESSION_UNHEALTHY", "invalid pane evidence")
}
pub(super) fn pane(text: &str) -> Result<(Option<String>, &str), Error> {
    let Some(header) = text.strip_prefix("RHOST_PANE=") else {
        return Ok((None, text));
    };
    let (token, body) = header.split_once('\n').ok_or_else(malformed)?;
    let (session, rest) = token.split_once("@%").ok_or_else(malformed)?;
    let (id, dimensions) = rest.split_once('@').ok_or_else(malformed)?;
    let (cols, rows) = dimensions.split_once('x').ok_or_else(malformed)?;
    if !body.starts_with(&format!("RHOST_ID={session}\n"))
        || id.parse::<u32>().is_err()
        || [cols, rows]
            .iter()
            .any(|n| !n.parse::<u32>().is_ok_and(|n| n > 0))
    {
        return Err(malformed());
    }
    Ok((Some(token.into()), body))
}
pub(super) fn digest(pane: Option<&str>, screen: &ScreenResult) -> Option<String> {
    let pane = pane?;
    (!screen.truncated && pane.ends_with(&format!("@{}x{}", screen.cols, screen.rows))).then(|| {
        format!(
            "{pane}:{}",
            Sha256::digest(&screen.data)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        )
    })
}
pub(super) fn conflict(text: &str) -> Result<Value, Error> {
    let (next, body) = text
        .strip_prefix("RHOST_CONFLICT=")
        .and_then(|s| s.split_once('\n'))
        .ok_or_else(malformed)?;
    let next = next.parse::<u64>().map_err(|_| malformed())?;
    let (token, body) = pane(body)?;
    let token = token.ok_or_else(malformed)?;
    let screen = parse_screen(body).map_err(|_| malformed())?;
    if screen.data.len() > 4096 {
        return Err(malformed());
    }
    Ok(
        json!({"sent":false,"session_id":screen.id,"pane_id":token,"next":next,
        "cursor":format!("{token}:{next}"),"rows":screen.rows,"cols":screen.cols,
        "screen_digest":digest(Some(&token),&screen),"truncated":screen.truncated,
        "content":crate::shell::strip_ansi(&String::from_utf8_lossy(&screen.data))}),
    )
}
