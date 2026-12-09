#![allow(missing_docs)]

mod common;

use common::{DOCS, TIGHT, attempt, squeeze, squeeze_with};
use sly::{Lang, Options, Outcome};

fn c(src: &str) -> String {
    squeeze(Lang::C, src)
}

#[test]
fn backslash_continues_a_line_comment() {
    let src = "int f(void) {\n    int x = 1; // note \\\n    x = 2;\n    return x;\n}\n";
    assert_eq!(c(src), "int f(void) {\nint x = 1;\nreturn x;\n}\n");
}

#[test]
fn comments_in_directives_become_spaces() {
    let src = "#include <stdio.h> // io\n#define G(x) (x) /* multi\nline */ + 1\nint y;\n";
    assert_eq!(c(src), "#include <stdio.h>\n#define G(x) (x) + 1\nint y;\n");
}

#[test]
fn tight_keeps_the_space_that_makes_a_macro_object_like() {
    let src = "#define F (x)\n#define G(x) (x)\nint a = b + c;\n";
    assert_eq!(
        squeeze_with(Lang::C, src, TIGHT),
        "#define F (x)\n#define G(x) (x)\nint a=b+c;\n"
    );
}

#[test]
fn digit_separators_are_not_char_literals() {
    let src = "int n = 1'000'000; // \"q\nint m = 2;\n";
    assert_eq!(squeeze(Lang::Cpp, src), "int n = 1'000'000;\nint m = 2;\n");
}

#[test]
fn raw_strings_choose_their_delimiter() {
    let src =
        "auto r = R\"d(a // b /* c )\" )d\"; // x\nauto s = u8R\"(//)\";\n";
    assert_eq!(
        squeeze(Lang::Cpp, src),
        "auto r = R\"d(a // b /* c )\" )d\";\nauto s = u8R\"(//)\";\n"
    );
}

#[test]
fn stray_apostrophes_in_directives_stay() {
    let src = "#error don't do this // really\nint x;\n";
    assert_eq!(c(src), "#error don't do this // really\nint x;\n");
}

#[test]
fn splices_survive_with_one_space() {
    let src = "#define M(x) \\\n    do { f(x); } \\\n    while (0)\n";
    assert_eq!(c(src), "#define M(x) \\\n do { f(x); } \\\n while (0)\n");
}

#[test]
fn fallthrough_and_lint_markers_are_directives() {
    let src = "case 1: f(); /* fallthrough */\ncase 2: g(); // NOLINT\n";
    assert_eq!(
        c(src),
        "case 1: f(); /* fallthrough */\ncase 2: g(); // NOLINT\n"
    );
    let opts = Options {
        strip_directives: true,
        ..Options::default()
    };
    assert_eq!(
        squeeze_with(Lang::C, src, opts),
        "case 1: f();\ncase 2: g();\n"
    );
}

#[test]
fn doxygen_comments_follow_the_option() {
    let src = "/** Adds. */\n/// More.\nint add(int a, int b);\n";
    assert_eq!(c(src), "int add(int a, int b);\n");
    assert_eq!(squeeze_with(Lang::C, src, DOCS), src);
}

#[test]
fn comment_after_stray_backslash_is_kept() {
    let src = "#if a || \\    // note\n    b\n#endif\n";
    assert_eq!(c(src), "#if a || \\ // note\nb\n#endif\n");
}

#[test]
fn tight_keeps_numbers_and_dollar_identifiers_apart() {
    let src = "x = 0x3e + n; y = GCC$ builtin;\n";
    assert_eq!(
        squeeze_with(Lang::C, src, TIGHT),
        "x=0x3e +n;y=GCC$ builtin;\n"
    );
}

#[test]
fn tight_c_directive_after_byte_order_mark() {
    // The byte order mark is not a token, so `#define` still starts a
    // directive and the space before `(1)` keeps `A` object-like.
    let src = "\u{feff}#define A (1)\nint a = A;\n";
    let out = squeeze_with(Lang::C, src, TIGHT);
    assert!(out.contains("#define A (1)"), "macro changed:\n{out}");
}

