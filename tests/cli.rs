use std::process::Command;

#[test]
fn binary_reports_its_own_version_and_schema() -> Result<(), Box<dyn std::error::Error>> {
    let output = Command::new(env!("CARGO_BIN_EXE_rhost"))
        .args(["version", "--json"])
        .output()?;
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(value["schema_version"], 10);
    assert_eq!(value["operation"], "version");
    assert!(String::from_utf8(output.stdout)?.contains(env!("CARGO_PKG_VERSION")));
    Ok(())
}

/// `--help` is the authoritative inventory: each command's page must list the
/// flags its parser accepts, including the ones that never fit in a usage line
/// (`exec --cwd`, `exec --max-output-bytes`). The router once sent every leaf to
/// the root page, so this drives the real argv path rather than the renderer.
#[test]
fn help_lists_the_flags_each_command_accepts() -> Result<(), Box<dyn std::error::Error>> {
    for (argv, flags) in [
        (
            vec!["exec", "--help"],
            vec![
                "--command",
                "--command-file",
                "--cwd",
                "--env",
                "--timeout",
                "--max-output-bytes",
                "--fresh",
                "--stream",
            ],
        ),
        (vec!["doctor", "--help"], vec!["--timeout", "--fresh"]),
        (vec!["audit", "--help"], vec!["--limit", "--host"]),
        (
            vec!["session", "send", "--help"],
            vec!["--data", "--key", "--enter"],
        ),
        (
            vec!["session", "exec", "--help"],
            vec!["--command", "--command-file"],
        ),
        (
            vec!["session", "read", "--help"],
            vec!["--since", "--tail", "--max-bytes"],
        ),
        (
            vec!["fs", "write", "--help"],
            vec!["--from", "--if-hash", "--mode", "--parents"],
        ),
        (
            vec!["tunnel", "open", "--help"],
            vec!["--kind", "--listen", "--destination", "--allow-exposure"],
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_rhost"))
            .args(&argv)
            .output()?;
        assert!(
            output.status.success(),
            "{argv:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let help = String::from_utf8(output.stdout)?;
        assert!(
            help.contains("Flags:"),
            "{argv:?} has no flag list:\n{help}"
        );
        for flag in flags {
            assert!(help.contains(flag), "{argv:?} omits {flag}:\n{help}");
        }
    }
    Ok(())
}

/// `--help` must name the concrete defaults a caller needs, not merely that a
/// default exists, and the file flags the CLI reference documents (FS-003/FS-004).
#[test]
fn help_names_concrete_defaults_and_file_flags() -> Result<(), Box<dyn std::error::Error>> {
    for (argv, wanted) in [
        (
            vec!["fs", "read", "--help"],
            vec!["8 KiB", "8 MiB", "--max-bytes"],
        ),
        (
            vec!["fs", "write", "--help"],
            vec!["0600", "--mode", "--if-hash"],
        ),
        (vec!["fs", "put", "--help"], vec!["5-minute"]),
        (
            vec!["session", "create", "--help"],
            vec!["60-second", "--cwd"],
        ),
        (vec!["session", "exec", "--help"], vec!["default"]),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_rhost"))
            .args(&argv)
            .output()?;
        assert!(output.status.success(), "{argv:?}");
        let help = String::from_utf8(output.stdout)?;
        for needle in wanted {
            assert!(help.contains(needle), "{argv:?} omits {needle:?}:\n{help}");
        }
    }
    Ok(())
}

#[test]
fn help_explains_destination_deletion_and_existing_output_defaults()
-> Result<(), Box<dyn std::error::Error>> {
    for (argv, wanted) in [
        (
            vec!["fs", "sync", "--help"],
            vec![
                "delete destination files missing from source",
                "source-relative",
            ],
        ),
        (
            vec!["fs", "mirror", "--help"],
            vec![
                "delete destination files missing from source",
                "source-relative",
            ],
        ),
        (
            vec!["exec", "--help"],
            vec!["1 MiB", "no default deadline", "--stream requires --json"],
        ),
        (
            vec!["fs", "read", "--help"],
            vec!["default 1", "default 200"],
        ),
        (
            vec!["session", "exec", "--help"],
            vec!["60-second", "2 MiB", "session read"],
        ),
        (
            vec!["session", "read", "--help"],
            vec!["30-second", "data.content", "data.next", "--since"],
        ),
        (
            vec!["fs", "patch", "--help"],
            vec![
                "\"sha256\"",
                "\"edits\"",
                "1-based inclusive",
                "original file",
            ],
        ),
        (
            vec!["fs", "batch", "--help"],
            vec!["\"op\"", "\"source\"", "\"destination\"", "data.failed"],
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_rhost"))
            .args(&argv)
            .output()?;
        assert!(output.status.success(), "{argv:?}");
        assert!(output.stderr.is_empty(), "{argv:?}");
        let help = String::from_utf8(output.stdout)?;
        for needle in wanted {
            assert!(help.contains(needle), "{argv:?} omits {needle:?}:\n{help}");
        }
        if argv[0..2] == ["fs", "mirror"] {
            assert!(
                !help.contains("delete remote files missing locally"),
                "{help}"
            );
        }
    }
    Ok(())
}

#[test]
fn boolean_flags_before_the_command_route_to_the_right_parser()
-> Result<(), Box<dyn std::error::Error>> {
    for flag in ["--fresh", "--stream"] {
        let output = Command::new(env!("CARGO_BIN_EXE_rhost"))
            .args([flag, "exec", "--help"])
            .output()?;
        assert!(
            output.status.success(),
            "{flag}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8(output.stdout)?.contains("Run one exact shell program"),
            "{flag} was routed to the root page"
        );
    }
    let output = Command::new(env!("CARGO_BIN_EXE_rhost"))
        .args(["--cwd", "--json", "exec", "--help"])
        .output()?;
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)?.contains("Run one exact shell program"),
        "a valued flag's argument is not a JSON request"
    );
    Ok(())
}

#[test]
fn timeouts_reject_subnanosecond_values_and_overflow_without_ssh()
-> Result<(), Box<dyn std::error::Error>> {
    for duration in ["", "+", "-", "0.1ns", "999999999999999999999999999999s"] {
        let output = Command::new(env!("CARGO_BIN_EXE_rhost"))
            .args([
                "exec",
                "gpu",
                "--json",
                "--command",
                "true",
                "--timeout",
                duration,
            ])
            .output()?;
        assert_eq!(output.status.code(), Some(255), "{duration}");
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(value["error"]["code"], "USAGE_ERROR", "{duration}: {value}");
    }
    for duration in ["0", "0.000000001s", "1m30s", ".5ms", "1µs"] {
        let output = Command::new(env!("CARGO_BIN_EXE_rhost"))
            .args([
                "exec",
                "gpu",
                "--json",
                "--command",
                "true",
                "--timeout",
                duration,
                "--max-output-bytes",
                "-1",
            ])
            .output()?;
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        assert!(
            value["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("max-output-bytes"),
            "a representable duration must parse: {duration}: {value}"
        );
    }
    Ok(())
}

#[test]
fn release_waits_for_four_native_platforms_before_publication() {
    let workflow = include_str!("../.github/workflows/release.yml");
    for platform in ["darwin_amd64", "darwin_arm64", "linux_amd64", "linux_arm64"] {
        assert!(workflow.contains(&format!("platform: {platform}")));
    }
    assert_eq!(workflow.matches("platform: ").count(), 4);
    assert!(workflow.contains("\"$artifact\" version --json"));
    assert!(workflow.contains("\"$artifact\" --help"));
    assert!(workflow.contains("workflow_dispatch:"));
    assert!(workflow.contains("tags:"));
    assert!(workflow.contains("  verify:"));
    assert!(workflow.contains("os: [ubuntu-24.04, macos-15]"));
    assert_eq!(workflow.matches("run: make check").count(), 1);
    assert!(workflow.contains("  native:\n    needs: verify"));
    assert!(workflow.contains("needs: [verify, native, helper-verify]"));
    assert!(
        workflow
            .contains("if: github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')")
    );
    assert!(workflow.contains("contents: write"));
    assert!(workflow.contains("gh release create \"v${version}\" dist/* --verify-tag"));
}

#[test]
fn release_artifacts_report_checkout_provenance() {
    let workflow = include_str!("../.github/workflows/release.yml");
    for evidence in [
        "RHOST_BUILD_COMMIT",
        "RHOST_BUILD_DATE",
        "d[\"data\"][\"commit\"] == sys.argv[1]",
        "d[\"data\"][\"build_date\"]",
    ] {
        assert!(workflow.contains(evidence), "release omits {evidence}");
    }
}

#[test]
fn release_uses_the_declared_toolchain_in_each_build_job() {
    let workflow = include_str!("../.github/workflows/release.yml");
    for name in ["verify", "native"] {
        let heading = format!("  {name}:\n");
        let job = workflow
            .split_once(&heading)
            .unwrap_or_else(|| panic!("release job missing"))
            .1;
        let job = job
            .lines()
            .take_while(|line| {
                !line.starts_with("  ") || line.starts_with("    ") || line.trim().is_empty()
            })
            .collect::<Vec<_>>()
            .join("\n");
        for required in [
            r#"rust_version=$(sed -n 's/^rust-version = "\([^"]*\)"/\1/p' Cargo.toml)"#,
            r#"rustup toolchain install "$rust_version" --profile minimal"#,
            r#"rustup override set "$rust_version""#,
        ] {
            assert!(job.contains(required), "{name} omits {required}");
        }
        if name == "verify" {
            assert!(job.contains("runs-on: ${{ matrix.os }}"));
            assert!(
                job.contains(r#"rustup component add --toolchain "$rust_version" rustfmt clippy"#)
            );
            assert_eq!(job.matches("run: make check").count(), 1);
        }
    }
    assert!(!workflow.contains("make test-smoke"));
}
