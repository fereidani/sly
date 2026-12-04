//! Lexical tables for the languages the table scanner handles.

use super::{BASE, Block, Escape, Interp, Layout, Line, Nesting, Str, Table};
use crate::{
    bytes::{leading, strip_word},
    cursor::{BOM, is_word_byte, is_word_start},
    emit::{Gap, Kind},
    scan::{Anomaly, is_doc_comment},
};

const SLASHES: Line = Line {
    marker: b"//",
    symbol_run: false,
};
const HASH: Line = Line {
    marker: b"#",
    symbol_run: false,
};
const DASHES: Line = Line {
    marker: b"--",
    symbol_run: false,
};
const C_BLOCK: Block = Block {
    open: b"/*",
    close: b"*/",
    nesting: Nesting::Flat,
};
const C_NESTED: Block = Block {
    nesting: Nesting::Nested,
    ..C_BLOCK
};

/// A single-line string with backslash escapes.
const fn quoted(q: &'static [u8]) -> Str {
    Str {
        open: q,
        close: q,
        escape: Escape::Backslash,
        multiline: false,
        interp: &[],
        after_word: true,
        not_after: &[],
        greedy: false,
        counted: false,
        line_closer: false,
        gaps: false,
        guard: |_| true,
    }
}

/// A single-line string without escapes.
const fn raw(open: &'static [u8], close: &'static [u8]) -> Str {
    Str {
        open,
        close,
        escape: Escape::None,
        ..quoted(b"\"")
    }
}

/// A character literal, which never directly follows an identifier.
const fn char_literal() -> Str {
    Str {
        after_word: false,
        ..quoted(b"'")
    }
}

/// A character literal in a language where `'` before a name that does
/// not form one quotes the name, as in Haskell `'map` or `'A` and Scala 2
/// `'sym`.
const fn char_or_name() -> Str {
    Str {
        guard: |rest| !name_quote(rest),
        ..char_literal()
    }
}

/// True if `rest` starts with a `'` before a name that is not a character
/// literal such as `'x'`.
fn name_quote(rest: &[u8]) -> bool {
    let Some(c) = rest.strip_prefix(b"'").and_then(super::char_at) else {
        return false;
    };
    (c.is_alphabetic() || c == '_')
        && rest.get(1 + c.len_utf8()) != Some(&b'\'')
}

/// A string that may span lines.
const fn multiline(
    open: &'static [u8],
    close: &'static [u8],
    escape: Escape,
) -> Str {
    Str {
        open,
        close,
        escape,
        multiline: true,
        ..quoted(b"\"")
    }
}

const fn with_interp(s: Str, interp: &'static [Interp]) -> Str {
    Str { interp, ..s }
}

const fn greedy(s: Str) -> Str {
    Str { greedy: true, ..s }
}

/// A heredoc, closed only by quotes that start a line.
const fn heredoc(s: Str) -> Str {
    Str {
        line_closer: true,
        ..s
    }
}

/// A string whose opening quote run may be longer, closed by a run of
/// the same length.
const fn counted(s: Str) -> Str {
    Str { counted: true, ..s }
}

const DOLLAR_BRACE: &[Interp] = &[Interp::hole(b"${")];
const HASH_BRACE: &[Interp] = &[Interp::hole(b"#{")];

/// Documentation if `doc`, else a plain comment.
const fn doc_if(doc: bool) -> Kind {
    if doc { Kind::Doc } else { Kind::Plain }
}

/// `///`, `//!`, `/**` and `/*!` documentation, as in Doxygen-style
/// languages.
fn slash_doc(text: &[u8]) -> Kind {
    doc_if(is_doc_comment(text))
}

/// C-style comments with Doxygen-style documentation.
const C_STYLE: Table = Table {
    line: &[SLASHES],
    block: &[C_BLOCK],
    kind: slash_doc,
    ..BASE
};

/// [`C_STYLE`] with nesting block comments.
const C_STYLE_NESTED: Table = Table {
    block: &[C_NESTED],
    ..C_STYLE
};

