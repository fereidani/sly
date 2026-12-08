#![allow(missing_docs)]

mod common;

use common::{DOCS, TIGHT, attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

fn rs(src: &str) -> String {
    squeeze(Lang::Rust, src)
}

#[test]
fn drops_comments_indentation_and_blank_lines() {
    let src = "fn main() {\n    // greet\n\n    let x  =  1; /* inline */ let y = 2;\n}\n";
    assert_eq!(rs(src), "fn main() {\nlet x = 1; let y = 2;\n}\n");
}

#[test]
fn keeps_comment_markers_inside_strings() {
    let src = "let msg = \"can't reach https://example.com /* x */\"; // why\n";
    assert_eq!(
        rs(src),
        "let msg = \"can't reach https://example.com /* x */\";\n"
    );
}

#[test]
fn lifetimes_do_not_open_char_literals() {
    let src = "fn get<'a>(key: &'a str) -> Option<&'a str> { // lookup\n    let msg = \"can't\"; // why\n    None\n}\n";
    assert_eq!(
        rs(src),
        "fn get<'a>(key: &'a str) -> Option<&'a str> {\nlet msg = \"can't\";\nNone\n}\n"
    );
}

#[test]
fn char_literals_and_labels() {
    let src = "let a = '\\''; let b = '\"'; let c = '\u{e4}'; let d = '\\u{1F600}';\n'outer: loop { break 'outer; } // done\n";
    assert_eq!(
        rs(src),
        "let a = '\\''; let b = '\"'; let c = '\u{e4}'; let d = '\\u{1F600}';\n'outer: loop { break 'outer; }\n"
    );
}

#[test]
fn raw_strings_choose_their_delimiter() {
    let src = "let s = r#\"say \"hi\" // twice\"#; // greeting\nlet t = br##\"a\"#b\"##; let u = r\"\\\"; // end\n";
    assert_eq!(
        rs(src),
        "let s = r#\"say \"hi\" // twice\"#;\nlet t = br##\"a\"#b\"##; let u = r\"\\\";\n"
    );
}

#[test]
fn byte_and_c_strings() {
    let src = "let a = b\"//\"; let b = c\"/*\"; let c = b'\\''; // x\n";
    assert_eq!(
        rs(src),
        "let a = b\"//\"; let b = c\"/*\"; let c = b'\\'';\n"
    );
}

#[test]
fn raw_identifiers_stay_code() {
    assert_eq!(rs("let r#type = 1; // kw\n"), "let r#type = 1;\n");
}

#[test]
fn block_comments_nest() {
    let src = "a /* outer /* inner */ still */ b\n";
    assert_eq!(rs(src), "a b\n");
}

#[test]
fn multi_line_strings_are_untouched() {
    let src = "let s = \"line one\n    line two // not a comment\n\";\n";
    assert_eq!(rs(src), src);
}

#[test]
fn doc_comments_follow_the_option() {
    let src = "/// Adds.\n//// Not docs.\n/** Block docs. */\n/*! Inner. */\n/**/\nfn add() {}\n";
    assert_eq!(rs(src), "fn add() {}\n");
    assert_eq!(
        squeeze_with(Lang::Rust, src, DOCS),
        "/// Adds.\n/** Block docs. */\n/*! Inner. */\nfn add() {}\n"
    );
}

#[test]
fn shebang_is_kept_but_inner_attributes_are_code() {
    assert_eq!(
        rs("#!/usr/bin/env rust-script\nfn main() {}\n"),
        "#!/usr/bin/env rust-script\nfn main() {}\n"
    );
    assert_eq!(
        rs("#![allow(dead_code)] // x\nfn f() {}\n"),
        "#![allow(dead_code)]\nfn f() {}\n"
    );
}

#[test]
fn shebang_is_dropped_with_directives() {
    let opts = Options {
        strip_directives: true,
        ..Options::default()
    };
    assert_eq!(
        squeeze_with(Lang::Rust, "#!/bin/x\nfn f() {}\n", opts),
        "fn f() {}\n"
    );
}

#[test]
fn unterminated_comment_copies_the_file() {
    let src = "fn f() {} /* never closed\n";
    let (outcome, out) = attempt(Lang::Rust, src, Options::default());
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::UnterminatedComment,
            ..
        }
    ));
    assert_eq!(out, src);
}

