use super::matcher::{MAX_LINE_BYTES, MatchHit, MatchSpec, StreamScanner};
use crate::remote::Error;

#[test]
fn fixed_and_ere_match_lines_and_preserve_byte_offsets() -> Result<(), Error> {
    let fixed = MatchSpec::parse("READY", Some("fixed"), Some("both"))?;
    assert_eq!(fixed.find(b"server READY now"), Some((7, 12)));
    assert_eq!(fixed.find(b"not ready"), None);

    let regex = MatchSpec::parse(
        r"^(server|worker) listening on :[0-9]{4}$",
        Some("regex"),
        Some("stdout"),
    )?;
    assert!(regex.has_end_anchor());
    assert_eq!(regex.find(b"server listening on :8080"), Some((0, 25)));
    assert_eq!(regex.find(b"server listening on :80801"), None);

    let posix = MatchSpec::parse("[[:alpha:]]+=[[:xdigit:]]{2,4}", Some("regex"), None)?;
    assert_eq!(posix.find(b"id=dead ok"), Some((0, 7)));

    let shorthands = MatchSpec::parse(r"port\s+\d+", Some("regex"), None)?;
    assert_eq!(shorthands.find(b"bound port  443!"), Some((6, 15)));
    Ok(())
}

#[test]
fn invalid_regex_and_options_refuse_with_usage_error() {
    for bad in [
        "[unclosed",
        "(unclosed",
        "unmatched)",
        "*leading",
        "+leading",
        "?leading",
        "{1,2}leading",
        "a**",
        "a+?",
        "a{5,2}",
        "a{,3}",
        "a{abc}",
        "a{256}",
        "[z-a]",
        "[[:bogus:]]",
        r"trailing\",
    ] {
        let err = MatchSpec::parse(bad, Some("regex"), None);
        assert!(err.is_err(), "accepted invalid regex {bad:?}");
        if let Err(err) = err {
            assert_eq!(err.code, "USAGE_ERROR", "{bad:?}: {}", err.message);
        }
    }
    assert!(MatchSpec::parse("", Some("fixed"), None).is_err());
    assert!(MatchSpec::parse("a\nb", Some("fixed"), None).is_err());
    assert!(MatchSpec::parse("ok", Some("glob"), None).is_err());
    assert!(MatchSpec::parse("ok", Some("fixed"), Some("all")).is_err());
}

#[test]
fn streaming_scanner_handles_split_chunks_anchors_and_truncation() -> Result<(), Error> {
    let fixed = MatchSpec::parse("READY", Some("fixed"), Some("both"))?;
    let mut scanner = StreamScanner::new(&fixed, 0, 0);
    assert!(scanner.push(1, 0, b"boot\nREA").is_none());
    let hit = scanner.push(1, 8, b"DY now\nmore\n");
    assert_eq!(
        hit,
        Some(MatchHit {
            stream: "stdout",
            offset: 5,
            next: 15,
            line: "READY now".into(),
            truncated: false,
        })
    );

    let anchored = MatchSpec::parse("^READY$", Some("regex"), Some("stderr"))?;
    let mut scanner = StreamScanner::new(&anchored, 0, 0);
    assert!(scanner.push(1, 0, b"READY\n").is_none());
    assert!(scanner.push(2, 0, b"READY").is_none());
    assert!(scanner.push(2, 5, b"_NOT\nREADY").is_none());
    let eof_hit = scanner.finish_eof(false, true);
    assert_eq!(
        eof_hit,
        Some(MatchHit {
            stream: "stderr",
            offset: 10,
            next: 15,
            line: "READY".into(),
            truncated: false,
        })
    );

    let long_line = format!("{}READY{}", "x".repeat(1500), "y".repeat(500));
    let mut scanner = StreamScanner::new(&fixed, 10, 0);
    let hit = scanner.push(1, 10, long_line.as_bytes());
    assert!(hit.is_some());
    if let Some(hit) = hit {
        assert!(hit.truncated);
        assert!(hit.line.len() <= MAX_LINE_BYTES);
        assert!(hit.line.contains("READY"));
        assert_eq!(hit.offset, 1510);
    }
    Ok(())
}

#[test]
fn redos_pattern_runs_in_linear_time() -> Result<(), Error> {
    let spec = MatchSpec::parse("(a+)+b", Some("regex"), None)?;
    let input = "a".repeat(200);
    assert_eq!(spec.find(input.as_bytes()), None);
    Ok(())
}
