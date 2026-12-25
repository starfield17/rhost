//! Bounded POSIX ERE parser and linear-time Thompson NFA (zero unsafe).
use crate::{domain::Recovery, remote::Error};

const MAX_NFA_STATES: usize = 4096;
const MAX_REPEAT: usize = 255;

fn usage(message: impl Into<String>) -> Error {
    Error::new("USAGE_ERROR", message).with_recovery(Recovery::invalid())
}

#[derive(Clone)]
pub(super) struct Nfa {
    states: Vec<State>,
    start: usize,
}

#[derive(Clone)]
enum State {
    Match,
    Char(char, usize),
    Any(usize),
    Class(CharClass, usize),
    AnchorStart(usize),
    AnchorEnd(usize),
    Split(usize, usize),
}

#[derive(Clone)]
struct CharClass {
    negated: bool,
    items: Vec<ClassItem>,
}

#[derive(Clone)]
enum ClassItem {
    Single(char),
    Range(char, char),
    Posix(PosixClass),
}

#[derive(Clone, Copy)]
enum PosixClass {
    Alnum,
    Alpha,
    Blank,
    Cntrl,
    Digit,
    Graph,
    Lower,
    Print,
    Punct,
    Space,
    Upper,
    Xdigit,
    Word,
}

impl CharClass {
    fn matches(&self, ch: char) -> bool {
        let hit = self.items.iter().any(|item| match item {
            ClassItem::Single(c) => *c == ch,
            ClassItem::Range(a, b) => ch >= *a && ch <= *b,
            ClassItem::Posix(class) => class.matches(ch),
        });
        if self.negated { !hit } else { hit }
    }
}

impl PosixClass {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "alnum" => Some(Self::Alnum),
            "alpha" => Some(Self::Alpha),
            "blank" => Some(Self::Blank),
            "cntrl" => Some(Self::Cntrl),
            "digit" => Some(Self::Digit),
            "graph" => Some(Self::Graph),
            "lower" => Some(Self::Lower),
            "print" => Some(Self::Print),
            "punct" => Some(Self::Punct),
            "space" => Some(Self::Space),
            "upper" => Some(Self::Upper),
            "xdigit" => Some(Self::Xdigit),
            _ => None,
        }
    }

    fn matches(self, ch: char) -> bool {
        match self {
            Self::Alnum => ch.is_ascii_alphanumeric(),
            Self::Alpha => ch.is_ascii_alphabetic(),
            Self::Blank => matches!(ch, ' ' | '\t'),
            Self::Cntrl => ch.is_ascii_control(),
            Self::Digit => ch.is_ascii_digit(),
            Self::Graph => ch.is_ascii_graphic(),
            Self::Lower => ch.is_ascii_lowercase(),
            Self::Print => ch.is_ascii_graphic() || ch == ' ',
            Self::Punct => ch.is_ascii_punctuation(),
            Self::Space => matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c'),
            Self::Upper => ch.is_ascii_uppercase(),
            Self::Xdigit => ch.is_ascii_hexdigit(),
            Self::Word => ch.is_ascii_alphanumeric() || ch == '_',
        }
    }
}

