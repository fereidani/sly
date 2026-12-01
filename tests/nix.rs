#![allow(missing_docs)]

mod common;

use common::{DOCS, TIGHT, attempt, squeeze, squeeze_with};
use sly::{Lang, Options, Outcome};

fn nix(src: &str) -> String {
    squeeze(Lang::Nix, src)
}

fn verbatim(src: &str) -> bool {
    let (outcome, _) = attempt(Lang::Nix, src, Options::default());
    matches!(outcome, Outcome::Verbatim { .. })
}

#[test]
fn extension_and_name_select_nix() {
    assert_eq!(Lang::from_extension("nix"), Some(Lang::Nix));
    assert_eq!(Lang::from_name("nix"), Some(Lang::Nix));
    assert!(!Lang::Nix.tight_safe());
}

#[test]
fn line_comments_and_indentation_go() {
    let src = "# head\n{\n  a = 1; # one\n    b = 2;\n}\n";
    assert_eq!(nix(src), "{\na = 1;\nb = 2;\n}\n");
}

#[test]
fn block_comments_become_a_space() {
    assert_eq!(nix("a/*x*/b\n"), "a b\n");
    assert_eq!(nix("f /* one\n two */ x\n"), "f\nx\n");
    assert_eq!(nix("x /**/ y /***/ z\n"), "x y z\n");
}

#[test]
fn block_comments_do_not_nest() {
    assert_eq!(nix("a /* /* */ b\n"), "a b\n");
}

#[test]
fn unterminated_block_comment_is_copied() {
    assert!(verbatim("a /* b\n"));
}

#[test]
fn doc_comments_are_kept_exactly_with_keep_docs() {
    let src = "{\n  /**\n    Doc.\n\n        code\n  */\n  f = x: x;\n}\n";
    assert_eq!(nix(src), "{\nf = x: x;\n}\n");
    let kept = squeeze_with(Lang::Nix, src, DOCS);
    assert!(
        kept.contains("/**\n    Doc.\n\n        code\n  */"),
        "{kept}"
    );
}

#[test]
fn shebang_header_is_a_directive() {
    let src = "#!/usr/bin/env nix-shell\n#! nix-shell -i bash\n# note\nx\n";
    assert_eq!(
        nix(src),
        "#!/usr/bin/env nix-shell\n#! nix-shell -i bash\nx\n"
    );
    let strip = Options {
        strip_directives: true,
        ..Options::default()
    };
    assert_eq!(squeeze_with(Lang::Nix, src, strip), "x\n");
    assert_eq!(nix("x\n#!not a header\ny\n"), "x\ny\n");
}

#[test]
fn hash_in_strings_is_text() {
    let src = "x = \"a # b /* c */\";\n";
    assert_eq!(nix(src), src);
}

#[test]
fn string_escapes_and_line_breaks_stay() {
    let src = "x = \"a\\\"# b\n   c\\${d}\";\n";
    assert_eq!(nix(src), src);
}

#[test]
fn unterminated_string_is_copied() {
    assert!(verbatim("x = \"abc;\n"));
    assert!(verbatim("x = ''abc;\n"));
    assert!(verbatim("x = \"a\\"));
}

#[test]
fn interpolation_code_is_compressed() {
    let src = "x = \"a ${ f   # c\n  \"}\" /* k */ } b\";\n";
    assert_eq!(nix(src), "x = \"a ${ f\n\"}\" } b\";\n");
}

#[test]
fn double_dollar_is_not_interpolation() {
    let src = "x = \"$${a # b}\";\ny = ''$${a # b}'';\n";
    assert_eq!(nix(src), src);
}

#[test]
fn dollar_before_quote_ends_string() {
    assert_eq!(nix("x = \"a$\"; # c\n"), "x = \"a$\";\n");
    assert_eq!(nix("x = ''a$''; # c\n"), "x = ''a$'';\n");
}

