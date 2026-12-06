#![allow(missing_docs)]

mod common;

use common::{TIGHT, squeeze, squeeze_with};
use sly::Lang;

#[test]
fn single_spaces_between_tokens_stay() {
    let cases = [
        (Lang::Rust, "let v = vec! [a, b];\n"),
        (Lang::C, "int y = x + 2; int z;\n"),
        (Lang::Go, "package a\nvar x = a + b\n"),
        (Lang::Python, "y = f(a, b)\n"),
        (Lang::Php, "<?php\n$x = $a + $b;\necho $x ;\n"),
        (Lang::Js, "let x = a + b;\nf(a, b)\n"),
        (Lang::CSharp, "int x = a + b;\n"),
        (Lang::Shell, "echo a b\n"),
        (Lang::Ruby, "y = \"a\" if b else c\n"),
        (Lang::Asm, "mov eax, ebx\nadd eax, 1\n"),
    ];
    for (lang, src) in cases {
        assert_eq!(squeeze(lang, src), src, "{lang}");
    }
}

#[test]
fn space_before_a_dropped_comment_goes() {
    let cases = [
        (Lang::Rust, "let s = b\"x\"; let v = vec![1, 2]; // c\n"),
        (Lang::C, "int y = x + 2; /* two */ int z; // three\n"),
        (Lang::Go, "package a\nvar x = a + b // c\n"),
        (Lang::Python, "x = a + b  # c\n"),
        (Lang::Php, "<?php\n$x = $a + $b; // c\n"),
        (Lang::Js, "let x = a + b; // c\nf(a, b) /* d */\n"),
        (Lang::CSharp, "var s = $\"{a} {b}\"; /* d */\n"),
        (Lang::Shell, "x=$(f a) # d\n"),
        (Lang::Ruby, "x = 1 # c\n"),
        (Lang::Nasm, "mov eax, ebx ; c\n"),
    ];
    let expected = [
        "let s = b\"x\"; let v = vec![1, 2];\n",
        "int y = x + 2; int z;\n",
        "package a\nvar x = a + b\n",
        "x = a + b\n",
        "<?php\n$x = $a + $b;\n",
        "let x = a + b;\nf(a, b)\n",
        "var s = $\"{a} {b}\";\n",
        "x=$(f a)\n",
        "x = 1\n",
        "mov eax, ebx\n",
    ];
    for ((lang, src), want) in cases.into_iter().zip(expected) {
        assert_eq!(squeeze(lang, src), want, "{lang}");
    }
}

#[test]
fn tight_mode_still_drops_spaces() {
    let src = "let x = a + b; // c\n";
    assert_eq!(squeeze_with(Lang::Rust, src, TIGHT), "let x=a+b;\n");
    let src = "int y = x + 2;\n";
    assert_eq!(squeeze_with(Lang::C, src, TIGHT), "int y=x+2;\n");
}

#[test]
fn gdscript_lambda_after_code_joins_its_bracket_line() {
    // The lambda does not start its physical line, so the line break
    // after `(` is joined as for any other argument.
    let src =
        "static func f(\n\t\tf := func ():\n\t\t\tg()\n\t\t\t):\n\tpass\n";
    assert_eq!(
        squeeze(Lang::GdScript, src),
        "static func f(f := func ():\n   g()\n   ):\n pass\n"
    );
}

#[test]
fn vb_line_continuation_keeps_its_space() {
    assert_eq!(
        squeeze(Lang::VisualBasic, "x = \"s\"& a _\n  + b\n"),
        "x = \"s\"& a _\n+ b\n"
    );
}

#[test]
fn spaced_c_directive_names_still_branch() {
    let src = "int a = f(1,\n#  if X\n  2,\n#  else\n  3,\n#  endif\n  4);\n";
    assert_eq!(
        squeeze(Lang::C, src),
        "int a = f(1,\n# if X\n2,\n# else\n3,\n# endif\n4);\n"
    );
}
