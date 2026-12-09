#![allow(missing_docs)]

mod common;

use common::{DOCS, attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

fn ml(src: &str) -> String {
    squeeze(Lang::OCaml, src)
}

fn refused(src: &str, want: Anomaly) {
    let (outcome, out) = attempt(Lang::OCaml, src, Options::default());
    assert!(
        matches!(outcome, Outcome::Verbatim { anomaly, .. } if anomaly == want),
        "{src:?} gave {outcome:?}"
    );
    assert_eq!(out, src);
}

#[test]
fn indentation_and_comments_go() {
    let src = "let f x =\n  (* add one *)\n  x   +   1 (* trailing *)\n";
    assert_eq!(ml(src), "let f x =\nx + 1\n");
}

#[test]
fn comments_nest() {
    let src = "let a = 1 (* outer (* inner *) still *) let b = 2\n";
    assert_eq!(ml(src), "let a = 1 let b = 2\n");
}

#[test]
fn strings_inside_comments_hide_closers() {
    let src = "(* \"*)\" *) let a = 1\n(* {|*)|} *) let b = 2\n";
    assert_eq!(ml(src), "let a = 1\nlet b = 2\n");
    let quoted = "(* {id|*) (*|id} *) let c = 3\n";
    assert_eq!(ml(quoted), "let c = 3\n");
}

#[test]
fn char_literals_inside_comments_hide_quotes() {
    let src = "(* '\"' *) let a = 1\n(* '*' ) *) let b = 2\n";
    assert_eq!(ml(src), "let a = 1\nlet b = 2\n");
    // An apostrophe inside a word does not open a literal.
    let word = "(* don't \"*)\" *) let c = 3\n";
    assert_eq!(ml(word), "let c = 3\n");
}

#[test]
fn unterminated_string_in_comment_is_refused() {
    refused("(* \" *)\nlet x = 1\n", Anomaly::UnterminatedComment);
    refused("let x = 1 (* open\n", Anomaly::UnterminatedComment);
    refused("let s = \"open\n", Anomaly::UnterminatedLiteral);
    refused("let s = {x| open\n", Anomaly::UnterminatedLiteral);
}

#[test]
fn star_paren_opens_a_comment() {
    // `(*)` starts a comment in OCaml; the operator is written `( * )`.
    let src = "let ( * ) = f (*) x *)\nlet y = ( * ) 2 3\n";
    assert_eq!(ml(src), "let ( * ) = f\nlet y = ( * ) 2 3\n");
}

#[test]
fn char_literals_and_type_variables() {
    let src = "let c : char = 'a' and d = '\\'' and e = '\\n'\n\
               type 'a t = 'a list\nlet f' x' = x' and g = '\"'\n\
               let h = '\\x41' and i = '\\065' and j = '\\o101'\n";
    assert_eq!(ml(src), src);
    let quote_in_ident = "let x' = \"(*\" and y'' = 1\n";
    assert_eq!(ml(quote_in_ident), quote_in_ident);
}

#[test]
fn char_literal_may_hold_a_line_break() {
    let src = "let nl = '\n' (* c *)\n";
    assert_eq!(ml(src), "let nl = '\n'\n");
}

#[test]
fn quoted_strings_are_kept() {
    let src = "let s = {|  (* not a comment\n   \"|}\n\
               let t = {sql|  a |} b |sql}\n\
               let u = [%expect {|  out  |}]\n\
               let v = {%ext| raw |} and w = {%%ext.sub id| x |id}\n";
    assert_eq!(ml(src), src);
}

#[test]
fn closing_delimiter_must_match_exactly() {
    let src = "let s = {a| |ab} |a'} |} (* |a} let x = 1\n";
    assert_eq!(ml(src), "let s = {a| |ab} |a'} |} (* |a} let x = 1\n");
}

#[test]
fn non_ascii_delimiter_is_refused() {
    refused("let s = {\u{e9}| x |\u{e9}}\n", Anomaly::AmbiguousLiteral);
}

#[test]
fn extension_quote_in_comment_is_refused() {
    refused("(* {%foo| x |} *)\nlet x = 1\n", Anomaly::AmbiguousComment);
}

#[test]
fn uppercase_delimiter_in_comment_is_no_string() {
    let src = "(* {Foo| *) let x = 1\n";
    assert_eq!(ml(src), "let x = 1\n");
}

#[test]
fn string_escapes_and_continuations_stay() {
    let src = "let s = \"a\\\"b (* \\\\\" and t = \"x\\\n    y\"\n";
    assert_eq!(ml(src), src);
}

#[test]
fn doc_comments_are_docs() {
    let src =
        "(** Doc. *)\nlet x = 1\n(**)\nlet y = 2\n(*** banner *)\nlet z = 3\n";
    assert_eq!(ml(src), "let x = 1\nlet y = 2\nlet z = 3\n");
    assert_eq!(
        squeeze_with(Lang::OCaml, src, DOCS),
        "(** Doc. *)\nlet x = 1\nlet y = 2\nlet z = 3\n"
    );
}

#[test]
fn kept_docs_keep_blank_lines_that_place_them() {
    // A blank line between a doc comment and a declaration makes it
    // float instead of documenting the declaration.
    let src = "let a = 1\n\n(** Floating. *)\n\n(* note *)\nlet b = 2\n";
    assert_eq!(
        squeeze_with(Lang::OCaml, src, DOCS),
        "let a = 1\n\n(** Floating. *)\n\nlet b = 2\n"
    );
    let attached = "let a = 1\n\n(** Of b. *)\n(* note *)\nlet b = 2\n";
    assert_eq!(
        squeeze_with(Lang::OCaml, attached, DOCS),
        "let a = 1\n\n(** Of b. *)\nlet b = 2\n"
    );
    let first = "\n\n(** Top. *)\nlet a = 1\n";
    assert_eq!(
        squeeze_with(Lang::OCaml, first, DOCS),
        "\n\n(** Top. *)\nlet a = 1\n"
    );
}

#[test]
fn line_directives_stay_at_line_start() {
    let src = "let a = 1\n# 12 \"lexer.mll\"\nlet b = 2\n";
    assert_eq!(ml(src), src);
    let strip = Options {
        strip_directives: true,
        ..Options::default()
    };
    assert_eq!(
        squeeze_with(Lang::OCaml, src, strip),
        "let a = 1\nlet b = 2\n"
    );
}

#[test]
fn hash_off_line_start_never_becomes_a_directive() {
    let src = "let a = o\n    # 1 \"x\"\nlet b = 2\n(* c *)# 2 \"y\"\n";
    assert_eq!(ml(src), "let a = o\n # 1 \"x\"\nlet b = 2\n # 2 \"y\"\n");
    let method = "let a = o\n  #m\n";
    assert_eq!(ml(method), "let a = o\n #m\n");
}

#[test]
fn shebang_is_a_directive() {
    let src = "#!/usr/bin/env ocaml\nlet () = print_endline \"hi\"\n";
    assert_eq!(ml(src), src);
    let long = "#!/bin/sh\nexec ocaml \"$0\"\n!#\nlet x = 1\n";
    assert_eq!(ml(long), long);
}

#[test]
fn polymorphic_variant_bars_keep_their_line_breaks() {
    let src = "type t = [\n  | `A\n  | `B\n]\nlet a = [|\n  1 |]\n";
    assert_eq!(ml(src), "type t = [\n| `A\n| `B\n]\nlet a = [|\n1 |]\n");
}

#[test]
fn attributes_and_extensions_are_code() {
    let src = "let x = 1 [@@inline] [@@ocaml.warning \"-32\"]\nlet%lwt y = [%e \"(*\"]\n";
    assert_eq!(ml(src), src);
}

#[test]
fn crlf_and_lone_cr() {
    let src = "let a = 1 (* c *)\r\nlet b = 2\r\r\nlet c = 3\rlet d = 4\n";
    assert_eq!(ml(src), "let a = 1\nlet b = 2\nlet c = 3\rlet d = 4\n");
}

#[test]
fn camlp4_quotations_are_refused() {
    refused(
        "let e = <:expr< 1 + (* x *) 2 >>\n",
        Anomaly::AmbiguousLiteral,
    );
}

#[test]
fn tight_mode_is_not_applied() {
    let src = "let ( * ) a b = a\ntype t = [ | `A ]\n";
    let tight = Options {
        tight: true,
        ..Options::default()
    };
    assert_eq!(squeeze_with(Lang::OCaml, src, tight), src);
    assert!(!Lang::OCaml.tight_safe());
}

#[test]
fn extensions_and_names() {
    assert_eq!(Lang::from_extension("ml"), Some(Lang::OCaml));
    assert_eq!(Lang::from_extension("mli"), Some(Lang::OCaml));
    assert_eq!(Lang::from_extension("mll"), None);
    assert_eq!(Lang::from_name("ocaml"), Some(Lang::OCaml));
    assert_eq!(Lang::from_name("ml"), Some(Lang::OCaml));
}

#[test]
fn numeric_char_escapes_are_whole_literals() {
    // The closing quote belongs to the literal; read again, it would
    // open `'"'` and hide the quote of the string that holds `*)`.
    let src =
        "let c = 1 (* '\\065'\"' *)\" *)\nlet d = '\\o101' and e = '\\x41'\n";
    assert_eq!(ml(src), "let c = 1\nlet d = '\\o101' and e = '\\x41'\n");
}
