use crate::cli::{FlagSpec, Help, JSON, ParsedCommand, Rejection, Scope, parse};

pub(crate) const FLAGS: &[FlagSpec] = &[
    JSON,
    FlagSpec::long("refresh", "Reprobe static facts for this boot"),
    FlagSpec::value(
        "max-instructions-bytes",
        true,
        "Bound remote instructions (default 8192, max 32768)",
    ),
];

pub struct Brief {
    pub host: String,
    pub refresh: bool,
    pub max_instructions_bytes: Option<u32>,
}

pub(crate) fn command(argv: &[String], json: bool) -> ParsedCommand<Brief> {
    let reject = |message: String| ParsedCommand::Reject(Rejection::new(Scope::Root, message));
    let parsed = match parse(argv, FLAGS) {
        Ok(parsed) => parsed,
        Err(message) => return reject(message),
    };
    if parsed.bool_flag("help") {
        return ParsedCommand::help_or_error(Scope::Root, Help::Brief, json);
    }
    let [host] = parsed.operands.as_slice() else {
        return reject(
            "usage: rhost brief <host> [--refresh] [--max-instructions-bytes <n>]".into(),
        );
    };
    let max_instructions_bytes = match parsed
        .value("max-instructions-bytes")
        .map(str::parse::<u32>)
        .transpose()
    {
        Ok(limit) => limit,
        Err(_) => return reject("--max-instructions-bytes requires a nonnegative integer".into()),
    };
    ParsedCommand::Run(Brief {
        host: host.clone(),
        refresh: parsed.bool_flag("refresh"),
        max_instructions_bytes,
    })
}
