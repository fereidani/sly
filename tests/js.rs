#![allow(missing_docs)]

mod common;

use common::{DOCS, TIGHT, attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

fn js(src: &str) -> String {
    squeeze(Lang::Js, src)
}

#[test]
fn strings_regexes_and_templates_hide_comment_markers() {
    let src = "const a = ''; const b = 'https://x.com'; // c\nconst q = /'/; const u = 'https://y'; // t\nconst re = /[/*]/;\nconst B = styled.div`url(//cdn/a.png) ${x /* } */}`;\n";
    assert_eq!(
        js(src),
        "const a = ''; const b = 'https://x.com';\nconst q = /'/; const u = 'https://y';\nconst re = /[/*]/;\nconst B = styled.div`url(//cdn/a.png) ${x }`;\n"
    );
}

#[test]
fn comment_spanning_lines_keeps_asi() {
    assert_eq!(
        js("function f() { return /*\n*/ 42 }\n"),
        "function f() { return\n42 }\n"
    );
    assert_eq!(
        js("function g() { return /* x */ 42 }\n"),
        "function g() { return 42 }\n"
    );
}

#[test]
fn regex_or_division_by_context() {
    let src = "if (a) /re/.test(b); x = (a + b) / 2 / c; // d\nfunction f() {}\n/x/.exec(y)\nz = {} / 2\n";
    assert_eq!(
        js(src),
        "if (a) /re/.test(b); x = (a + b) / 2 / c;\nfunction f() {}\n/x/.exec(y)\nz = {} / 2\n"
    );
}

#[test]
fn jsx_text_is_not_code() {
    let src = "const el = (\n  <p className=\"x\">\n    Docs at https://e.com // text\n    {/* gone */}\n  </p>\n);\n";
    assert_eq!(
        js(src),
        "const el = (<p className=\"x\">\nDocs at https://e.com // text\n{ }\n</p>);\n"
    );
}

#[test]
fn tsx_generics_are_not_jsx() {
    let src = "const id = <T,>(x: T) => x / 2; // c\nconst el = <A b={1} />;\n";
    assert_eq!(
        squeeze(Lang::Tsx, src),
        "const id = <T,>(x: T) => x / 2;\nconst el = <A b={1} />;\n"
    );
    assert_eq!(
        squeeze(Lang::Ts, "let y = <number>x / 2; // c\n"),
        "let y = <number>x / 2;\n"
    );
}

#[test]
fn typescript_directives_stay() {
    let src = "/// <reference path=\"a.d.ts\" />\n// @ts-expect-error\nlet x: number = y!; // plain\n";
    assert_eq!(
        squeeze(Lang::Ts, src),
        "/// <reference path=\"a.d.ts\" />\n// @ts-expect-error\nlet x: number = y!;\n"
    );
}

#[test]
fn line_separator_ends_a_line_comment() {
    assert_eq!(js("a(); // c\u{2028}b();\n"), "a();\nb();\n");
}

#[test]
fn unbalanced_brackets_copy_the_file() {
    let src = "f(a));\n";
    let (outcome, out) = attempt(Lang::Js, src, Options::default());
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::Unbalanced,
            ..
        }
    ));
    assert_eq!(out, src);
}

#[test]
fn hashbang_is_kept() {
    assert_eq!(
        js("#!/usr/bin/env node\n// x\nrun();\n"),
        "#!/usr/bin/env node\nrun();\n"
    );
}

#[test]
fn tsx_type_arguments_and_generic_function_types() {
    let src = "const a = <Field<Settings> label=\"x\" />; // c\nconst s: <X>(d: Dep<X>) => S = f;\nconst b = <G<A, (x: B) => C> />;\n";
    assert_eq!(
        squeeze(Lang::Tsx, src),
        "const a = <Field<Settings> label=\"x\" />;\nconst s: <X>(d: Dep<X>) => S = f;\nconst b = <G<A, (x: B) => C> />;\n"
    );
}

