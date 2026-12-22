#![allow(missing_docs)]

mod common;

use common::{DOCS, squeeze, squeeze_with};
use sly::{Lang, Options};

fn go(src: &str) -> String {
    squeeze(Lang::Go, src)
}

#[test]
fn comment_spanning_lines_keeps_semicolon_insertion() {
    let src = "func main() {\n\tx := 1 /*\n\t*/ + 2\n\ty := 3 /* same line */ + 4\n}\n";
    assert_eq!(go(src), "func main() {\nx := 1\n+ 2\ny := 3 + 4\n}\n");
}

#[test]
fn literals_hide_comment_markers() {
    let src = "s := `raw // not\n  a comment`\nr := '\\'' // rune\nt := \"/* x */\"\n";
    assert_eq!(
        go(src),
        "s := `raw // not\n  a comment`\nr := '\\''\nt := \"/* x */\"\n"
    );
}

#[test]
fn toolchain_directives_and_cgo_preamble_stay() {
    let src = "//go:build linux\n\n// Package p.\npackage p\n\n// #include <stdio.h>\nimport \"C\"\n\n//go:embed x.txt\nvar x string // trailing\n";
    assert_eq!(
        go(src),
        "//go:build linux\n\npackage p\n// #include <stdio.h>\nimport \"C\"\n//go:embed x.txt\nvar x string\n"
    );
}

#[test]
fn doc_comments_precede_declarations() {
    let src = "// Add adds.\n// Twice.\nfunc Add() {\n\t// body note\n\tx()\n} // end\n";
    assert_eq!(go(src), "func Add() {\nx()\n}\n");
    assert_eq!(
        squeeze_with(Lang::Go, src, DOCS),
        "// Add adds.\n// Twice.\nfunc Add() {\nx()\n}\n"
    );
}

#[test]
fn doc_comment_after_a_byte_order_mark_is_documentation() {
    let src = "\u{feff}// Package p does x.\npackage p\n";
    assert_eq!(squeeze_with(Lang::Go, src, DOCS), src);
}

#[test]
fn lone_cr_stays_inside_interpreted_literals() {
    let src = "s := \"\r//\"; f(s)\nt := \"a\rb   c\"\nr := '\r'\n";
    assert_eq!(go(src), src);
}

#[test]
fn build_constraint_keeps_its_blank_line() {
    let src = "//go:build linux\r\n\r\n// +build linux\n\t\n\n// Package p.\npackage p\n//go:build x\n\nvar x\n";
    assert_eq!(
        squeeze_with(Lang::Go, src, DOCS),
        "//go:build linux\n\n// +build linux\n\n// Package p.\npackage p\n//go:build x\nvar x\n"
    );
    let unspaced = "//go:build linux\npackage p\n";
    assert_eq!(go(unspaced), unspaced);
    let stripped = Options {
        strip_directives: true,
        ..Options::default()
    };
    assert_eq!(
        squeeze_with(Lang::Go, "//go:build linux\n\npackage p\n", stripped),
        "package p\n"
    );
}

#[test]
fn cgo_preamble_is_kept_byte_for_byte() {
    let src = "package main\n\n/*\nstatic const char *s = \"ab\\\n    cd\";  \n*/\nimport \"C\"\n\n//\t#define A \\\n//\t  1\nimport \"C\"\n";
    assert_eq!(
        go(src),
        "package main\n/*\nstatic const char *s = \"ab\\\n    cd\";  \n*/\nimport \"C\"\n//\t#define A \\\n//\t  1\nimport \"C\"\n"
    );
}

#[test]
fn cgo_preamble_above_a_grouped_import() {
    let src = "package main\n\n/*\nstatic int f(void) { return 41; }\n*/\nimport (\n\t\"C\"\n)\n\nimport \"fmt\"\n";
    assert_eq!(
        go(src),
        "package main\n/*\nstatic int f(void) { return 41; }\n*/\nimport (\"C\"\n)\nimport \"fmt\"\n"
    );
    let two = "package main\n\n// x\nimport (\n\t\"C\"\n\t\"fmt\"\n)\n";
    assert_eq!(go(two), "package main\nimport (\"C\"\n\"fmt\"\n)\n");
}

#[test]
fn build_constraint_keeps_a_later_blank_line_in_the_header() {
    let src = "// +build ignore\n// plain\n\npackage m\n\nfunc F() {}\n";
    assert_eq!(go(src), "// +build ignore\n\npackage m\nfunc F() {}\n");
    let twice = "//go:build ignore\n\n// plain\n\npackage m\n";
    assert_eq!(go(twice), "//go:build ignore\n\npackage m\n");
    let bom = "\u{feff}// +build ignore\n\npackage m\n\nfunc F() {}\n";
    assert_eq!(
        go(bom),
        "\u{feff}// +build ignore\n\npackage m\nfunc F() {}\n"
    );
}

#[test]
fn export_keeps_the_blank_line_that_detaches_it() {
    let src = "package main\n\nimport \"C\"\n\n//export Foo\n// plain\n\nfunc Foo() {}\n\n//export Bar\nfunc Bar() {}\n";
    assert_eq!(
        go(src),
        "package main\nimport \"C\"\n//export Foo\n\nfunc Foo() {}\n//export Bar\nfunc Bar() {}\n"
    );
}

#[test]
fn line_directive_counts_only_at_column_one() {
    let src = "func main() {\n\t//line other.go:100\n\tf()\n//line a.go:1\n\tg()\n}\n";
    assert_eq!(go(src), "func main() {\nf()\n//line a.go:1\ng()\n}\n");
}

#[test]
fn line_break_after_a_float_point_stays() {
    // Go ends a statement after a literal such as `1.`, while a point
    // after a name selects a member from the next line.
    let src =
        "package p\nconst (\n\ta = 0.\n\tb = 1_000.\n)\nvar c = (x.\n\ty)\n";
    assert_eq!(
        go(src),
        "package p\nconst (a = 0.\nb = 1_000.\n)\nvar c = (x. y)\n"
    );
}

#[test]
fn block_comments_document_declarations() {
    let src = "package p\n\n/* F does. */\nfunc F() {}\n\n/*\nT is.\n*/\ntype T int\n\n/* loose */\n\nfunc H() {}\n";
    assert_eq!(
        squeeze_with(Lang::Go, src, DOCS),
        "package p\n/* F does. */\nfunc F() {}\n/*\nT is.\n*/\ntype T int\nfunc H() {}\n"
    );
}

#[test]
fn cgo_import_may_follow_a_line_break_or_comment() {
    for import in [
        "import\n\"C\"",
        "import /* name */ \"C\"",
        "import\r\n(\"C\")",
    ] {
        let src =
            format!("package p\n// #define N 42\n{import}\nvar n = C.N\n");
        let out = go(&src);
        assert!(out.contains("// #define N 42\n"), "{out}");
    }
}

#[test]
fn long_detached_comment_groups_end_before_the_next_group() {
    // Repeated lookahead for each line would scan billions of comments.
    let comments = "// detached\n".repeat(50_000);
    let src = format!(
        "{comments}\n// Package p.\npackage p\n{comments}\n// #define N 42\nimport \"C\"\n"
    );
    assert_eq!(go(&src), "package p\n// #define N 42\nimport \"C\"\n");
    assert_eq!(
        squeeze_with(Lang::Go, &src, DOCS),
        "// Package p.\npackage p\n// #define N 42\nimport \"C\"\n"
    );
}
