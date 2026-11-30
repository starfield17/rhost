//! Whole-image result validation at the verified file boundary.
use super::request::bad_answer;
use crate::remote::Error;
use serde_json::Value;

pub(super) fn validate(answer: Value, requested: &str, cap: usize) -> Result<Value, Error> {
    let text = |key: &str| answer.get(key).and_then(Value::as_str);
    let (Some(path), Some(from), Some(hash), Some(media), Some(encoding), Some(data)) = (
        text("path"),
        text("requested_path"),
        text("sha256"),
        text("media_type"),
        text("encoding"),
        text("data_base64"),
    ) else {
        return Err(bad_answer());
    };
    let bytes = answer["bytes"].as_u64().ok_or_else(bad_answer)?;
    let size = usize::try_from(bytes).map_err(|_| bad_answer())?;
    if answer["kind"] != "image"
        || from != requested
        || !path.starts_with('/')
        || crate::domain::Sha256::new(hash.to_string()).is_err()
        || encoding != "base64"
        || size > cap
    {
        return Err(bad_answer());
    }
    let decoded = crate::base64::decode(data).ok_or_else(bad_answer)?;
    if decoded.len() != size
        || image_media(&decoded) != Some(media)
        || crate::caller::digest(&decoded) != hash
    {
        return Err(bad_answer());
    }
    Ok(answer)
}

/// The same four signatures the helper uses, re-checked on the client side.
fn image_media(bytes: &[u8]) -> Option<&'static str> {
    const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
    if bytes.starts_with(&PNG) {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}