/// Java turns unicode escapes into characters before lexing, so a comment
/// holding `\u000a` ends early and the rest of its line is code, and one
/// holding `\u002a/` ends at it. Such a comment stays as written.
fn java_unicode_escape(text: &[u8]) -> bool {
    text.windows(2).enumerate().any(|(i, w)| {
        let tail = text.get(i + 1..).unwrap_or_default();
        let digits = tail
            .iter()
            .skip_while(|&&b| b == b'u')
            .take(4)
            .map(u8::to_ascii_lowercase);
        w == b"\\u"
            && [b"000a", b"000d", b"002a", b"002f"]
                .iter()
                .any(|want| digits.clone().eq(want.iter().copied()))
    })
}

pub const JAVA: Table = Table {
    strings: &[
        multiline(b"\"\"\"", b"\"\"\"", Escape::Backslash),
        quoted(b"\""),
        char_literal(),
    ],
    unicode_escapes: true,
    keep: java_unicode_escape,
    ..C_STYLE
};

/// A C# hole, which a format string after a `:` may end.
const CS_HOLE: &[Interp] = &[Interp {
    format: true,
    ..Interp::hole(b"{")
}];

pub const CSHARP: Table = Table {
    strings: &[
        counted(multiline(b"$$\"\"\"", b"\"\"\"", Escape::None)),
        counted(multiline(b"$\"\"\"", b"\"\"\"", Escape::None)),
        counted(multiline(b"\"\"\"", b"\"\"\"", Escape::None)),
        with_interp(multiline(b"$@\"", b"\"", Escape::Doubled), CS_HOLE),
        with_interp(multiline(b"@$\"", b"\"", Escape::Doubled), CS_HOLE),
        with_interp(
            Str {
                close: b"\"",
                ..quoted(b"$\"")
            },
            CS_HOLE,
        ),
        multiline(b"@\"", b"\"", Escape::Doubled),
        quoted(b"\""),
        char_literal(),
    ],
    directives: true,
    ..C_STYLE
};

pub const KOTLIN: Table = Table {
    strings: &[
        greedy(with_interp(
            multiline(b"\"\"\"", b"\"\"\"", Escape::None),
            DOLLAR_BRACE,
        )),
        with_interp(quoted(b"\""), DOLLAR_BRACE),
        char_literal(),
    ],
    ..C_STYLE_NESTED
};

const SWIFT_HOLE: &[Interp] = &[Interp::hole(b"\\(")];

/// Swift documentation, plus the `SwiftPM` manifest's tools version and
/// `SwiftLint` switches.
fn swift_kind(text: &[u8]) -> Kind {
    let body = text.get(2..).unwrap_or_default().trim_ascii_start();
    if text.starts_with(b"//")
        && (body.starts_with(b"swift-tools-version")
            || body.starts_with(b"swiftlint:"))
    {
        Kind::Directive
    } else {
        slash_doc(text)
    }
}

pub const SWIFT: Table = Table {
    strings: &[
        with_interp(
            multiline(b"\"\"\"", b"\"\"\"", Escape::Backslash),
            SWIFT_HOLE,
        ),
        with_interp(quoted(b"\""), SWIFT_HOLE),
    ],
    raw_hash: true,
    regex: true,
    operator_words: &[
        b"return", b"case", b"in", b"where", b"if", b"guard", b"while",
        b"throw", b"try", b"await", b"else", b"switch", b"repeat",
    ],
    directives: true,
    kind: swift_kind,
    ..C_STYLE_NESTED
};

/// Scala documentation, plus scala-cli `//> using` directives.
fn scala_kind(text: &[u8]) -> Kind {
    if text.starts_with(b"//> using") {
        Kind::Directive
    } else {
        slash_doc(text)
    }
}

pub const SCALA: Table = Table {
    strings: &[
        greedy(with_interp(
            multiline(b"\"\"\"", b"\"\"\"", Escape::None),
            DOLLAR_BRACE,
        )),
        with_interp(quoted(b"\""), DOLLAR_BRACE),
        char_or_name(),
    ],
    layout: Layout::Indented,
    xml: true,
    kind: scala_kind,
    ..C_STYLE_NESTED
};

