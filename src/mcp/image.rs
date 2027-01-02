//! Native image results: image bytes travel as image content, never as schema JSON.
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::Value;

/// Keep base64 out of `structured_content` and the metadata text item; the
/// protocol image item is the only place the bytes appear.
pub(super) fn respond(mut result: Value, full: bool) -> CallToolResult {
    if result["ok"] != true {
        return CallToolResult::structured_error(result);
    }
    let images = collect(&result);
    if full && images.is_empty() {
        return CallToolResult::structured(result);
    }
    if !images.is_empty() {
        strip(&mut result);
    }
    let mut content = images
        .into_iter()
        .map(|(data, media_type)| ContentBlock::image(data, media_type))
        .collect::<Vec<_>>();
    content.push(ContentBlock::text(if full {
        result.to_string()
    } else {
        super::compact::text(&result)
    }));
    let mut answer = CallToolResult::success(content);
    answer.structured_content = Some(result);
    answer
}

fn collect(result: &Value) -> Vec<(String, String)> {
    let mut images = Vec::new();
    let data = &result["data"];
    push(data, &mut images);
    if let Some(items) = data["items"].as_array() {
        for item in items {
            push(&item["data"], &mut images);
        }
    }
    images
}

fn push(data: &Value, images: &mut Vec<(String, String)>) {
    if data["kind"] != "image" {
        return;
    }
    if let (Some(payload), Some(media_type)) =
        (data["data_base64"].as_str(), data["media_type"].as_str())
    {
        images.push((payload.to_string(), media_type.to_string()));
    }
}

fn strip(result: &mut Value) {
    let Some(data) = result.get_mut("data") else {
        return;
    };
    strip_data(data);
    if let Some(items) = data.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            if let Some(data) = item.get_mut("data") {
                strip_data(data);
            }
        }
    }
}

fn strip_data(data: &mut Value) {
    if data["kind"] == "image"
        && let Some(object) = data.as_object_mut()
    {
        object.remove("data_base64");
    }
}
