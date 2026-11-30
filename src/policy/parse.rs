//! The zero-dependency TOML subset behind `policy.toml`.
//!
//! Only `[defaults]` and `[hosts.<name>]` with `read_only`, `allow_paths`,
//! `deny_paths` and `deny_commands` are understood; comments, booleans, basic
//! or literal strings and single- or multiline arrays are accepted. Every other
//! table, key, value or byte sequence fails: a policy file that silently loses a
//! rule is worse than one that refuses to load. A leading BOM is ignored.

use super::{Policy, Rule};

/// One `key = value` statement, before it is applied to its table.
enum Value {
    Bool(bool),
    Strings(Vec<String>),
}

/// A table header, already unquoted.
enum Header {
    Defaults,
    Host(String),
}

const KEY_READ_ONLY: u8 = 1;
const KEY_ALLOW_PATHS: u8 = 2;
const KEY_DENY_PATHS: u8 = 4;
const KEY_DENY_COMMANDS: u8 = 8;

fn key_mask(key: &str) -> Option<u8> {
    match key {
        "read_only" => Some(KEY_READ_ONLY),
        "allow_paths" => Some(KEY_ALLOW_PATHS),
        "deny_paths" => Some(KEY_DENY_PATHS),
        "deny_commands" => Some(KEY_DENY_COMMANDS),
        _ => None,
    }
}

fn flush(policy: &mut Policy, header: Option<Header>, rule: Rule) {
    match header {
        Some(Header::Defaults) => policy.defaults = rule,
        Some(Header::Host(name)) => policy.hosts.push((name, rule)),
        None => {}
    }
}

pub(super) fn parse(source: &str) -> Result<Policy, String> {
    let mut scanner = Scanner::new(source.strip_prefix('\u{feff}').unwrap_or(source));
    let mut policy = Policy::default();
    let mut pending: Option<Header> = None;
    let mut defaults_seen = false;
    let mut rule = Rule::default();
    let mut keys_seen: u8 = 0;
    loop {
        scanner.skip_blank();
        if scanner.peek().is_none() {
            break;
        }
        let (line, column) = (scanner.line, scanner.column);
        if scanner.peek() == Some('[') {
            let header = scanner.header()?;
            flush(&mut policy, pending.take(), rule);
            match &header {
                Header::Defaults if defaults_seen => {
                    return Err(Scanner::at(line, column, "duplicate [defaults] table"));
                }
                Header::Host(name) if policy.hosts.iter().any(|(known, _)| known == name) => {
                    return Err(Scanner::at(
                        line,
                        column,
                        format!("duplicate host {name:?}"),
                    ));
                }
                _ => {}
            }
            defaults_seen |= matches!(header, Header::Defaults);
            pending = Some(header);
            rule = Rule::default();
            keys_seen = 0;
            continue;
        }
        let key = scanner.segment()?;
        let Some(mask) = key_mask(&key) else {
            return Err(Scanner::at(line, column, format!("unknown key {key:?}")));
        };
        if keys_seen & mask != 0 {
            return Err(Scanner::at(line, column, format!("duplicate key {key:?}")));
        }
        keys_seen |= mask;
        let value = scanner.value(mask)?;
        if pending.is_none() {
            return Err(Scanner::at(line, column, "key outside any table"));
        }
        match value {
            Value::Bool(flag) if mask == KEY_READ_ONLY => rule.read_only = flag,
            Value::Strings(paths) if mask == KEY_ALLOW_PATHS => rule.allow_paths = Some(paths),
            Value::Strings(paths) if mask == KEY_DENY_PATHS => rule.deny_paths = paths,
            Value::Strings(paths) if mask == KEY_DENY_COMMANDS => rule.deny_commands = paths,
            _ => return Err(Scanner::at(line, column, "value does not match its key")),
        }
    }
    flush(&mut policy, pending, rule);
    Ok(policy)
}

/// A cursor over the source with human line/column positions.
struct Scanner {
    chars: Vec<char>,
    pos: usize,
    line: usize,
    column: usize,
}

