#![allow(missing_docs)]

mod common;

use common::{attempt, squeeze};
use sly::{Anomaly, Lang, Options, Outcome};

fn xml(src: &str) -> String {
    squeeze(Lang::Xml, src)
}

fn refused(src: &str, want: Anomaly) {
    let (outcome, out) = attempt(Lang::Xml, src, Options::default());
    assert!(
        matches!(outcome, Outcome::Verbatim { anomaly, .. } if anomaly == want),
        "{src:?} gave {outcome:?}"
    );
    assert_eq!(out, src);
}

#[test]
fn comments_and_indentation_go() {
    let src = "<?xml version=\"1.0\"  encoding=\"UTF-8\" ?>\n<!-- top -->\n\n<root>\n    <!-- gone -->\n    <a>x</a>\n\n    <b/>  <c/>\n</root>\n<!-- after -->\n";
    assert_eq!(
        xml(src),
        "<?xml version=\"1.0\"  encoding=\"UTF-8\" ?>\n<root>\n<a>x</a>\n<b/> <c/>\n</root>\n"
    );
}

#[test]
fn declaration_stays_first_after_a_byte_order_mark() {
    let src = "\u{feff}<?xml version='1.0'?>\n  <r/>\n";
    assert_eq!(xml(src), "\u{feff}<?xml version='1.0'?>\n<r/>\n");
}

#[test]
fn text_with_content_stays_exact_across_comments() {
    let src =
        "<r>\n  a  <!-- c -->  b\n  <i>  x </i>\n  <!-- c -->&amp;\n</r>\n";
    assert_eq!(xml(src), "<r>\n  a    b\n  <i>  x </i>\n  &amp;\n</r>\n");
}

#[test]
fn cdata_and_processing_instructions_stay() {
    let src = "<?xml-stylesheet  href=\"a.css\"?>\n<r>\n  <?pi   a  b ?>\n  <![CDATA[  <x>  ]]>\n  <s><![CDATA[]]></s>\n</r>\n";
    assert_eq!(
        xml(src),
        "<?xml-stylesheet  href=\"a.css\"?>\n<r>\n<?pi   a  b ?>\n  <![CDATA[  <x>  ]]>\n  <s><![CDATA[]]></s>\n</r>\n"
    );
}

#[test]
fn preserved_space_is_inherited_until_reset() {
    let src = "<r>\n  <p xml:space=\"preserve\">\n    <q>\n      <s xml:space=\"default\">\n        <t/>\n      </s>\n    </q>\n  </p>\n  <u/>\n</r>\n";
    assert_eq!(
        xml(src),
        "<r>\n<p xml:space=\"preserve\">\n    <q>\n      <s xml:space=\"default\">\n<t/>\n</s>\n    </q>\n  </p>\n<u/>\n</r>\n"
    );
}

#[test]
fn preformatted_elements_keep_their_space() {
    let src = "<book>\n  <programlisting>\n    <b>x</b>\n    <i>y</i>\n  </programlisting>\n  <h:pre xmlns:h=\"u\">  <b/>  </h:pre>\n  <pre xml:space=\"default\">  <b/>  </pre>\n</book>\n";
    assert_eq!(
        xml(src),
        "<book>\n<programlisting>\n    <b>x</b>\n    <i>y</i>\n  </programlisting>\n<h:pre xmlns:h=\"u\">  <b/>  </h:pre>\n<pre xml:space=\"default\"> <b/> </pre>\n</book>\n"
    );
}

#[test]
fn space_in_tags_shrinks_and_values_keep_bytes() {
    let src = "<r   a = \"1  2\"\n     b='x\n  y'   >\n  <e  c=\"&lt;&#x41;&#10;\"  />\n</r  >\n";
    assert_eq!(
        xml(src),
        "<r a=\"1  2\"\nb='x\n  y'>\n<e c=\"&lt;&#x41;&#10;\"/>\n</r>\n"
    );
}

