//! sly squeezes source trees for language models.
//!
//! It removes comments, indentation, blank lines and redundant spaces from
//! source in more than 50 languages (see [`Lang`]) while keeping every token,
//! so the code a model reads behaves exactly like the code on disk. Each
//! language has a hand-written scanner, or a table for a shared one, that knows
//! the literals in which comment markers and quotes lose their meaning; no
//! parser is involved.
//!
//! ```
//! use sly::{Lang, Options, Outcome, compress};
//!
//! let mut out = Vec::new();
//! let src = b"fn main() {\n    // greet\n    println!(\"hi // there\");\n}\n";
//! let outcome = compress(Lang::Rust, src, &Options::default(), &mut out);
//! assert_eq!(outcome, Outcome::Compressed);
//! assert_eq!(out, b"fn main() {\nprintln!(\"hi // there\");\n}\n");
//! ```

pub mod app;
mod bytes;
pub mod compress;
mod cursor;
pub mod discover;
mod emit;
pub mod frame;
pub mod lang;
pub mod scan;
mod stack;

pub use crate::{
    compress::{Options, Outcome, compress},
    lang::Lang,
    scan::Anomaly,
};