#[test]
fn tight_c_comment_between_macro_name_and_body() {
    // The comment is the only whitespace between the name and `(1)`.
    // Without a space `FOO(1)` declares a function-like macro.
    let src = "#define FOO/* c */(1)\nint b = FOO;\n";
    let out = squeeze_with(Lang::C, src, TIGHT);
    assert!(!out.contains("FOO(1)"), "macro changed:\n{out}");
}

#[test]
fn tight_c_splice_between_plus_operators() {
    // A splice joins lines without a separator, so the space before the
    // backslash is what keeps `+ +b` from becoming `++b`.
    let src = "int f(int a, int b) { return a + \\\n+b; }\n";
    let out = squeeze_with(Lang::C, src, TIGHT);
    assert!(!out.contains("+\\\n+"), "operators merged:\n{out}");
}

#[test]
fn header_names_are_not_comments() {
    let src = "#include <a//b.h>\n#  import <c/*d*/e.h>\n%:include <f//g>\n\
               #if __has_include( <h//i.h>)\nint x;\n#endif\n";
    assert_eq!(c(src), src.replace("#  ", "# "));
    assert_eq!(
        squeeze(Lang::ObjC, "#import <F//F.h> // x\n"),
        "#import <F//F.h>\n"
    );
}

#[test]
fn less_than_outside_include_is_an_operator() {
    let src = "int a = b <c // d>\n;\n";
    assert_eq!(c(src), "int a = b <c\n;\n");
}

#[test]
fn splices_inside_comment_delimiters() {
    let src = "/* a *\\\n/ int x = 1; /* b */\nint y = 2; /\\\n/ c\n\
               /\\\n* d */ int z = 3; // */\n";
    assert_eq!(c(src), "int x = 1;\nint y = 2;\nint z = 3;\n");
}

#[test]
fn splice_with_blanks_continues_a_string() {
    let src = "s = \"abc\\  \n // keep /* me */ ok\"; // x\n";
    assert_eq!(c(src), "s = \"abc\\  \n // keep /* me */ ok\";\n");
}

#[test]
fn kept_comment_keeps_the_blank_line_its_splice_joins() {
    let src = "/// a \\\n\nint x;\n";
    assert_eq!(squeeze_with(Lang::C, src, DOCS), "/// a\\\n\nint x;\n");
    let src = "f(a, \\ // q \\\n\nb);\n";
    assert_eq!(c(src), "f(a, \\ // q \\\n\nb);\n");
}

#[test]
fn digraph_and_trigraph_directives_keep_their_lines() {
    let src = "f(1,\n%:ifdef X\n 2\n%:else\n 3\n%:endif\n);\n";
    assert_eq!(c(src), "f(1,\n%:ifdef X\n2\n%:else\n3\n%:endif\n);\n");
    let src = "%:define F (x)\n??=define G (y)\n";
    assert_eq!(squeeze_with(Lang::Cpp, src, TIGHT), src);
}

#[test]
fn trigraph_backslash_keeps_a_line_comment() {
    let src = "int x = 1;\n// a ??/\nx = 2;\n// b ??/\n\nint y;\n";
    assert_eq!(c(src), src);
}

#[test]
fn macro_arguments_keep_their_spacing() {
    let src = "s = S(x  +  y); t = S((\n  a)); u = S(f(\n a,\n b\n));\n";
    let out = "s = S(x + y); t = S(( a)); u = S(f( a, b ));\n";
    assert_eq!(c(src), out);
    let tight = "s=S(x + y);t=S(( a));u=S(f( a, b ));\n";
    assert_eq!(squeeze_with(Lang::C, src, TIGHT), tight);
}

#[test]
fn tight_keeps_numbers_apart_from_a_dot() {
    let src = "int v = 123_km .value; int z = 0xe .v; w = 1. e;\n";
    assert_eq!(
        squeeze_with(Lang::Cpp, src, TIGHT),
        "int v=123_km .value;int z=0xe .v;w=1. e;\n"
    );
}