pub const DART: Table = Table {
    strings: &[
        multiline(b"r'''", b"'''", Escape::None),
        multiline(b"r\"\"\"", b"\"\"\"", Escape::None),
        raw(b"r'", b"'"),
        raw(b"r\"", b"\""),
        with_interp(multiline(b"'''", b"'''", Escape::Backslash), DOLLAR_BRACE),
        with_interp(
            multiline(b"\"\"\"", b"\"\"\"", Escape::Backslash),
            DOLLAR_BRACE,
        ),
        with_interp(quoted(b"'"), DOLLAR_BRACE),
        with_interp(quoted(b"\""), DOLLAR_BRACE),
    ],
    ..C_STYLE_NESTED
};

pub const SOLIDITY: Table = Table {
    strings: &[quoted(b"\""), quoted(b"'")],
    ..C_STYLE
};

/// Lua and Luau. A `\z` escape skips the line break after it, so a short
/// string may continue on the next line. Luau adds backquoted strings
/// with `{...}` code, which Lua never reads outside a comment or string.
pub const LUA: Table = Table {
    line: &[DASHES],
    strings: &[
        multiline(b"\"", b"\"", Escape::Backslash),
        multiline(b"'", b"'", Escape::Backslash),
        with_interp(
            multiline(b"`", b"`", Escape::Backslash),
            &[Interp::hole(b"{")],
        ),
    ],
    long_bracket: true,
    kind: lua_kind,
    ..BASE
};

/// `---` documentation, and Luau's `--!strict` and similar modes.
fn lua_kind(text: &[u8]) -> Kind {
    if text.starts_with(b"--!") {
        Kind::Directive
    } else {
        doc_if(text.starts_with(b"---"))
    }
}

pub const ZIG: Table = Table {
    line: &[SLASHES],
    strings: &[quoted(b"\""), char_literal()],
    line_literal: Some(b"\\\\"),
    kind: slash_doc,
    ..BASE
};

/// MySQL runs `/*!...*/` as code, and MySQL and Oracle read optimizer
/// hints from `/*+...*/` and `--+`.
fn sql_hint(text: &[u8]) -> bool {
    [b"/*!".as_slice(), b"/*+", b"--+"]
        .iter()
        .any(|p| text.starts_with(p))
}

/// Line comments that MySQL and other dialects read differently. MySQL
/// reads `#` as a comment, which is an operator in PostgreSQL and starts
/// a temporary table name in T-SQL, and needs whitespace or a control
/// character right after `--`, so it reads `5--1` as `5 - -1` and
/// `1 --- x` as `1 -` and a comment.
fn sql_dialect_line(text: &[u8]) -> bool {
    text.starts_with(b"#")
        || text.get(2).is_some_and(|&b| b > b' ' && b != 0x7F)
}

/// SQL. A psql meta-command such as `\echo` runs to the end of its line.
pub const SQL: Table = Table {
    line: &[DASHES, HASH],
    block: &[Block {
        nesting: Nesting::Ambiguous,
        ..C_BLOCK
    }],
    strings: &[
        multiline(b"'", b"'", Escape::Both),
        Str {
            escape: Escape::Both,
            ..quoted(b"\"")
        },
        Str {
            escape: Escape::Doubled,
            ..quoted(b"`")
        },
    ],
    line_literal: Some(b"\\"),
    dollar_quote: true,
    bracket_names: true,
    copy_data: true,
    keep: sql_hint,
    dialect_line: sql_dialect_line,
    ..BASE
};

pub const HCL: Table = Table {
    line: &[HASH, SLASHES],
    block: &[C_BLOCK],
    strings: &[with_interp(
        quoted(b"\""),
        &[Interp::hole(b"${"), Interp::hole(b"%{")],
    )],
    heredoc: true,
    blocks_are_spaces: true,
    ..BASE
};

