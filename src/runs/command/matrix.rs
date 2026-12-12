use super::{Input, json, milliseconds, program};
pub(super) fn matrix_document(p: &crate::cli::Parsed) -> Result<Input, String> {
    if p.operands.len() > 1 {
        return Err("matrix expects hosts in --hosts".into());
    }
    let (program, environment) = program(p)?;
    let mut params = json!({
        "hosts":p.value("hosts").unwrap_or_default().split(',').collect::<Vec<_>>(),
        "program":program,
        "environment":environment,
        "wait":!(p.bool_flag("no-wait") || p.bool_flag("detach"))
    });
    for (flag, key) in [
        ("at", "tree"),
        ("subdir", "subdir"),
        ("tag", "idempotency_tag"),
        ("containment", "containment"),
    ] {
        if let Some(value) = p.value(flag) {
            params[key] = value.into();
        }
    }
    for (flag, key) in [
        ("deadline", "deadline_ms"),
        ("timeout", "timeout_ms"),
        ("ttl", "ttl_s"),
    ] {
        if let Some(value) = p.value(flag) {
            let ms = milliseconds(Some(value))?;
            params[key] = if flag == "ttl" { ms.div_ceil(1000) } else { ms }.into();
        }
    }
    if let Some(value) = p.value("max-bytes") {
        params["max_bytes"] = value
            .parse::<u64>()
            .map_err(|_| "invalid max-bytes")?
            .into();
    }
    Ok(Input::Document(
        json!({"schema_version":9,"operation":"run.matrix","params":params}).to_string(),
    ))
}
