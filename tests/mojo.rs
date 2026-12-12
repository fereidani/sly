#![allow(missing_docs)]

mod common;

use common::{DOCS, TIGHT, attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

fn mojo(src: &str) -> String {
    squeeze(Lang::Mojo, src)
}

fn refused(src: &str) -> Option<Anomaly> {
    let (outcome, out) = attempt(Lang::Mojo, src, Options::default());
    assert_eq!(out, src);
    match outcome {
        Outcome::Verbatim { anomaly, .. } => Some(anomaly),
        Outcome::Compressed => None,
    }
}

#[test]
fn blocks_keep_their_levels_and_docstrings_go() {
    let src = "\"\"\"Module.\"\"\"\nfrom std.testing import assert_equal  # c\n\nstruct P:\n    \"\"\"Doc.\"\"\"\n    \"more\"\n    var x: Int\n\n    def f(self) -> Int:\n        # note\n        if self.x <\n            2:\n            return 1\n        return 2\n";
    assert_eq!(
        mojo(src),
        "from std.testing import assert_equal\nstruct P:\n var x: Int\n def f(self) -> Int:\n  if self.x <\n   2:\n   return 1\n  return 2\n"
    );
    assert!(squeeze_with(Lang::Mojo, src, DOCS).contains("\"\"\"Doc.\"\"\""));
}

#[test]
fn deeper_lines_continue_their_statement() {
    // A continuation may come back to any level above its statement.
    let src = "def f():\n    var t = a *\n            b\n        + c\n    var s = \"one \"\n        \"two\"\n    return t\n";
    assert_eq!(
        mojo(src),
        "def f():\n var t = a *\n  b\n  + c\n var s = \"one \"\n  \"two\"\n return t\n"
    );
}

#[test]
fn string_lines_that_may_continue_a_statement_stay() {
    let src = "def f():\n    x = a +\n    \"b\"\n    y = 1\n    \"c\"\n    return x\n";
    assert_eq!(mojo(src), src.replace("    ", " "));
}

#[test]
fn a_lambda_colon_opens_no_docstring() {
    let src = "def main():\n    var f = lambda -> String:\n        \"abc\"\n        \"def\"\n    print(f())\n";
    assert_eq!(mojo(src), src.replace("    ", " "));
}

#[test]
fn a_continuation_that_leaves_its_block_is_copied() {
    // Rebuilt levels would move `print` out of `if d:`.
    let src = "def f(c: Bool, d: Bool):\n    if c:\n        if d:\n            var x = 1 +\n    2\n            print(x)\n";
    assert_eq!(refused(src), Some(Anomaly::Indentation));
    assert_eq!(
        mojo("def f():\n    return x^\nvar y = 1\n"),
        "def f():\n return x^\nvar y = 1\n"
    );
}

#[test]
fn escaped_identifiers_and_tstrings_stay_whole() {
    let src = "var q = __mlir_attr.`#kgen.foo<\"a # b\">`  # c\nvar `my value` = 1\nprint(t\"a {t\"b {`x \"y`}\"} }\", rt\"C:\\p\\{q}\", R\"\\\"\", Tr\"{x}\")\n";
    assert_eq!(
        squeeze_with(Lang::Mojo, src, TIGHT),
        "var q=__mlir_attr.`#kgen.foo<\"a # b\">`\nvar `my value`=1\nprint(t\"a {t\"b {`x \"y`}\"} }\",rt\"C:\\p\\{q}\",R\"\\\"\",Tr\"{x}\")\n"
    );
}

#[test]
fn backslashes_continue_lines_even_before_blanks() {
    assert_eq!(mojo("var r = a + \\  \n    b\n"), "var r = a + \\\n b\n");
}

#[test]
fn malformed_files_are_copied() {
    // A line between two block levels, tabs mixed with spaces, form
    // feeds that end lines, and an unclosed escaped identifier.
    let cases = [
        ("if p:\n      a()\n   b()\n", Anomaly::Indentation),
        ("def f():\n    a()\n   \tb()\n", Anomaly::Indentation),
        ("a()  # x\x0cb()\n", Anomaly::AmbiguousComment),
        ("var `a = 1\n", Anomaly::UnterminatedLiteral),
        ("var `` = 1\n", Anomaly::UnterminatedLiteral),
    ];
    for (src, anomaly) in cases {
        assert_eq!(refused(src), Some(anomaly), "{src:?}");
    }
}

#[test]
fn mojo_files_are_known_by_both_extensions() {
    assert_eq!(Lang::from_extension("mojo"), Some(Lang::Mojo));
    assert_eq!(Lang::from_extension("\u{1f525}"), Some(Lang::Mojo));
    assert_eq!(Lang::from_name("mojo"), Some(Lang::Mojo));
}
