use super::mcp_client::Mcp;
use super::support::{Live, decode, shell_quote, text, wait_bounded, write};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGMwaDAAAAHEAOH9bJh8AAAAAElFTkSuQmCC";

struct Scratch<'a> {
    live: &'a Live,
    path: String,
}
impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        if let Err(error) = self.live.cleanup_remote(&self.path) {
            eprintln!("clean live scratch: {error}");
        }
    }
}

struct Instructions<'a> {
    scratch: &'a Scratch<'a>,
}

impl Instructions<'_> {
    fn setup(&self) -> Result<bool, String> {
        let reply = self.scratch.live.exec(&format!(
            r#"work={work}
config="$HOME/.config"; dir="$config/rhost"; path="$dir/AGENTS.md"
[ ! -e "$path" ] && [ ! -L "$path" ] || exit 0
if [ ! -d "$config" ]; then mkdir -- "$config" && : > "$work/made-config" || exit 1; fi
[ ! -L "$config" ] || exit 0
if [ ! -d "$dir" ]; then mkdir -- "$dir" && : > "$work/made-rhost" || exit 1; fi
[ ! -L "$dir" ] || exit 0
payload="$dir/.${{work##*/}}"
(set -C; printf 'ab\303\251z\n' > "$payload") || exit 1
: > "$work/made-payload"
ln -T -- "$payload" "$path" || exit 1
printf 'owned'
"#,
            work = shell_quote(&self.scratch.path),
        ))?;
        assert_eq!(reply.value["data"]["execution"]["exit_code"], 0);
        Ok(text(&reply.value, "/data/output/stdout/content")? == "owned")
    }
}

impl Drop for Instructions<'_> {
    fn drop(&mut self) {
        let cleanup = self.scratch.live.exec(&format!(
            r#"work={work}
config="$HOME/.config"; dir="$config/rhost"; path="$dir/AGENTS.md"
payload="$dir/.${{work##*/}}"
if [ -e "$work/made-payload" ]; then
    if [ ! -L "$path" ] && [ "$path" -ef "$payload" ]; then rm -- "$path"; fi
    rm -- "$payload"
fi
if [ -e "$work/made-rhost" ]; then rmdir -- "$dir" 2>/dev/null || :; fi
if [ -e "$work/made-config" ]; then rmdir -- "$config" 2>/dev/null || :; fi
"#,
            work = shell_quote(&self.scratch.path),
        ));
        if let Err(error) = cleanup {
            eprintln!("clean live instructions: {error}");
        }
    }
}

fn scoped(live: &Live, paths: &Scratch<'_>, args: &[&str]) -> Result<Value, String> {
    let child = live
        .command_with_env(args, "RHOST_REMOTE_STATE", Path::new(&paths.path))
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(decode(wait_bounded(child, Duration::from_secs(120))?, args)?.value)
}

#[test]
fn brief_cache_and_policy_survive_process_boundaries() -> Result<(), String> {
    let live = Live::new("brief-policy")?;
    let scratch = Scratch {
        live: &live,
        path: live.remote_dir()?,
    };
    let host = live.host();
    let args = ["brief", host, "--max-instructions-bytes", "0", "--json"];
    let cold = scoped(&live, &scratch, &args)?;
    assert_eq!(cold["ok"], true, "{cold}");
    assert_eq!(cold["data"]["static"]["cached"], false);
    assert_eq!(cold["data"]["static"]["helper_ready"], false);
    assert_eq!(cold["data"]["active"]["runs"], json!([]));
    let boot = text(&cold, "/data/static/boot_id")?;
    assert!(!boot.is_empty());
    assert_eq!(cold["data"]["instructions"]["content"], "");
    let cached = scoped(&live, &scratch, &args)?;
    assert_eq!(cached["data"]["static"]["cached"], true);
    assert_eq!(cached["data"]["static"]["helper_ready"], false);
    let fixture = Instructions { scratch: &scratch };
    if fixture.setup()? {
        let result = scoped(
            &live,
            &scratch,
            &["brief", host, "--max-instructions-bytes", "3", "--json"],
        )?;
        let instructions = &result["data"]["instructions"];
        assert_eq!(instructions["present"], true);
        assert_eq!(instructions["content"], "ab");
        assert_eq!(instructions["truncated"], true);
        eprintln!("remote instruction fixture verified at a UTF-8 boundary");
    } else {
        eprintln!("an existing remote instruction path was preserved");
    }
    drop(fixture);
    let prepared = scoped(&live, &scratch, &["helper", "prepare", host, "--json"])?;
    assert_eq!(prepared["ok"], true, "{prepared}");
    let warm = scoped(&live, &scratch, &args)?;
    assert_eq!(warm["data"]["static"]["cached"], true);
    assert_eq!(warm["data"]["static"]["boot_id"], boot);
    assert_eq!(warm["data"]["static"]["helper_ready"], true);
    assert_eq!(
        warm["data"]["static"]["generation"],
        prepared["data"]["generation"]
    );
    let refresh = scoped(&live, &scratch, &["brief", host, "--refresh", "--json"])?;
    assert_eq!(refresh["data"]["static"]["cached"], false);
    assert_eq!(refresh["data"]["static"]["boot_id"], boot);

    let policy = live.path("policy.toml");
    write(&policy, b"[defaults]\nread_only = true\n")?;
    let ssh = live.path("ssh");
    let invoked = live.path("ssh-invoked");
    write(
        &ssh,
        format!(
            "#!/bin/sh\n: > {}\nexit 98\n",
            shell_quote(&invoked.to_string_lossy())
        )
        .as_bytes(),
    )?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| e.to_string())?;
    let call = ["exec", host, "-c", "printf denied", "--json"];
    let mut command = live.command_with_env(&call, "RHOST_POLICY", &policy);
    let path = std::env::var_os("PATH").unwrap_or_default();
    command.env(
        "PATH",
        std::env::join_paths(std::iter::once(live.path("")).chain(std::env::split_paths(&path)))
            .map_err(|e| e.to_string())?,
    );
    let child = command.spawn().map_err(|e| e.to_string())?;
    let refused = decode(wait_bounded(child, Duration::from_secs(5))?, &call)?.value;
    assert_eq!(refused["error"]["code"], "POLICY_DENIED");
    assert_eq!(refused["error"]["recovery"]["stage"], "policy");
    assert_eq!(refused["error"]["recovery"]["submission"], "not_submitted");
    assert!(!invoked.exists());
    Ok(())
}

