#![allow(missing_docs)]

mod common;

use common::{DOCS, attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

#[test]
fn scss_drops_line_comments_but_not_in_custom_properties() {
    let src = "/// doc\n.a { // c\n  --u: http://x // y;\n  b: url(http://a/b) \"s // z#{$x}\" ;\n  .b/**/.c { d: e } }\n";
    assert_eq!(
        squeeze(Lang::Scss, src),
        ".a {\n--u: http://x // y;\nb: url(http://a/b) \"s // z#{$x}\" ;\n.b .c { d: e } }\n"
    );
    assert!(squeeze_with(Lang::Scss, src, DOCS).starts_with("/// doc\n"));
}

#[test]
fn scss_custom_property_with_interpolated_name_keeps_its_value() {
    let src = "a {\n--a-#{$p}: a // b\n;--a#{$p}b: c // d\n}\n";
    assert_eq!(
        squeeze(Lang::Scss, src),
        "a {\n--a-#{$p}: a // b\n;--a#{$p}b: c // d\n}\n"
    );
}

#[test]
fn scss_comments_read_as_spaces_except_before_signs() {
    let src = ".a/**/.b { c: 1/*x*/-2 #{$x}/**/px $x/**/+$x; }\n";
    assert_eq!(
        squeeze(Lang::Scss, src),
        ".a .b { c: 1/**/-2 #{$x} px $x/**/+$x; }\n"
    );
}

#[test]
fn less_comments_vanish_except_between_tokens_that_would_merge() {
    let src = ".f/**/#g { c: 1/*x*/-2 @x/**/-@x a/**/b f/**/(1); }\n";
    assert_eq!(
        squeeze(Lang::Less, src),
        ".f#g { c: 1/**/-2 @x/**/-@x a/**/b f/**/(1); }\n"
    );
    // A space would join `.a` and `b` with a descendant combinator, and
    // after a sign it would make an operator of a negative number.
    assert_eq!(
        squeeze(Lang::Less, ".a/*x*/b{ c: d }\n"),
        ".a/**/b{ c: d }\n"
    );
    assert_eq!(
        squeeze(Lang::Less, "a{b:(1px -/*x*/2px)}\n"),
        "a{b:(1px -/**/2px)}\n"
    );
}

#[test]
fn less_keeps_custom_properties_and_javascript() {
    let src = ".a { // c\n  --u: a // b\n;\n  @v: `\"js  x\"`;\n  b: url(//cdn/x.png); }\n";
    assert_eq!(
        squeeze(Lang::Less, src),
        ".a {\n--u: a // b\n;\n@v: `\"js  x\"`;\nb: url(//cdn/x.png); }\n"
    );
}

#[test]
fn vue_templates_compress_and_mustaches_stay() {
    let src = "<template>\n  <p>  {{ a  }}  <b>x</b>\n    <template v-if=\"y\"><i/></template>\n  </p>\n</template>\n<docs>\n  # keep   me\n</docs>\n";
    assert_eq!(
        squeeze(Lang::Vue, src),
        "<template>\n<p> {{ a  }} <b>x</b>\n<template v-if=\"y\"><i/></template>\n</p>\n</template>\n<docs>\n  # keep   me\n</docs>\n"
    );
}

#[test]
fn vue_blocks_use_their_lang() {
    let src = "<template lang=\"pug\">\ndiv\n  p   hi\n</template>\n<script>\nexport default {} // x\n</script>\n<style lang=\"scss\">\n.a { // c\n  b: c; }\n</style>\n";
    assert_eq!(
        squeeze(Lang::Vue, src),
        "<template lang=\"pug\">\ndiv\n  p   hi\n</template>\n<script>\nexport default {}\n</script>\n<style lang=\"scss\">\n.a {\nb: c; }\n</style>\n"
    );
}

#[test]
fn svelte_expressions_stay_as_written() {
    let src = "<script>\n  let a = 1; // x\n</script>\n<p title=\"a {b ? \"}\" : `${c}`} d\"  on:click={() => a /  2}>\n  {#each   xs as x}  {x.replace(/}/g, \"\")}  {/each}\n</p>\n";
    assert_eq!(
        squeeze(Lang::Svelte, src),
        "<script>\nlet a = 1;\n</script>\n<p title=\"a {b ? \"}\" : `${c}`} d\" on:click={() => a /  2}>\n{#each   xs as x} {x.replace(/}/g, \"\")} {/each}\n</p>\n"
    );
}

#[test]
fn component_expressions_do_not_end_exact_bodies() {
    let src = "<pre>{\"</pre>\"}  x  </pre>  <p>{f(() => { return /}/ }, \"a  b\")}</p>\n";
    assert_eq!(
        squeeze(Lang::Svelte, src),
        "<pre>{\"</pre>\"}  x  </pre> <p>{f(() => { return /}/ }, \"a  b\")}</p>\n"
    );
    let src = "<template><textarea>{{ \"</textarea>\" }}  x  </textarea>  <b>y</b></template>\n<i18n>{{ \"</i18n>\n";
    assert_eq!(
        squeeze(Lang::Vue, src),
        "<template><textarea>{{ \"</textarea>\" }}  x  </textarea> <b>y</b></template>\n<i18n>{{ \"</i18n>\n"
    );
}

#[test]
fn svelte_compiler_comments_stay() {
    let src = "<!-- svelte-ignore a11y_missing_attribute -->\n<a>x</a>\n<!-- @component\n  Docs\n-->\n";
    assert_eq!(
        squeeze(Lang::Svelte, src),
        "<!-- svelte-ignore a11y_missing_attribute -->\n<a>x</a>\n"
    );
    assert!(
        squeeze_with(Lang::Svelte, src, DOCS)
            .ends_with("<!-- @component\nDocs\n-->\n")
    );
}

#[test]
fn unclosed_svelte_expression_is_an_anomaly() {
    let (outcome, out) =
        attempt(Lang::Svelte, "<p>{a</p>\n", Options::default());
    assert!(
        matches!(
            outcome,
            Outcome::Verbatim {
                anomaly: Anomaly::Unclosed,
                ..
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(out, "<p>{a</p>\n");
}

#[test]
fn svelte_tag_expressions_may_start_with_a_regex() {
    let src = "{#if /}  x/.test(s)}\n  <p>yes</p>\n{:else if /}  z/.test(s)}b{/if}\n<p>{@html /}  x/.source}</p>\n{#key /}  y/.source}<p>k</p>{/key}\n{#each /}  w/.exec(s) as m}{m}{/each}\n";
    assert_eq!(
        squeeze(Lang::Svelte, src),
        "{#if /}  x/.test(s)}\n<p>yes</p>\n{:else if /}  z/.test(s)}b{/if}\n<p>{@html /}  x/.source}</p>\n{#key /}  y/.source}<p>k</p>{/key}\n{#each /}  w/.exec(s) as m}{m}{/each}\n"
    );
}

#[test]
fn svelte_division_after_template_or_postfix_operator() {
    let src = "<p>{`a` / n + '/}  x'}</p>\n<p>{i++ / n + '/}  y'}</p>\n<p>{i-- / n + '/}  z'}</p>\n<p>{key / n + '/}  k'}</p>\n";
    assert_eq!(squeeze(Lang::Svelte, src), src);
}

#[test]
fn component_pre_bodies_end_at_their_own_end_tag() {
    let src = "<pre><span title=\"</pre>\">  e   f</span></pre>\n<pre><!-- </pre> -->  g   h</pre>\n<pre>a<pre>b</pre>  i   j</pre>\n<pre><b title={\"</pre>\"}>  c   d</b></pre>\n<pre><b title=\"{\"</pre>\"}\">  m   n</b></pre>\n<p>  q   r  </p>\n";
    let out = src.replace("<p>  q   r  </p>", "<p> q r </p>");
    assert_eq!(squeeze(Lang::Svelte, src), out);
    let src = "<template>\n<pre><span title=\"</pre>\">  e   f</span></pre>\n<pre>{{ \"</pre>\" }}  a   b</pre>\n<pre><textarea>  </pre>  </textarea>  k   l</pre>\n<p>  q   r  </p>\n</template>\n";
    let out = src.replace("<p>  q   r  </p>", "<p> q r </p>");
    assert_eq!(squeeze(Lang::Vue, src), out);
}

#[test]
fn component_scripts_keep_html_comment_markers() {
    // Vue's script is a module; a Svelte one may also sit in markup.
    let src = "<script>\nlet c = a  <!--b\n</script>\n";
    assert_eq!(
        squeeze(Lang::Vue, src),
        "<script>\nlet c = a <!--b\n</script>\n"
    );
    assert_eq!(squeeze(Lang::Svelte, src), src);
}

#[test]
fn scss_interpolation_reads_comments() {
    let src = "a { b: \"s#{$x /* } \" */}\"; c: \"t#{$y // z\n}\"; } // d\n";
    assert_eq!(
        squeeze(Lang::Scss, src),
        "a { b: \"s#{$x /* } \" */}\"; c: \"t#{$y // z\n}\"; }\n"
    );
}

#[test]
fn svelte_string_continued_across_crlf() {
    // A backslash before CRLF continues the string onto the next line.
    let src = "<p>{\"a\\\r\nb\"}</p>\n";
    assert_eq!(squeeze(Lang::Svelte, src), src);
}

#[test]
fn self_closing_slash_ends_an_attribute_name() {
    // `<textarea readonly/>` closes the element in Vue and Svelte, and
    // Svelte ends an unquoted value at `/>` too.
    let src =
        "<template>\n<textarea readonly/>\n<!-- c -->\n<p>x</p>\n</template>\n";
    assert_eq!(
        squeeze(Lang::Vue, src),
        "<template>\n<textarea readonly/>\n<p>x</p>\n</template>\n"
    );
    let src = "<textarea value=a/>\n<!-- c -->\n<p>x</p>\n";
    assert_eq!(
        squeeze(Lang::Svelte, src),
        "<textarea value=a/>\n<p>x</p>\n"
    );
}

#[test]
fn declarations_inside_pre_end_at_their_closing_bracket() {
    let src =
        "<template>\n<pre>a <!x> b</pre>\n<!-- c -->\n<p>y</p>\n</template>\n";
    assert_eq!(
        squeeze(Lang::Vue, src),
        "<template>\n<pre>a <!x> b</pre>\n<p>y</p>\n</template>\n"
    );
    let src = "<pre>a <?x> b</pre>\n<!-- c -->\n<p>y</p>\n";
    assert_eq!(
        squeeze(Lang::Svelte, src),
        "<pre>a <?x> b</pre>\n<p>y</p>\n"
    );
}

#[test]
fn linter_and_formatter_comments_are_directives() {
    let src = "<!-- prettier-ignore -->\n<p>x</p>\n<!-- eslint-disable-next-line -->\n<p>y</p>\n<!-- biome-ignore lint: z -->\n<!-- plain -->\n";
    let want = "<!-- prettier-ignore -->\n<p>x</p>\n<!-- eslint-disable-next-line -->\n<p>y</p>\n<!-- biome-ignore lint: z -->\n";
    for lang in [Lang::Html, Lang::Vue, Lang::Svelte] {
        assert_eq!(squeeze(lang, src), want, "{lang:?}");
    }
}
