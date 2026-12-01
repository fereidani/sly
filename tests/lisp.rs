#![allow(missing_docs)]

mod common;

use common::{attempt, squeeze, squeeze_with};
use sly::{Lang, Options, Outcome};

const STRIP: Options = Options {
    keep_docs: false,
    strip_directives: true,
    line_numbers: false,
    tight: false,
};

const NUMBERED: Options = Options {
    keep_docs: false,
    strip_directives: false,
    line_numbers: true,
    tight: false,
};

fn verbatim(lang: Lang, src: &str) -> bool {
    let (outcome, out) = attempt(lang, src, Options::default());
    let copied = matches!(outcome, Outcome::Verbatim { .. });
    assert!(!copied || out == src, "a copy must keep every byte");
    copied
}

fn stable(lang: Lang, src: &str) {
    let once = squeeze(lang, src);
    assert_eq!(squeeze(lang, &once), once, "{lang}");
}

fn cl(src: &str) -> String {
    squeeze(Lang::Lisp, src)
}

#[test]
fn common_lisp_extensions_and_names() {
    for ext in ["lisp", "lsp", "cl", "asd"] {
        assert_eq!(Lang::from_extension(ext), Some(Lang::Lisp), "{ext}");
    }
    assert_eq!(Lang::from_name("common-lisp"), Some(Lang::Lisp));
    assert!(!Lang::Lisp.tight_safe());
}

#[test]
fn line_comments_and_indentation_go() {
    let src = ";;; Header\n(defun f (x)   ; why\n  ;; note\n  (+ x 1))\n";
    assert_eq!(cl(src), "(defun f (x) (+ x 1))\n");
}

#[test]
fn forms_join_onto_one_line_and_brackets_lose_spaces() {
    let src = "( let ( ( a 1 )\n        ( b 2 ) )\n  ( list a b ) )\n";
    assert_eq!(cl(src), "(let ((a 1) (b 2)) (list a b))\n");
}

#[test]
fn top_level_forms_keep_their_lines() {
    let src = "(a)\n\n\n(b)\n";
    assert_eq!(cl(src), "(a)\n(b)\n");
}

#[test]
fn spaces_between_atoms_stay() {
    assert_eq!(cl("(a  b\tc)\n"), "(a b c)\n");
    assert_eq!(cl("'(a . b)\n"), "'(a . b)\n");
    assert_eq!(cl("' (a)\n"), "' (a)\n");
}

#[test]
fn block_comments_nest() {
    assert_eq!(cl("(a #| one #| two |# still |# b)\n"), "(a b)\n");
    assert!(verbatim(Lang::Lisp, "(a #| one #| two |# b)\n"));
}

#[test]
fn block_comment_spans_lines() {
    let src = "#|\n(not code)\n|#\n(code)\n";
    assert_eq!(cl(src), "(code)\n");
}

#[test]
fn strings_keep_their_bytes() {
    let src = "(f \"a ; not  a comment\n  \\\" #| x\")\n";
    assert_eq!(cl(src), src);
    assert!(verbatim(Lang::Lisp, "(f \"open)\n"));
}

#[test]
fn escaped_symbols_keep_their_bytes() {
    assert_eq!(cl("(f |a ; b|  c\\ d)\n"), "(f |a ; b| c\\ d)\n");
    assert_eq!(cl("(f a|x y|b)\n"), "(f a|x y|b)\n");
    assert_eq!(cl("(f a\\;b)\n"), "(f a\\;b)\n");
    assert_eq!(cl("(f a\\\nb)\n"), "(f a\\\nb)\n");
    assert!(verbatim(Lang::Lisp, "(f |open)\n"));
}

#[test]
fn escaped_line_break_keeps_a_separator() {
    let src = "(list #\\\n  a)\n";
    assert_eq!(cl(src), "(list #\\\n a)\n");
    assert_eq!(cl("(a\\\n ; c\n b)\n"), "(a\\\n b)\n");
}

