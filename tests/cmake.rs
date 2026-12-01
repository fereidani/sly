#![allow(missing_docs)]

mod common;

use common::{DOCS, attempt, squeeze, squeeze_with};
use sly::{Lang, Options, Outcome};

fn cm(src: &str) -> String {
    squeeze(Lang::CMake, src)
}

fn verbatim(src: &str) -> bool {
    let (outcome, _) = attempt(Lang::CMake, src, Options::default());
    matches!(outcome, Outcome::Verbatim { .. })
}

#[test]
fn file_names_and_extension_select_cmake() {
    assert_eq!(Lang::from_file_name("CMakeLists.txt"), Some(Lang::CMake));
    assert_eq!(Lang::from_extension("cmake"), Some(Lang::CMake));
    assert_eq!(Lang::from_name("cmake"), Some(Lang::CMake));
    assert!(!Lang::CMake.tight_safe());
}

#[test]
fn line_comments_and_indentation_go() {
    let src = "# head\nif(A)   # why\n    set(B 1) # note\nendif()\n";
    assert_eq!(cm(src), "if(A)\nset(B 1)\nendif()\n");
}

#[test]
fn hash_ends_an_unquoted_argument() {
    assert_eq!(cm("message(a#b\n)\n"), "message(a)\n");
}

#[test]
fn arguments_over_several_lines_join() {
    let src = "set(SRCS\n    a.c   # first\n    b.c\n    # last\n    )\n";
    assert_eq!(cm(src), "set(SRCS a.c b.c)\n");
}

#[test]
fn space_after_open_and_before_close_goes() {
    assert_eq!(cm("foo ( a  b )\n"), "foo(a b)\n");
    assert_eq!(cm("if(NOT ( A AND B ) )\n"), "if(NOT (A AND B))\n");
}

#[test]
fn quoted_arguments_keep_their_bytes() {
    let src = "set(X \"a  # b\n   c \\\" d\\\n  e\")\n";
    assert_eq!(cm(src), src);
}

#[test]
fn bracket_arguments_keep_their_bytes() {
    let src = "set(X [==[ a ]] # ]=] \n  b ]==] [[\n]])\n";
    assert_eq!(cm(src), src);
}

#[test]
fn bracket_comments_go_and_still_separate() {
    let src = "set(X a #[[ one\n two ]] b #[=[ x ]] ]=]c)\n";
    assert_eq!(cm(src), "set(X a b c)\n");
}

#[test]
fn bracket_comment_lines_go() {
    assert_eq!(cm("#[[ a\nb ]]\nfoo()\n"), "foo()\n");
}

#[test]
fn hash_bracket_without_second_bracket_is_a_line_comment() {
    assert_eq!(cm("foo(a #[= x\n b)\n"), "foo(a b)\n");
}

#[test]
fn legacy_unquoted_arguments_keep_their_blanks() {
    let src = "add_definitions(-DX=\"a  b\" $(MAKE)  c)\n";
    assert_eq!(cm(src), "add_definitions(-DX=\"a  b\" $(MAKE) c)\n");
}

#[test]
fn escaped_blank_stays_in_its_argument() {
    assert_eq!(cm("foo(a\\ b  c)\n"), "foo(a\\ b c)\n");
}

#[test]
fn bracket_inside_an_unquoted_argument_is_not_a_bracket_argument() {
    let src = "foo(a[[b c]] # x\n)\n";
    assert_eq!(cm(src), "foo(a[[b c]])\n");
}

#[test]
fn quotes_after_a_word_end_where_a_string_would() {
    let src = "foo(a\"b ( c\"  d)\n";
    assert_eq!(cm(src), "foo(a\"b ( c\" d)\n");
}

#[test]
fn commands_stay_on_their_lines() {
    assert_eq!(cm("a()\n\n\n  b()\n"), "a()\nb()\n");
}

#[test]
fn crlf_is_one_line_break_and_lone_cr_a_blank() {
    assert_eq!(cm("foo(a\r\n b)\r\nbar(c\rd)\r\n"), "foo(a b)\nbar(c d)\n");
}

#[test]
fn rst_documentation_is_kept_with_docs() {
    let src = "#[=======[.rst:\nFoo\n---\n\n  text\n#]=======]\n#.rst:\n# Bar\nfoo()\n";
    assert_eq!(cm(src), "foo()\n");
    assert_eq!(
        squeeze_with(Lang::CMake, src, DOCS),
        "#[=======[.rst:\nFoo\n---\n\n  text\n#]=======]\n#.rst:\n# Bar\nfoo()\n"
    );
}

#[test]
fn formatter_switches_stay() {
    let src = "# cmake-format: off\nfoo(a   b)\n# gersemi: on\n";
    assert_eq!(cm(src), "# cmake-format: off\nfoo(a b)\n# gersemi: on\n");
}

#[test]
fn kept_comment_inside_arguments_keeps_its_line_break() {
    let src = "foo(a # fmt: skip\n  b)\n";
    assert_eq!(cm(src), "foo(a # fmt: skip\nb)\n");
}

#[test]
fn header_templates_are_copied() {
    assert!(verbatim("#cmakedefine HAVE_X 1\n#define Y @Y@\n"));
    assert!(verbatim("/* config */\n#cmakedefine X\n"));
    assert!(verbatim("set(A 1)\n@EXTRA_FLAGS@\n"));
}

#[test]
fn commented_out_commands_still_go() {
    let src = "#include(CTest)\n#if (NOT X)\n#define A 1\nfoo()\n";
    assert_eq!(cm(src), "foo()\n");
}

#[test]
fn top_level_must_be_commands() {
    assert!(verbatim("foo() bar()\n"));
    assert!(verbatim("foo\n(a)\n"));
    assert!(verbatim("\"x\"\n"));
    assert!(verbatim("foo.bar(x)\n"));
}

#[test]
fn malformed_input_is_copied() {
    assert!(verbatim("set(X \"open\n"));
    assert!(verbatim("set(X [[open\n"));
    assert!(verbatim("#[[ open\n"));
    assert!(verbatim("foo(a\n"));
    assert!(verbatim("foo(a))\n"));
    assert!(verbatim("foo(a\\\nb)\n"));
}