impl Scanner {
    fn new(source: &str) -> Self {
        Self {
            chars: source.chars().collect(),
            pos: 0,
            line: 1,
            column: 1,
        }
    }
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        self.line += usize::from(c == '\n');
        self.column = if c == '\n' { 1 } else { self.column + 1 };
        Some(c)
    }
    fn at(line: usize, column: usize, message: impl AsRef<str>) -> String {
        format!("line {line}, column {column}: {}", message.as_ref())
    }
    fn fail<T>(&self, message: impl AsRef<str>) -> Result<T, String> {
        Err(Self::at(self.line, self.column, message))
    }
    fn require(&mut self, wanted: char) -> Result<(), String> {
        match self.bump() {
            Some(c) if c == wanted => Ok(()),
            Some(c) => self.fail(format!("expected `{wanted}`, found {c:?}")),
            None => self.fail(format!("expected `{wanted}`, found end of input")),
        }
    }
    fn skip_spaces(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.bump();
        }
    }
    /// Spaces, newlines and comments: legal between statements and elements.
    fn skip_blank(&mut self) {
        loop {
            match self.peek() {
                Some(' ' | '\t' | '\r' | '\n') => {
                    self.bump();
                }
                Some('#') => {
                    while !matches!(self.peek(), None | Some('\n')) {
                        self.bump();
                    }
                }
                _ => break,
            }
        }
    }
    /// A statement ends at a newline, a comment, or the end of the file.
    fn end_of_statement(&mut self) -> Result<(), String> {
        self.skip_spaces();
        if self.peek() == Some('#') {
            while !matches!(self.peek(), None | Some('\n')) {
                self.bump();
            }
        }
        if self.peek() == Some('\r') {
            self.bump();
        }
        match self.peek() {
            None => Ok(()),
            Some('\n') => {
                self.bump();
                Ok(())
            }
            Some(_) => self.fail("unexpected characters at the end of the line"),
        }
    }
    fn header(&mut self) -> Result<Header, String> {
        self.require('[')?;
        if self.peek() == Some('[') {
            return self.fail("arrays of tables are not supported");
        }
        self.skip_spaces();
        let first = self.segment()?;
        self.skip_spaces();
        let header = match first.as_str() {
            "defaults" => Header::Defaults,
            "hosts" => {
                if self.peek() != Some('.') {
                    return self.fail("expected `[hosts.<name>]`");
                }
                self.bump();
                self.skip_spaces();
                let name = self.segment()?;
                if name.is_empty() {
                    return self.fail("empty host name in `[hosts.<name>]`");
                }
                Header::Host(name)
            }
            other => return self.fail(format!("unknown table `[{other}]`")),
        };
        self.skip_spaces();
        if self.peek() == Some('.') {
            return self.fail("only `[defaults]` and `[hosts.<name>]` tables are supported");
        }
        if self.peek() != Some(']') {
            return self.fail("expected `]` to close the table header");
        }
        self.bump();
        self.end_of_statement()?;
        Ok(header)
    }
    /// A bare or quoted name: a table path segment or a key.
    fn segment(&mut self) -> Result<String, String> {
        match self.peek() {
            Some('"') => self.quoted('"', true),
            Some('\'') => self.quoted('\'', false),
            Some(_) => self.bare_key(),
            None => self.fail("expected a name, found end of input"),
        }
    }
    fn bare_key(&mut self) -> Result<String, String> {
        let mut name = String::new();
        while let Some(c) = self.peek() {
            if !(c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                break;
            }
            name.push(c);
            self.bump();
        }
        if name.is_empty() {
            return self.fail("expected a bare name (letters, digits, `_` or `-`)");
        }
        Ok(name)
    }
    fn value(&mut self, mask: u8) -> Result<Value, String> {
        self.skip_spaces();
        if self.peek() != Some('=') {
            return self.fail("expected `=` after the key");
        }
        self.bump();
        self.skip_spaces();
        let value = if mask == KEY_READ_ONLY {
            Value::Bool(self.boolean()?)
        } else {
            Value::Strings(self.string_array()?)
        };
        self.end_of_statement()?;
        Ok(value)
    }
    fn boolean(&mut self) -> Result<bool, String> {
        let mut word = String::new();
        while let Some(c) = self.peek().filter(char::is_ascii_alphabetic) {
            word.push(c);
            self.bump();
        }
        match word.as_str() {
            "true" => Ok(true),
            "false" => Ok(false),
            "" => self.fail("expected `true` or `false`"),
            other => self.fail(format!("expected `true` or `false`, found `{other}`")),
        }
    }
    fn string_array(&mut self) -> Result<Vec<String>, String> {
        self.require('[')?;
        let mut items = Vec::new();
        loop {
            self.skip_blank();
            match self.peek() {
                Some(']') => break,
                None => return self.fail("unterminated array"),
                Some('"') => items.push(self.quoted('"', true)?),
                Some('\'') => items.push(self.quoted('\'', false)?),
                Some(_) => return self.fail("expected a quoted string"),
            }
            self.skip_blank();
            match self.peek() {
                Some(',') => {
                    self.bump();
                }
                Some(']') => break,
                None => return self.fail("unterminated array"),
                Some(_) => return self.fail("expected `,` or `]` in the array"),
            }
        }
        self.bump();
        Ok(items)
    }
    fn quoted(&mut self, quote: char, escapes: bool) -> Result<String, String> {
        self.require(quote)?;
        if self.peek() == Some(quote) && self.chars.get(self.pos + 1).copied() == Some(quote) {
            return self.fail("multiline strings are not supported");
        }
        let mut text = String::new();
        loop {
            match self.bump() {
                None | Some('\n') => return self.fail("unterminated string"),
                Some(c) if c == quote => return Ok(text),
                Some('\\') if escapes => self.escape(&mut text)?,
                Some(c) if (c < ' ' && c != '\t') || c == '\u{7f}' => {
                    return self.fail("control character in a string");
                }
                Some(c) => text.push(c),
            }
        }
    }
    fn escape(&mut self, text: &mut String) -> Result<(), String> {
        let Some(c) = self.bump() else {
            return self.fail("unterminated escape sequence");
        };
        let decoded = match c {
            'b' => '\u{8}',
            't' => '\t',
            'n' => '\n',
            'f' => '\u{c}',
            'r' => '\r',
            '"' => '"',
            '\\' => '\\',
            'u' => return self.unicode_escape(text, 4),
            'U' => return self.unicode_escape(text, 8),
            other => return self.fail(format!("unsupported escape `\\{other}`")),
        };
        text.push(decoded);
        Ok(())
    }
    fn unicode_escape(&mut self, text: &mut String, digits: usize) -> Result<(), String> {
        let mut value: u32 = 0;
        for _ in 0..digits {
            let Some(digit) = self.bump().and_then(|c| c.to_digit(16)) else {
                return self.fail("invalid unicode escape");
            };
            value = value * 16 + digit;
        }
        match char::from_u32(value) {
            Some(c) => {
                text.push(c);
                Ok(())
            }
            None => self.fail("unicode escape is not a scalar value"),
        }
    }
}

#[cfg(test)]
#[path = "parse_tests.rs"]
mod tests;