#[test]
fn common_lisp_characters_are_not_delimiters() {
    let src = "(list #\\( #\\; #\\\" #\\| #\\Space #\\a)\n";
    assert_eq!(cl(src), src);
    assert_eq!(cl("(list #\\  )\n"), "(list #\\ )\n");
    assert_eq!(cl("(list #\\) )\n"), "(list #\\))\n");
}

#[test]
fn common_lisp_reader_macros_are_code() {
    let src = "#+sbcl (a) #-(or ccl) (b)\n(list #'car #(1 2) #.x #x1F #b101 \
               #p\"/tmp/\" #:g #1=(a . #1#) `(,a ,@b ,.c))\n";
    assert_eq!(cl(src), src);
}

#[test]
fn common_lisp_hash_semicolon_is_not_a_comment() {
    assert_eq!(cl("(a #;b)\n"), "(a #;b)\n");
    assert!(verbatim(Lang::Lisp, "(a b#;c\n d)\n"));
}

#[test]
fn brackets_and_braces_are_constituents_in_common_lisp() {
    assert_eq!(cl("(a[ ]b {c})\n"), "(a[ ]b {c})\n");
}

#[test]
fn hash_inside_a_symbol_starts_no_comment() {
    assert_eq!(cl("(a#|b|# c)\n"), "(a#|b|# c)\n");
}

#[test]
fn shebang_and_mode_line_are_directives() {
    let src = "#!/usr/bin/sbcl --script\n;; -*- Mode: Lisp -*-\n(a)\n";
    assert_eq!(cl(src), src);
    assert_eq!(squeeze_with(Lang::Lisp, src, STRIP), "(a)\n");
    let mode = ";;; -*- Mode: Lisp; Package: X -*-\n(a)\n";
    assert_eq!(cl(mode), mode);
    assert_eq!(cl("(a)\n;; -*- not first -*-\n"), "(a)\n");
}

#[test]
fn hash_bang_after_the_first_line_copies_the_file() {
    // Moved to the start of the output, it would read as a script line.
    assert!(verbatim(Lang::Lisp, ";; c\n#!x (a)\n"));
}

#[test]
fn stray_brackets_copy_the_file() {
    assert!(verbatim(Lang::Lisp, "(a))\n"));
    assert!(verbatim(Lang::Lisp, "(a\n"));
}

#[test]
fn bare_symbols_at_top_level_copy_the_file() {
    let opencl = "__kernel void f(int a) { a = 1; b = 2; }\n";
    assert!(verbatim(Lang::Lisp, opencl));
    assert_eq!(cl("#+sbcl (a)\n"), "#+sbcl (a)\n");
}

#[test]
fn lone_carriage_return_copies_the_file() {
    assert!(verbatim(Lang::Lisp, "; a\r(b)\n"));
    assert_eq!(cl("; a\r\n(b c)\r\n"), "(b c)\n");
}

#[test]
fn line_numbers_follow_the_input() {
    let src = ";; c\n(a\n b)\n\n(c)\n";
    assert_eq!(squeeze_with(Lang::Lisp, src, NUMBERED), "2|(a b)\n5|(c)\n");
}

#[test]
fn form_feed_is_whitespace() {
    assert_eq!(cl("(a)\n\x0c\n(b)\n"), "(a)\n(b)\n");
}

#[test]
fn common_lisp_output_is_stable() {
    stable(Lang::Lisp, "(a ; c\n (b \"s\" #| x |# #\\c))\n");
}

fn scm(src: &str) -> String {
    squeeze(Lang::Scheme, src)
}

#[test]
fn scheme_extensions_and_names() {
    for ext in ["scm", "ss", "sld", "sls", "rkt"] {
        assert_eq!(Lang::from_extension(ext), Some(Lang::Scheme), "{ext}");
    }
    assert_eq!(Lang::from_name("racket"), Some(Lang::Scheme));
    assert!(!Lang::Scheme.tight_safe());
}

#[test]
fn scheme_block_comments_nest() {
    assert_eq!(scm("(a #| one #| two |# still |# b)\n"), "(a b)\n");
}

