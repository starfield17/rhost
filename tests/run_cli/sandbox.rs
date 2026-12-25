//! End-to-end acceptance for network isolation, cgroup v2 resource limits, and OOM attribution.
use super::{Fixture, finished, launch, message, namespace};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;

#[test]
fn network_none_isolates_host_loopback_and_bridges_egress_via_local()
-> Result<(), Box<dyn std::error::Error>> {
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);

    let marker = f.root.join("ran");
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let host_port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    let (stop, shutdown) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        while matches!(
            shutdown.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ) {
            let (mut stream, _) = match listener.accept() {
                Ok(pair) => pair,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    continue;
                }
                Err(e) => panic!("listener failed {e}"),
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(2)));
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
            let mut req = [0u8; 4096];
            let _ = stream.read(&mut req);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nproxied!\n",
            );
        }
    });

    // 1. Plain --network none isolates host loopback and external routes.
    let py_iso = format!(
        concat!(
            "import socket\n",
            "def blocked(host, port):\n",
            "    s = socket.socket()\n",
            "    s.settimeout(1.0)\n",
            "    try:\n",
            "        s.connect((host, port))\n",
            "        return False\n",
            "    except OSError:\n",
            "        return True\n",
            "    finally:\n",
            "        s.close()\n",
            "assert blocked('127.0.0.1', {host_port}), 'host loopback reachable'\n",
            "assert blocked('192.0.2.1', 80), 'external network reachable'\n",
            "with open('/proc/net/dev') as fh:\n",
            "    ifaces = [l.split(':')[0].strip() for l in fh.read().splitlines()[2:] if ':' in l]\n",
            "assert ifaces == ['lo'], f'unexpected interfaces: {{ifaces}}'\n",
            "print('isolated')\n"
        ),
        host_port = host_port
    );
    let script = format!(
        "touch {}; python3 -c {}",
        rhost::shell::quote(&marker.to_string_lossy()),
        rhost::shell::quote(&py_iso)
    );
    let mut params = launch(&f, &g, expiry, &script);
    params["key"] = json!(format!("{expiry}-{}", "1".repeat(64)));
    params["network"] = json!("none");
    params["wait_ms"] = json!(5000);
    let started = f.request(&message("run.start", params.clone()));

    #[cfg(not(target_os = "linux"))]
    {
        assert_eq!(started["ok"], false, "{started}");
        assert_eq!(started["error"]["code"], "UNSUPPORTED", "{started}");
        assert!(!marker.exists(), "command must never execute on refusal");
        drop(stop);
        assert!(server.join().is_ok());
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    {
        if started["ok"] == false {
            assert_eq!(started["error"]["code"], "UNSUPPORTED", "{started}");
            assert!(!marker.exists(), "command must never execute on refusal");
            drop(stop);
            assert!(server.join().is_ok());
            return Ok(());
        }
        let key1 = params["key"].clone();
        let done = finished(&f, &g, &key1);
        assert_eq!(done["run"]["completion"]["exit_code"], 0, "{done}");
        assert_eq!(done["stdout"]["content"], "isolated\n", "{done}");

        // Retrying the same key with network=inherit must refuse with IDEMPOTENCY_CONFLICT.
        let mut changed = params.clone();
        changed["network"] = json!("inherit");
        let conflict = f.request(&message("run.start", changed));
        assert_eq!(
            conflict["error"]["code"], "IDEMPOTENCY_CONFLICT",
            "{conflict}"
        );

        // 2. Compatible with --ephemeral: isolated netns + staged overlay receipt.
        let cwd = f.root.join("ephemeral-net");
        std::fs::create_dir(&cwd)?;
        std::fs::write(cwd.join("orig"), "keep")?;
        let mut eph = launch(
            &f,
            &g,
            expiry,
            "printf staged > added; grep -c '^ *lo:' /proc/net/dev",
        );
        eph["key"] = json!(format!("{expiry}-{}", "2".repeat(64)));
        eph["cwd"] = json!(cwd);
        eph["ephemeral"] = json!(true);
        eph["network"] = json!("none");
        eph["wait_ms"] = json!(5000);
        let eph_start = f.request(&message("run.start", eph.clone()));
        assert!(!cwd.join("added").exists());
        if eph_start["ok"] == true {
            let eph_done = finished(&f, &g, &eph["key"]);
            assert_eq!(eph_done["run"]["completion"]["exit_code"], 0, "{eph_done}");
            assert_eq!(eph_done["stdout"]["content"], "1\n", "{eph_done}");
            assert_eq!(
                eph_done["receipt"]["changes"],
                json!([{"operation":"add","path":"added","byte_delta":6}])
            );
        } else {
            assert_eq!(eph_start["error"]["code"], "UNSUPPORTED", "{eph_start}");
        }

        // 3. Compatible with --egress-via-local: direct connect is blocked by CLONE_NEWNET,
        // while the bridged $HTTP_PROXY reaches the allowlisted host endpoint and blocks others.
        let py_bridge = format!(
            concat!(
                "import os, socket, urllib.parse\n",
                "proxy = urllib.parse.urlparse(os.environ['HTTP_PROXY'])\n",
                "assert proxy.hostname == '127.0.0.1' and proxy.port\n",
                "try:\n",
                "    s = socket.create_connection(('127.0.0.1', {host_port}), timeout=1)\n",
                "except OSError:\n",
                "    assert proxy.port != {host_port}\n",
                "else:\n",
                "    with s:\n",
                "        s.sendall(b'GET / HTTP/1.1\\r\\nHost: x\\r\\n\\r\\n')\n",
                "        assert b'403 Forbidden' in s.recv(4096)\n",
                "def proxy_get(url):\n",
                "    c = socket.create_connection((proxy.hostname, proxy.port), timeout=3)\n",
                "    c.sendall(f'GET {{url}} HTTP/1.1\\r\\nHost: x\\r\\nConnection: close\\r\\n\\r\\n'.encode())\n",
                "    chunks = []\n",
                "    while True:\n",
                "        data = c.recv(4096)\n",
                "        if not data:\n",
                "            break\n",
                "        chunks.append(data)\n",
                "    c.close()\n",
                "    return b''.join(chunks).decode('utf-8', 'replace')\n",
                "ok_resp = proxy_get('http://127.0.0.1:{host_port}/ok')\n",
                "assert '200 OK' in ok_resp and 'proxied!' in ok_resp, ok_resp\n",
                "denied = proxy_get('http://example.invalid:80/')\n",
                "assert '403 Forbidden' in denied, denied\n",
                "print('bridged-ok')\n"
            ),
            host_port = host_port
        );
        let bridge_script = format!("python3 -c {}", rhost::shell::quote(&py_bridge));
        let mut egress = launch(&f, &g, expiry, &bridge_script);
        egress["key"] = json!(format!("{expiry}-{}", "3".repeat(64)));
        egress["network"] = json!("none");
        egress["egress_via_local"] = json!(true);
        egress["egress_allow"] = json!(format!("127.0.0.1:{host_port}"));
        egress["wait_ms"] = json!(5000);
        let egress_start = f.request(&message("run.start", egress));
        assert_eq!(egress_start["ok"], true, "{egress_start}");
        assert_eq!(
            egress_start["data"]["run"]["completion"]["exit_code"], 0,
            "{egress_start}"
        );
        assert_eq!(
            egress_start["data"]["stdout"]["content"], "bridged-ok\n",
            "{egress_start}"
        );

        drop(stop);
        assert!(server.join().is_ok());
        Ok(())
    }
}

