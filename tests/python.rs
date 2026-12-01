#![allow(missing_docs, clippy::literal_string_with_formatting_args)]

mod common;

use common::{TIGHT, attempt, squeeze, squeeze_with};
use sly::{
    Anomaly, Lang, Options, Outcome, compress, scan::coding::keeps_bytes,
};

fn py(src: &str) -> String {
    squeeze(Lang::Python, src)
}

#[test]
fn indentation_becomes_one_space_per_level() {
    let src =
        "def f(x):\n    # note\n\n    if x:\n        return 1\n    return 2\n";
    assert_eq!(py(src), "def f(x):\n if x:\n  return 1\n return 2\n");
}

#[test]
fn bracket_and_backslash_continuations() {
    let src = "x = [\n    1,  # one\n        2,\n]\ny = 1 + \\\n    2\n";
    assert_eq!(py(src), "x = [1, 2,]\ny = 1 + \\\n 2\n");
}

#[test]
fn fstrings_may_nest_their_own_quotes() {
    let src = "s = f\"{d[\"k\"]} // not # comment {x:>{w}}\"  # real\n";
    assert_eq!(py(src), "s = f\"{d[\"k\"]} // not # comment {x:>{w}}\"\n");
}

#[test]
fn triple_quoted_strings_stay_and_docstrings_go() {
    let src = "def f():\n    \"\"\"Doc # not comment.\n\n       More.\n    \"\"\"\n    return '''a''' # c\n";
    assert_eq!(py(src), "def f():\n return '''a'''\n");
    let docs = Options {
        keep_docs: true,
        ..Options::default()
    };
    assert_eq!(
        squeeze_with(Lang::Python, src, docs),
        "def f():\n \"\"\"Doc # not comment.\n\n       More.\n    \"\"\"\n return '''a'''\n"
    );
}

#[test]
fn string_statements_go_where_their_block_goes_on() {
    let src = "\"\"\"Module.\"\"\"\nimport os\nclass A:\n    'a' r'b'  # c\n\n    x = 1\n    \"\"\"Attribute.\"\"\"\n    y = 2\n";
    assert_eq!(py(src), "import os\nclass A:\n x = 1\n y = 2\n");
}

#[test]
fn string_statements_that_may_end_a_block_stay() {
    let src = "def f():\n    \"\"\"Only.\"\"\"\nif a:\n    'x'\nelse:\n    'y'\n    pass\ndef g(): 'same line'\n'last'\n";
    assert_eq!(
        py(src),
        "def f():\n \"\"\"Only.\"\"\"\nif a:\n 'x'\nelse:\n pass\ndef g(): 'same line'\n'last'\n"
    );
}

#[test]
fn strings_that_are_not_whole_statements_stay() {
    let src =
        "'a'.join(x)\n'b' % 3\nf'{x}'\n'c', 'd'\nx = (\n  'e'\n  'f')\ny = 1\n";
    assert_eq!(
        py(src),
        "'a'.join(x)\n'b' % 3\nf'{x}'\n'c', 'd'\nx = ('e' 'f')\ny = 1\n"
    );
}

#[test]
fn dropped_docstrings_keep_line_numbers() {
    let opts = Options {
        line_numbers: true,
        ..Options::default()
    };
    let src = "\"\"\"A\nB\"\"\"\nx = 1\n'''C'''\ny = 2\n";
    assert_eq!(squeeze_with(Lang::Python, src, opts), "3|x = 1\n5|y = 2\n");
}

#[test]
fn prefixes_and_type_comments() {
    let src = "a = rb'\\'#' # x\nb = t\"{v}#\"\nc = []  # type: list[int]\n";
    assert_eq!(
        py(src),
        "a = rb'\\'#'\nb = t\"{v}#\"\nc = [] # type: list[int]\n"
    );
}

#[test]
fn inconsistent_tabs_are_not_repaired() {
    let src = "if x:\n\tif y:\n        pass\n";
    let (outcome, out) = attempt(Lang::Python, src, Options::default());
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::Indentation,
            ..
        }
    ));
    assert_eq!(out, src);
}

#[test]
fn backslash_before_blanks_stays_an_error() {
    let src = "x = 1 + \\  \n2\n";
    assert_eq!(py(src), "x = 1 + \\  \n2\n");
}

#[test]
fn tight_keeps_numbers_off_attributes() {
    let src = "x = 1 .real + y\nif a and not b: pass\n";
    assert_eq!(
        squeeze_with(Lang::Python, src, TIGHT),
        "x=1 .real+y\nif a and not b:pass\n"
    );
}

