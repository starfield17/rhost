//! `files`: move, sync and edit remote files.
//!
//! This is one capability. The surface (the parsed `Fs` and the names callers
//! use) is `surface`; the grammar is `command`, the use-cases are `ops`, the
//! local-tool and remote-helper rules are `backend`, and the schema-v10 view is
//! `dto`.

mod backend;
mod changes;
mod collection;
pub mod command;
mod dto;
mod image;
mod input;
mod inspect;
mod native_cli;
mod ops;
mod page;
mod policy;
mod render;
mod request;
pub(crate) use request::execute_with;
pub use request::{RequestOutcome, execute_params};
mod run;
mod structured_transfer;
mod surface;
pub(crate) use structured_transfer::execute as structured_transfer;

pub use backend::Stop;
pub use command::command;
pub use dto::{batch, file_failure, file_read, file_write, sync, transfer};
pub use ops::{
    Batch, BatchItem, GetOptions, Read, ReadOptions, Sync, SyncOptions, Transfer, Write,
    WriteOptions, batch as run_batch, get, mirror, patch, put, read, sync as run_sync, write,
};
pub use surface::Fs;

pub(crate) use run::run;