#[test]
fn cgroup_limits_refuse_unavailable_controllers_and_attribute_oom_vs_sigkill()
-> Result<(), Box<dyn std::error::Error>> {
    let f = Fixture::new();
    let (g, expiry) = namespace(&f);

    // 1. Passing limits without containment=cgroup refuses before SSH with CONFIG_INVALID.
    for (field, value) in [
        ("memory_max_bytes", json!(16_777_216)),
        ("cpu_max_percent", json!(50)),
        ("pids_max", json!(32)),
    ] {
        let mut bad = launch(&f, &g, expiry, "exit 0");
        bad["key"] = json!(format!("{expiry}-{}", "4".repeat(64)));
        bad[field] = value;
        let refused = f.request(&message("run.start", bad));
        assert_eq!(refused["ok"], false, "{field}: {refused}");
        assert_eq!(
            refused["error"]["code"], "CONFIG_INVALID",
            "{field}: {refused}"
        );
    }

    // 2. CLI limit flags parse valid values and refuse invalid ones before SSH.
    for args in [
        vec![
            "run",
            "start",
            "gpu",
            "--containment",
            "cgroup",
            "--memory-max",
            "0",
            "--command",
            "true",
            "--json",
        ],
        vec![
            "run",
            "start",
            "gpu",
            "--containment",
            "cgroup",
            "--cpu-max",
            "0%",
            "--command",
            "true",
            "--json",
        ],
        vec![
            "run",
            "start",
            "gpu",
            "--containment",
            "cgroup",
            "--pids-max",
            "0",
            "--command",
            "true",
            "--json",
        ],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_rhost"))
            .args(&args)
            .output()?;
        assert!(!out.status.success(), "{args:?}");
        let env: Value = serde_json::from_slice(&out.stdout)?;
        assert_eq!(env["error"]["code"], "USAGE_ERROR", "{args:?}: {env}");
    }

    // 3. Cgroup limits with unavailable delegated root refuse before exec.
    let marker = f.root.join("should-not-exist");
    let mut unavail = launch(
        &f,
        &g,
        expiry,
        &format!("touch {}", rhost::shell::quote(&marker.to_string_lossy())),
    );
    unavail["key"] = json!(format!("{expiry}-{}", "5".repeat(64)));
    unavail["containment"] = json!("cgroup");
    unavail["memory_max_bytes"] = json!(16_777_216);
    unavail["cpu_max_percent"] = json!(50);
    unavail["pids_max"] = json!(32);
    let refused = f.request(&message("run.start", unavail));
    assert_eq!(refused["ok"], false, "{refused}");
    let expected_code = if cfg!(target_os = "linux") {
        "CONTAINMENT_UNAVAILABLE"
    } else {
        "UNSUPPORTED"
    };
    assert_eq!(refused["error"]["code"], expected_code, "{refused}");
    assert!(
        !marker.exists(),
        "command must not run when cgroup unavailable"
    );

    // 4. Ordinary SIGKILL on PGID Run attributes oom_killed=false on both poll and autopsy.
    let mut kill_params = launch(&f, &g, expiry, "sleep 30");
    kill_params["key"] = json!(format!("{expiry}-{}", "6".repeat(64)));
    kill_params["wait_ms"] = json!(200);
    let started = f.request(&message("run.start", kill_params.clone()));
    assert_eq!(started["ok"], true, "{started}");
    let killed = f.request(&message(
        "run.signal",
        json!({"generation": g, "run_id": kill_params["key"], "signal": "KILL"}),
    ));
    assert_eq!(killed["ok"], true, "{killed}");
    let done = finished(&f, &g, &kill_params["key"]);
    assert_eq!(done["run"]["completion"]["signal"], 9, "{done}");
    assert_eq!(
        done["run"]["resources"]["oom_killed"],
        json!(false),
        "{done}"
    );
    assert!(done["run"]["resources"]["memory_events"]["oom"].is_null());
    assert!(done["run"]["resources"]["cpu_stat"]["nr_throttled"].is_null());
    assert!(done["run"]["resources"]["cpu_stat"]["throttled_usec"].is_null());
    let autopsy = f.request(&message(
        "run.autopsy",
        json!({"generation": g, "run_id": kill_params["key"]}),
    ));
    assert_eq!(autopsy["data"]["run"], done["run"]);
    assert!(autopsy["data"]["live"].is_null());

    // 5. Optional real delegated cgroup v2 verification when RHOST_TEST_CGROUP_ROOT is set.
    #[cfg(target_os = "linux")]
    if let Ok(cg_root) = std::env::var("RHOST_TEST_CGROUP_ROOT")
        && !cg_root.is_empty()
    {
        verify_real_delegated_cgroup(&f, &g, expiry, &cg_root)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn verify_real_delegated_cgroup(
    f: &Fixture,
    g: &Value,
    expiry: u64,
    cg_root: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    // Pass RHOST_CGROUP_ROOT through the ssh stand-in environment.
    let ssh_script = format!(
        "#!/bin/sh\nexport RHOST_CGROUP_ROOT={}\nfor arg do last=$arg; done\nexec /bin/sh -c \"$last\"\n",
        rhost::shell::quote(cg_root)
    );
    std::fs::write(f.root.join("bin/ssh"), ssh_script)?;

    // 5a. Real OOM killer termination sets oom_killed=true and memory_events.{oom,oom_kill} >= 1.
    let mut oom_req = launch(
        f,
        g,
        expiry,
        "exec python3 -c 'b = bytearray(64 * 1024 * 1024); b[:] = b\"x\" * len(b)'",
    );
    oom_req["key"] = json!(format!("{expiry}-{}", "7".repeat(64)));
    oom_req["containment"] = json!("cgroup");
    oom_req["memory_max_bytes"] = json!(16 * 1024 * 1024);
    oom_req["wait_ms"] = json!(5000);
    let oom_start = f.request(&message("run.start", oom_req.clone()));
    assert_eq!(oom_start["ok"], true, "{oom_start}");
    let oom_done = finished(f, g, &oom_req["key"]);
    assert_eq!(oom_done["run"]["completion"]["signal"], 9, "{oom_done}");
    let res = &oom_done["run"]["resources"];
    assert_eq!(res["oom_killed"], json!(true), "{oom_done}");
    assert!(
        res["memory_peak_bytes"].as_u64().is_some_and(|v| v > 0),
        "{res}"
    );
    assert!(
        res["memory_events"]["oom"].as_u64().is_some_and(|v| v >= 1),
        "{res}"
    );
    assert!(
        res["memory_events"]["oom_kill"]
            .as_u64()
            .is_some_and(|v| v >= 1),
        "{res}"
    );
    let oom_autopsy = f.request(&message(
        "run.autopsy",
        json!({"generation": g, "run_id": oom_req["key"]}),
    ));
    assert_eq!(oom_autopsy["data"]["run"], oom_done["run"]);

    // 5b. Ordinary SIGKILL inside cgroup has signal=9 but oom_killed=false and oom_kill=0.
    let mut sig_req = launch(f, g, expiry, "sleep 30");
    sig_req["key"] = json!(format!("{expiry}-{}", "8".repeat(64)));
    sig_req["containment"] = json!("cgroup");
    sig_req["memory_max_bytes"] = json!(64 * 1024 * 1024);
    sig_req["wait_ms"] = json!(200);
    let sig_start = f.request(&message("run.start", sig_req.clone()));
    assert_eq!(sig_start["ok"], true, "{sig_start}");
    let killed = f.request(&message(
        "run.signal",
        json!({"generation": g, "run_id": sig_req["key"], "signal": "KILL"}),
    ));
    assert_eq!(killed["ok"], true, "{killed}");
    let sig_done = finished(f, g, &sig_req["key"]);
    assert_eq!(sig_done["run"]["completion"]["signal"], 9, "{sig_done}");
    assert_eq!(
        sig_done["run"]["resources"]["oom_killed"],
        json!(false),
        "{sig_done}"
    );
    assert_eq!(
        sig_done["run"]["resources"]["memory_events"]["oom_kill"],
        json!(0),
        "{sig_done}"
    );

    // 5c. CPU throttling via cpu_max_percent reports cpu_stat.nr_throttled >= 1 & throttled_usec > 0.
    let mut cpu_req = launch(
        f,
        g,
        expiry,
        "python3 -c 'import time\nend = time.monotonic() + 0.35\nwhile time.monotonic() < end: pass'",
    );
    cpu_req["key"] = json!(format!("{expiry}-{}", "9".repeat(64)));
    cpu_req["containment"] = json!("cgroup");
    cpu_req["cpu_max_percent"] = json!(10);
    cpu_req["wait_ms"] = json!(5000);
    let cpu_start = f.request(&message("run.start", cpu_req.clone()));
    assert_eq!(cpu_start["ok"], true, "{cpu_start}");
    let cpu_done = finished(f, g, &cpu_req["key"]);
    assert_eq!(cpu_done["run"]["completion"]["exit_code"], 0, "{cpu_done}");
    let cpu_stat = &cpu_done["run"]["resources"]["cpu_stat"];
    assert!(
        cpu_stat["usage_usec"].as_u64().is_some_and(|v| v > 0),
        "{cpu_stat}"
    );
    assert!(
        cpu_stat["nr_throttled"].as_u64().is_some_and(|v| v >= 1),
        "{cpu_stat}"
    );
    assert!(
        cpu_stat["throttled_usec"].as_u64().is_some_and(|v| v > 0),
        "{cpu_stat}"
    );

    // 5d. pids_max enforces fork ceiling.
    let mut pids_req = launch(
        f,
        g,
        expiry,
        "python3 -c 'import os\nchildren = []\nfailed = False\ntry:\n    for _ in range(8):\n        pid = os.fork()\n        if pid == 0:\n            import time; time.sleep(0.3); os._exit(0)\n        children.append(pid)\nexcept OSError:\n    failed = True\nfor pid in children:\n    os.waitpid(pid, 0)\nassert failed, \"pids.max did not cap fork\"\nprint(\"pids-capped\")'",
    );
    pids_req["key"] = json!(format!("{expiry}-{}", "a".repeat(64)));
    pids_req["containment"] = json!("cgroup");
    pids_req["pids_max"] = json!(3);
    pids_req["wait_ms"] = json!(5000);
    let pids_start = f.request(&message("run.start", pids_req.clone()));
    assert_eq!(pids_start["ok"], true, "{pids_start}");
    let pids_done = finished(f, g, &pids_req["key"]);
    assert_eq!(
        pids_done["run"]["completion"]["exit_code"], 0,
        "{pids_done}"
    );
    assert_eq!(
        pids_done["stdout"]["content"], "pids-capped\n",
        "{pids_done}"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn pre_exec_refusals_release_reservations_and_expire_but_lost_runs_do_not()
-> Result<(), Box<dyn std::error::Error>> {
    use sha2::{Digest, Sha256};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new();
    let (g, expiry) = namespace(&f);
    let runs = f.root.join("state/runs");
    let id = |n: usize| format!("{expiry}-{n:064x}");
    let usage = || f.request(&message("state.usage", json!({"generation":g})));
    let prune = |ids: Value| {
        f.request(&message(
            "state.prune",
            json!({"generation":g,"kind":"runs","ids":ids,"dry_run":false}),
        ))
    };

    // Replay the monitor's durable pre-exec records independently of kernel delegation.
    // 56 full reservations would leave too little room for even one more Run.
    for n in 0..56 {
        let dir = runs.join(id(n));
        fs::create_dir(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        fs::write(dir.join("owner.lock"), [])?;
        fs::set_permissions(dir.join("owner.lock"), fs::Permissions::from_mode(0o600))?;
        let mut status = vec![0; 49];
        status[8] = 5;
        status[16] = 1;
        let network = n % 2 == 0;
        if network {
            status[..8].copy_from_slice(b"RHST0004");
        } else {
            status[..8].copy_from_slice(b"RHST0002");
            status.extend([0, 1]);
        }
        fs::write(dir.join("status"), status)?;
        let mut request = rhost::helper::Writer::default();
        request
            .text(g.as_str().ok_or("generation")?)
            .map_err(|e| e.message)?;
        request.text(&id(n)).map_err(|e| e.message)?;
        request.long(expiry);
        request
            .text(f.root.to_str().ok_or("cwd")?)
            .map_err(|e| e.message)?;
        request.byte(1);
        request.int(3);
        for arg in ["/bin/sh", "-c", "touch unexpected"] {
            request.text(arg).map_err(|e| e.message)?;
        }
        request.byte(0);
        request.int(0);
        request.bytes(&[]).map_err(|e| e.message)?;
        let wait_at = request.0.len();
        request.int(1000);
        request.long(15000);
        request.byte(if network { 16 } else { 1 });
        fs::write(dir.join("request"), &request.0)?;
        request.0.drain(wait_at..wait_at + 4);
        fs::write(dir.join("fingerprint"), Sha256::digest(request.0))?;
    }
    let used = usage();
    assert_eq!(used["data"]["complete"], true, "{used}");
    assert_eq!(used["data"]["records"], 56);
    assert_eq!(
        used["data"]["reserved_bytes"], used["data"]["logical_bytes"],
        "{used}"
    );
    let listed = f.request(&message("run.list", json!({"generation":g})));
    assert_eq!(listed["data"]["items"][0]["status"], "refused", "{listed}");
    for (n, code) in [(0, "UNSUPPORTED"), (1, "CONTAINMENT_UNAVAILABLE")] {
        let mut retry = launch(&f, &g, expiry, "touch unexpected");
        retry["key"] = json!(id(n));
        retry["wait_ms"] = json!(0);
        if n == 0 {
            retry["network"] = json!("none");
        } else {
            retry["containment"] = json!("cgroup");
        }
        let replay = f.request(&message("run.start", retry.clone()));
        assert_eq!(replay["error"]["code"], code, "{replay}");
        retry["program"]["argv"][2] = json!("true");
        let conflict = f.request(&message("run.start", retry));
        assert_eq!(
            conflict["error"]["code"], "IDEMPOTENCY_CONFLICT",
            "{conflict}"
        );
    }
    assert!(!f.root.join("unexpected").exists());
    let before = prune(json!([id(0), id(1)]));
    assert_eq!(before["data"]["items"][0]["reason"], "not_expired");
    let start = launch(&f, &g, expiry, "true");
    let fresh = f.request(&message("run.start", start.clone()));
    assert_eq!(fresh["ok"], true, "{fresh}");
    let _ = finished(&f, &g, &start["key"]);

    // The same state byte without a refusal marker is uncertain and stays protected.
    let lost = runs.join(id(55));
    let mut status = vec![0; 49];
    status[..8].copy_from_slice(b"RHST0001");
    status[8] = 5;
    status[16] = 1;
    fs::write(lost.join("status"), status)?;
    let used = usage();
    assert!(used["data"]["reserved_bytes"].as_u64().ok_or("quota")? >= 145 * 1024 * 1024);
    fs::write(f.root.join("state/clock"), (expiry + 1).to_be_bytes())?;
    let after = prune(json!([id(0), id(1), id(55)]));
    assert_eq!(after["data"]["items"][0]["pruned"], true, "{after}");
    assert_eq!(after["data"]["items"][1]["pruned"], true);
    assert_eq!(after["data"]["items"][2]["reason"], "recovery_required");
    let bulk = f.request(&message("run.prune", json!({"generation":g})));
    assert_eq!(
        bulk["data"]["removed"].as_array().map(Vec::len),
        Some(54),
        "{bulk}"
    );
    assert!(lost.join("status").is_file());
    assert_eq!(usage()["data"]["records"], 1);
    Ok(())
}
