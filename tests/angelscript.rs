#![allow(missing_docs)]

mod common;

use common::squeeze;
use sly::Lang;

#[test]
fn angelscript_heredocs_handles_and_includes() {
    let src = "#include \"common.as\"\n// c\nclass Foo {\n\tFoo@ next; /* c */\n\tstring s = \"\"\"\n\t// kept\n\t\"\"\";\n\tarray<int> a = {1, 2};\n}\n";
    assert_eq!(
        squeeze(Lang::AngelScript, src),
        "#include \"common.as\"\nclass Foo {\nFoo@ next;\nstring s = \"\"\"\n\t// kept\n\t\"\"\";\narray<int> a = {1, 2};\n}\n"
    );
}

#[test]
fn actionscript_regexes_and_xml_literals_stay() {
    let src = "package a {\n\tvar r:RegExp = /\\/*x[/]/g; // c\n\tvar x:XML = <a b='it&apos;s' c={n}>// text</a>;\n}\n";
    assert_eq!(
        squeeze(Lang::ActionScript, src),
        "package a {\nvar r:RegExp = /\\/*x[/]/g;\nvar x:XML = <a b='it&apos;s' c={n}>// text</a>;\n}\n"
    );
}

#[test]
fn actionscript_xml_code_reads_single_quoted_strings() {
    let src = "var x:XML = <a>{'a{b'} // keep</a>; // c\n";
    assert_eq!(
        squeeze(Lang::ActionScript, src),
        "var x:XML = <a>{'a{b'} // keep</a>;\n"
    );
}

#[test]
fn the_as_extension_means_angelscript() {
    assert_eq!(Lang::from_extension("as"), Some(Lang::AngelScript));
    assert_eq!(Lang::from_name("actionscript"), Some(Lang::ActionScript));
    assert_eq!(Lang::from_name("as3"), Some(Lang::ActionScript));
}