#[derive(Clone)]
enum Expr {
    Empty,
    Char(char),
    Any,
    Class(CharClass),
    AnchorStart,
    AnchorEnd,
    Concat(Vec<Expr>),
    Alt(Vec<Expr>),
    Repeat {
        inner: Box<Expr>,
        min: usize,
        max: Option<usize>,
    },
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn new(pattern: &str) -> Self {
        Self {
            chars: pattern.chars().collect(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse(mut self) -> Result<Expr, Error> {
        let expr = self.parse_expr(0)?;
        if self.pos < self.chars.len() {
            return Err(usage("unmatched ')' in regex"));
        }
        Ok(expr)
    }

    fn parse_expr(&mut self, depth: usize) -> Result<Expr, Error> {
        if depth > 64 {
            return Err(usage("regex nesting exceeds limit"));
        }
        let mut branches = vec![self.parse_branch(depth)?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.parse_branch(depth)?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap_or(Expr::Empty))
        } else {
            Ok(Expr::Alt(branches))
        }
    }

    fn parse_branch(&mut self, depth: usize) -> Result<Expr, Error> {
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if matches!(ch, '|' | ')') {
                break;
            }
            items.push(self.parse_piece(depth)?);
        }
        match items.len() {
            0 => Ok(Expr::Empty),
            1 => Ok(items.pop().unwrap_or(Expr::Empty)),
            _ => Ok(Expr::Concat(items)),
        }
    }

    fn parse_piece(&mut self, depth: usize) -> Result<Expr, Error> {
        let atom = self.parse_atom(depth)?;
        let Some(ch) = self.peek() else {
            return Ok(atom);
        };
        let quant = match ch {
            '*' => {
                self.pos += 1;
                Some((0, None))
            }
            '+' => {
                self.pos += 1;
                Some((1, None))
            }
            '?' => {
                self.pos += 1;
                Some((0, Some(1)))
            }
            '{' => Some(self.parse_bound()?),
            _ => None,
        };
        if let Some((min, max)) = quant {
            if matches!(self.peek(), Some('*' | '+' | '?' | '{')) {
                return Err(usage("repeated quantifier in regex"));
            }
            if max == Some(0) || matches!(atom, Expr::Empty) {
                return Ok(Expr::Empty);
            }
            return Ok(Expr::Repeat {
                inner: Box::new(atom),
                min,
                max,
            });
        }
        Ok(atom)
    }

    fn parse_atom(&mut self, depth: usize) -> Result<Expr, Error> {
        let ch = self
            .next()
            .ok_or_else(|| usage("unexpected end of regex"))?;
        match ch {
            '*' | '+' | '?' | '{' => Err(usage("quantifier has no preceding atom in regex")),
            ')' => Err(usage("unmatched ')' in regex")),
            '.' => Ok(Expr::Any),
            '^' => Ok(Expr::AnchorStart),
            '$' => Ok(Expr::AnchorEnd),
            '(' => {
                let inner = self.parse_expr(depth + 1)?;
                if self.next() != Some(')') {
                    return Err(usage("unclosed '(' in regex"));
                }
                Ok(inner)
            }
            '[' => self.parse_class(),
            '\\' => self.parse_escape(),
            other => Ok(Expr::Char(other)),
        }
    }

    fn parse_escape(&mut self) -> Result<Expr, Error> {
        let ch = self.next().ok_or_else(|| usage("trailing '\\' in regex"))?;
        let shorthand = |class: PosixClass, negated: bool| {
            Expr::Class(CharClass {
                negated,
                items: vec![ClassItem::Posix(class)],
            })
        };
        Ok(match ch {
            'd' => shorthand(PosixClass::Digit, false),
            'D' => shorthand(PosixClass::Digit, true),
            's' => shorthand(PosixClass::Space, false),
            'S' => shorthand(PosixClass::Space, true),
            'w' => shorthand(PosixClass::Word, false),
            'W' => shorthand(PosixClass::Word, true),
            't' => Expr::Char('\t'),
            other => Expr::Char(other),
        })
    }

    fn parse_bound(&mut self) -> Result<(usize, Option<usize>), Error> {
        self.pos += 1;
        let min = self.parse_uint()?;
        match self.next() {
            Some('}') => Ok((min, Some(min))),
            Some(',') => {
                if self.peek() == Some('}') {
                    self.pos += 1;
                    Ok((min, None))
                } else {
                    let max = self.parse_uint()?;
                    if self.next() != Some('}') {
                        return Err(usage("unclosed '{' bound in regex"));
                    }
                    if max < min {
                        return Err(usage("invalid '{m,n}' bound with n < m in regex"));
                    }
                    Ok((min, Some(max)))
                }
            }
            _ => Err(usage("invalid '{m,n}' bound in regex")),
        }
    }

    fn parse_uint(&mut self) -> Result<usize, Error> {
        let start = self.pos;
        let mut value = 0usize;
        while let Some(ch) = self.peek() {
            let Some(digit) = ch.to_digit(10) else {
                break;
            };
            self.pos += 1;
            value = value.saturating_mul(10).saturating_add(digit as usize);
            if value > MAX_REPEAT {
                return Err(usage("repetition bound exceeds 255 in regex"));
            }
        }
        if self.pos == start {
            return Err(usage("missing integer in '{m,n}' regex bound"));
        }
        Ok(value)
    }

    fn parse_class(&mut self) -> Result<Expr, Error> {
        let negated = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut items = Vec::new();
        let mut first = true;
        while let Some(ch) = self.peek() {
            if ch == ']' && !first {
                self.pos += 1;
                return Ok(Expr::Class(CharClass { negated, items }));
            }
            first = false;
            if ch == '[' && self.chars.get(self.pos + 1) == Some(&':') {
                items.push(self.parse_posix_class()?);
                continue;
            }
            let start = self.next().ok_or_else(|| usage("unclosed '[' in regex"))?;
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).is_some_and(|&c| c != ']') {
                self.pos += 1;
                let end = self.next().ok_or_else(|| usage("unclosed '[' in regex"))?;
                if end < start {
                    return Err(usage("reversed character range in regex"));
                }
                items.push(ClassItem::Range(start, end));
            } else {
                items.push(ClassItem::Single(start));
            }
        }
        Err(usage("unclosed '[' in regex"))
    }

