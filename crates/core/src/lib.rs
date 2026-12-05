//! overlap: two parties learn which records they share, and swap agreed columns for those
//! records only, without revealing anything else about the records they do not share.
//!
//! The crate is runtime-neutral: the transport ([`mailbox::Store`]), timers ([`mailbox::Env`])
//! and parallelism ([`ops::Pool`]) are supplied by the native CLI or the WebAssembly build.

pub mod clean;
pub mod csv;
pub mod error;
pub mod exchange;
pub mod invite;
pub mod keys;
pub mod mailbox;
pub mod ops;
pub mod output;
pub mod session;
pub mod terms;
pub mod util;

pub use error::{Error, Result};