#[test]
fn python_triple_quoted_fstring_with_quote_in_format_spec() {
    // In a triple-quoted f-string a single `"` may be the fill character
    // of a format spec. The file is valid and must be compressed.
    let src = "z = f\"\"\"{a:\"^10}\"\"\" # c\n";
    assert_eq!(squeeze(Lang::Python, src), "z = f\"\"\"{a:\"^10}\"\"\"\n");
}

#[test]
fn tight_keeps_space_after_python_float_with_trailing_dot() {
    // `1.if` is an invalid decimal literal: CPython warns about it and
    // has announced that it will become a syntax error.
    let out = squeeze_with(Lang::Python, "x = 1. if a else 0.\n", TIGHT);
    assert!(out.contains("1. if"), "float merged with keyword:\n{out}");
}

#[test]
fn encoding_declarations_stay() {
    let src = "#!/usr/bin/env python\n# -*- coding: latin-1 -*-\nx = 1\n# coding: late\n";
    assert_eq!(
        py(src),
        "#!/usr/bin/env python\n# -*- coding: latin-1 -*-\nx = 1\n"
    );
}

#[test]
fn legacy_encodings_are_scanned_as_bytes() {
    let src = b"#!/usr/bin/env python\n# coding=cp1252\ns = '\x93\\\\'  # q\n";
    let mut out = Vec::new();
    let outcome = compress(Lang::Python, src, &Options::default(), &mut out);
    assert_eq!(outcome, Outcome::Compressed);
    let want: &[u8] =
        b"#!/usr/bin/env python\n# coding=cp1252\ns = '\x93\\\\'\n";
    assert_eq!(out, want);
}

#[test]
fn multibyte_encodings_with_ascii_trail_bytes_are_copied() {
    // Shift_JIS spells U+8868 as 0x95 0x5C, so the 0x5C is no backslash.
    let src = b"# -*- coding: shift_jis -*-\ns = \"\x95\x5c\"  # c\n";
    let mut out = Vec::new();
    let outcome = compress(Lang::Python, src, &Options::default(), &mut out);
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::Encoding,
            ..
        }
    ));
    assert_eq!(out, src);
    let ascii = "# coding: shift_jis\nx = 1  # c\n";
    assert_eq!(py(ascii), "# coding: shift_jis\nx = 1\n");
}

#[test]
fn encoding_search_goes_past_a_coding_with_no_name() {
    let src = b"# a coding: , coding: latin-1\ns = \"\xe9\"\n";
    assert!(keeps_bytes(Lang::Python, src));
    assert!(!keeps_bytes(Lang::Python, b"# Coding: latin-1\ns = 1\n"));
}

#[test]
fn encoding_on_line_two_after_a_lone_carriage_return() {
    assert!(keeps_bytes(
        Lang::Python,
        b"\r# coding: latin-1\rs = \"\xe9\"\r"
    ));
    assert!(keeps_bytes(
        Lang::Python,
        b"# a\r# coding: latin-1\rs = 1\r"
    ));
    assert!(!keeps_bytes(Lang::Python, b"x = 1\r# coding: latin-1\r"));
}

#[test]
fn legacy_encoding_declaration_survives_stripped_directives() {
    let opts = Options {
        strip_directives: true,
        ..Options::default()
    };
    let cases: [(&[u8], &[u8]); 3] = [
        (
            b"# coding: latin-1\ns = \"\xe9\"\n",
            b"# coding: latin-1\ns = \"\xe9\"\n",
        ),
        (
            b"#!/usr/bin/python\n# -*- coding: latin-1 -*-\ns = \"\xe9\"\n",
            b"# -*- coding: latin-1 -*-\ns = \"\xe9\"\n",
        ),
        (
            b"#!/usr/bin/python -*- coding: latin-1 -*-\ns = \"\xe9\"\n",
            b"#!/usr/bin/python -*- coding: latin-1 -*-\ns = \"\xe9\"\n",
        ),
    ];
    for (src, want) in cases {
        let mut out = Vec::new();
        let outcome = compress(Lang::Python, src, &opts, &mut out);
        assert_eq!(outcome, Outcome::Compressed);
        assert_eq!(out, want);
    }
    let utf8 = "# coding: utf-8\ns = \"\u{e9}\"\n";
    let (_, out) = attempt(Lang::Python, utf8, opts);
    assert_eq!(out, "s = \"\u{e9}\"\n");
}

#[test]
fn kept_comment_that_would_declare_an_encoding_is_copied() {
    // Dropping the comments above would move it to the first line.
    let src = "# a\n# b\n# type: ignore coding: latin-1\nx = 1\n";
    let (outcome, out) = attempt(Lang::Python, src, Options::default());
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::Encoding,
            ..
        }
    ));
    assert_eq!(out, src);
}
