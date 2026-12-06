//! overlap: two people each open a spreadsheet, one reads a short code to the other, and both
//! learn which people they have in common, plus any columns they agreed to share for those
//! people only. Nothing else about anyone in either file is revealed.

pub mod clean;
pub mod code;
pub mod csv;
pub mod error;
pub mod exchange;
pub mod fields;
pub mod ops;
pub mod output;
pub mod session;
pub mod util;

pub use error::{Error, Result};
