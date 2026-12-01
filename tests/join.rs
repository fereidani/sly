#![allow(missing_docs)]

mod common;

use common::{DOCS, TIGHT, squeeze, squeeze_with};
use sly::Lang;

#[test]
fn call_arguments_come_out_on_one_line() {
    let src = "fn f() {\n    let v = call(\n        a, // first\n        b,\n    );\n}\n";
    assert_eq!(
        squeeze(Lang::Rust, src),
        "fn f() {\nlet v = call(a, b,);\n}\n"
    );
    let src = "const x = [\n  1,\n  2,\n];\nf(\n  a\n)\n(b)\n";
    assert_eq!(squeeze(Lang::Ts, src), "const x = [1, 2,];\nf(a)\n(b)\n");
}

#[test]
fn braces_keep_their_lines() {
    // Statement blocks and object literals stay as they were written; only
    // parentheses and square brackets are joined.
    let src = "if (a) {\n  b(\n    c)\n}\n";
    assert_eq!(squeeze(Lang::Js, src), "if (a) {\nb(c)\n}\n");
}

#[test]
fn go_keeps_breaks_where_it_inserts_semicolons() {
    let src = "package a\nimport (\n\t\"fmt\"\n\t\"os\"\n)\nfunc f() {\n\tfmt.Println(\n\t\ta,\n\t\tb,\n\t)\n\tx := g(a +\n\t\tb)\n}\n";
    assert_eq!(
        squeeze(Lang::Go, src),
        "package a\nimport (\"fmt\"\n\"os\"\n)\nfunc f() {\nfmt.Println(a, b,)\nx := g(a + b)\n}\n"
    );
}

#[test]
fn python_joins_every_bracket() {
    let src =
        "x = {\n    'a': [\n        1,\n    ],\n}\nif x:\n    f(\n        x)\n";
    assert_eq!(
        squeeze(Lang::Python, src),
        "x = {'a': [1,],}\nif x:\n f(x)\n"
    );
}

#[test]
fn ruby_joins_only_around_separators() {
    // `(a` then `b)` is two expressions in Ruby, so that break stays.
    let src = "foo(\n  a,\n  b\n)\nx = (a\nb)\n";
    assert_eq!(squeeze(Lang::Ruby, src), "foo(a, b)\nx = (a\nb)\n");
}

#[test]
fn directives_keep_their_own_lines() {
    let src = "int x = f(a,\n#ifdef X\n  b,\n#endif\n  c);\n";
    assert_eq!(
        squeeze(Lang::C, src),
        "int x = f(a,\n#ifdef X\nb,\n#endif\nc);\n"
    );
    let src = "var x = F(a,\n#if DEBUG\n  b,\n#endif\n  c);\n";
    assert_eq!(
        squeeze(Lang::CSharp, src),
        "var x = F(a,\n#if DEBUG\nb,\n#endif\nc);\n"
    );
}

#[test]
fn line_terminated_literals_keep_their_breaks() {
    let src = "const s = f(\n    \\\\abc\n    \\\\def\n, 1);\n";
    assert_eq!(
        squeeze(Lang::Zig, src),
        "const s = f(\\\\abc\n\\\\def\n, 1);\n"
    );
    let src = "puts(<<~EOS,\n  body\nEOS\n  1)\n";
    assert_eq!(squeeze(Lang::Ruby, src), "puts(<<~EOS,\n  body\nEOS\n1)\n");
    let src = "<?php\nf(<<<EOT\n  a\n  EOT\n, 1);\n";
    assert_eq!(
        squeeze(Lang::Php, src),
        "<?php\nf(<<<EOT\n  a\n  EOT\n, 1);\n"
    );
}

#[test]
fn kept_line_comments_end_their_lines() {
    let src = "struct S(\n    /// doc\n    u32,\n    u8,\n);\n";
    assert_eq!(
        squeeze_with(Lang::Rust, src, DOCS),
        "struct S(\n/// doc\nu32, u8,);\n"
    );
}

#[test]
fn jsx_text_breaks_stay() {
    let src = "f(\n  <p>\n    a\n  </p>\n)\n";
    assert_eq!(squeeze(Lang::Js, src), "f(<p>\na\n</p>)\n");
}

#[test]
fn shell_and_layout_languages_never_join() {
    let src = "(\n  cd a\n  make\n)\n";
    assert_eq!(squeeze(Lang::Shell, src), "(\ncd a\nmake\n)\n");
    let src = "f = g (\n  a)\n";
    assert_eq!(squeeze(Lang::Haskell, src), src);
}

#[test]
fn joined_brackets_do_not_glue_tokens() {
    // A Lua `[` then `[` would open a long string.
    let src = "local t = f(\n  a,\n  [\n[x]] )\n";
    assert_eq!(squeeze(Lang::Lua, src), "local t = f(a, [ [x]] )\n");
    let src = "x = f(\n  a,\n  b\n)\n";
    assert_eq!(squeeze_with(Lang::Python, src, TIGHT), "x=f(a,b)\n");
}
