#![allow(missing_docs)]

mod common;

use common::{DOCS, attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

fn fs(src: &str) -> String {
    squeeze(Lang::FSharp, src)
}

fn refused(src: &str, want: Anomaly) {
    let (outcome, out) = attempt(Lang::FSharp, src, Options::default());
    assert!(
        matches!(outcome, Outcome::Verbatim { anomaly, .. } if anomaly == want),
        "{src:?} gave {outcome:?}"
    );
    assert_eq!(out, src);
}

#[test]
fn indentation_and_spacing_stay() {
    let src =
        "module M\n\nlet f x =\n    let y  =  x   // note\n    y +\n      1\n";
    assert_eq!(
        fs(src),
        "module M\nlet f x =\n    let y  =  x\n    y +\n      1\n"
    );
}

#[test]
fn whole_line_comments_go() {
    let src = "let a = 1\n    // gone\n    (* gone too *)\n  (* and\n     this *)\nlet b = 2\n";
    assert_eq!(fs(src), "let a = 1\nlet b = 2\n");
}

#[test]
fn comment_before_code_on_its_line_stays() {
    // Dropping it would move `x` to another column.
    let src = "let f =\n    (* c *) x\n    y (* c *) z\n";
    assert_eq!(fs(src), src);
    let after_block = "let a =\n  (* a\n   b *) 1\n";
    assert_eq!(fs(after_block), after_block);
    let two = "let a = 1 (* a *) (* b *)\n";
    assert_eq!(fs(two), "let a = 1\n");
}

#[test]
fn star_paren_is_an_operator() {
    let src = "let p = List.fold (*) 1 xs // product\nlet q = (*) 2 3\n";
    assert_eq!(fs(src), "let p = List.fold (*) 1 xs\nlet q = (*) 2 3\n");
    // Inside a comment it does not nest either.
    let inner = "(* a (*) b *) let x = 1\n";
    assert_eq!(fs(inner), inner);
    let gone = "let x = 1\n(* a (*) b *)\n";
    assert_eq!(fs(gone), "let x = 1\n");
}

#[test]
fn comments_nest_and_read_strings() {
    let src = "let a = 1\n(* (* inner *) \"*)\" @\"x\"\"*)\" \"\"\"*)\"\"\" '\"' *)\nlet b = 2\n";
    assert_eq!(fs(src), "let a = 1\nlet b = 2\n");
    refused(
        "let a = 1\n(* \"open *)\nlet b = 2\n",
        Anomaly::UnterminatedComment,
    );
    refused("let a = 1 (* open\n", Anomaly::UnterminatedComment);
}

#[test]
fn line_comment_markers_inside_literals_stay() {
    let src = "let s = \"// no\" + @\"c:\\\" + \"\"\"(* \"\" *)\"\"\"\nlet c = '\"'\n";
    assert_eq!(fs(src), src);
}

#[test]
fn verbatim_and_triple_strings() {
    let src = "let v = @\"a \"\" // b\"\nlet t = \"\"\"x \" \"\" // y\"\"\"\nlet m = \"line\n  // not a comment\n\"\n";
    assert_eq!(fs(src), src);
    refused("let s = \"open\n", Anomaly::UnterminatedLiteral);
}

#[test]
fn byte_strings_and_chars() {
    let src = "let b = \"abc\"B\nlet c = 'a'B\nlet q = '''\nlet e = '\\n' and u = '\\u0041' and t = '\\065'\n";
    assert_eq!(fs(src), src);
}

#[test]
fn generic_parameters_are_not_chars() {
    let src =
        "let f<'T> (x: 'T) = x // id\nlet x' = 1\nlet g (a: 'a) (b: 'b) = a\n";
    assert_eq!(
        fs(src),
        "let f<'T> (x: 'T) = x\nlet x' = 1\nlet g (a: 'a) (b: 'b) = a\n"
    );
}

#[test]
fn interpolated_strings_keep_their_holes() {
    let src = "let a = $\"x {y + 1} {{lit}} {f \"(*\"}\" // c\n\
               let b = $\"\"\"{x} \"q\" {{\"\"\"\n\
               let c = $$\"\"\"{x} {{y}} {{{z}}}\"\"\"\n\
               let d = $@\"{x}\"\"\" + @$\"{y}\"\n";
    assert_eq!(
        fs(src),
        "let a = $\"x {y + 1} {{lit}} {f \"(*\"}\"\n\
         let b = $\"\"\"{x} \"q\" {{\"\"\"\n\
         let c = $$\"\"\"{x} {{y}} {{{z}}}\"\"\"\n\
         let d = $@\"{x}\"\"\" + @$\"{y}\"\n"
    );
}

#[test]
fn hole_may_hold_a_comment_and_a_record() {
    let src = "let s = $\"{ (* } *) {| A = 1 |}.A }\"\n";
    assert_eq!(fs(src), src);
}

#[test]
fn operator_before_dollar_is_refused() {
    refused("let s = x <$\"{y}\"\n", Anomaly::AmbiguousLiteral);
    let eq = "let s=$\"{y}\"\n";
    assert_eq!(fs(eq), eq);
    let plain = "let s = x+\"(*\" // c\n";
    assert_eq!(fs(plain), "let s = x+\"(*\"\n");
}

#[test]
fn doc_comments_are_docs() {
    let src = "/// Doc.\nlet x = 1\n//// banner\n(** fsdocs *)\nlet y = 2\n";
    assert_eq!(fs(src), "let x = 1\nlet y = 2\n");
    assert_eq!(
        squeeze_with(Lang::FSharp, src, DOCS),
        "/// Doc.\nlet x = 1\n(** fsdocs *)\nlet y = 2\n"
    );
}

#[test]
fn kept_docs_keep_the_comments_after_them() {
    // A comment ends the documentation the compiler collects.
    let src = "/// Doc.\n// note\nlet x = 1\n// gone\nlet y = 2\n";
    assert_eq!(
        squeeze_with(Lang::FSharp, src, DOCS),
        "/// Doc.\n// note\nlet x = 1\nlet y = 2\n"
    );
}

#[test]
fn preprocessor_lines_stay_whole() {
    let src = "#if DEBUG // not a comment (*\nlet a = 1\n#else\nlet a = 2\n#endif // end\n#nowarn \"40\" // x\n";
    assert_eq!(fs(src), src);
    let line = "# 12 \"file.fs\"\n#line 3 @\"c:\\x\\\"\nlet a = 1\n";
    assert_eq!(fs(line), line);
}

#[test]
fn literal_spanning_a_conditional_is_refused() {
    refused(
        "#if A\nlet s = \"\n#else\n\"\n#endif\n",
        Anomaly::AmbiguousLiteral,
    );
    refused("(*\n#if A\n*)\n#endif\n", Anomaly::AmbiguousComment);
}

#[test]
fn script_directives_are_code() {
    let src = "#r \"nuget: FSharp.Data\" // pkg\n#load \"a.fsx\"\n#light\n";
    assert_eq!(
        fs(src),
        "#r \"nuget: FSharp.Data\"\n#load \"a.fsx\"\n#light\n"
    );
}

#[test]
fn shebang_is_a_directive() {
    let src = "#!/usr/bin/env -S dotnet fsi\nprintfn \"hi\"\n";
    assert_eq!(fs(src), src);
}

#[test]
fn backtick_identifiers_hide_markers() {
    let src = "let ``a (* b // c`` = 1\n";
    assert_eq!(fs(src), src);
}

#[test]
fn operators_take_in_slashes() {
    // `+//` lexes as one operator, not as `+` and a comment.
    let src = "let ( +// ) a b = a\nlet c = 1 +// 2\n";
    assert_eq!(fs(src), src);
}

#[test]
fn non_ascii_before_quote_is_refused() {
    refused("let x = \u{2192}'a'\n", Anomaly::AmbiguousLiteral);
}

#[test]
fn glsl_and_makefiles_are_not_fsharp() {
    refused(
        "#version 330\nout vec4 c;\nvoid main() { c = vec4(1.0); }\n",
        Anomaly::OtherLanguage,
    );
    refused("#\n# Tools\n#\nPROG= x\n", Anomaly::OtherLanguage);
}

#[test]
fn crlf_line_endings() {
    let src = "let a = 1 // c\r\n    let b = 2\r\n";
    assert_eq!(fs(src), "let a = 1\n    let b = 2\n");
}

#[test]
fn tight_mode_is_not_applied() {
    let src = "let a  =  [ 1 ;  2 ]\n";
    let tight = Options {
        tight: true,
        ..Options::default()
    };
    assert_eq!(squeeze_with(Lang::FSharp, src, tight), src);
    assert!(!Lang::FSharp.tight_safe());
}

#[test]
fn extensions_and_names() {
    for ext in ["fs", "fsi", "fsx"] {
        assert_eq!(Lang::from_extension(ext), Some(Lang::FSharp), "{ext}");
    }
    assert_eq!(Lang::from_name("fsharp"), Some(Lang::FSharp));
    assert_eq!(Lang::from_name("f#"), Some(Lang::FSharp));
}
