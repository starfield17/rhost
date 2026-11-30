//! Unit tests for the `policy.toml` TOML subset parser.

use super::super::Policy;
use super::parse;

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn parsed(source: &str) -> Policy {
    parse(source).unwrap_or_else(|message| panic!("unexpected error: {message}"))
}

fn rejected(source: &str, needle: &str) {
    let Err(message) = parse(source) else {
        panic!("expected an error for {source:?}");
    };
    assert!(message.contains(needle), "{message:?} lacks {needle:?}");
}

#[test]
fn empty_and_comment_only_sources_yield_defaults() {
    for source in ["", "   \n\t\n", "# comment\n  # another\n", "[defaults]\n"] {
        let policy = parsed(source);
        assert!(policy.hosts.is_empty(), "{source:?}");
        assert!(!policy.defaults.read_only, "{source:?}");
        assert_eq!(policy.defaults.allow_paths, None, "{source:?}");
        assert!(policy.defaults.deny_paths.is_empty(), "{source:?}");
        assert!(policy.defaults.deny_commands.is_empty(), "{source:?}");
    }
    // A BOM, CRLF line endings and a quoted key are ordinary TOML.
    let bom = parsed("\u{feff}[defaults]\r\n\"read_only\" = true\r\n");
    assert!(bom.defaults.read_only);
}

#[test]
fn defaults_accept_comments_strings_and_multiline_arrays() {
    let policy = parsed(concat!(
        "# leading comment\n[defaults] # the table\n",
        "read_only = true # trailing comment\n",
        "allow_paths = [\n  \"~/project\", # one per line\n  '/srv/www',\n]\n",
        "deny_paths = []\ndeny_commands = [\"rm -rf\", 'mkfs.*']\n",
    ));
    assert!(policy.defaults.read_only);
    assert_eq!(
        policy.defaults.allow_paths,
        Some(strings(&["~/project", "/srv/www"]))
    );
    assert!(policy.defaults.deny_paths.is_empty());
    assert_eq!(
        policy.defaults.deny_commands,
        strings(&["rm -rf", "mkfs.*"])
    );
    let empty = parsed("[defaults]\nallow_paths = []\n");
    assert_eq!(empty.defaults.allow_paths, Some(Vec::new()));
    assert!(!parsed("[defaults]\nread_only = false\n").defaults.read_only);
}

#[test]
fn hosts_keep_order_and_support_quoted_patterns() {
    let policy = parsed(concat!(
        "[hosts.gpu]\nread_only = true\ndeny_commands = [\"shutdown\"]\n\n",
        "[hosts.'*.internal']\ndeny_paths = [\"/etc\"]\n",
        "[hosts.\"user@example-host\"]\nallow_paths = [\"~/*\"]\n",
    ));
    let names: Vec<&str> = policy.hosts.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, vec!["gpu", "*.internal", "user@example-host"]);
    assert!(policy.hosts[0].1.read_only);
    assert_eq!(policy.hosts[0].1.deny_commands, strings(&["shutdown"]));
    assert_eq!(policy.hosts[1].1.deny_paths, strings(&["/etc"]));
    assert_eq!(policy.hosts[2].1.allow_paths, Some(strings(&["~/*"])));
    assert!(!policy.defaults.read_only);
}

#[test]
fn basic_strings_decode_escapes_and_literal_strings_do_not() {
    let policy = parsed(concat!(
        "[defaults]\n",
        "deny_commands = [\"a\\tb\\n\\\"c\\\"\", 'd\\te', \"echo '#1'\"]\n",
        "deny_paths = [\"\\u00e9\", \"\\U0001F600\"]\n",
    ));
    assert_eq!(
        policy.defaults.deny_commands,
        strings(&["a\tb\n\"c\"", "d\\te", "echo '#1'"])
    );
    assert_eq!(
        policy.defaults.deny_paths,
        strings(&["\u{e9}", "\u{1F600}"])
    );
}

#[test]
fn unknown_tables_keys_and_values_are_rejected() {
    rejected("[defaults]\nshell = [\"bash\"]\n", "unknown key");
    rejected("[limits]\nread_only = true\n", "unknown table");
    rejected("[hosts]\nread_only = true\n", "expected `[hosts.<name>]`");
    rejected("read_only = true\n", "outside any table");
    rejected("[defaults]\nread_only = 1\n", "true");
    rejected("[defaults]\nread_only = \"true\"\n", "true");
    rejected("[defaults]\ndeny_paths = \"/tmp\"\n", "expected `[`");
    rejected("[defaults]\ndeny_paths = [1]\n", "quoted string");
    rejected(
        "[defaults]\ndeny_paths = [\"a\" \"b\"]\n",
        "expected `,` or `]`",
    );
    rejected("[hosts.*]\n", "expected a bare name");
}

#[test]
fn malformed_syntax_is_rejected() {
    rejected("[defaults\nread_only = true\n", "expected `]`");
    rejected("[defaults]\nread_only true\n", "expected `=`");
    rejected(
        "[defaults]\nread_only = true extra\n",
        "unexpected characters",
    );
    rejected("[defaults]\ndeny_paths = [\"a\"\n", "unterminated array");
    rejected("[defaults]\ndeny_paths = [\"a\n", "unterminated string");
    rejected(
        "[defaults]\ndeny_commands = [\"a\\q\"]\n",
        "unsupported escape",
    );
    rejected("[defaults]\ndeny_commands = [\"\"\"a\"\"\"]\n", "multiline");
    rejected("[[defaults]]\n", "arrays of tables");
    rejected("[hosts.]\n", "expected a bare name");
    rejected("[defaults.sub]\n", "only `[defaults]`");
}

#[test]
fn duplicate_tables_and_keys_are_rejected() {
    rejected(
        "[defaults]\nread_only = true\n[defaults]\n",
        "duplicate [defaults]",
    );
    rejected("[hosts.gpu]\n[hosts.\"gpu\"]\n", "duplicate host");
    rejected(
        "[defaults]\nread_only = true\nread_only = false\n",
        "duplicate key",
    );
    rejected(
        "[defaults]\ndeny_paths = []\ndeny_paths = []\n",
        "duplicate key",
    );
    rejected(
        "[hosts.gpu]\nread_only = true\nread_only = true\n",
        "duplicate key",
    );
}