#[test]
fn tight_keeps_macro_input_spacing() {
    // `stringify!` and proc macros see whether tokens were spaced, so
    // tight mode leaves macro input alone.
    let src = "macro_rules! m { ($x:ident #[$m:meta]) => {}; }\nlet v = vec![1, 2] ;\nlet s = stringify! (a + b, - 1) ; f(a + b);\n";
    assert_eq!(
        squeeze_with(Lang::Rust, src, TIGHT),
        "macro_rules!m{ ($x:ident #[$m:meta]) => {}; }\nlet v=vec![1, 2];\nlet s=stringify!(a + b, - 1);f(a+b);\n"
    );
}

#[test]
fn tight_macro_input_ends_at_its_closer() {
    let src = "m!((a + b) [c]) + n![x - (y)] - z;\nif !(a + b) { c + d }\n";
    assert_eq!(
        squeeze_with(Lang::Rust, src, TIGHT),
        "m!((a + b) [c])+n![x - (y)]-z;\nif!(a+b){c+d}\n"
    );
}

#[test]
fn tight_keeps_space_after_rust_float_with_trailing_dot() {
    // `1. as f32` casts the float `1.`; `1.as` is a field access on the
    // integer `1` and does not compile.
    let out = squeeze_with(Lang::Rust, "let x = 1. as f32;\n", TIGHT);
    assert!(out.contains("1. as"), "float merged with keyword:\n{out}");
}

#[test]
fn unicode_whitespace_separates_tokens() {
    // U+2028 and U+0085 are whitespace to rustc; read as identifier bytes
    // they turned `r"\"` into `r` followed by a string.
    let src = "let v = [\u{2028}r\"\\\", \"a  //b\"];\nlet w = 'a\u{85}'b';\n";
    assert_eq!(
        rs(src),
        "let v = [ r\"\\\", \"a  //b\"];\nlet w = 'a 'b';\n"
    );
}

#[test]
fn frontmatter_is_kept_as_written() {
    let src = "#!/usr/bin/env -S cargo -Zscript\n\n---cargo\n# see [notes\n[dependencies]\nfoo = { features = [\n  \"a\",\n] }\n----\nfn main() {\n    f(\n        1,\n    );\n}\n";
    assert_eq!(
        rs(src),
        "#!/usr/bin/env -S cargo -Zscript\n---cargo\n# see [notes\n[dependencies]\nfoo = { features = [\n  \"a\",\n] }\n----\nfn main() {\nf(1,);\n}\n"
    );
    let (outcome, out) = attempt(
        Lang::Rust,
        "---\n[package]\nfn f() {}\n",
        Options::default(),
    );
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::UnterminatedLiteral,
            ..
        }
    ));
    assert_eq!(out, "---\n[package]\nfn f() {}\n");
}

#[test]
fn inner_attribute_after_comments_is_not_a_shebang() {
    let opts = Options {
        strip_directives: true,
        ..Options::default()
    };
    assert_eq!(
        squeeze_with(Lang::Rust, "#!/**/[allow(unused)]\nfn f() {}\n", opts),
        "#! [allow(unused)]\nfn f() {}\n"
    );
    assert_eq!(
        squeeze_with(Lang::Rust, "#!//\n[allow(unused)]\nfn f() {}\n", opts),
        "#!\n[allow(unused)]\nfn f() {}\n"
    );
    // A doc comment is a token, so `#!` before it is a shebang.
    assert_eq!(
        squeeze_with(Lang::Rust, "#!///x\n[a]\nfn f() {}\n", opts),
        "[a]\nfn f() {}\n"
    );
}

