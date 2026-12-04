#![allow(missing_docs)]

mod common;

use common::{TIGHT, attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

fn refused(src: &str) -> Option<Anomaly> {
    let (outcome, out) = attempt(Lang::Pascal, src, Options::default());
    assert_eq!(out, src, "a refused file is copied unchanged");
    match outcome {
        Outcome::Verbatim { anomaly, .. } => Some(anomaly),
        Outcome::Compressed => None,
    }
}

#[test]
fn comments_go_and_directives_stay() {
    let src = "unit Foo; {$mode objfpc}{$H+}\n\n// line\ninterface\n{ brace } (* paren *)\n(*$IFDEF X*)uses A;(*$ENDIF*)\nimplementation\nend.\n";
    assert_eq!(
        squeeze(Lang::Pascal, src),
        "unit Foo; {$mode objfpc}{$H+}\ninterface\n(*$IFDEF X*)uses A;(*$ENDIF*)\nimplementation\nend.\n"
    );
}

#[test]
fn strings_double_their_quotes() {
    let src = "program P;\nbegin\n  s := 'it''s { not } a comment' + #13#10;\n  t := '''';\nend.\n";
    assert_eq!(
        squeeze(Lang::Pascal, src),
        "program P;\nbegin\ns := 'it''s { not } a comment' + #13#10;\nt := '''';\nend.\n"
    );
}

#[test]
fn delphi_multiline_and_free_pascal_backquoted_strings() {
    // An odd run of quotes that ends its line opens a Delphi 12 string,
    // which classic Pascal could not read at all.
    let src = "unit U;\nconst\n  A = '''\n    { kept } // kept\n    ''';\n  B = `x\n  ``y`;\nend.\n";
    assert_eq!(
        squeeze(Lang::Pascal, src),
        "unit U;\nconst\nA = '''\n    { kept } // kept\n    ''';\nB = `x\n  ``y`;\nend.\n"
    );
}

#[test]
fn comments_holding_their_own_opener_are_refused() {
    // Free Pascal nests these in its own modes and Delphi does not.
    let src = "unit U;\n{ outer { inner } still a comment? }\nend.\n";
    assert_eq!(refused(src), Some(Anomaly::AmbiguousComment));
    let src = "unit U;\n(* outer (* inner *) *)\nend.\n";
    assert_eq!(refused(src), Some(Anomaly::AmbiguousComment));
}

#[test]
fn header_comments_end_where_pascal_ends_them() {
    // `(*)` opens a comment that only the later `*)` closes, and a line
    // comment may end the file without a line break.
    let src = "(*) note *)\nunit Foo;\nbegin end.\n";
    assert_eq!(squeeze(Lang::Pascal, src), "unit Foo;\nbegin end.\n");
    assert_eq!(squeeze(Lang::Pascal, "// header"), "");
}

#[test]
fn puppet_manifests_named_pp_are_refused() {
    let src = "# Manages a file.\nclass foo {\n  file { '/tmp/x': ensure => present }\n}\n";
    assert_eq!(refused(src), Some(Anomaly::OtherLanguage));
    assert_eq!(refused("node default {}\n"), Some(Anomaly::OtherLanguage));
    let src = "function mymod::double(Integer $x) >> Integer {\n  $x * 2\n}\n";
    assert_eq!(refused(src), Some(Anomaly::OtherLanguage));
    // Pascal programs may lack a heading, as Turbo Pascal allowed.
    let src = "{ test }\nvar\n  i: longint;\nbegin\nend.\n";
    assert_eq!(
        squeeze(Lang::Pascal, src),
        "var\ni: longint;\nbegin\nend.\n"
    );
}

#[test]
fn tight_keeps_prefixed_numbers_and_asm_operands_apart() {
    let src =
        "program P;\nbegin\n  case c of $0A: x := y + %101;\n  end;\nend.\n";
    assert_eq!(
        squeeze_with(Lang::Pascal, src, TIGHT),
        "program P;\nbegin\ncase c of $0A:x:=y+%101;\nend;\nend.\n"
    );
}

#[test]
fn extensions_and_names_select_pascal() {
    for ext in ["pas", "pp", "dpr", "dpk", "lpr"] {
        assert_eq!(Lang::from_extension(ext), Some(Lang::Pascal), "{ext}");
    }
    for name in ["pascal", "delphi", "objectpascal", "freepascal"] {
        assert_eq!(Lang::from_name(name), Some(Lang::Pascal), "{name}");
    }
}