    fn parse_posix_class(&mut self) -> Result<ClassItem, Error> {
        self.pos += 2;
        let start = self.pos;
        while self.pos + 1 < self.chars.len() {
            if self.chars[self.pos] == ':' && self.chars[self.pos + 1] == ']' {
                let name: String = self.chars[start..self.pos].iter().collect();
                self.pos += 2;
                let class = PosixClass::from_name(&name)
                    .ok_or_else(|| usage(format!("unknown POSIX character class [:{name}:]")))?;
                return Ok(ClassItem::Posix(class));
            }
            self.pos += 1;
        }
        Err(usage("unclosed POSIX character class in regex"))
    }
}

struct Compiler {
    states: Vec<State>,
    work: usize,
}

impl Compiler {
    fn new() -> Self {
        Self {
            states: Vec::new(),
            work: 65536,
        }
    }

    fn push(&mut self, state: State) -> Result<usize, Error> {
        if self.states.len() >= MAX_NFA_STATES {
            return Err(usage("regex exceeds bounded state limit"));
        }
        let id = self.states.len();
        self.states.push(state);
        Ok(id)
    }

    fn compile_into(&mut self, expr: &Expr, next: usize) -> Result<usize, Error> {
        // Count visits independently of emitted states, including empty nodes
        // and the work needed to copy expanded character classes.
        let cost = match expr {
            Expr::Class(class) => 1 + class.items.len(),
            _ => 1,
        };
        self.work = self
            .work
            .checked_sub(cost)
            .ok_or_else(|| usage("regex exceeds compilation work limit"))?;
        match expr {
            Expr::Empty => Ok(next),
            Expr::Char(ch) => self.push(State::Char(*ch, next)),
            Expr::Any => self.push(State::Any(next)),
            Expr::Class(class) => self.push(State::Class(class.clone(), next)),
            Expr::AnchorStart => self.push(State::AnchorStart(next)),
            Expr::AnchorEnd => self.push(State::AnchorEnd(next)),
            Expr::Concat(parts) => {
                let mut target = next;
                for part in parts.iter().rev() {
                    target = self.compile_into(part, target)?;
                }
                Ok(target)
            }
            Expr::Alt(branches) => {
                let mut iter = branches.iter().rev();
                let Some(last) = iter.next() else {
                    return Ok(next);
                };
                let mut acc = self.compile_into(last, next)?;
                for branch in iter {
                    let left = self.compile_into(branch, next)?;
                    acc = self.push(State::Split(left, acc))?;
                }
                Ok(acc)
            }
            Expr::Repeat { inner, min, max } => {
                let mut target = match max {
                    None => {
                        let split = self.push(State::Split(next, next))?;
                        let body = self.compile_into(inner, split)?;
                        if let Some(slot) = self.states.get_mut(split) {
                            *slot = State::Split(body, next);
                        }
                        split
                    }
                    Some(max) => {
                        let mut optional = next;
                        for _ in *min..*max {
                            let body = self.compile_into(inner, optional)?;
                            optional = self.push(State::Split(body, optional))?;
                        }
                        optional
                    }
                };
                for _ in 0..*min {
                    target = self.compile_into(inner, target)?;
                }
                Ok(target)
            }
        }
    }
}

impl Nfa {
    pub(super) fn compile(pattern: &str) -> Result<Self, Error> {
        let ast = Parser::new(pattern).parse()?;
        let mut compiler = Compiler::new();
        let match_state = compiler.push(State::Match)?;
        let start = compiler.compile_into(&ast, match_state)?;
        Ok(Self {
            states: compiler.states,
            start,
        })
    }

    fn add_state(
        &self,
        list: &mut [Option<usize>],
        stack: &mut Vec<(usize, usize)>,
        state: usize,
        start_byte: usize,
        at_start: bool,
        at_end: bool,
    ) {
        stack.push((state, start_byte));
        while let Some((id, origin)) = stack.pop() {
            if let Some(existing) = list[id]
                && existing <= origin
            {
                continue;
            }
            list[id] = Some(origin);
            match self.states.get(id) {
                Some(State::Split(a, b)) => {
                    stack.push((*b, origin));
                    stack.push((*a, origin));
                }
                Some(State::AnchorStart(next)) if at_start => {
                    stack.push((*next, origin));
                }
                Some(State::AnchorEnd(next)) if at_end => {
                    stack.push((*next, origin));
                }
                _ => {}
            }
        }
    }