#[test]
fn c_raw_string_that_older_editions_read_differently_is_copied() {
    // Before 2021, `cr` is an identifier and `"\" //"` a plain string.
    let src = "m!(cr\"\\\" //\" x);\n";
    let (outcome, out) = attempt(Lang::Rust, src, Options::default());
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::AmbiguousLiteral,
            ..
        }
    ));
    assert_eq!(out, src);
    assert_eq!(rs("let s = cr#\"a\"#; // x\n"), "let s = cr#\"a\"#;\n");
}

#[test]
fn kept_doc_comments_stay_byte_for_byte() {
    let src = "/**\nAdds.\n\n    assert_eq!(f(), 1);\n*/\n/// Line one,  \r\n/// line two.\nfn f() -> u8 { 1 }\n";
    assert_eq!(
        squeeze_with(Lang::Rust, src, DOCS),
        "/**\nAdds.\n\n    assert_eq!(f(), 1);\n*/\n/// Line one,  \n/// line two.\nfn f() -> u8 { 1 }\n"
    );
}

#[test]
fn tight_finds_macro_input_past_whitespace_and_comments() {
    let src = "let a = stringify!\n(a + b); let b = stringify! /* x */ (a + b);\nlet c = stringify ! (a + b); let d = stringify!\x0c(c + d);\nlet e = stringify!\u{2028}(e + f); let g = r#stringify!(g + h);\nmacro_rules! m\n{ ($a:tt) => { $a + 1 } }\nmacro_rules! r#n // c\n { () => { 1 + 1 } }\nif !(a + b) { x != (y + z) }\n";
    assert_eq!(
        squeeze_with(Lang::Rust, src, TIGHT),
        "let a=stringify!\n(a + b);let b=stringify!(a + b);\nlet c=stringify!(a + b);let d=stringify!(c + d);\nlet e=stringify!(e + f);let g=r#stringify!(g + h);\nmacro_rules!m\n{ ($a:tt) => { $a + 1 } }\nmacro_rules!r#n\n{ () => { 1 + 1 } }\nif!(a+b){x!=(y+z)}\n"
    );
}

#[test]
fn tight_keeps_items_that_attribute_macros_read() {
    // An attribute macro or a derive other than the standard ones sees
    // the spacing of its arguments and of the item.
    let src = "fn f() { 1 + 2 }\nmod m { #![pm::x] fn g() { 1 + 2 } }\n#[pm::show(a + b, c = - 1)]\n#[inline]\nfn f() -> i32 { 1 + 2 }\nfn g() -> i32 { 1 + 2 }\n#[derive(Clone, serde::Serialize)]\nstruct S { a: [u8; 1 + 2] }\n#[derive(Clone, ::core::fmt::Debug)]\nstruct T { a: [u8; 1 + 2] }\n#[cfg_attr(feature = \"x\", cfg_attr(all(), pm::m))] const C: i32 = { 1 + 2 } + 3;\nconst D: i32 = 1 + 2;\n#[rustfmt::skip] #[doc = \"a]\"] fn k() { 1 + 2 }\n";
    assert_eq!(
        squeeze_with(Lang::Rust, src, TIGHT),
        "fn f(){1+2}\nmod m{ #![pm::x] fn g() { 1 + 2 } }\n#[pm::show(a + b, c = - 1)]\n#[inline]\nfn f() -> i32 { 1 + 2 }\nfn g()->i32{1+2}\n#[derive(Clone, serde::Serialize)]\nstruct S { a: [u8; 1 + 2] }\n#[derive(Clone,::core::fmt::Debug)]\nstruct T{a:[u8;1+2]}\n#[cfg_attr(feature = \"x\", cfg_attr(all(), pm::m))] const C: i32 = { 1 + 2 } + 3;\nconst D:i32=1+2;\n#[rustfmt::skip]#[doc=\"a]\"]fn k(){1+2}\n"
    );
    let src = "#![pm::inner(a + b)]\nfn f() { 1 + 2 }\n";
    assert_eq!(squeeze_with(Lang::Rust, src, TIGHT), src);
    // The bytes after the closer that ends the item stay.
    let src = "m!($(#[$a])*);\n#[pm] struct S;;\n";
    assert_eq!(squeeze_with(Lang::Rust, src, TIGHT), src);
}

