//! Helpers shared by the integration tests.

#![allow(dead_code, clippy::expect_used, clippy::panic)]

use sly::{Lang, Options, Outcome, compress};

/// Compresses `src` with default options.
pub fn squeeze(lang: Lang, src: &str) -> String {
    squeeze_with(lang, src, Options::default())
}

/// Compresses `src` with `opts`, failing the test if the scanner gives up.
pub fn squeeze_with(lang: Lang, src: &str, opts: Options) -> String {
    let (outcome, out) = attempt(lang, src, opts);
    assert_eq!(outcome, Outcome::Compressed, "scanner gave up on:\n{src}");
    out
}

/// Compresses `src` and returns the outcome along with the output.
pub fn attempt(lang: Lang, src: &str, opts: Options) -> (Outcome, String) {
    let mut out = Vec::new();
    let outcome = compress(lang, src.as_bytes(), &opts, &mut out);
    (outcome, String::from_utf8(out).expect("output is UTF-8"))
}

/// Options with only `tight` set.
pub const TIGHT: Options = Options {
    keep_docs: false,
    strip_directives: false,
    line_numbers: false,
    tight: true,
};

/// Options with only `keep_docs` set.
pub const DOCS: Options = Options {
    keep_docs: true,
    strip_directives: false,
    line_numbers: false,
    tight: false,
};