#[test]
fn doctype_loses_comments_and_keeps_literals() {
    let src = "<!DOCTYPE  r  PUBLIC  \"-//A//B\"\n    \"r.dtd\"  [\n  <!-- c -->\n  <!ENTITY   e   \"a  b\">\n  <!ATTLIST  r\n      a  CDATA  'x  y'>\n  <?pi  x ?>\n]  >\n<r>&e;</r>\n";
    assert_eq!(
        xml(src),
        "<!DOCTYPE r PUBLIC \"-//A//B\"\n\"r.dtd\"[\n<!ENTITY e \"a  b\">\n<!ATTLIST r\na CDATA 'x  y'>\n<?pi  x ?>\n]>\n<r>&e;</r>\n"
    );
}

#[test]
fn declared_space_defaults_keep_all_text() {
    let src = "<!DOCTYPE r [<!ATTLIST r xml:space (preserve) #FIXED 'preserve'>]>\n<r>\n  <a/>\n</r>\n";
    assert_eq!(
        xml(src),
        "<!DOCTYPE r[<!ATTLIST r xml:space (preserve) #FIXED 'preserve'>]>\n<r>\n  <a/>\n</r>\n"
    );
}

#[test]
fn line_endings_shrink_to_one_break() {
    let src = "<r>\r\n\r\n  <a/>\r  <b/>\r\n</r>";
    assert_eq!(xml(src), "<r>\n<a/>\n<b/>\n</r>\n");
}

#[test]
fn comments_follow_the_double_dash_rule() {
    assert_eq!(xml("<r><!----><!-- - --></r>"), "<r></r>\n");
    refused("<r><!-- a -- b --></r>", Anomaly::Malformed);
    refused("<r><!-- a ---></r>", Anomaly::Malformed);
    refused("<r><!--></r>", Anomaly::UnterminatedComment);
    refused("<r><!---></r>", Anomaly::UnterminatedComment);
}

#[test]
fn documents_that_are_not_well_formed_are_copied() {
    for (src, want) in [
        ("<a><b></a></b>", Anomaly::Unbalanced),
        ("<a>", Anomaly::Unclosed),
        ("</a>", Anomaly::Malformed),
        ("<a x=\"1\" x=\"2\"/>", Anomaly::Malformed),
        ("<a x=\"1\"y=\"2\"/>", Anomaly::Malformed),
        ("<a x=1/>", Anomaly::Malformed),
        ("<a x=\"<\"/>", Anomaly::Malformed),
        ("<a x=\"1/>", Anomaly::Malformed),
        ("<a>&nbsp;</a>", Anomaly::Malformed),
        ("<a>&amp</a>", Anomaly::Malformed),
        ("<a>&#0;</a>", Anomaly::Malformed),
        ("<a>&#X41;</a>", Anomaly::Malformed),
        ("<a>]]></a>", Anomaly::Malformed),
        ("<a>< b</a>", Anomaly::Malformed),
        ("<a><![CDATA[x</a>", Anomaly::UnterminatedLiteral),
        ("<a/><b/>", Anomaly::Malformed),
        ("<a/>text", Anomaly::Malformed),
        ("text<a/>", Anomaly::Malformed),
        ("<!-- only -->\n", Anomaly::Malformed),
        ("\n<?xml version=\"1.0\"?><a/>", Anomaly::Malformed),
        ("<a><?xml version=\"1.0\"?></a>", Anomaly::Malformed),
        ("<a><?pi x</a>", Anomaly::UnterminatedLiteral),
        ("<a><?pi</a>", Anomaly::Malformed),
        ("<a>\u{1b}[0m</a>", Anomaly::Malformed),
        ("<a>\u{fffe}</a>", Anomaly::Malformed),
        ("<!DOCTYPE a PUBLIC -//A//B a.dtd><a/>", Anomaly::Malformed),
        ("<!DOCTYPE a><!DOCTYPE a><a/>", Anomaly::Malformed),
        ("<a/><!DOCTYPE a>", Anomaly::Malformed),
        (
            "<!DOCTYPE a [<!ENTITY e SYSTEM \"e.xml\">]><a>&e;</a>",
            Anomaly::Malformed,
        ),
        ("<!DOCTYPE a [<!BOGUS>]><a/>", Anomaly::Malformed),
        ("<!DOCTYPE a [<!ELEMENT a ANY>", Anomaly::Unclosed),
    ] {
        refused(src, want);
    }
}