#[test]
fn shift_is_not_jsx() {
    let src = "const t = (1 << s) - 1; e |= i <<b; // c\n";
    assert_eq!(js(src), "const t = (1 << s) - 1; e |= i <<b;\n");
}

#[test]
fn flow_type_parameters_are_not_jsx() {
    let src = "const o = { run: <A, B: R>(x: A) => x, get: <T: R>(id) => id }; // c\nconst e = <svg:rect width=\"1\" />;\n";
    assert_eq!(
        js(src),
        "const o = { run: <A, B: R>(x: A) => x, get: <T: R>(id) => id };\nconst e = <svg:rect width=\"1\" />;\n"
    );
}

#[test]
fn js_negated_regex_statement_after_line_without_semicolon() {
    // A line break before `!` ends the previous statement, so `!/x'/`
    // negates a regex. The quote inside it opens no string, and the real
    // string keeps both of its spaces.
    let src = "const l = [s]\n!/x'/.test(l[0]) && f('a  b') // c\n";
    assert_eq!(
        squeeze(Lang::Js, src),
        "const l = [s]\n!/x'/.test(l[0]) && f('a  b')\n"
    );
}

#[test]
fn js_regex_after_of() {
    // `of` in a `for` head is followed by an expression, so `/"/g` is a
    // regex and the file must be compressed.
    let src = "for (const m of /\"/g[Symbol.matchAll](s)) f(m); // c\n";
    assert_eq!(
        squeeze(Lang::Js, src),
        "for (const m of /\"/g[Symbol.matchAll](s)) f(m);\n"
    );
}

#[test]
fn tsx_const_type_parameter_is_not_an_element() {
    // `<const T,>` declares a const type parameter of an arrow function.
    let src = "const f = <const T,>(x: T) => x; // c\n";
    assert_eq!(
        squeeze(Lang::Tsx, src),
        "const f = <const T,>(x: T) => x;\n"
    );
}

#[test]
fn tight_keeps_space_after_js_float_with_trailing_dot() {
    // `1. in o` is valid; `1.in` is a syntax error because an identifier
    // may not follow a numeric literal directly.
    let out = squeeze_with(Lang::Js, "var x = 1. in o;\n", TIGHT);
    assert!(out.contains("1. in"), "float merged with keyword:\n{out}");
}

#[test]
fn tsx_parenthesized_text_is_jsx() {
    // TypeScript reads `<b>(` in TSX as an element; only `<T,`, `<T =`
    // and `<T extends U` start type parameters, and `extends=` is an
    // attribute.
    let src = "const a = <b>(a  b)</b>;\nconst l = <label>(optional) Name, here</label>;\nconst e = <a extends=\"x\">p  q</a>;\nconst g = <T extends unknown>(x: T) => x / 2; // c\nconst f: <X>(d: X) => X = h;\n";
    let out = "const a = <b>(a  b)</b>;\nconst l = <label>(optional) Name, here</label>;\nconst e = <a extends=\"x\">p  q</a>;\nconst g = <T extends unknown>(x: T) => x / 2;\nconst f: <X>(d: X) => X = h;\n";
    assert_eq!(squeeze(Lang::Tsx, src), out);
    let tight = squeeze_with(Lang::Tsx, src, TIGHT);
    assert!(tight.contains("(optional) Name, here"), "{tight}");
}

#[test]
fn block_after_label_or_case_precedes_a_regex() {
    let src = "foo: {}\n/a  b/.test(s)\nswitch (x) { case 1: {}\n/c  d/.test(s) }\ny = a ? {} : {}\n/2/g\n";
    assert_eq!(js(src), src);
    let ts = "function f(): Array<number> {\nreturn []\n}\n/a  b/.test(s)\n";
    assert_eq!(squeeze(Lang::Ts, ts), ts);
}

#[test]
fn function_expression_body_precedes_a_division() {
    let src = "x = function(){} / 2 + \"a/  b\"\ny = async function(){}\n/2/g\nexport default function(){}\n/a  b/.test(s)\n{ function g(){}\n/c  d/.test(s) }\n";
    assert_eq!(js(src), src);
}