#[test]
fn indented_strings_keep_every_byte() {
    let src = "x = ''\n    a  # not a comment\n      b /* nor this */\n  '';\n";
    assert_eq!(
        nix(src),
        "x = ''\n    a  # not a comment\n      b /* nor this */\n  '';\n"
    );
}

#[test]
fn indented_string_escapes() {
    let src = "x = ''a ''' # b ''${c} ''\\n # d '';\n";
    assert_eq!(nix(src), src);
    let quote = "x = ''it's ' # \" '';\n";
    assert_eq!(nix(quote), quote);
}

#[test]
fn interpolation_inside_indented_string() {
    let src = "x = ''\n  a\n  ${ f  # c\n    \"s\" } # text\n'';\n";
    assert_eq!(nix(src), "x = ''\n  a\n  ${ f\n\"s\" } # text\n'';\n");
}

#[test]
fn nested_strings_in_interpolations() {
    let src = "x = \"${ ''${ \"#\" }'' } # t\"; # c\n";
    assert_eq!(nix(src), "x = \"${ ''${ \"#\" }'' } # t\";\n");
}

#[test]
fn uri_holds_comment_openers() {
    assert_eq!(nix("x = a:/*b*/c;\n"), "x = a:/*b*/c;\n");
    assert_eq!(nix("x = a: /*b*/ c;\n"), "x = a: c;\n");
}

#[test]
fn hash_after_uri_starts_a_comment() {
    assert_eq!(
        nix("x = https://e.org/y#frag\n;\n"),
        "x = https://e.org/y\n;\n"
    );
}

#[test]
fn update_operator_hides_comment_opener() {
    assert_eq!(nix("x = a//*b*/c;\n"), "x = a//*b*/c;\n");
}

#[test]
fn quotes_after_identifier_are_part_of_it() {
    assert_eq!(nix("x = a'' # c\n;\n"), "x = a''\n;\n");
    assert_eq!(nix("x = a'b'' # c\n;\n"), "x = a'b''\n;\n");
}

#[test]
fn indented_string_after_path_or_number() {
    let src = "x = a/b''#s'';\ny = 1''#s'';\nz = ./a/${p}b''#s'';\n";
    assert_eq!(nix(src), src);
}

#[test]
fn path_with_trailing_slash_keeps_what_follows() {
    let src = "x = a/b/*c*/;\n";
    assert_eq!(nix(src), src);
}

#[test]
fn search_and_home_paths() {
    let src = "import <nixpkgs> { } ~/x/${y}.nix ./a#c\n";
    assert_eq!(nix(src), "import <nixpkgs> { } ~/x/${y}.nix ./a\n");
}

#[test]
fn division_keeps_its_spaces_in_tight_mode() {
    let src = "x = a / b;\ny = f: f;\n";
    assert_eq!(squeeze_with(Lang::Nix, src, TIGHT), src);
}

#[test]
fn lists_and_calls_join_but_sets_do_not() {
    let src =
        "x = [\n  a\n  b # c\n];\ny = f (\n  g\n);\nz = {\n  a = 1;\n};\n";
    assert_eq!(nix(src), "x = [a b];\ny = f (g);\nz = {\na = 1;\n};\n");
}

#[test]
fn dynamic_attribute_braces_balance() {
    let src = "{ ${a} = 1; \"${b}\" = { c = 2; }; }\n";
    assert_eq!(nix(src), src);
}

#[test]
fn unbalanced_braces_are_copied() {
    assert!(verbatim("{ a = 1; }}\n"));
    assert!(verbatim("{ a = \"${b\";\n"));
}

#[test]
fn floats_end_where_nix_ends_them() {
    let src = "x = [ 1.5e3''#s'' .5''#t'' ];\n";
    assert_eq!(nix(src), src);
    // `1e3` is no float: `1` then the identifier `e3''`.
    assert_eq!(nix("x = [ 1e3''#t\n];\n"), "x = [ 1e3''];\n");
}

#[test]
fn crlf_line_endings() {
    assert_eq!(nix("a = 1; # c\r\nb = 2;\r\n"), "a = 1;\nb = 2;\n");
}