#[test]
fn scheme_brackets_and_quoting() {
    let src = "(let ([a 1]\n      {b 2})\n  `(,a ,@b))\n";
    assert_eq!(scm(src), "(let ([a 1] {b 2}) `(,a ,@b))\n");
    assert_eq!(scm("(f |a b| a\\ b)\n"), "(f |a b| a\\ b)\n");
    assert!(verbatim(Lang::Scheme, "(a]\n"));
}

#[test]
fn scheme_page_and_vertical_tab_are_whitespace() {
    assert_eq!(scm("(a \x0c\x0b b)\n"), "(a b)\n");
}

#[test]
fn salt_states_copy_unchanged() {
    let salt = "pkg:\n  pkg.installed: [] # c ; d\n";
    assert!(verbatim(Lang::Scheme, salt));
}

#[test]
fn scheme_characters() {
    let src = "(list #\\( #\\; #\\x41 #\\space #\\\u{3bb} #\\))\n";
    assert_eq!(scm(src), src);
}

#[test]
fn racket_character_ends_after_one_symbol_character() {
    assert!(verbatim(Lang::Scheme, "(#\\ #!\n)\n"));
    assert_eq!(scm("(a #\\( #|c|# b)\n"), "(a #\\( b)\n");
}

#[test]
fn scheme_datum_comments_stay_as_code() {
    let src = "(a #; (b\n  c) d #;e)\n";
    assert_eq!(scm(src), "(a #; (b c) d #;e)\n");
}

#[test]
fn hidden_whitespace_before_hash_semicolon_copies_the_file() {
    // Racket reads the no-break space as whitespace, so `#;` comments out
    // `b`; a scanner that kept the space inside the token would drop the
    // rest of the line as a comment.
    assert!(verbatim(Lang::Scheme, "(a\u{a0}#;b c)\n"));
    assert!(verbatim(Lang::Scheme, "(a\u{a0}#<<E\nx\nE\n)\n"));
}

#[test]
fn racket_lang_line_is_a_directive() {
    let src = "#lang racket/base\n;; c\n(provide f)\n";
    assert_eq!(scm(src), "#lang racket/base\n(provide f)\n");
    assert_eq!(squeeze_with(Lang::Scheme, src, STRIP), "(provide f)\n");
    let same_line = "#lang racket (define x 1)\n";
    assert_eq!(scm(same_line), same_line);
}

#[test]
fn racket_lang_only_before_the_body() {
    assert!(verbatim(Lang::Scheme, "(a)\n#lang racket\n"));
    assert!(verbatim(Lang::Scheme, "(#lang racket )\n"));
}

#[test]
fn scheme_bang_directives() {
    let src = "#!r6rs\n(library (a) (export) (import (rnrs)))\n";
    assert_eq!(scm(src), src);
    assert_eq!(
        squeeze_with(Lang::Scheme, src, STRIP),
        "(library (a) (export) (import (rnrs)))\n"
    );
    let fold = "(a)\n#!fold-case\n(B)\n";
    assert_eq!(scm(fold), fold);
    assert_eq!(squeeze_with(Lang::Scheme, fold, STRIP), "(a)\n(B)\n");
    // A datum rather than a directive: it stays even when directives go.
    let data = "(define (f a #!optional b) #!eof)\n";
    assert_eq!(squeeze_with(Lang::Scheme, data, STRIP), data);
}

#[test]
fn scheme_shebang_lines() {
    let racket = "#!/usr/bin/env racket\n(a)\n";
    assert_eq!(scm(racket), racket);
    assert_eq!(squeeze_with(Lang::Scheme, racket, STRIP), "(a)\n");
    let continued = "#! /bin/sh \\\nexec racket \"$0\"\n(a)\n";
    assert_eq!(squeeze_with(Lang::Scheme, continued, STRIP), "(a)\n");
    let guile = "#!/usr/bin/guile \\\n-e main -s ; x\n!#\n(a)\n";
    assert_eq!(squeeze_with(Lang::Scheme, guile, STRIP), "(a)\n");
    assert_eq!(scm(guile), "#!/usr/bin/guile \\\n-e main -s ; x\n!#\n(a)\n");
}