#[test]
fn unicode_spaces_separate_tokens() {
    let src =
        "function f(){ return\u{3000}/a  b/.test(s) }\nx = a\u{1680}/2/g\n";
    assert_eq!(
        js(src),
        "function f(){ return /a  b/.test(s) }\nx = a /2/g\n"
    );
}

#[test]
fn html_like_comments_in_scripts() {
    let src = "f(a\n--> c\n)\nx = 1 <!-- y  /*\nz = 2 // */\n  /* q */ --> d\nb --> e\n";
    assert_eq!(js(src), "f(a)\nx = 1\nz = 2\nb --> e\n");
    // TypeScript has no such comments.
    assert_eq!(squeeze(Lang::Ts, "a = b <!--c\n"), "a = b <!--c\n");
}

#[test]
fn toolchain_comments_are_directives() {
    let src = "/*! keep */\nconst a = /*#__PURE__*/ f()\n// eslint-disable-next-line\nimport(/* webpackChunkName: \"x\" */ \"y\")\n/* global $ */\n// global note\n//# sourceMappingURL=a.map\n";
    assert_eq!(
        js(src),
        "const a = /*#__PURE__*/ f()\n// eslint-disable-next-line\nimport(/* webpackChunkName: \"x\" */ \"y\")\n/* global $ */\n//# sourceMappingURL=a.map\n"
    );
    let strip = Options {
        strip_directives: true,
        ..Options::default()
    };
    assert_eq!(
        squeeze_with(Lang::Js, src, strip),
        "const a = f()\nimport( \"y\")\n"
    );
}

#[test]
fn return_type_keyword_precedes_a_block() {
    let src = "function f(): void {\n}\n/'/.test(s) && g('a  b')\nclass A { m(): void {\n}\n}\nconst h = (x: number): number => {\nreturn x\n}\n/a  b/.test(s)\n";
    assert_eq!(squeeze(Lang::Ts, src), src);
}

#[test]
fn flow_type_arguments_precede_a_block() {
    let src = "class A<T> {\n}\n/a  b/.test(s)\nfunction f(): Promise<T> {\n}\n/c  d/.test(s)\n";
    assert_eq!(js(src), src);
}

#[test]
fn tsx_function_type_needs_a_member_colon() {
    let src = "const a = <b>(x) =>  y</b>;\nconst c = x ? <i>(z) =>  w</i> : 0;\ninterface I { f: <T>(x: T) => T }\nlet g: <T>(x: T) => T = h;\ntype F = <T>(x: T) => T;\n";
    assert_eq!(squeeze(Lang::Tsx, src), src);
}

#[test]
fn spaced_tag_opens_jsx() {
    let src = "const e = < div>a  b</div>;\n";
    assert_eq!(squeeze(Lang::Tsx, src), src);
    assert_eq!(js(src), src);
}

#[test]
fn async_before_function_across_comments_and_spaces() {
    let src = "var x = async /**/ function () {} / n, s = '/', t = 'x  y';\nvar y = async\u{a0}function () {} / n, u = 'p  q';\n";
    assert_eq!(
        js(src),
        "var x = async function () {} / n, s = '/', t = 'x  y';\nvar y = async function () {} / n, u = 'p  q';\n"
    );
}

#[test]
fn regex_starts_a_statement_after_a_type_or_declaration() {
    let src = "type T = {a: 1}\n/a  b/.test(s)\nlet v: {a: number} | undefined\n/c  d/.test(s)\nlet w: Map<string, number>\n/e  f/.test(s)\ntype U<X = 1> = {b: X}\n/g  h/.test(s)\nlet z: number = 3\n/ 2 / 1\n";
    assert_eq!(squeeze(Lang::Ts, src), src);
    let src = "import {a} from \"b\"\n/a  b/.test(s)\nimport \"c\"\n/c  d/.test(s)\nexport * from \"d\"\n/e  f/.test(s)\nfunction g() {\nreturn\n{\n}\n/g  h/.test(s)\n}\n";
    assert_eq!(js(src), src);
}

