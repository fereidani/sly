#![allow(missing_docs)]

mod common;

use common::{attempt, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome, frame::Format};

const NUMBERED: Options = Options {
    keep_docs: false,
    strip_directives: false,
    line_numbers: true,
    tight: false,
};

#[test]
fn line_numbers_refer_to_the_input() {
    let src = "// header\n\nfn a() {\n    let s = \"x\ny\";\n    /* two\n       lines */ b();\n}\n";
    assert_eq!(
        squeeze_with(Lang::Rust, src, NUMBERED),
        "3|fn a() {\n4|let s = \"x\ny\";\n7|b();\n8|}\n"
    );
}

#[test]
fn line_numbers_with_python_indentation() {
    let src = "if x:\n    # c\n    y()\n";
    assert_eq!(
        squeeze_with(Lang::Python, src, NUMBERED),
        "1|if x:\n3| y()\n"
    );
}

#[test]
fn verbatim_fallback_is_numbered_too() {
    let (outcome, out) = attempt(Lang::Go, "a\n/* open\n", NUMBERED);
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::UnterminatedComment,
            ..
        }
    ));
    assert_eq!(out, "1|a\n2|/* open\n");
    // A lone CR starts a line where the language reads it as a break.
    let src = "x = 1\r! c\ry = 2\r";
    let (_, out) = attempt(Lang::Fortran, src, NUMBERED);
    assert_eq!(out, "1|x = 1\r2|! c\r3|y = 2\r\n");
    let (_, out) = attempt(Lang::Go, "a\r\nb\rc /*\n", NUMBERED);
    assert_eq!(out, "1|a\r\n2|b\rc /*\n");
}

#[test]
fn byte_order_marks_are_kept() {
    let mut out = Vec::new();
    sly::compress(
        Lang::Go,
        b"\xEF\xBB\xBFpackage p // c\n",
        &Options::default(),
        &mut out,
    );
    assert_eq!(out, b"\xEF\xBB\xBFpackage p\n");
}

#[test]
fn numbered_verbatim_copy_keeps_blank_lines() {
    // A file the scanner gives up on is copied unchanged. With line
    // numbers the copy must still hold all three input lines; a blank
    // line may be inside a multi-line string.
    let numbered = Options {
        line_numbers: true,
        ..Options::default()
    };
    let (_, out) = attempt(Lang::Go, "a\n\n/* open\n", numbered);
    assert_eq!(out.matches('\n').count(), 3, "line lost:\n{out}");
}

#[test]
fn unterminated_yaml_is_distinct_inside_a_plain_pack() {
    let mut out = Vec::new();
    Format::Plain.wrap("a.yaml", Lang::Yaml, b"x: |\n  hi", &mut out);
    Format::Plain.wrap("b.yaml", Lang::Yaml, b"x: |\n  hi\n", &mut out);
    Format::Plain.wrap("c.c", Lang::C, b"int x;", &mut out);
    assert_eq!(
        out,
        b"==> a.yaml <==\nx: |\n  hi\n\\ No newline at end of file\n==> b.yaml <==\nx: |\n  hi\n==> c.c <==\nint x;\n"
    );
}

#[test]
fn xml_frame_header_has_only_a_path_attribute() {
    use sly::frame::opens_frame;
    assert!(opens_frame(b"<file2 path=\"foo&quot;bar\">\n"));
    assert!(!opens_frame(b"<file path=\"x\" mode=\"read\">\n"));
}

#[test]
fn xml_frame_is_not_closed_by_file_content() {
    // A file holding a line `</file>` must not end its own block: the
    // closing line may appear only once, as the Markdown fence already
    // guarantees for backticks.
    let body = b"s = \"\"\"\n</file>\n\"\"\"\n";
    let mut out = Vec::new();
    Format::Xml.wrap("a.py", Lang::Python, body, &mut out);
    let closers = out
        .split(|&b| b == b'\n')
        .filter(|line| *line == b"</file>")
        .count();
    assert_eq!(closers, 1, "content closes the frame");
    let body = b"</file></file1></file3></file02>\n";
    let mut out = Vec::new();
    Format::Xml.wrap("a.rs", Lang::Rust, body, &mut out);
    assert!(out.starts_with(b"<file2 path="), "{out:?}");
    assert!(out.ends_with(b"\n</file2>\n"), "{out:?}");
}

#[test]
fn lone_carriage_returns_count_as_lines() {
    let src = "a = 1 # x\rb = 2\rd = '''s\rt'''\rc\r";
    let out = squeeze_with(Lang::Python, src, NUMBERED);
    assert_eq!(out, "1|a = 1\n2|b = 2\n3|d = '''s\rt'''\n5|c\n");
    let out = squeeze_with(Lang::C, "/* x\ry */\rint a;\r", NUMBERED);
    assert_eq!(out, "3|int a;\n");
    // Go reads a lone CR as whitespace, so it stays on line 1.
    let out = squeeze_with(Lang::Go, "/* x\ry */ var a\n", NUMBERED);
    assert_eq!(out, "1|var a\n");
}

#[test]
fn control_characters_in_paths_cannot_fake_a_header() {
    for (format, header) in [
        (Format::Plain, "==> a\\n==> b <==\\nc.rs <==\n"),
        (Format::Markdown, "## a\\n==> b <==\\nc.rs\n"),
        (Format::Xml, "<file path=\"a\\n==&gt; b &lt;==\\nc.rs\">\n"),
    ] {
        let mut out = Vec::new();
        format.wrap("a\n==> b <==\nc.rs", Lang::Rust, b"x\n", &mut out);
        let out = String::from_utf8(out).unwrap_or_default();
        assert!(out.starts_with(header), "{out}");
    }
}
