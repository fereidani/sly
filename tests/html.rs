#![allow(missing_docs)]

mod common;

use common::{DOCS, attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

fn html(src: &str) -> String {
    squeeze(Lang::Html, src)
}

#[test]
fn text_and_tags_lose_indentation_and_comments() {
    let src = "<!DOCTYPE html>\n<html>\n  <body class=\"a\n      b\" data-x='a > b'>\n    <p>Hello<!-- x -->world,   friend</p>\n    <!-- gone -->\n  </body>\n</html>\n";
    assert_eq!(
        html(src),
        "<!DOCTYPE html>\n<html>\n<body class=\"a\n      b\" data-x='a > b'>\n<p>Helloworld, friend</p>\n</body>\n</html>\n"
    );
}

#[test]
fn spacing_elements_stay_exact() {
    let src = "<pre>\n  a   b\n    </pre>\n<textarea>  x  </textarea>\n<title> t  t </title>\n<xmp> <!-- not a comment --> </xmp>\n";
    assert_eq!(html(src), src);
}

#[test]
fn script_after_comment_opener_holds_its_inner_end_tag() {
    let src = "<script type=\"x\"><!-- <SCRIPT>  a  </script>  b --></script>  <p>  c</p>\n<script type=\"x\"><!-- </script>  <i>  d</i>\n";
    assert_eq!(
        html(src),
        "<script type=\"x\"><!-- <SCRIPT>  a  </script>  b --></script> <p> c</p>\n<script type=\"x\"><!-- </script> <i> d</i>\n"
    );
}

#[test]
fn scripts_and_styles_go_to_their_scanners() {
    let src = "<script type=\"module\">\n  // js\n  f(\n    1\n  );\n  const s = \"</div>\";\n</script>\n<style>\n  /* css */\n  .a  >  .b { color: red }\n</style>\n";
    assert_eq!(
        html(src),
        "<script type=\"module\">\nf(1);\nconst s = \"</div>\";\n</script>\n<style>\n.a > .b { color: red }\n</style>\n"
    );
    let src = "<script type=\"application/ld+json\">\n  { \"a\": 1 }\n</script>\n<script lang=\"ts\">\n  let a: number = 1; // c\n</script>\n";
    assert_eq!(
        html(src),
        "<script type=\"application/ld+json\">\n{ \"a\": 1 }\n</script>\n<script lang=\"ts\">\nlet a: number = 1;\n</script>\n"
    );
}

#[test]
fn unknown_script_types_stay_exact() {
    let src = "<script type=\"text/template\">\n  <div>  // x </div>\n</script>\n<style lang=\"stylus\">\n  // stylus\n</style>\n";
    assert_eq!(html(src), src);
}

#[test]
fn conditional_comments_and_includes_are_directives() {
    let src = "<!--[if IE]><p>old</p><![endif]-->\n<!--#include virtual=\"/h.html\" -->\n<!-- plain -->\n";
    assert_eq!(
        html(src),
        "<!--[if IE]><p>old</p><![endif]-->\n<!--#include virtual=\"/h.html\" -->\n"
    );
    let strip = Options {
        strip_directives: true,
        ..DOCS
    };
    assert_eq!(squeeze_with(Lang::Html, src, strip), "");
}

#[test]
fn script_html_like_comment_stays_a_comment() {
    assert_eq!(
        html("<script>\nf(a\n--> c\n)\n</script>\n"),
        "<script>\nf(a)\n</script>\n"
    );
}

#[test]
fn script_holding_comment_opener_stays_as_written() {
    // After `<!--`, comments decide which `</script>` ends the script.
    for src in [
        "<script>\nf(a\n<!-- c\n)\n</script>\n",
        "<script>\n<!--\ndocument.write('<script>x()</script>');\n//-->\n</script>\n<p>a</p>\n",
        "<script type=\"module\">\n<!--\ndocument.write('<script>x()</script>');\n-->\n</script>\n",
    ] {
        assert_eq!(html(src), src);
    }
}

#[test]
fn module_script_reads_comment_opener_as_code() {
    let src = "<script type=\"module\">\nlet c = a  <!--b\n</script>\n";
    assert_eq!(html(src), src);
    let src = "<script type=\"module\">\nlet c = a\n-->  b\n</script>\n";
    assert_eq!(
        html(src),
        "<script type=\"module\">\nlet c = a\n--> b\n</script>\n"
    );
}

#[test]
fn unclosed_constructs_are_anomalies() {
    for (src, want) in [
        ("<p>a<!-- open\n", Anomaly::UnterminatedComment),
        ("<a href=\"x>\n", Anomaly::UnterminatedLiteral),
    ] {
        let (outcome, out) = attempt(Lang::Html, src, Options::default());
        assert!(
            matches!(outcome, Outcome::Verbatim { anomaly, .. } if anomaly == want),
            "{src:?} gave {outcome:?}"
        );
        assert_eq!(out, src);
    }
}

#[test]
fn bodies_open_at_the_end_are_copied() {
    let src = "<p>  a</p>\n<pre>\n  x  \n";
    assert_eq!(html(src), "<p> a</p>\n<pre>\n  x  \n");
    let src = "<script>\n  f() // c\n";
    assert_eq!(html(src), src);
}

#[test]
fn css_keeps_urls_and_escapes() {
    let src = ".sm\\:flex , a { background: url(http://x/a.png) } /* c */\n.a\\31  b { content: \"/* no */\" }\n/*# sourceMappingURL=a.map */\n";
    assert_eq!(
        squeeze(Lang::Css, src),
        ".sm\\:flex , a { background: url(http://x/a.png) }\n.a\\31  b { content: \"/* no */\" }\n/*# sourceMappingURL=a.map */\n"
    );
    let src = "a {\n  color: rgb(\n    1,\n    2\n  );\n}\n";
    assert_eq!(squeeze(Lang::Css, src), "a {\ncolor: rgb(1, 2);\n}\n");
}

#[test]
fn css_comments_separate_only_tokens_that_would_merge() {
    let src = ".f/**/#g, .a/**/.b, h1/**/.x { a: 1/**/px 1/**/.5 u/**/+1 \"s\"/**/b }\n@media screen and/**/(color) { #/**/a { b: //**/* } }\n";
    assert_eq!(
        squeeze(Lang::Css, src),
        ".f#g, .a.b, h1.x { a: 1/**/px 1/**/.5 u/**/+1 \"s\"b }\n@media screen and/**/(color) { #/**/a { b: //**/* } }\n"
    );
    // A space would make `a b` a valid descendant selector, and nothing
    // would spell the `-->` and `<!--` tokens.
    let src = "a/*x*/b { c: d--/*x*/> e<!/*x*/-- }\n";
    assert_eq!(
        squeeze(Lang::Css, src),
        "a/**/b { c: d--/**/> e<!/**/-- }\n"
    );
}

#[test]
fn css_hex_escape_keeps_the_separator_after_it() {
    // The whitespace byte that ends a hex escape belongs to it, so the
    // descendant combinator after it must stay.
    for lang in [Lang::Css, Lang::Scss, Lang::Less] {
        assert_eq!(
            squeeze(lang, ".x\\31\n  .y{ c: d }\n"),
            ".x\\31\n .y{ c: d }\n"
        );
        assert_eq!(
            squeeze(lang, ".x\\31\n\n.y{ c: d }\n"),
            ".x\\31\n\n.y{ c: d }\n"
        );
        assert_eq!(
            squeeze(lang, ".x\\31\n.y{ c: d }\n"),
            ".x\\31\n.y{ c: d }\n"
        );
    }
    assert_eq!(squeeze(Lang::Css, "x\\31/*c*/y{}\n"), "x\\31/**/y{}\n");
    assert_eq!(squeeze(Lang::Scss, "x\\31/*c*/y{}\n"), "x\\31  y{}\n");
}

#[test]
fn css_url_spelled_with_escapes_keeps_its_body() {
    let src = "a{b:u\\72l(x/*y*/z) c:\\75 rl(x/*y*/z) d:\\55\\52\\4c(/*y*/)}\n";
    assert_eq!(squeeze(Lang::Css, src), src);
    assert_eq!(
        squeeze(Lang::Css, "a{b:x\\75rl(/*y*/)}\n"),
        "a{b:x\\75rl()}\n"
    );
}

#[test]
fn pre_bodies_end_at_their_own_end_tag() {
    let src = "<pre><span title=\"</pre>\">  e   f</span></pre>\n<pre><!-- </pre> -->  g   h</pre>\n<pre>a<pre>b</pre>  i   j</pre>\n<pre><textarea></pre></textarea>  k   l</pre>\n<pre><script>\"</pre>\"</script>  m   n</pre>\n<pre></listing>  s   t</pre>\n<listing>a<pre>b</listing>  i   j</pre>  x   y\n";
    assert_eq!(
        html(src),
        src.replace(
            "</listing>  i   j</pre>  x   y",
            "</listing> i j</pre> x y"
        )
    );
    // Inside a table cell `</pre>` may not count, so the rest stays.
    let src =
        "<pre><table><td></pre>  o   p</td></table></pre>\n<p>  q  </p>\n";
    assert_eq!(html(src), src);
}

#[test]
fn comments_cannot_create_character_references() {
    for (before, after) in [
        ("&am", "p;"),
        ("&", "lt;"),
        ("&#", "65;"),
        ("&#x4", "1;"),
        ("&copy", ";"),
    ] {
        let src = format!("<p>{before}<!-- note -->{after}</p>\n");
        let out = html(&src);
        assert_eq!(out, format!("<p>{before}<!---->{after}</p>\n"));
    }
    assert_eq!(html("a<!-- note -->b &amp;<!-- note -->c\n"), "ab &amp;c\n");
}

#[test]
fn comments_cannot_create_tags() {
    for (before, after) in [("a <", "b>c"), ("<", "/p>"), ("<", "!-- x")] {
        let src = format!("<p>{before}<!-- note -->{after}</p>\n");
        assert_eq!(html(&src), format!("<p>{before}<!---->{after}</p>\n"));
    }
    assert_eq!(html("<b><!-- note -->c</b>\n"), "<b>c</b>\n");
}
