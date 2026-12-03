#![allow(missing_docs)]

mod common;

use common::{squeeze, squeeze_with};
use sly::{Lang, Options};

fn yaml(src: &str) -> String {
    squeeze(Lang::Yaml, src)
}

#[test]
fn comments_go_structure_stays() {
    let src = "# header\nkey:   value  # c\nlist:\n  - a#b\n  # only a comment\n\n  - 'q # not'\n";
    assert_eq!(yaml(src), "key:   value\nlist:\n  - a#b\n  - 'q # not'\n");
}

#[test]
fn block_scalars_are_copied() {
    let src = "a: |  # c\n  # content\n\n  more\nb: >-\n    x  # also content\nc: 1 # c\n";
    assert_eq!(
        yaml(src),
        "a: |\n  # content\n\n  more\nb: >-\n    x  # also content\nc: 1\n"
    );
}

#[test]
fn quotes_inside_plain_scalars_are_text() {
    let src = "msg: it's here # c\nq: \"a # b\"\n";
    assert_eq!(yaml(src), "msg: it's here\nq: \"a # b\"\n");
}

#[test]
fn quotes_after_commas_in_plain_scalars_are_text() {
    let src = "d:\n  the \"Universal SPI Master,\" which is\ne:\n  - |\n    #include <x.h>\n    \"q\";\n    #size\nf: [\"a\", 'b'] # c\n";
    assert_eq!(
        yaml(src),
        "d:\n  the \"Universal SPI Master,\" which is\ne:\n  - |\n    #include <x.h>\n    \"q\";\n    #size\nf: [\"a\", 'b']\n"
    );
}

#[test]
fn empty_and_blank_files() {
    assert_eq!(yaml(""), "");
    assert_eq!(yaml("\n\n"), "\n\n");
}

#[test]
fn block_scalar_ends_are_exact() {
    assert_eq!(yaml("a: |\n  x\n  "), "a: |\n  x\n  ");
    assert_eq!(
        yaml("a: |\n  x\n      \nb: 1\n"),
        "a: |\n  x\n      \nb: 1\n"
    );
}

#[test]
fn blank_lines_after_block_scalars_are_kept() {
    let src = "run: |\n  make\n\n\nnext: 1\n";
    assert_eq!(yaml(src), src);
    assert_eq!(yaml(&yaml(src)), src);
}

#[test]
fn yaml_quoted_scalar_after_document_marker() {
    // A node may follow `---` on the same line. Inside the quotes ` # b`
    // is content; only the trailing `# c` is a comment.
    let src = "--- \"a # b\" # c\n";
    assert_eq!(squeeze(Lang::Yaml, src), "--- \"a # b\"\n");
}

#[test]
fn yaml_quoted_complex_key() {
    // `? ` introduces an explicit key, which may be a quoted scalar.
    let src = "? \"a # b\"\n: 1 # c\n";
    assert_eq!(squeeze(Lang::Yaml, src), "? \"a # b\"\n: 1\n");
}

#[test]
fn yaml_quoted_scalar_after_byte_order_mark() {
    // A byte order mark before the first node does not make the quote
    // part of a plain scalar.
    let src = "\u{feff}\"k # x\": 1 # c\n";
    assert_eq!(squeeze(Lang::Yaml, src), "\u{feff}\"k # x\": 1\n");
}

#[test]
fn yaml_comment_between_kept_block_scalar_and_blank_line() {
    // With `|+` trailing blank lines belong to the scalar. Here the
    // comment ends it first, so `a` is "text\n". Dropping only the
    // comment line attaches the blank line and makes it "text\n\n".
    let src = "a: |+\n  text\n# c\n\nb: 1\n";
    let out = squeeze(Lang::Yaml, src);
    assert!(
        !out.contains("  text\n\n"),
        "blank line joined the block scalar:\n{out}"
    );
}

