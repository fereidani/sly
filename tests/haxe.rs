#![allow(missing_docs)]

mod common;

use common::squeeze;
use sly::Lang;

#[test]
fn regexes_interpolation_and_conditionals() {
    let src = "class A {\n\t// c\n\tstatic var r = ~/\\/\\*[^\"']*/gi; /* c */\n\tvar s = 'x ${f(\"}\")} $y';\n\t#if debug trace(\"d\"); #end\n}\n";
    assert_eq!(
        squeeze(Lang::Haxe, src),
        "class A {\nstatic var r = ~/\\/\\*[^\"']*/gi;\nvar s = 'x ${f(\"}\")} $y';\n#if debug trace(\"d\"); #end\n}\n"
    );
}

#[test]
fn strings_span_lines_and_markup_is_text() {
    let src = "var a = \"one\n// two\";\nvar m = <div class='x'>it's // here</div>; // c\n";
    assert_eq!(
        squeeze(Lang::Haxe, src),
        "var a = \"one\n// two\";\nvar m = <div class='x'>it's // here</div>;\n"
    );
}

#[test]
fn markup_code_reads_haxe_strings() {
    // `'a{b'` is a Haxe string, so its brace does not open code and the
    // markup text after the code stays.
    let src = "var x = <a>{'a{b'} // keep</a>; // c\n";
    assert_eq!(
        squeeze(Lang::Haxe, src),
        "var x = <a>{'a{b'} // keep</a>;\n"
    );
}

#[test]
fn extension_selects_haxe() {
    assert_eq!(Lang::from_extension("hx"), Some(Lang::Haxe));
    assert_eq!(Lang::from_name("hx"), Some(Lang::Haxe));
}