#[test]
fn scheme_bang_comment_after_the_first_line_copies_the_file() {
    assert!(verbatim(Lang::Scheme, "(a)\n#! comment !#\n(b)\n"));
    assert!(verbatim(Lang::Scheme, "(a)\n#!/x\n(b)\n"));
}

#[test]
fn racket_here_strings_keep_their_lines() {
    let src = "(f #<<EOS\n  a ; b\n EOS\nEOS\n  x)\n";
    assert_eq!(scm(src), "(f #<<EOS\n  a ; b\n EOS\nEOS\nx)\n");
    assert!(verbatim(Lang::Scheme, "(f #<<EOS\nbody\n)\n"));
}

#[test]
fn racket_byte_strings_and_regexps() {
    let src = "(list #\"a b\" #rx\"a ;b\" #px#\"c\" #hash((a . 1)))\n";
    assert_eq!(scm(src), src);
}

#[test]
fn scheme_output_is_stable() {
    stable(Lang::Scheme, "(a ; c\n [b \"s\" #| x |# #;c #\\d])\n");
}

fn el(src: &str) -> String {
    squeeze(Lang::Elisp, src)
}

#[test]
fn elisp_extensions_and_names() {
    assert_eq!(Lang::from_extension("el"), Some(Lang::Elisp));
    assert_eq!(Lang::from_file_name(".emacs"), Some(Lang::Elisp));
    assert_eq!(Lang::from_name("emacs-lisp"), Some(Lang::Elisp));
    assert!(!Lang::Elisp.tight_safe());
}

#[test]
fn elisp_question_characters() {
    let src = "(list ?\\( ?; ?\\; ?a ?\\C-x ?\\M-\\C-a ?\\^? ?\\x41 ?\\N{SPACE} \
               ?\\s ?\\\")\n";
    assert_eq!(el(src), src);
    assert_eq!(el("(list ?  ?a)\n"), "(list ?  ?a)\n");
    assert_eq!(el("(list foo?bar a?)\n"), "(list foo?bar a?)\n");
}

#[test]
fn elisp_splice_before_a_character() {
    assert_eq!(el("`(,@? )\n"), "`(,@? )\n");
}

#[test]
fn elisp_docstrings_stay() {
    let src = "(defun f ()\n  \"Doc.\n\nMore.\"\n  nil)\n";
    assert_eq!(el(src), "(defun f () \"Doc.\n\nMore.\" nil)\n");
}

#[test]
fn elisp_cookies_are_directives() {
    let src = ";;; f.el --- x -*- lexical-binding: t -*-\n;;; Code:\n\
               ;;;###autoload\n(defun f () nil)\n";
    assert_eq!(
        el(src),
        ";;; f.el --- x -*- lexical-binding: t -*-\n;;;###autoload\n\
         (defun f () nil)\n"
    );
    assert_eq!(squeeze_with(Lang::Elisp, src, STRIP), "(defun f () nil)\n");
}

#[test]
fn elisp_cookie_inside_a_form_keeps_its_line() {
    let src = "(progn\n  ;;;###autoload\n  (a))\n";
    assert_eq!(el(src), "(progn ;;;###autoload\n(a))\n");
}

#[test]
fn elisp_local_variables_block_is_kept() {
    let src = "(a)\n;; Local Variables:\n;; no-byte-compile: t\n;; End:\n\
               ;; after\n";
    assert_eq!(
        el(src),
        "(a)\n;; Local Variables:\n;; no-byte-compile: t\n;; End:\n"
    );
}

#[test]
fn elisp_hash_syntax() {
    let src = "(list #'car #s(a 1) #[0 \"\" [] 0] #x1F #b10 #o7 #24r1k ## \
               #_a #:g)\n";
    assert_eq!(el(src), src);
    assert_eq!(el("(a foo#!c\n b)\n"), "(a foo b)\n");
    assert!(verbatim(Lang::Elisp, "(a #@4 xyz)\n"));
}