#[test]
fn entity_values_must_expand_to_balanced_markup() {
    assert_eq!(
        xml(
            "<!DOCTYPE a [\n  <!ENTITY f \"<b x='1'>y</b>\">\n  <!ENTITY e \"&f; &#60;c/>\">\n]>\n<a>\n  &e;\n</a>\n"
        ),
        "<!DOCTYPE a[\n<!ENTITY f \"<b x='1'>y</b>\">\n<!ENTITY e \"&f; &#60;c/>\">\n]>\n<a>\n  &e;\n</a>\n"
    );
    let mut lol = "<!ENTITY l0 \"lollollollol\">".to_owned();
    for i in 1..12 {
        let r = format!("&l{};", i - 1).repeat(10);
        lol += "<!ENTITY l";
        lol += &i.to_string();
        lol += " \"";
        lol += &r;
        lol += "\">";
    }
    for src in [
        "<!DOCTYPE a [<!ENTITY e \"<b>\">]><a>&e;</a>".to_owned(),
        "<!DOCTYPE a [<!ENTITY e \"&#60;b>\">]><a>&e;</a>".to_owned(),
        "<!DOCTYPE a [<!ENTITY e \"</b>\">]><a>&e;</a>".to_owned(),
        "<!DOCTYPE a [<!ENTITY e \"<b/>\">]><a x=\"&e;\"/>".to_owned(),
        "<!DOCTYPE a [<!ENTITY e \"&f;\"><!ENTITY f \"x\">]><a>&e;</a>"
            .to_owned(),
        "<!DOCTYPE a [<!ENTITY e \"%p;\">]><a>&e;</a>".to_owned(),
        "<!DOCTYPE a [<!ENTITY e \"<b x='1' x='2'/>\">]><a>&e;</a>".to_owned(),
        format!("<!DOCTYPE a [{lol}]><a>&l11;</a>"),
    ] {
        refused(&src, Anomaly::Malformed);
    }
}

#[test]
fn entities_after_a_parameter_reference_are_not_trusted() {
    refused(
        "<!DOCTYPE a [%p;<!ENTITY e \"x\">]><a>&e;</a>",
        Anomaly::Malformed,
    );
    assert_eq!(
        xml("<!DOCTYPE a SYSTEM \"a.dtd\" [<!ENTITY e \"x\">\n%p;]><a>&e;</a>"),
        "<!DOCTYPE a SYSTEM \"a.dtd\"[<!ENTITY e \"x\">\n%p;]><a>&e;</a>\n"
    );
    assert_eq!(
        xml("<!DOCTYPE a [<!ENTITY % p \"\">  %p;]><a/>"),
        "<!DOCTYPE a[<!ENTITY % p \"\">%p;]><a/>\n"
    );
    refused("<!DOCTYPE a [%p;]><a/>", Anomaly::Malformed);
    refused(
        "<!DOCTYPE a [<!ENTITY % p \"x\"><!ELEMENT a %p;>]><a/>",
        Anomaly::Malformed,
    );
}

#[test]
fn encodings_that_reuse_ascii_bytes_are_copied() {
    refused(
        "<?xml version=\"1.0\" encoding=\"Shift_JIS\"?><a/>",
        Anomaly::Encoding,
    );
    assert_eq!(
        xml("<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n <a/>"),
        "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n<a/>\n"
    );
}

#[test]
fn files_are_recognized_by_extension() {
    for ext in ["xml", "svg", "xsd", "xslt", "plist", "csproj", "pom"] {
        assert_eq!(Lang::from_extension(ext), Some(Lang::Xml), "{ext}");
    }
    assert_eq!(Lang::from_name("svg"), Some(Lang::Xml));
}