#[test]
fn modules_read_html_comment_markers_as_code() {
    let src = "let c = a <!--b\nf(c)\n";
    assert_eq!(squeeze(Lang::JsModule, src), src);
    assert_eq!(js(src), "let c = a\nf(c)\n");
    // A script that may be a module is copied rather than guessed at.
    let src =
        "export let a = 1, b = 2;\nconst c = a <!--b\nconsole.log(c, b);\n";
    let (outcome, out) = attempt(Lang::Js, src, Options::default());
    assert!(
        matches!(
            outcome,
            Outcome::Verbatim {
                anomaly: Anomaly::AmbiguousComment,
                ..
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(out, src);
    assert_eq!(Lang::from_extension("mjs"), Some(Lang::JsModule));
}

#[test]
fn parenthesized_case_colon_starts_no_type() {
    let src = "switch(x){case(1):a / c / d;break;case f(2):{ a / c / d }\ncase 3: b / c / d}\nq = a / c / d;\n";
    let out = "switch(x){case(1):a/c/d;break;case f(2):{a/c/d}\ncase 3:b/c/d}\nq=a/c/d;\n";
    for lang in [Lang::Js, Lang::JsModule, Lang::Ts, Lang::Tsx] {
        assert_eq!(squeeze_with(lang, src, TIGHT), out, "{lang:?}");
    }
    let ts = "class A { case: number = 1 / 2 / 3 }\nconst f = (a): T => a / 2 / 3;\n";
    assert_eq!(
        squeeze_with(Lang::Ts, ts, TIGHT),
        "class A{case:number=1/2/3}\nconst f=(a):T=>a/2/3;\n"
    );
}

#[test]
fn of_as_and_satisfies_are_names_outside_their_syntax() {
    let src = "q = 1; of / 2; // c\nfor (let i = of / 2; i < 1; i++) {} // d\n";
    assert_eq!(
        squeeze(Lang::Js, src),
        "q = 1; of / 2;\nfor (let i = of / 2; i < 1; i++) {}\n"
    );
    assert_eq!(
        squeeze_with(Lang::Js, "q = 1; of / 2; // c\n", TIGHT),
        "q=1;of/2;\n"
    );
    let src =
        "x = 1; as / 2; // c\nsatisfies / 2 // d\ny = z as {a: 1}; // e\n";
    assert_eq!(
        squeeze(Lang::Ts, src),
        "x = 1; as / 2;\nsatisfies / 2\ny = z as {a: 1};\n"
    );
    let src = "for (const {a} of /x/g[Symbol.matchAll](s)) f(a); // c\n";
    assert_eq!(
        squeeze(Lang::Js, src),
        "for (const {a} of /x/g[Symbol.matchAll](s)) f(a);\n"
    );
}

#[test]
fn block_documentation_follows_the_shared_rule() {
    // `/*!` banners are documentation; `/***` separators are not.
    let src = "/******/\nvar a = 1;\n/*! MIT */\nvar b = 2;\n/** doc */\nfunction f() {}\n";
    assert_eq!(
        squeeze_with(Lang::Js, src, DOCS),
        "var a = 1;\n/*! MIT */\nvar b = 2;\n/** doc */\nfunction f() {}\n"
    );
}

#[test]
fn for_await_of_can_start_with_a_regex() {
    for lang in [Lang::Js, Lang::JsModule, Lang::Ts, Lang::Tsx] {
        let src = "async function f() { for await (const x of /a  b/.exec('a  b')) log(x) }\n";
        assert_eq!(squeeze(lang, src), src);
        let src = "for /* loop */ await\n(const x of /a  b/g.exec(s)) f(x)\n";
        assert!(squeeze_with(lang, src, TIGHT).contains("/a  b/g"));
        let src = "async function g() { return await /x  y/.test(s) }\n";
        assert_eq!(squeeze(lang, src), src);
    }
}