pub const R: Table = Table {
    line: &[HASH],
    strings: &[
        multiline(b"\"", b"\"", Escape::Backslash),
        multiline(b"'", b"'", Escape::Backslash),
        multiline(b"`", b"`", Escape::Backslash),
        // A user operator such as `%#%` runs to the next `%` on its line.
        raw(b"%", b"%"),
    ],
    r_raw: true,
    kind: |text| doc_if(text.starts_with(b"#'")),
    ..BASE
};

const JULIA_HOLE: &[Interp] = &[Interp::hole(b"$(")];

pub const JULIA: Table = Table {
    line: &[HASH],
    block: &[Block {
        open: b"#=",
        close: b"=#",
        nesting: Nesting::Nested,
    }],
    strings: &[
        with_interp(
            multiline(b"\"\"\"", b"\"\"\"", Escape::Backslash),
            JULIA_HOLE,
        ),
        with_interp(multiline(b"\"", b"\"", Escape::Backslash), JULIA_HOLE),
        with_interp(multiline(b"```", b"```", Escape::Backslash), JULIA_HOLE),
        with_interp(multiline(b"`", b"`", Escape::Backslash), JULIA_HOLE),
        Str {
            not_after: b")]}'.",
            ..char_literal()
        },
    ],
    blocks_are_spaces: true,
    ..BASE
};

pub const HASKELL: Table = Table {
    line: &[Line {
        marker: b"--",
        symbol_run: true,
    }],
    block: &[Block {
        open: b"{-",
        close: b"-}",
        nesting: Nesting::Nested,
    }],
    strings: &[
        Str {
            gaps: true,
            ..quoted(b"\"")
        },
        char_or_name(),
    ],
    quasi_quote: true,
    layout: Layout::Columns,
    kind: |text| {
        if text.starts_with(b"{-#") {
            Kind::Directive
        } else if text.starts_with(b"-- |")
            || text.starts_with(b"-- ^")
            || text.starts_with(b"{-|")
        {
            Kind::Doc
        } else {
            Kind::Plain
        }
    },
    ..BASE
};

pub const ELIXIR: Table = Table {
    line: &[HASH],
    strings: &[
        heredoc(with_interp(
            multiline(b"\"\"\"", b"\"\"\"", Escape::Backslash),
            HASH_BRACE,
        )),
        heredoc(with_interp(
            multiline(b"'''", b"'''", Escape::Backslash),
            HASH_BRACE,
        )),
        with_interp(multiline(b"\"", b"\"", Escape::Backslash), HASH_BRACE),
        with_interp(multiline(b"'", b"'", Escape::Backslash), HASH_BRACE),
    ],
    char_prefix: Some(b'?'),
    sigils: true,
    ..BASE
};

pub const ERLANG: Table = Table {
    line: &[Line {
        marker: b"%",
        symbol_run: false,
    }],
    strings: &[
        counted(heredoc(multiline(b"\"\"\"", b"\"\"\"", Escape::None))),
        multiline(b"\"", b"\"", Escape::Backslash),
        multiline(b"'", b"'", Escape::Backslash),
    ],
    char_prefix: Some(b'$'),
    erlang_sigils: true,
    ..BASE
};

pub const JSON: Table = Table {
    line: &[SLASHES],
    block: &[C_BLOCK],
    strings: &[quoted(b"\"")],
    ..BASE
};

pub const TOML: Table = Table {
    line: &[HASH],
    strings: &[
        greedy(multiline(b"\"\"\"", b"\"\"\"", Escape::Backslash)),
        greedy(multiline(b"'''", b"'''", Escape::None)),
        quoted(b"\""),
        raw(b"'", b"'"),
    ],
    ..BASE
};

/// Ruby's quoted strings, for the Ruby scanner: double quotes and
/// backticks hold `#{...}` code that may itself contain strings.
pub const RUBY_STRINGS: Table = Table {
    strings: &[
        with_interp(multiline(b"\"", b"\"", Escape::Backslash), HASH_BRACE),
        with_interp(multiline(b"`", b"`", Escape::Backslash), HASH_BRACE),
        multiline(b"'", b"'", Escape::Backslash),
    ],
    ..BASE
};

