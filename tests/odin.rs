#![allow(missing_docs)]

mod common;

use common::{DOCS, TIGHT, attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

#[test]
fn nested_comments_raw_strings_and_runes() {
    let src = "package main\n/* outer /* inner */ still */\nmain :: proc() {\n\ts := `raw // kept\n\t`\n\tr := '\\'' // c\n}\n";
    assert_eq!(
        squeeze(Lang::Odin, src),
        "package main\nmain :: proc() {\ns := `raw // kept\n\t`\nr := '\\''\n}\n"
    );
}

#[test]
fn file_tags_are_directives() {
    let src = "//+build linux\n#+private\npackage p\n";
    assert_eq!(squeeze(Lang::Odin, src), src);
    assert_eq!(
        squeeze_with(Lang::Odin, src, DOCS),
        squeeze(Lang::Odin, src)
    );
}

#[test]
fn a_brace_or_else_below_dropped_lines_stays_apart() {
    // Odin joins `{`, `else` and `where` to the code above only from the
    // very next line, so a dropped comment line becomes a blank one.
    let src = "package p\nf :: proc() {\n\tx := a.b\n\n\t// scoped\n\t{\n\t\ty()\n\t}\n\tif c {\n\t}\n\telse {\n\t}\n}\n";
    assert_eq!(
        squeeze(Lang::Odin, src),
        "package p\nf :: proc() {\nx := a.b\n\n{\ny()\n}\nif c {\n}\nelse {\n}\n}\n"
    );
}

#[test]
fn tight_keeps_the_spaces_tree_sitter_odin_needs() {
    // Odin reads each of these the same with or without the space, but
    // tree-sitter-odin, which editors use, does not.
    let src = "package p\nI :: - 1 << 7\nf :: proc(a: T) -> T\n\twhere !IS(T) {\n\tif a {\n\t}\n\telse {\n\t}\n\tc := (1.0 - a) * 1e9 + .5 - 2 - x\n}\n";
    assert_eq!(
        squeeze_with(Lang::Odin, src, TIGHT),
        "package p\nI:: - 1<<7\nf::proc(a:T)->T\nwhere !IS(T){\nif a{\n}\nelse {\n}\nc:=(1.0 -a)*1e9 + .5 -2-x\n}\n"
    );
}

#[test]
fn a_lone_carriage_return_is_refused() {
    let src = "package p // a\rb\n";
    let (outcome, out) = attempt(Lang::Odin, src, Options::default());
    assert_eq!(out, src);
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::AmbiguousComment,
            ..
        }
    ));
}

#[test]
fn extension_selects_odin() {
    assert_eq!(Lang::from_extension("odin"), Some(Lang::Odin));
}

#[test]
fn line_break_after_a_float_point_stays() {
    let src = "package p\nv := f(\n\t1.\n)\nw := g(x.\n\ty)\n";
    assert_eq!(
        squeeze(Lang::Odin, src),
        "package p\nv := f(1.\n)\nw := g(x. y)\n"
    );
}

#[test]
fn a_kept_blank_line_has_a_number() {
    let src =
        "package p\nf :: proc() {\n\tif x {\n\t}\n\t// e\n\telse {\n\t}\n}\n";
    let opts = Options {
        line_numbers: true,
        ..Options::default()
    };
    assert_eq!(
        squeeze_with(Lang::Odin, src, opts),
        "1|package p\n2|f :: proc() {\n3|if x {\n4|}\n5|\n6|else {\n7|}\n8|}\n"
    );
}