#[test]
fn apostrophes_separate_digits_in_every_dialect() {
    // C23, like C++14, reads `1'a` as one number, so the quote after it
    // opens a character literal that ends at the next quote.
    let src = "const char *s = S(1'a'); int c = '//';\n";
    let out = "const char *s = S(1'a'); int c = '\n";
    assert_eq!(c(src), out);
    assert_eq!(squeeze(Lang::ObjC, src), out);
    assert_eq!(squeeze(Lang::Cpp, src), out);
    let src = "void g(void) { int x = 1'0; f(\"a'\"); f(\"  b  \"); }\n";
    assert_eq!(c(src), src);
    assert_eq!(squeeze(Lang::ObjC, src), src);
}

#[test]
fn embed_takes_a_header_name() {
    let src = "const char b[] = {\n#embed <x//y.bin>\n};\n\
               #embed <d d/x  y.bin>\n#if __has_embed(<x  y.bin>)\n#endif\n";
    assert_eq!(c(src), src);
    assert_eq!(squeeze(Lang::Cpp, src), src);
}

#[test]
fn splices_inside_header_and_directive_names() {
    let src = "#include <x/\\\n/y.h>\n#include <a  b\\\n.h>\n";
    assert_eq!(c(src), src);
    let src = "#inc\\\nlude <a  b.h>\n#inc\\\n\\\nlude <c  d.h>\n";
    assert_eq!(c(src), src);
    let src = "#include <a  b??/\n.h>\n";
    assert_eq!(c(src), src);
}

#[test]
fn cpp_imports_take_header_names() {
    let src = "import <x//y.h>;\nexport import <a  b.h>;\nint z;\n";
    assert_eq!(squeeze(Lang::Cpp, src), src);
    assert_eq!(c("int import <x; // y>\n"), "int import <x;\n");
}

#[test]
fn trigraph_backslash_splices_and_escapes() {
    let src = "int x??/\n    y;\n";
    assert_eq!(c(src), "int x??/\n y;\n");
    let src = "const char *s = \"abc??/\n    def\";\n\
               const char *t = \"a??/\" b  c\";\nchar q = '??/'';\n";
    assert_eq!(c(src), src);
    let src = "#define A ??/\n\nint  x = A 1;\n";
    assert_eq!(c(src), "#define A ??/\n\nint x = A 1;\n");
}

#[test]
fn trigraph_splice_inside_comment_delimiters_is_refused() {
    for src in ["/* a *??/\n/ int x; */\n", "int a; /??/\n* x */ int b;\n"] {
        let (outcome, _) = attempt(Lang::C, src, Options::default());
        assert_ne!(outcome, Outcome::Compressed, "{src}");
    }
}

#[test]
fn tight_counts_brackets_once_across_conditional_branches() {
    let src = "#define S(x) #x\nconst char *s = S(f(\n#if A\n  1)\n#else\n  2)\n\
               #endif\n  a  +  b);\nint y = a  +  b;\n";
    assert_eq!(
        squeeze_with(Lang::C, src, TIGHT),
        "#define S(x) #x\nconst char*s=S(f(\n#if A\n1)\n#else\n2)\n#endif\n\
         a + b);\nint y=a+b;\n"
    );
}

#[test]
fn raw_strings_only_where_cpp_reads_them() {
    // C and GLSL read `R` as an identifier before an ordinary string;
    // Objective-C shares `.mm` with Objective-C++.
    let src = "char *s = R\"x(a \" // b)x\";\nint y;\n";
    let plain = "char *s = R\"x(a \"\nint y;\n";
    assert_eq!(c(src), plain);
    assert_eq!(squeeze(Lang::Glsl, src), plain);
    assert_eq!(squeeze(Lang::Cpp, src), src);
    assert_eq!(squeeze(Lang::ObjC, src), src);
}

#[test]
fn fallthrough_markers_match_anywhere_in_the_comment() {
    let src = "case 1: f(); /* nothing left, fall through */\ncase 2: g(); /* fall-thru */\ncase 3: h(); // FALLS THROUGH.\ncase 4: i(); // falls\n";
    assert_eq!(
        c(src),
        "case 1: f(); /* nothing left, fall through */\ncase 2: g(); /* fall-thru */\ncase 3: h(); // FALLS THROUGH.\ncase 4: i();\n"
    );
}