#[test]
fn cloud_config_and_schema_comments_stay() {
    let src = "#cloud-config\n# yaml-language-server: $schema=s.json\n# plain\na: 1\n#cloud-config\n";
    assert_eq!(
        yaml(src),
        "#cloud-config\n# yaml-language-server: $schema=s.json\na: 1\n"
    );
}

#[test]
fn block_scalar_indicator_on_its_own_line() {
    let src = "key:\n  |\n  text # x\nb: 1 # c\n";
    assert_eq!(yaml(src), "key:\n  |\n  text # x\nb: 1\n");
    let src = "a:\n  b: !!str\n    |\n    t # u\n";
    assert_eq!(yaml(src), src);
    let src = "-\n  |\n  n # o\n- x # c\n";
    assert_eq!(yaml(src), "-\n  |\n  n # o\n- x\n");
}

#[test]
fn root_block_scalar_holds_column_zero() {
    let src = "--- |\nfoo # bar\n# baz\n--- >\n x # y\n... # c\n";
    assert_eq!(yaml(src), "--- |\nfoo # bar\n# baz\n--- >\n x # y\n...\n");
}

#[test]
fn quote_continuing_a_plain_scalar_is_text() {
    let src = "a: b\n  \"c\ne: \"f # g\"\n";
    assert_eq!(yaml(src), src);
    let src = "f:\n  plain\n  \"q # r\ng: \"h # i\"\n- x\n  \"y # z\n";
    assert_eq!(yaml(src), "f:\n  plain\n  \"q\ng: \"h # i\"\n- x\n  \"y\n");
    let src = "h: &a\n  \"j # k\" # c\n";
    assert_eq!(yaml(src), "h: &a\n  \"j # k\"\n");
}

#[test]
fn quote_continuing_a_scalar_that_ends_in_a_bracket_or_dash() {
    // Each value is a plain scalar over two lines, so the quote on the
    // second line opens nothing and the real string below keeps its `#`.
    for end in ["a]", "a}", "a -"] {
        let src = format!("k: {end}\n  'c\nn: 'x # y'\n");
        assert_eq!(yaml(&src), src);
    }
    let src = "- -\n  'a # b'\n";
    assert_eq!(yaml(src), src);
}

#[test]
fn block_scalar_after_properties_on_its_own_line() {
    let src = "k:\n  &a |\n  x # y\nl:\n  !t &b >-\n  z # w\n";
    assert_eq!(yaml(src), src);
    let src = "--- &a |\nx # y\n--- !t |\nz # w\n";
    assert_eq!(yaml(src), src);
}

#[test]
fn block_scalar_after_explicit_value_indicator() {
    let src = "? a\n: |\n  c # d\n? b\n: >\n  e # f\n";
    assert_eq!(yaml(src), src);
}

#[test]
fn bracket_inside_a_plain_scalar_opens_no_flow() {
    let src = "k: a[\nm: b, 'c\nn: 'x # y'\n";
    assert_eq!(yaml(src), src);
    let src = "k: a{\nm: b, \"c\nn: \"x # y\"\n";
    assert_eq!(yaml(src), src);
    let src = "k: [a, [b, 'c # d']] # e\n";
    assert_eq!(yaml(src), "k: [a, [b, 'c # d']]\n");
}

#[test]
fn colon_needs_a_blank_before_a_quoted_value() {
    let src = "x: y:'z\nn: 'x # y'\n";
    assert_eq!(yaml(src), src);
    let src = "{\"a\":'b # c'} # d\n";
    assert_eq!(yaml(src), "{\"a\":'b # c'}\n");
}

#[test]
fn line_numbers_count_blank_lines_after_comments() {
    let numbered = Options {
        line_numbers: true,
        ..Options::default()
    };
    let src = "# c\n\na: 1\n# d\n\n\nb: 2\n";
    assert_eq!(squeeze_with(Lang::Yaml, src, numbered), "3|a: 1\n7|b: 2\n");
}
