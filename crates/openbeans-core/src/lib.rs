#![forbid(unsafe_code)]

pub mod attachments;
pub mod booker;
pub mod decimal;
pub mod demo;
pub mod import;
pub mod model;
pub mod parser;
pub mod query;
pub mod writer;

use std::path::Path;

pub use booker::{book, holdings_at};
pub use decimal::{Decimal, DecimalError};
pub use demo::generate_demo;
pub use model::*;
pub use parser::{parse, parse_text};
pub use query::{run_query, run_query_with_options};

pub fn load(path: impl AsRef<Path>) -> Ledger {
    let mut ledger = parse(path);
    book(&mut ledger);
    ledger
}
