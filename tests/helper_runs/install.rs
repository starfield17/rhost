//! Candidate installer diagnostics and concurrent cache-installation tests.
use super::Sandbox;
use sha2::{Digest, Sha256};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::process::Command;

fn helper_bin() -> String {
    std::env::var("RHOST_HELPER_BIN").unwrap_or_else(|_| panic!("set RHOST_HELPER_BIN"))
}

#[test]
fn installer_failures_return_non_255_with_stage_diagnostics() {
    let s = Sandbox::new();
    let helper = helper_bin();

    // Stage 1: unsafe cache directory permissions (world-writable ancestor).
    let unsafe_root = s.0.join("unsafe");
    std::fs::create_dir_all(&unsafe_root).unwrap_or_else(|e| panic!("mkdir: {e}"));
    std::fs::set_permissions(&unsafe_root, std::fs::Permissions::from_mode(0o777))
        .unwrap_or_else(|e| panic!("chmod: {e}"));
    let stage1 = Command::new(&helper)
        .arg("--install-cache")
        .arg(unsafe_root.join("cache"))
        .output()
        .unwrap_or_else(|e| panic!("stage1: {e}"));
    assert!(!stage1.status.success());
    assert_ne!(stage1.status.code(), Some(255), "{stage1:?}");
    let err1 = String::from_utf8_lossy(&stage1.stderr);
    assert!(
        err1.contains("rhost helper installation failed at stage 1"),
        "{err1}"
    );
    assert!(err1.contains("cache directory"), "{err1}");

    // Stage 3: expected binary digest mismatch preserves existing binary.
    let cache = s.0.join("cache");
    let ok = Command::new(&helper)
        .arg("--install-cache")
        .arg(&cache)
        .output()
        .unwrap_or_else(|e| panic!("seed: {e}"));
    assert!(ok.status.success(), "{ok:?}");
    let stage3 = Command::new(&helper)
        .arg("--install-cache")
        .arg(&cache)
        .arg(rhost::helper::source_digest())
        .arg("0".repeat(64))
        .output()
        .unwrap_or_else(|e| panic!("stage3: {e}"));
    assert!(!stage3.status.success());
    assert_ne!(stage3.status.code(), Some(255), "{stage3:?}");
    let err3 = String::from_utf8_lossy(&stage3.stderr);
    assert!(
        err3.contains("rhost helper installation failed at stage 3")
            && err3.contains("expected digest mismatch"),
        "{err3}"
    );

    // Stage 5: candidate handshake failure reports the specific reason.
    let bad = s.0.join("bad-candidate");
    std::fs::write(&bad, b"#!/bin/sh\nprintf not-rh01\n").unwrap_or_else(|e| panic!("bad: {e}"));
    std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o700))
        .unwrap_or_else(|e| panic!("chmod bad: {e}"));
    let stage5 = Command::new(&helper)
        .arg0(&bad)
        .arg("--install-cache")
        .arg(&cache)
        .output()
        .unwrap_or_else(|e| panic!("stage5: {e}"));
    assert!(!stage5.status.success());
    assert_ne!(stage5.status.code(), Some(255), "{stage5:?}");
    let err5 = String::from_utf8_lossy(&stage5.stderr);
    assert!(
        err5.contains("rhost helper installation failed at stage 5")
            && err5.contains("invalid candidate probe frame"),
        "{err5}"
    );
}

#[test]
fn concurrent_installations_into_one_cache_directory_all_succeed() {
    let s = Sandbox::new();
    let helper = helper_bin();
    let bytes = std::fs::read(&helper).unwrap_or_else(|e| panic!("read helper: {e}"));
    let digest: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let source = rhost::helper::source_digest();
    let cache = s.0.join("shared-cache");
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..8 {
            let helper = helper.clone();
            let cache = cache.clone();
            let source = source.clone();
            let digest = digest.clone();
            handles.push(scope.spawn(move || {
                Command::new(&helper)
                    .arg("--install-cache")
                    .arg(&cache)
                    .arg(&source)
                    .arg(&digest)
                    .output()
                    .unwrap_or_else(|e| panic!("concurrent install: {e}"))
            }));
        }
        for handle in handles {
            let output = handle
                .join()
                .unwrap_or_else(|_| panic!("installer worker panicked"));
            assert!(output.status.success(), "{output:?}");
            assert!(output.stderr.is_empty(), "{output:?}");
        }
    });
    assert_eq!(
        std::fs::read(cache.join("rhost-helper")).unwrap_or_else(|e| panic!("installed: {e}")),
        bytes
    );
}