#[test]
fn tight_items_that_macros_read_end_after_generic_equals() {
    // A `=` between angle brackets, as in a generic default or an
    // associated type binding, does not make the item an assignment that
    // only a `;` ends.
    let src = "#[cfg_attr(feature = \"serde\", derive(Deserialize))]\nenum E<S = String> { A(S) }\nfn g() -> i32 { 1 + 2 }\n#[pm] fn f() -> impl Iterator<Item = u8> { 0..1 }\nfn g() { 1 + 2 }\n#[pm] fn h() -> Box<dyn Fn() -> u8> { f(1 + 2) }\nfn g() { 1 + 2 }\n";
    assert_eq!(
        squeeze_with(Lang::Rust, src, TIGHT),
        "#[cfg_attr(feature = \"serde\", derive(Deserialize))]\nenum E<S = String> { A(S) }\nfn g()->i32{1+2}\n#[pm] fn f() -> impl Iterator<Item = u8> { 0..1 }\nfn g(){1+2}\n#[pm] fn h() -> Box<dyn Fn() -> u8> { f(1 + 2) }\nfn g(){1+2}\n"
    );
    // An assignment after a generic type still ends only at its `;`.
    let src = "#[pm] const C: Vec<fn() -> u8> = { v() } + 2;\nconst D: i32 = 1 + 2;\n";
    assert_eq!(
        squeeze_with(Lang::Rust, src, TIGHT),
        "#[pm] const C: Vec<fn() -> u8> = { v() } + 2;\nconst D:i32=1+2;\n"
    );
}

#[test]
fn bom_does_not_hide_shebang_or_frontmatter() {
    let src = "\u{feff}#!/usr/bin/env run /*\nfn main() {}\n// */\n";
    assert_eq!(rs(src), "\u{feff}#!/usr/bin/env run /*\nfn main() {}\n");
    let src = "\u{feff}---\ndescription = 'a   b'\n---\nfn main() {}\n";
    assert_eq!(rs(src), src);
}

#[test]
fn doc_comments_that_macros_read_stay() {
    // In macro input and on items a macro reads, a doc comment is a
    // `#[doc]` attribute that the macro may match.
    let src = "need_doc! {\n    /// hello\n    X /** y */\n}\n/// Kept.\n#[derive(Serialize)]\n/// Also kept.\nstruct S {\n    /// Field.\n    a: u8,\n}\n/// Dropped.\n#[derive(Debug)]\nstruct T;\n/// Dropped too.\nfn f() {}\n";
    assert_eq!(
        rs(src),
        "need_doc! {\n/// hello\nX /** y */\n}\n/// Kept.\n#[derive(Serialize)]\n/// Also kept.\nstruct S {\n/// Field.\na: u8,\n}\n#[derive(Debug)]\nstruct T;\nfn f() {}\n"
    );
}

#[test]
fn default_variant_marker_is_not_a_macro() {
    // `#[default]` belongs to the standard `Default` derive, which reads
    // neither doc comments nor spacing.
    let src = "#[derive(Default)]\nenum E {\n    /// First.\n    #[default]\n    A = 1 + 2,\n    /// Second.\n    B,\n}\n";
    assert_eq!(
        rs(src),
        "#[derive(Default)]\nenum E {\n#[default]\nA = 1 + 2,\nB,\n}\n"
    );
    assert_eq!(
        squeeze_with(Lang::Rust, src, TIGHT),
        "#[derive(Default)]\nenum E{\n#[default]\nA=1+2,\nB,\n}\n"
    );
    // A procedural macro is defined, not applied, by its attribute.
    let src = "/// Derives `Foo`.\n#[proc_macro_derive(Foo, attributes(foo))]\npub fn derive(input: TokenStream) -> TokenStream {\n    input\n}\n";
    assert_eq!(
        rs(src),
        "#[proc_macro_derive(Foo, attributes(foo))]\npub fn derive(input: TokenStream) -> TokenStream {\ninput\n}\n"
    );
}