#[test]
fn elisp_labels_and_empty_symbol() {
    assert_eq!(el("(a #1=(b) #1#;c\n d)\n"), "(a #1=(b) #1# d)\n");
    assert_eq!(el("(a ##!c\n b)\n"), "(a ##!c b)\n");
    assert!(verbatim(Lang::Elisp, "(a #_? )\n"));
}

#[test]
fn elisp_symbol_escapes() {
    assert_eq!(el("(f a\\ b \\,c a\\;b)\n"), "(f a\\ b \\,c a\\;b)\n");
}

#[test]
fn elisp_page_no_break_space_and_controls_are_whitespace() {
    assert_eq!(el("(a)\n\x0c\n(b)\n"), "(a)\n(b)\n");
    assert_eq!(el("(a\u{a0}?; b)\n"), "(a ?; b)\n");
    assert_eq!(el("(a\x01?;)\n"), "(a ?;)\n");
}

#[test]
fn elisp_output_is_stable() {
    stable(Lang::Elisp, "(a ; c\n [b \"s\" ?c ?\\( ?;])\n");
}

fn clj(src: &str) -> String {
    squeeze(Lang::Clojure, src)
}

#[test]
fn clojure_extensions_and_names() {
    for ext in ["clj", "cljs", "cljc", "edn"] {
        assert_eq!(Lang::from_extension(ext), Some(Lang::Clojure), "{ext}");
    }
    assert_eq!(Lang::from_name("clojure"), Some(Lang::Clojure));
    assert!(!Lang::Clojure.tight_safe());
}

#[test]
fn clojure_commas_are_whitespace() {
    assert_eq!(clj("{:a 1, :b 2 ,}\n"), "{:a 1 :b 2}\n");
    assert_eq!(clj("[a,b]\n"), "[a b]\n");
}

#[test]
fn clojure_brackets_pair() {
    assert!(verbatim(Lang::Clojure, "[a)\n"));
}

#[test]
fn clojure_characters() {
    let src = "[\\a \\; \\( \\\" \\newline \\u0041 \\, \\\\]\n";
    assert_eq!(clj(src), src);
    assert_eq!(clj("(str \\a\\b)\n"), "(str \\a\\b)\n");
}

#[test]
fn clojure_regex_and_strings() {
    let src = "(re-find #\"a\\\"; b\" \"c ; d\")\n";
    assert_eq!(clj(src), src);
}

#[test]
fn clojure_discard_and_comment_forms_stay() {
    let src = "(a #_ (b\n c) (comment\n  d))\n";
    assert_eq!(clj(src), "(a #_ (b c) (comment d))\n");
}

#[test]
fn clojure_reader_forms() {
    let src = "#?(:clj (a) :cljs (b))\n^:private (def x #{1 2})\n\
               (f #(inc %) @a `(b ~c ~@d) #inst \"2020\" ##Inf #'v)\n";
    assert_eq!(clj(src), src);
}

#[test]
fn clojure_dispatch_reads_the_next_form_anew() {
    assert_eq!(clj("(a #_#!c\n b)\n"), "(a #_ b)\n");
    assert_eq!(clj("(a '#!c\n b)\n"), "(a ' b)\n");
    assert!(verbatim(Lang::Clojure, "(a #;b c)\n"));
    assert!(verbatim(Lang::Clojure, "(a\u{2003}#;b c)\n"));
}

#[test]
fn clojure_bang_is_a_line_comment() {
    let src = "#!/usr/bin/env bb\n(a #! c\n b)\n";
    assert_eq!(clj(src), "#!/usr/bin/env bb\n(a b)\n");
}

#[test]
fn edn_data() {
    let src = "{:deps {org.clojure/clojure {:mvn/version \"1.11.1\"}}\n \
               :paths [\"src\"]} ; c\n";
    assert_eq!(
        clj(src),
        "{:deps {org.clojure/clojure {:mvn/version \"1.11.1\"}} \
         :paths [\"src\"]}\n"
    );
}

#[test]
fn clojure_output_is_stable() {
    stable(Lang::Clojure, "(a ; c\n {:b \"s\", :c \\d} #_e)\n");
}
