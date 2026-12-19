use super::{Fields, Map, Routed, local, targeted};
pub(super) fn brief(fields: &mut Fields) -> Result<Routed, String> {
    let action = fields.string("action")?.unwrap_or_else(|| "brief".into());
    let mut params = Map::new();
    match action.as_str() {
        "brief" => {
            let host = fields.required_string("host")?;
            let boot = fields.string("if_boot_id")?;
            if let Some(refresh) = fields.boolean("refresh")? {
                params.insert("refresh".into(), refresh.into());
            }
            fields.take_into(&mut params, &["max_instructions_bytes"]);
            fields.finish()?;
            Ok(targeted("host.brief", host, params, boot))
        }
        "hosts" => {
            if fields.take("host").is_some() {
                return Err("hosts reads local OpenSSH configuration and takes no host".into());
            }
            fields.finish()?;
            Ok(local("hosts", params))
        }
        "audit" => {
            if let Some(filter_host) = fields.string("host")? {
                params.insert("host".into(), filter_host.into());
            }
            fields.take_into(&mut params, &["limit"]);
            fields.finish()?;
            Ok(local("audit", params))
        }
        "doctor" => {
            let host = fields.required_string("host")?;
            let boot = fields.string("if_boot_id")?;
            if let Some(fresh) = fields.boolean("refresh")? {
                params.insert("fresh".into(), fresh.into());
            }
            fields.take_into(&mut params, &["timeout_ms"]);
            fields.finish()?;
            Ok(targeted("doctor", host, params, boot))
        }
        "observe" => {
            let host = fields.required_string("host")?;
            let boot = fields.string("if_boot_id")?;
            fields.take_into(
                &mut params,
                &["timeout_ms", "after_boot", "expect_host_key", "until"],
            );
            fields.finish()?;
            Ok(targeted("connection.observe", host, params, boot))
        }
        "wait" => {
            let host = fields.required_string("host")?;
            fields.take_into(
                &mut params,
                &["timeout_ms", "after_boot", "expect_host_key", "until"],
            );
            fields.finish()?;
            Ok(targeted("connection.wait", host, params, None))
        }
        "connection_status" => {
            let host = fields.required_string("host")?;
            let boot = fields.string("if_boot_id")?;
            fields.finish()?;
            Ok(targeted("connection.status", host, params, boot))
        }
        _ => Err(
            "action must be brief, hosts, audit, doctor, observe, wait, or connection_status"
                .into(),
        ),
    }
}