/// Visual Basic strings, for the Visual Basic scanner: `""` stands for a
/// quote. VB.NET strings may span lines and `$"..."` holds `{...}` code;
/// the last form is the single-line string of VBA and `VBScript`.
pub const VB_STRINGS: Table = Table {
    strings: &[
        with_interp(
            multiline(b"$\"", b"\"", Escape::Doubled),
            &[Interp::hole(b"{")],
        ),
        multiline(b"\"", b"\"", Escape::Doubled),
        Str {
            escape: Escape::Doubled,
            ..raw(b"\"", b"\"")
        },
    ],
    ..BASE
};

/// CSS documentation comments, and source map links that tools read.
fn css_kind(text: &[u8]) -> Kind {
    if text.starts_with(b"/*# source") {
        Kind::Directive
    } else {
        slash_doc(text)
    }
}

pub const CSS: Table = Table {
    block: &[C_BLOCK],
    strings: &[quoted(b"\""), quoted(b"'")],
    css: true,
    comment_gap: Some(Gap::Apart),
    kind: css_kind,
    ..BASE
};

/// Sass reads a comment as a space, except that a sign right after one
/// is an operator.
pub const SCSS: Table = Table {
    line: &[SLASHES],
    block: &[C_BLOCK],
    strings: &[
        with_interp(quoted(b"\""), HASH_BRACE),
        with_interp(quoted(b"'"), HASH_BRACE),
    ],
    css: true,
    custom_properties: true,
    comment_gap: Some(Gap::Space),
    after_comment: b"-+",
    kind: css_kind,
    ..BASE
};

/// Less adds line comments and backquoted JavaScript to CSS. A sign or
/// `(` right after a comment is an operator or a list item.
pub const LESS: Table = Table {
    line: &[SLASHES],
    block: &[C_BLOCK],
    strings: &[
        quoted(b"\""),
        quoted(b"'"),
        multiline(b"`", b"`", Escape::Backslash),
    ],
    css: true,
    custom_properties: true,
    comment_gap: Some(Gap::Apart),
    after_comment: b"-+(",
    kind: css_kind,
    ..BASE
};

/// WGSL. Block comments nest and there are no strings, but engines run a
/// preprocessor over it whose `#` lines stand alone and whose import paths
/// may be quoted.
pub const WGSL: Table = Table {
    strings: &[quoted(b"\"")],
    directives: true,
    check: wgsl_breaks,
    ..C_STYLE_NESTED
};

/// WGSL also ends a line comment at a vertical tab, form feed, U+0085,
/// U+2028 or U+2029, which the table scanner reads within the line, so a
/// file holding one is refused.
fn wgsl_breaks(src: &[u8]) -> Result<(), Anomaly> {
    let unicode = [&b"\xC2\x85"[..], b"\xE2\x80\xA8", b"\xE2\x80\xA9"];
    if memchr::memchr2(0x0B, 0x0C, src).is_some()
        || unicode
            .iter()
            .any(|b| memchr::memmem::find(src, b).is_some())
    {
        return Err(Anomaly::AmbiguousComment);
    }
    Ok(())
}

/// Godot's text scenes, resources and project settings: `;` comments and
/// strings that may span lines.
pub const GODOT_RESOURCE: Table = Table {
    line: &[Line {
        marker: b";",
        symbol_run: false,
    }],
    strings: &[multiline(b"\"", b"\"", Escape::Backslash)],
    ..BASE
};