    #[cfg(test)]
    pub(super) fn has_end_anchor(&self) -> bool {
        self.states.iter().any(|s| matches!(s, State::AnchorEnd(_)))
    }

    pub(super) fn progress(&self) -> Progress {
        Progress {
            curr: vec![None; self.states.len()],
            next: vec![None; self.states.len()],
            stack: Vec::with_capacity(32),
            offset: 0,
            best: None,
        }
    }
}

/// State for one logical line. Origins are independent of the display buffer.
pub(super) struct Progress {
    curr: Vec<Option<usize>>,
    next: Vec<Option<usize>>,
    stack: Vec<(usize, usize)>,
    pub offset: usize,
    best: Option<(usize, usize)>,
}

impl Progress {
    pub fn reset(&mut self) {
        self.curr.fill(None);
        self.offset = 0;
        self.best = None;
    }

    pub fn scan(
        &mut self,
        nfa: &Nfa,
        bytes: &[u8],
        end: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<(usize, usize)>, Error> {
        let mut rest = bytes;
        let stride = (16384 / nfa.states.len()).clamp(1, 512);
        let mut until_check = 0;
        while !rest.is_empty() {
            if until_check == 0 {
                if cancelled() {
                    return Err(super::wait::interrupted("REMOTE_COMMAND_CANCELLED"));
                }
                until_check = stride;
            }
            until_check -= 1;
            let Some((ch, width)) = decode_char(rest, end) else {
                break;
            };
            if self.best.is_none() {
                nfa.add_state(
                    &mut self.curr,
                    &mut self.stack,
                    nfa.start,
                    self.offset,
                    self.offset == 0,
                    false,
                );
            }
            if let Some(start) = self.curr[0] {
                record_best(&mut self.best, start, self.offset);
            }
            self.next.fill(None);
            for (id, origin) in self.curr.iter().copied().enumerate() {
                let Some(origin) = origin else { continue };
                if self.best.is_some_and(|(start, _)| origin > start) {
                    continue;
                }
                let target = match &nfa.states[id] {
                    State::Char(expected, target) if *expected == ch => *target,
                    State::Any(target) if ch != '\n' => *target,
                    State::Class(class, target) if class.matches(ch) => *target,
                    _ => continue,
                };
                nfa.add_state(
                    &mut self.next,
                    &mut self.stack,
                    target,
                    origin,
                    false,
                    false,
                );
            }
            std::mem::swap(&mut self.curr, &mut self.next);
            self.offset += width;
            rest = &rest[width..];
        }
        if self.best.is_none() {
            nfa.add_state(
                &mut self.curr,
                &mut self.stack,
                nfa.start,
                self.offset,
                self.offset == 0,
                end,
            );
        }
        if end {
            for (id, state) in nfa.states.iter().enumerate() {
                if let State::AnchorEnd(target) = state
                    && let Some(origin) = self.curr[id]
                {
                    nfa.add_state(
                        &mut self.curr,
                        &mut self.stack,
                        *target,
                        origin,
                        self.offset == 0,
                        true,
                    );
                }
            }
        }
        if let Some(start) = self.curr[0] {
            record_best(&mut self.best, start, self.offset);
        }
        Ok(self.best)
    }
}

fn record_best(best: &mut Option<(usize, usize)>, start: usize, end: usize) {
    match *best {
        None => *best = Some((start, end)),
        Some((best_start, best_end)) => {
            if start < best_start || (start == best_start && end > best_end) {
                *best = Some((start, end));
            }
        }
    }
}

// Inspect at most one scalar. A short valid prefix stays pending until EOF.
fn decode_char(bytes: &[u8], end: bool) -> Option<(char, usize)> {
    let width = match *bytes.first()? {
        b @ 0..=127 => return Some((char::from(b), 1)),
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return Some((char::REPLACEMENT_CHARACTER, 1)),
    };
    match std::str::from_utf8(&bytes[..width.min(bytes.len())]) {
        Ok(text) => Some((text.chars().next()?, width)),
        Err(e) if !end && e.error_len().is_none() => None,
        Err(_) => Some((char::REPLACEMENT_CHARACTER, 1)),
    }
}
