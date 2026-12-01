#![allow(missing_docs)]

mod common;

use common::{DOCS, TIGHT, attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

fn refused(lang: Lang, src: &str) -> Option<Anomaly> {
    let (outcome, out) = attempt(lang, src, Options::default());
    assert_eq!(out, src, "a refused file is copied unchanged");
    match outcome {
        Outcome::Verbatim { anomaly, .. } => Some(anomaly),
        Outcome::Compressed => None,
    }
}

#[test]
fn comments_strings_and_continuations() {
    let src = "Module M ' the module\n    Sub Main()\n        REM greeting\n        Dim s = \"it's \"\"quoted\"\"\" & _\n            \"!\" ' c\n        Console.WriteLine(s) : Rem done\n    End Sub\nEnd Module\n";
    assert_eq!(
        squeeze(Lang::VisualBasic, src),
        "Module M\nSub Main()\nDim s = \"it's \"\"quoted\"\"\" & _\n\"!\"\nConsole.WriteLine(s) :\nEnd Sub\nEnd Module\n"
    );
}

#[test]
fn xml_documentation_is_kept_on_request() {
    let src =
        "''' <summary>Adds.</summary>\nFunction Add(a, b)\nEnd Function\n";
    assert_eq!(
        squeeze_with(Lang::VisualBasic, src, DOCS),
        "''' <summary>Adds.</summary>\nFunction Add(a, b)\nEnd Function\n"
    );
}

#[test]
fn interpolated_strings_hold_code_with_quotes() {
    let src = "Dim t = $\"{If(x, \"a'b\", \"c\")} {{not code}} {n:N2}\" ' c\n";
    assert_eq!(
        squeeze(Lang::VisualBasic, src),
        "Dim t = $\"{If(x, \"a'b\", \"c\")} {{not code}} {n:N2}\"\n"
    );
}

#[test]
fn directives_brackets_and_dates() {
    let src = "#If DEBUG Then ' c\nDim [Error] = #1/1/2000#\n#End If\n";
    assert_eq!(
        squeeze(Lang::VisualBasic, src),
        "#If DEBUG Then\nDim [Error] = #1/1/2000#\n#End If\n"
    );
}

#[test]
fn attributes_stay_and_xml_literals_are_refused() {
    let src = "<Serializable> <Obsolete(\"x\")>\nPublic Sub F(<Out> ByRef x As Integer, Optional y = 1) As <Marshal> Integer\nEnd Sub\n";
    assert_eq!(squeeze(Lang::VisualBasic, src), src);
    for src in [
        "Dim x = <a href='y'/>\n",
        "Dim x =\n    <a/>\n",
        "Imports <xmlns:a=\"urn:a\">\n",
        "Return <!-- c -->\n",
        "Call F(<a/>)\n",
    ] {
        assert_eq!(
            refused(Lang::VisualBasic, src),
            Some(Anomaly::XmlLiteral),
            "{src}"
        );
    }
}

#[test]
fn curly_quotes_follow_vb_net() {
    // A curly apostrophe starts a comment; a curly double quote would end
    // a string, which is refused.
    let src = "Dim a = 1 \u{2019} it\u{2019}s a comment\n";
    assert_eq!(squeeze(Lang::VisualBasic, src), "Dim a = 1\n");
    let src = "Dim a = \"say \u{201C}hi\u{201D}\"\n";
    assert_eq!(
        refused(Lang::VisualBasic, src),
        Some(Anomaly::AmbiguousLiteral)
    );
    let src = "Dim a = x.Rem + 1\n";
    assert_eq!(
        refused(Lang::VisualBasic, src),
        Some(Anomaly::AmbiguousComment)
    );
}

#[test]
fn tight_keeps_the_space_before_a_continuation_and_type_characters() {
    let src = "x = F(a, _\n      b) & s$ & \"t\"\n";
    assert_eq!(
        squeeze_with(Lang::VisualBasic, src, TIGHT),
        "x=F(a, _\nb)& s$ & \"t\"\n"
    );
}

#[test]
fn vba_comments_continue_through_a_trailing_underscore() {
    let src = "Attribute VB_Name = \"M\"\n' note _\n  MsgBox \"hidden\"\nSub A()\n  [A1].Value = 1 ' set\nEnd Sub\n";
    assert_eq!(
        squeeze(Lang::Vba, src),
        "Attribute VB_Name = \"M\"\nSub A()\n[A1].Value = 1\nEnd Sub\n"
    );
}

#[test]
fn other_basics_named_bas_are_refused() {
    for src in [
        "/' FreeBASIC block comment '/\nPrint 1\n",
        "Print !\"tab\\t\"\n",
        "'$INCLUDE: 'qb.bi'\n",
        "$CONSOLE\n",
    ] {
        assert_eq!(
            refused(Lang::Vba, src),
            Some(Anomaly::OtherLanguage),
            "{src}"
        );
    }
}

#[test]
fn vbscript_is_read_like_vba() {
    let src = "Option Explicit ' strict\nDim fso : Set fso = CreateObject(\"Scripting.FileSystemObject\")\nRem end\n";
    assert_eq!(
        squeeze(Lang::VbScript, src),
        "Option Explicit\nDim fso : Set fso = CreateObject(\"Scripting.FileSystemObject\")\n"
    );
}

#[test]
fn extensions_and_names_select_visual_basic() {
    assert_eq!(Lang::from_extension("vb"), Some(Lang::VisualBasic));
    assert_eq!(Lang::from_extension("bas"), Some(Lang::Vba));
    assert_eq!(Lang::from_extension("vbs"), Some(Lang::VbScript));
    assert_eq!(Lang::from_name("vbnet"), Some(Lang::VisualBasic));
    assert_eq!(Lang::from_name("vb6"), Some(Lang::Vba));
    assert_eq!(Lang::VisualBasic.fence(), "vbnet");
}