/// Pascal, Delphi and Free Pascal. `{...}` and `(*...*)` nest only in
/// some compiler modes, so one holding its own opener is refused, and
/// `{$...}` compiler directives stay. Strings double their quote; Delphi
/// 12 adds multiline strings between odd runs of quotes, and Free Pascal
/// backquoted ones.
pub const PASCAL: Table = Table {
    line: &[SLASHES],
    block: &[
        Block {
            open: b"{",
            close: b"}",
            nesting: Nesting::Ambiguous,
        },
        Block {
            open: b"(*",
            close: b"*)",
            nesting: Nesting::Ambiguous,
        },
    ],
    strings: &[
        Str {
            guard: delphi_multiline,
            ..counted(heredoc(multiline(b"'''", b"'''", Escape::None)))
        },
        multiline(b"`", b"`", Escape::Doubled),
        Str {
            escape: Escape::Doubled,
            ..raw(b"'", b"'")
        },
    ],
    keep: |text| text.starts_with(b"{$") || text.starts_with(b"(*$"),
    kind: |text| doc_if(text.starts_with(b"///") && !text.starts_with(b"////")),
    check: pascal_unit,
    ..BASE
};

/// True if `rest` starts with an odd run of three or more quotes that
/// ends its line, which classic Pascal reads as an unterminated string.
fn delphi_multiline(rest: &[u8]) -> bool {
    let quotes = leading(rest, |b| b == b'\'');
    let after = rest.get(quotes..).unwrap_or_default();
    let blanks = leading(after, |b| b == b' ' || b == b'\t');
    quotes >= 3
        && quotes % 2 == 1
        && matches!(after.get(blanks), None | Some(b'\n' | b'\r'))
}

/// Words that may start a Pascal source file, after its comments.
const PASCAL_STARTS: &[&[u8]] = &[
    b"unit",
    b"program",
    b"library",
    b"package",
    b"uses",
    b"var",
    b"const",
    b"type",
    b"begin",
    b"procedure",
    b"function",
    b"constructor",
    b"destructor",
    b"operator",
    b"class",
    b"label",
    b"resourcestring",
    b"threadvar",
    b"interface",
    b"implementation",
    b"initialization",
    b"finalization",
    b"generic",
    b"property",
];

/// Refuses a file whose first token, after a `#!` line and comments, no
/// Pascal file starts with, such as a Puppet manifest named `.pp`, whose
/// braces Pascal would read as comments. Puppet's `class name {`,
/// `package {` and `::` names are told apart from Pascal's.
fn pascal_unit(src: &[u8]) -> Result<(), Anomaly> {
    let mut rest = src.strip_prefix(BOM).unwrap_or(src);
    if rest.starts_with(b"#!") {
        let end = memchr::memchr(b'\n', rest).unwrap_or(rest.len());
        rest = rest.get(end..).unwrap_or_default();
    }
    for _ in 0..src.len() {
        rest = rest.trim_ascii_start();
        let close: &[u8] = if rest.starts_with(b"//") {
            b"\n"
        } else if rest.starts_with(b"{") {
            b"}"
        } else if rest.starts_with(b"(*") {
            b"*)"
        } else {
            break;
        };
        let Some(end) = memchr::memmem::find(rest, close) else {
            return Err(Anomaly::UnterminatedComment);
        };
        let open = if close == b"}" { &b"{"[..] } else { b"(*" };
        let body = rest.get(1..end).unwrap_or_default();
        if close != b"\n" && memchr::memmem::find(body, open).is_some() {
            return Err(Anomaly::AmbiguousComment);
        }
        rest = rest.get(end + close.len()..).unwrap_or_default();
    }
    if rest.is_empty() {
        return Ok(());
    }
    let word = rest.get(..leading(rest, is_word_byte)).unwrap_or_default();
    let after = rest
        .get(word.len()..)
        .unwrap_or_default()
        .trim_ascii_start();
    let line = after
        .get(..memchr::memchr(b'\n', after).unwrap_or(after.len()))
        .unwrap_or_default();
    let is = |w: &[u8]| word.eq_ignore_ascii_case(w);
    let next = after
        .get(..leading(after, is_word_byte))
        .unwrap_or_default();
    let package_body =
        is(b"package") && !next.first().is_some_and(|&b| is_word_start(b));
    let class_body = is(b"class")
        && ![
            &b"procedure"[..],
            b"function",
            b"operator",
            b"var",
            b"property",
        ]
        .iter()
        .any(|w| next.eq_ignore_ascii_case(w));
    let pascal = PASCAL_STARTS.iter().any(|w| is(w))
        && memchr::memmem::find(line, b"::").is_none()
        && !package_body
        && !class_body;
    if pascal {
        Ok(())
    } else {
        Err(Anomaly::OtherLanguage)
    }
}