#[test]
fn core_stdio_lists_eight_tools_and_returns_native_remote_images() -> Result<(), String> {
    let live = Live::new("mcp-v7-core")?;
    let scratch = Scratch {
        live: &live,
        path: live.remote_dir()?,
    };
    let path = format!("{}/image.png", scratch.path);
    let written = live.exec(&format!(
        "printf %s {PNG} | base64 -d > {}",
        shell_quote(&path)
    ))?;
    assert_eq!(written.value["data"]["execution"]["exit_code"], 0);
    let png = live.ok(&[
        "fs",
        "read",
        live.host(),
        &path,
        "--format",
        "image",
        "--json",
    ])?;
    assert_eq!(png.value["data"]["data_base64"], PNG);
    let mut mcp =
        Mcp::open(live.command_with_env(&["mcp"], "RHOST_REMOTE_STATE", Path::new(&scratch.path)))?;
    mcp.send(json!({"jsonrpc":"2.0","id":100,"method":"tools/list"}))?;
    let inventory = mcp.answer(100)?;
    assert!(inventory.to_string().len() <= 20_000);
    let tools = inventory["result"]["tools"]
        .as_array()
        .ok_or("missing tools")?;
    assert_eq!(tools.len(), 8);
    assert!(tools.iter().all(|tool| tool.get("outputSchema").is_none()));
    let call = |id, name, args: Value| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}});
    mcp.send(call(101, "rhost_brief", json!({"host":live.host()})))?;
    let brief = mcp.answer(101)?;
    let boot = text(&brief, "/result/structuredContent/data/static/boot_id")?;
    assert_eq!(brief["result"]["structuredContent"]["ok"], true, "{brief}");
    mcp.send(call(102, "rhost_exec", json!({"host":live.host(),"command":"printf '%s' \"$MESSAGE\"; exit 7","env":{"MESSAGE":"v7"},"if_boot_id":boot})))?;
    let executed = mcp.answer(102)?;
    assert_eq!(
        executed["result"]["structuredContent"]["data"]["output"]["stdout"]["content"],
        "v7"
    );
    assert_eq!(
        executed["result"]["structuredContent"]["data"]["execution"]["exit_code"],
        7
    );
    mcp.send(call(103, "rhost_exec", json!({"host":live.host(),"command":"printf unexpected","if_boot_id":"00000000-0000-0000-0000-000000000000"})))?;
    let mismatch = mcp.answer(103)?;
    assert_eq!(
        mismatch["result"]["structuredContent"]["error"]["code"], "CONTEXT_CHANGED",
        "{mismatch}"
    );
    for (id, args) in [
        (
            104,
            json!({"host":live.host(),"path":path,"format":"image"}),
        ),
        (
            105,
            json!({"host":live.host(),"paths":[path],"format":"auto"}),
        ),
    ] {
        mcp.send(call(id, "rhost_read", args))?;
        let answer = mcp.answer(id)?;
        let result = &answer["result"];
        assert_eq!(result["structuredContent"]["ok"], true, "{answer}");
        let content = result["content"].as_array().ok_or("missing MCP content")?;
        assert!(content.iter().any(|item| item["type"] == "image"
            && item["data"] == PNG
            && item["mimeType"] == "image/png"));
        assert!(content.iter().any(|item| {
            item["type"] == "text"
                && item["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("image/png") && !text.contains(PNG))
        }));
        assert!(!result["structuredContent"].to_string().contains(PNG));
    }
    let destination = live.path("copied.png");
    mcp.send(call(
        106,
        "rhost_transfer",
        json!({"host":live.host(),"action":"get","src":path,"dst":destination}),
    ))?;
    let transferred = mcp.answer(106)?;
    assert_eq!(
        transferred["result"]["structuredContent"]["ok"], true,
        "{transferred}"
    );
    let copied = std::fs::read(destination).map_err(|e| e.to_string())?;
    assert_eq!(
        copied.len() as u64,
        png.value["data"]["bytes"]
            .as_u64()
            .ok_or("PNG byte count")?
    );
    mcp.close()
}