/// Words after which JavaScript and `ActionScript` read an operand, so a
/// `/` there opens a regex.
const OPERAND_WORDS: &[&[u8]] = &[
    b"return",
    b"typeof",
    b"instanceof",
    b"in",
    b"of",
    b"new",
    b"delete",
    b"void",
    b"throw",
    b"case",
    b"do",
    b"else",
    b"yield",
    b"await",
    b"is",
    b"as",
];

/// `AngelScript`, and `ActionScript`, which shares its `.as` extension.
/// `AngelScript` adds `"""` heredocs; `ActionScript` adds regexes and E4X
/// XML literals, which `AngelScript` code never holds where an operand
/// starts.
pub const ANGELSCRIPT: Table = Table {
    strings: &[
        multiline(b"\"\"\"", b"\"\"\"", Escape::None),
        quoted(b"\""),
        quoted(b"'"),
    ],
    regex: true,
    xml: true,
    operator_words: OPERAND_WORDS,
    directives: true,
    ..C_STYLE
};

/// Odin. Block comments nest, backquoted strings are raw, and `//+build`
/// and other file tags before the package line steer the compiler.
pub const ODIN: Table = Table {
    strings: &[
        quoted(b"\""),
        multiline(b"`", b"`", Escape::None),
        char_literal(),
    ],
    kind: |text| {
        if text.starts_with(b"//+") {
            Kind::Directive
        } else {
            slash_doc(text)
        }
    },
    check: lone_cr,
    next_line: |rest| {
        rest.starts_with(b"{")
            || [&b"else"[..], b"where"].iter().any(|w| {
                rest.strip_prefix(*w).is_some_and(|tail| {
                    !tail.first().is_some_and(|&b| is_word_byte(b))
                })
            })
    },
    ..C_STYLE_NESTED
};

/// Odin reads a carriage return without a line feed as a space, where the
/// table scanner would end a line and so a statement.
fn lone_cr(src: &[u8]) -> Result<(), Anomaly> {
    if memchr::memchr_iter(b'\r', src).any(|i| src.get(i + 1) != Some(&b'\n')) {
        return Err(Anomaly::AmbiguousComment);
    }
    Ok(())
}

/// Haxe. Both quotes may span lines, single quotes hold `${...}` code,
/// `~/.../` is a regex, and Haxe 4 markup is copied as written.
pub const HAXE: Table = Table {
    strings: &[
        multiline(b"\"", b"\"", Escape::Backslash),
        with_interp(multiline(b"'", b"'", Escape::Backslash), DOLLAR_BRACE),
    ],
    tilde_regex: true,
    xml: true,
    ..C_STYLE
};

/// `GameMaker` Language: `@"..."` verbatim strings, `$"..."` templates
/// with `{...}` code, and `#macro` and `#region` lines.
pub const GML: Table = Table {
    strings: &[
        multiline(b"@\"", b"\"", Escape::None),
        multiline(b"@'", b"'", Escape::None),
        with_interp(
            Str {
                close: b"\"",
                ..quoted(b"$\"")
            },
            &[Interp::hole(b"{")],
        ),
        quoted(b"\""),
        quoted(b"'"),
    ],
    directives: true,
    kind: |text| {
        let body = text.get(2..).unwrap_or_default().trim_ascii_start();
        if text.starts_with(b"//") && strip_word(body, b"Feather").is_some() {
            Kind::Directive
        } else {
            doc_if(text.starts_with(b"///") && !text.starts_with(b"////"))
        }
    },
    ..C_STYLE
};
