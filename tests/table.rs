#![allow(missing_docs)]

mod common;

use common::{DOCS, TIGHT, attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

#[test]
fn java_text_blocks_and_unicode_breaks() {
    let src = "class A {\n    String s = \"\"\"\n        // kept\n        \"\"\"; // gone\n    // \\u000a int hidden = 1;\n}\n";
    assert_eq!(
        squeeze(Lang::Java, src),
        "class A {\nString s = \"\"\"\n        // kept\n        \"\"\";\n// \\u000a int hidden = 1;\n}\n"
    );
}

#[test]
fn java_unicode_escaped_comment_closer() {
    // `\u002a/` is `*/` to Java, so `int y = 2;` is code.
    let src = "class A { int x = 1; /* \\u002a/ int y = 2; /* */ }\n";
    assert_eq!(squeeze(Lang::Java, src), src);
}

#[test]
fn java_unicode_escapes_for_backslash_and_quote_in_literals() {
    // `\u005c` is a backslash, so `\u005c"` escapes the quote and the
    // string runs on; `\u0022` is a quote that ends it.
    let src = "class A {\n  String s = \"\\u005c\" // x\";\n  char c = '\\u005c' // y';\n  String a = \"x\\u0022 + y; // c\n  String b = \"\\u005c\\u005c\"; // c\n}\n";
    assert_eq!(
        squeeze(Lang::Java, src),
        "class A {\nString s = \"\\u005c\" // x\";\nchar c = '\\u005c' // y';\nString a = \"x\\u0022 + y;\nString b = \"\\u005c\\u005c\";\n}\n"
    );
    // A quote written as an escape in code opens a string.
    refuses(
        Lang::Java,
        "class A { String s = \\u0022x  y\\u0022; }\n",
        Anomaly::AmbiguousLiteral,
    );
}

#[test]
fn csharp_verbatim_interpolated_and_raw_strings() {
    let src = "var a = @\"C:\\dir\\\"\"x\"; // c\nvar b = $\"{f(\"}\")} {{lit}}\"; /* c */\nvar c = \"\"\"\n  \"quoted\" // kept\n  \"\"\";\n";
    assert_eq!(
        squeeze(Lang::CSharp, src),
        "var a = @\"C:\\dir\\\"\"x\";\nvar b = $\"{f(\"}\")} {{lit}}\";\nvar c = \"\"\"\n  \"quoted\" // kept\n  \"\"\";\n"
    );
}

#[test]
fn kotlin_templates_and_nested_comments() {
    let src = "val s = \"${m[\"k\"]} // not\" /* a /* b */ c */ + \"\"\"raw $x\"\"\"\" // end\n";
    assert_eq!(
        squeeze(Lang::Kotlin, src),
        "val s = \"${m[\"k\"]} // not\" + \"\"\"raw $x\"\"\"\"\n"
    );
}

#[test]
fn swift_interpolation_raw_strings_and_regex() {
    let src = "let a = \"\\(f(\")\")) // x\" // c\nlet b = #\"raw \\(no) \"quote\" // x\"#\nlet r = /a\\/b/ // c\nlet d = x / y / z\n";
    assert_eq!(
        squeeze(Lang::Swift, src),
        "let a = \"\\(f(\")\")) // x\"\nlet b = #\"raw \\(no) \"quote\" // x\"#\nlet r = /a\\/b/\nlet d = x / y / z\n"
    );
}

#[test]
fn scala_keeps_indentation() {
    let src = "object A:\n  // note\n  def f =\n    s\"${x} // y\"\n";
    assert_eq!(
        squeeze(Lang::Scala, src),
        "object A:\n  def f =\n    s\"${x} // y\"\n"
    );
}

#[test]
fn scala_xml_literals_are_kept() {
    // XML text is data: `//`, quotes and spacing in it stay. A `<` that
    // does not start well-formed XML is a comparison.
    let src = "val x = <a href=\"h\">// text</a> // c\nval y = <ul>{ f(<li>it's</li>) }\n  /* no */  </ul>\nif (a <b) f() // c\n";
    assert_eq!(
        squeeze(Lang::Scala, src),
        "val x = <a href=\"h\">// text</a>\nval y = <ul>{ f(<li>it's</li>) }\n  /* no */  </ul>\nif (a <b) f()\n"
    );
}

#[test]
fn scala_strings_in_xml_code_end_at_a_lone_cr() {
    // scalac ends the string at the CR, so the braces after it are not
    // inside the string and the XML is not well formed.
    let src = "val x = <a>{\"b\r}\"}</a> // c\nval y = 1 // d\n";
    assert_eq!(
        squeeze(Lang::Scala, src),
        "val x = <a>{\"b\n}\"}</a> // c\nval y = 1\n"
    );
}

#[test]
fn scala_xml_after_arrow_and_comment_or_instruction_items() {
    // scalac starts XML after `>` too, and at `<!` and `<?`; tag names
    // may be non-ASCII letters.
    let src = "object A {\n  val f: Any => Any = { case _ =><a>p  // q</a> } // c\n  val c = <!--  a  // b -->\n  val p = <?pi  x  // z ?>\n  val u = <\u{e9}>t  // v</\u{e9}>\n}\n";
    assert_eq!(
        squeeze(Lang::Scala, src),
        "object A {\n  val f: Any => Any = { case _ =><a>p  // q</a> }\n  val c = <!--  a  // b -->\n  val p = <?pi  x  // z ?>\n  val u = <\u{e9}>t  // v</\u{e9}>\n}\n"
    );
}

#[test]
fn tight_keeps_the_blank_that_lets_scala_xml_start() {
    // After `,` or `=` the `<` is an operator, so the blank stays.
    let src = "val l = List(1, <a>x</a>)\nval c = <!-- c -->\n";
    assert_eq!(
        squeeze_with(Lang::Scala, src, TIGHT),
        "val l=List(1, <a>x</a>)\nval c= <!-- c -->\n"
    );
}

#[test]
fn dart_raw_and_interpolated_strings() {
    let src = "var a = r'\\no ${x}'; // c\nvar b = '${m['k']} // y';\n";
    assert_eq!(
        squeeze(Lang::Dart, src),
        "var a = r'\\no ${x}';\nvar b = '${m['k']} // y';\n"
    );
}

#[test]
fn lua_long_brackets() {
    let src = "local s = [==[ ]] -- not ]==] -- gone\n--[[ block\ncomment ]] x = 1\n--- doc\n";
    assert_eq!(
        squeeze(Lang::Lua, src),
        "local s = [==[ ]] -- not ]==]\nx = 1\n"
    );
    assert_eq!(
        squeeze_with(Lang::Lua, "--- doc\nx()\n", DOCS),
        "--- doc\nx()\n"
    );
}

#[test]
fn zig_line_strings() {
    let src = "const s =\n    \\\\ line // kept\n; // gone\n";
    assert_eq!(squeeze(Lang::Zig, src), "const s =\n\\\\ line // kept\n;\n");
}

#[test]
fn sql_doubled_quotes() {
    let src = "SELECT 'it''s -- not', \"a\"\"b\" -- gone\nFROM t; /* c */\n";
    assert_eq!(
        squeeze(Lang::Sql, src),
        "SELECT 'it''s -- not', \"a\"\"b\"\nFROM t;\n"
    );
}

#[test]
fn hcl_heredocs_and_templates() {
    let src = "a = \"${b[\"#\"]} # no\" # yes\nc = <<-EOT\n  # body\n  EOT\n";
    assert_eq!(
        squeeze(Lang::Hcl, src),
        "a = \"${b[\"#\"]} # no\"\nc = <<-EOT\n  # body\n  EOT\n"
    );
}

#[test]
fn r_raw_strings() {
    assert_eq!(
        squeeze(Lang::R, "x <- r\"-(a)\" # b)-\" # c\n"),
        "x <- r\"-(a)\" # b)-\"\n"
    );
}

#[test]
fn raw_delimiter_runs_too_long_to_follow_are_refused() {
    // A raw string whose run of dashes or hashes is too long to follow
    // must not be read as code, where `#` would start a comment.
    let dashes = "-".repeat(65);
    refuses(
        Lang::R,
        &format!("x <- r\"{dashes}( a \" # b ){dashes}\"\n"),
        Anomaly::TooDeep,
    );
    let hashes = "#".repeat(70);
    refuses(
        Lang::Swift,
        &format!("let s = {hashes}\"a\"{hashes}\n"),
        Anomaly::TooDeep,
    );
}

#[test]
fn r_user_operator_may_hold_a_hash() {
    // `%#%` is an operator name, so the `#` in it starts no comment.
    let src = "x <- a %#% b # c\ny <- a %in% b %% 2\n";
    assert_eq!(squeeze(Lang::R, src), "x <- a %#% b\ny <- a %in% b %% 2\n");
}

#[test]
fn julia_transpose_and_block_comments() {
    let src = "y = x' * a' #= nested #= c =# =# + 'c'\n";
    assert_eq!(squeeze(Lang::Julia, src), "y = x' * a' + 'c'\n");
}

#[test]
fn haskell_keeps_columns() {
    let src = "f = let x = 1 -- one\n        y = 2\n    in x --> y\n{-# INLINE f #-}\ng = {- c -} 1\n";
    assert_eq!(
        squeeze(Lang::Haskell, src),
        "f = let x = 1\n        y = 2\n    in x --> y\n{-# INLINE f #-}\ng = {- c -} 1\n"
    );
}

#[test]
fn elixir_sigils_and_chars() {
    let src = "a = ~r/#{x}#/ # c\nb = ?# # c\ns = \"#{\"}\"}\"\n";
    assert_eq!(
        squeeze(Lang::Elixir, src),
        "a = ~r/#{x}#/\nb = ?#\ns = \"#{\"}\"}\"\n"
    );
}

#[test]
fn elixir_sigil_ends_at_the_first_closing_delimiter() {
    // Sigil brackets do not nest, so `~s(a(b)` ends before ` <> ")"`.
    let src = "x = ~s(a(b) <> \")\" # c\ny = \"it is # here\"\n";
    assert_eq!(
        squeeze(Lang::Elixir, src),
        "x = ~s(a(b) <> \")\"\ny = \"it is # here\"\n"
    );
}

#[test]
fn elixir_lowercase_sigil_holds_interpolated_code() {
    // The `)` inside `#{...}` is code, so the sigil ends after the `}`.
    // Uppercase sigils read `#{` as text.
    let src = "z = ~s(#{\")\"}) # c\nw = \"keep  # this\"\nv = ~S(#{) # c\n";
    assert_eq!(
        squeeze(Lang::Elixir, src),
        "z = ~s(#{\")\"})\nw = \"keep  # this\"\nv = ~S(#{)\n"
    );
}

#[test]
fn haskell_string_gap_may_end_lines_with_blanks() {
    // A gap runs from a backslash over any whitespace, line breaks
    // included, to the next backslash, so `--` after it is text.
    let src = "s = \"abc\\  \n    \\ -- not comment\\\n    \\def\"\nmain = putStrLn s\n";
    assert_eq!(squeeze(Lang::Haskell, src), src);
}

#[test]
fn elixir_heredoc_closes_only_at_line_start() {
    // A heredoc ends at quotes that start a line; `"""` after text on a
    // line is content, so `# in` is not a comment.
    let src = "a = \"\"\"\nx \"\"\" # in\n  \"\"\" # out\nb = ~S'''\ny ''' # in\n'''\n";
    assert_eq!(
        squeeze(Lang::Elixir, src),
        "a = \"\"\"\nx \"\"\" # in\n  \"\"\"\nb = ~S'''\ny ''' # in\n'''\n"
    );
}

#[test]
fn erlang_sigils_and_triple_quoted_strings() {
    // OTP 27 sigils hold `%` as text, and `~S` reads no escapes. A
    // triple-quoted string ends only at its quote run starting a line.
    let src = "a() -> {~s[a % b], ~S\"x\\\" % c\n, ~b\"q\\\" % in\"}.\nb() -> \"\"\"\n  x \"\"\" % in\n  \"\"\". % out\nc() -> ~B\"\"\"\"\n  \"\"\" % in\n  \"\"\"\". % out\n";
    assert_eq!(
        squeeze(Lang::Erlang, src),
        "a() -> {~s[a % b], ~S\"x\\\"\n, ~b\"q\\\" % in\"}.\nb() -> \"\"\"\n  x \"\"\" % in\n  \"\"\".\nc() -> ~B\"\"\"\"\n  \"\"\" % in\n  \"\"\"\".\n"
    );
}

#[test]
fn erlang_char_literals() {
    assert_eq!(
        squeeze(Lang::Erlang, "X = $%, % c\nY = \"%\".\n"),
        "X = $%,\nY = \"%\".\n"
    );
}

#[test]
fn json_with_comments_compacts_under_tight() {
    let src = "{\n  // c\n  \"a\": [1, 2],\n  \"b\": \"//x\"\n}\n";
    assert_eq!(
        squeeze(Lang::Json, src),
        "{\n\"a\": [1, 2],\n\"b\": \"//x\"\n}\n"
    );
    assert_eq!(
        squeeze_with(Lang::Json, src, TIGHT),
        "{\n\"a\":[1,2],\n\"b\":\"//x\"\n}\n"
    );
}

#[test]
fn toml_strings() {
    let src = "a = \"# no\" # yes\nb = '''\n# kept\n''''\n";
    assert_eq!(
        squeeze(Lang::Toml, src),
        "a = \"# no\"\nb = '''\n# kept\n''''\n"
    );
}

#[test]
fn objective_c_uses_the_c_scanner() {
    assert_eq!(
        squeeze(Lang::ObjC, "NSString *s = @\"//x\"; // c\n"),
        "NSString *s = @\"//x\";\n"
    );
}

#[test]
fn tight_is_ignored_where_spacing_matters() {
    let src = "let x = -1\n";
    assert_eq!(squeeze_with(Lang::Swift, src, TIGHT), src);
}

#[test]
fn sql_psql_meta_commands() {
    let src =
        "\\echo Use \"CREATE EXTENSION x\" -- not stripped\nSELECT 1; -- c\n";
    assert_eq!(
        squeeze(Lang::Sql, src),
        "\\echo Use \"CREATE EXTENSION x\" -- not stripped\nSELECT 1;\n"
    );
}

#[test]
fn lua_z_escape_continues_a_string() {
    let src = "error(\"a -- b \\z\n      c -- d\") -- e\n";
    assert_eq!(
        squeeze(Lang::Lua, src),
        "error(\"a -- b \\z\n      c -- d\")\n"
    );
}

#[test]
fn tight_keeps_lua_brackets_apart() {
    assert_eq!(
        squeeze_with(Lang::Lua, "local f = t[ [[x]] ]\n", TIGHT),
        "local f=t[ [[x]]]\n"
    );
}

#[test]
fn haskell_operator_ending_in_dashes_is_not_a_comment() {
    // Dashes that are part of an operator symbol, such as `|--`, do not
    // start a comment (Haskell 2010, section 2.3).
    let src = "x = a |-- b\n";
    assert_eq!(squeeze(Lang::Haskell, src), src);
}

#[test]
fn haskell_quoted_names_are_not_char_literals() {
    // `'A` is a promoted constructor or a Template Haskell name, so the
    // string after it holds `it's` and `-- here`.
    let src = "x = ('A, \"it's -- here\") -- c\ny = ['x', '\\'', '\u{e9}', '\\n'] -- c\nz = ''T -- c\n";
    assert_eq!(
        squeeze(Lang::Haskell, src),
        "x = ('A, \"it's -- here\")\ny = ['x', '\\'', '\u{e9}', '\\n']\nz = ''T\n"
    );
}

#[test]
fn haskell_dashes_beside_a_unicode_symbol_are_an_operator() {
    let src = "y = a --\u{2192} b\nz = a \u{2192}-- b\nw = x --\u{e9} note\n";
    assert_eq!(
        squeeze(Lang::Haskell, src),
        "y = a --\u{2192} b\nz = a \u{2192}-- b\nw = x\n"
    );
    // A quotation mark is punctuation that does not make an operator,
    // which only a category table tells apart from symbols.
    refuses(
        Lang::Haskell,
        "f = a --\u{201c}q\u{201d}\n",
        Anomaly::AmbiguousComment,
    );
}

#[test]
fn haskell_quasi_quote_body_is_kept() {
    // The body of a quasi-quotation is text handed to the quoter, so
    // `--verbose|]` is not a comment.
    let src = "u = [here|run --verbose|]\n";
    assert_eq!(squeeze(Lang::Haskell, src), src);
}

#[test]
fn scala_blank_line_before_block_is_kept() {
    // One line break before `{` continues the expression, two do not.
    // Without the blank line the block becomes an argument of `println`.
    let src = "println(\"a\")\n\n{\n  val x = 1\n}\n";
    let out = squeeze(Lang::Scala, src);
    assert!(out.contains("\n\n{"), "block joined the call:\n{out}");
}

#[test]
fn sql_dollar_quoted_string_is_kept() {
    // `$$...$$` is a PostgreSQL string constant: its spaces and its
    // `--` are content.
    let src = "SELECT $$a   b -- c$$;\n";
    assert_eq!(squeeze(Lang::Sql, src), src);
}

#[test]
fn sql_backslash_before_closing_quote() {
    // In standard SQL a backslash is an ordinary character, so `'\'` is a
    // complete string. The string on the second line keeps its spaces.
    let src = "SELECT a FROM t WHERE a LIKE 'x\\_%' ESCAPE '\\';\n\
               UPDATE t SET b = 'two  spaces';\n\
               SELECT a FROM t WHERE a LIKE 'y\\_%' ESCAPE '\\';\n";
    assert_eq!(squeeze(Lang::Sql, src), src);
}

#[test]
fn swift_regex_literal_after_return() {
    // `return` is followed by an expression, so `/a  b/` is a regex
    // literal and its two spaces are part of the pattern.
    let src = "func f() -> Regex<Substring> { return /a  b/ }\n";
    assert_eq!(squeeze(Lang::Swift, src), src);
}

#[test]
fn tight_keeps_space_after_sql_float_with_trailing_dot() {
    // `1. AS x` names a column; `1.AS` is one unrecognized token.
    let out = squeeze_with(Lang::Sql, "SELECT 1. AS x;\n", TIGHT);
    assert!(out.contains("1. AS"), "float merged with keyword:\n{out}");
}

#[test]
fn tight_keeps_space_before_sql_dollar_parameter() {
    // `$` is an identifier character in SQL, so `LIMIT$b` is one name
    // instead of a keyword and a parameter.
    let src = "SELECT id FROM t ORDER BY id LIMIT $b;\n";
    let out = squeeze_with(Lang::Sql, src, TIGHT);
    assert!(out.contains("LIMIT $b"), "keyword merged with name:\n{out}");
}

#[test]
fn tight_keeps_space_before_r_name_starting_with_dot() {
    // A dot is an identifier character in R, so `in.vals` is one name
    // and the loop no longer parses.
    let out = squeeze_with(Lang::R, "for (v in .vals) print(v)\n", TIGHT);
    assert!(out.contains("in .vals"), "keyword merged with name:\n{out}");
}

#[test]
fn tight_keeps_space_before_hcl_minus_after_identifier() {
    // A dash is an identifier character in HCL, so `total-var` would be
    // one name instead of a subtraction.
    let out = squeeze_with(Lang::Hcl, "n = var.total - var.used\n", TIGHT);
    assert!(!out.contains("total-var"), "names merged:\n{out}");
}

#[test]
fn tight_keeps_space_after_scala_name_ending_in_underscore() {
    // After a trailing underscore operator characters continue the
    // identifier, so `a_:` would be one name.
    let out = squeeze_with(Lang::Scala, "val a_ : Int = 1\n", TIGHT);
    assert!(!out.contains("a_:"), "name merged with colon:\n{out}");
}

#[test]
fn tight_keeps_space_after_erlang_form_terminator() {
    // A dot ends a form only when whitespace follows it; `ok.g` is not
    // the end of the first function.
    let out = squeeze_with(Lang::Erlang, "f() -> ok. g() -> ok.\n", TIGHT);
    assert!(out.contains("ok. g"), "form terminator lost:\n{out}");
}

#[test]
fn sql_copy_data_is_copied_unchanged() {
    let src =
        "COPY t (a, b) FROM stdin;\n1\t-- data\n2\t  x\n\\.\nselect 1; -- c\n";
    assert_eq!(
        squeeze(Lang::Sql, src),
        "COPY t (a, b) FROM stdin;\n1\t-- data\n2\t  x\n\\.\nselect 1;\n"
    );
    let (outcome, _) =
        attempt(Lang::Sql, "copy t from STDIN;\n1\n", Options::default());
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::UnterminatedLiteral,
            ..
        }
    ));
}

#[test]
fn sql_hints_stay_and_nested_comments_are_refused() {
    let src = "select /*+ INDEX(t) */ 1, /*!40101 2 */ 3; /* c */\n";
    assert_eq!(
        squeeze(Lang::Sql, src),
        "select /*+ INDEX(t) */ 1, /*!40101 2 */ 3;\n"
    );
    // PostgreSQL nests comments and MySQL does not, so either reading
    // could lose code.
    let (outcome, _) =
        attempt(Lang::Sql, "/* a /* b */ select 1;\n", Options::default());
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::AmbiguousComment,
            ..
        }
    ));
}

#[test]
fn hcl_and_julia_block_comments_are_spaces() {
    assert_eq!(squeeze(Lang::Hcl, "a = 1 /* x\ny */ + 2\n"), "a = 1 + 2\n");
    assert_eq!(
        squeeze(Lang::Julia, "x = 1 #= a\nb =# + 2\n"),
        "x = 1 + 2\n"
    );
}

#[test]
fn swift_and_scala_tool_comments_stay() {
    let src = "// swift-tools-version:5.9\n// swiftlint:disable all\n// plain\nimport A\n";
    assert_eq!(
        squeeze(Lang::Swift, src),
        "// swift-tools-version:5.9\n// swiftlint:disable all\nimport A\n"
    );
    let src = "//> using scala 3\n// plain\nobject A\n";
    assert_eq!(squeeze(Lang::Scala, src), "//> using scala 3\nobject A\n");
}

#[test]
fn sql_comments_that_only_mysql_reads_stay_inside_statements() {
    // MySQL reads `5--1` as `5 - -1` and `#` as a comment; PostgreSQL
    // reads a comment and an operator. Inside a statement both stay, with
    // their line breaks, and where a statement starts both are comments.
    let src = "# it's a note\nSELECT 5--1\n;\nSELECT CONCAT('a', # first\n  'b') AS r; --x\n";
    assert_eq!(
        squeeze(Lang::Sql, src),
        "SELECT 5--1\n;\nSELECT CONCAT('a', # first\n'b') AS r;\n"
    );
    // A quote opened after `#` ends at the line for MySQL only.
    let (outcome, _) =
        attempt(Lang::Sql, "SELECT a # 'b\n' c;\n", Options::default());
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::AmbiguousComment,
            ..
        }
    ));
}

#[test]
fn sql_backslash_quote_closing_twice_on_a_line_is_refused() {
    // MySQL reads `'a\', '` as one string and standard SQL as `'a\'`
    // followed by `', '`, so `-- b'` is a comment for one of them only.
    for src in [
        "SELECT CONCAT('a\\', ', '-- b') AS r;\nSELECT 2;\n",
        "SELECT \"a\\\" -- x\" AS r;\nSELECT 2;\n",
    ] {
        let (outcome, _) = attempt(Lang::Sql, src, Options::default());
        assert!(
            matches!(
                outcome,
                Outcome::Verbatim {
                    anomaly: Anomaly::AmbiguousLiteral,
                    ..
                }
            ),
            "{src}"
        );
    }
}

#[test]
fn sql_bracket_identifiers_are_kept() {
    // SQLite and T-SQL quote names in brackets, so `--` inside is part
    // of the name. A subscript over several lines is still code.
    let src = "SELECT 1 AS [a--b]]c], a[1] -- c\nFROM t WHERE x = ARRAY[\n1 -- d\n];\n";
    assert_eq!(
        squeeze(Lang::Sql, src),
        "SELECT 1 AS [a--b]]c], a[1]\nFROM t WHERE x = ARRAY[1];\n"
    );
}

#[test]
fn tight_keeps_lua_hex_numeral_apart_from_concatenation() {
    // Lua reads a `.` after any numeral as part of it, so `0xF..` is a
    // malformed number rather than `0xF` and `..`.
    let src = "print(0xF .. \"a\", 0x1.F .. b, a.F .. c, 1 .. 2)\n";
    assert_eq!(
        squeeze_with(Lang::Lua, src, TIGHT),
        "print(0xF ..\"a\",0x1.F ..b,a.F..c,1 .. 2)\n"
    );
}

#[test]
fn tight_keeps_zig_binary_operators_evenly_spaced() {
    // Zig rejects a binary operator with whitespace on one side only, so
    // neither `x== -1` nor `f()orelse` compiles. Spaces inside bracket
    // edges and after separators still go.
    let src = "const b = x == -1;\nif (e == .a) f(.{ .a = -1, .b = g() orelse 0 });\n";
    assert_eq!(
        squeeze_with(Lang::Zig, src, TIGHT),
        "const b = x == -1;\nif (e == .a) f(.{.a = -1,.b = g() orelse 0});\n"
    );
}

/// Asserts that `lang` copies `src` unchanged with `anomaly`.
fn refuses(lang: Lang, src: &str, anomaly: Anomaly) {
    let (outcome, out) = attempt(lang, src, Options::default());
    assert!(
        matches!(outcome, Outcome::Verbatim { anomaly: a, .. } if a == anomaly),
        "{src}"
    );
    assert_eq!(out, src);
}

#[test]
fn sql_backslash_before_doubled_quote_is_refused() {
    // Standard SQL reads `\''` as a backslash and a quote, so the string
    // runs on to `x'`; MySQL ends it and reads `-- x'` as a comment.
    for src in ["SELECT 'a\\'' -- x'\n;\n", "SELECT \"a\\\"\" -- x\"\n;\n"] {
        refuses(Lang::Sql, src, Anomaly::AmbiguousLiteral);
    }
    let src = "SELECT 'it\\'';\nSELECT 1;\n";
    assert_eq!(squeeze(Lang::Sql, src), src);
}

#[test]
fn sql_three_dashes_inside_a_statement_stay() {
    // MySQL reads `1 --- x` as `1 -` and a comment, so the statement is
    // `1 - -2` there and `1 -2` elsewhere.
    assert_eq!(
        squeeze(Lang::Sql, "SELECT 1 --- x\n -2;\n"),
        "SELECT 1 --- x\n-2;\n"
    );
}

#[test]
fn sql_comment_opener_sharing_the_closer_star_is_refused() {
    // PostgreSQL reads `/*/` as a nested opener, MySQL as a closer.
    refuses(
        Lang::Sql,
        "SELECT 1 /* x /*/ + 2 -- */ */\n;\n",
        Anomaly::AmbiguousComment,
    );
}

#[test]
fn sql_hash_line_opening_a_dollar_quote_is_refused() {
    // PostgreSQL reads `#>` as an operator before a `$$` string that
    // MySQL never sees.
    refuses(
        Lang::Sql,
        "SELECT '{\"a\":1}'::jsonb #> $${\na -- x\n}$$ AS \"$$\";\n",
        Anomaly::AmbiguousComment,
    );
}

#[test]
fn sql_bracket_name_that_is_a_subscript_elsewhere_is_refused() {
    // PostgreSQL reads `[']']` as a subscript holding a string, SQLite as
    // the name `'` followed by a quote.
    for src in [
        "SELECT ARRAY[']'] -- x\n, 'it  is';\n",
        "SELECT ARRAY[']'] -- x\n, 'it  is' -- y'\n;\n",
        "SELECT [a--b] /*\n*/ 1;\n",
    ] {
        refuses(Lang::Sql, src, Anomaly::AmbiguousLiteral);
    }
    assert_eq!(
        squeeze(Lang::Sql, "SELECT ['a', 'b']  -- c\nFROM t;\n"),
        "SELECT ['a', 'b']\nFROM t;\n"
    );
}

#[test]
fn sql_copy_statement_may_span_lines_and_end_with_a_comment() {
    let src = "COPY t (a,\n  b) FROM stdin;\n1\tx  -- y\n\\.\nCOPY t FROM\n/* c */ STDIN; -- load\n2\tz  # w\n\\.\nSELECT  1;\n";
    assert_eq!(
        squeeze(Lang::Sql, src),
        "COPY t (a, b) FROM stdin;\n1\tx  -- y\n\\.\nCOPY t FROM\nSTDIN;\n2\tz  # w\n\\.\nSELECT 1;\n"
    );
    assert_eq!(
        squeeze(Lang::Sql, "COPY t FROM 'stdin';\nSELECT  1;\n"),
        "COPY t FROM 'stdin';\nSELECT 1;\n"
    );
}

#[test]
fn comments_in_embedded_code_hold_closers_and_quotes() {
    // A comment in embedded code belongs to the code, so a closer or a
    // quote in it neither ends the code nor opens a string.
    let src = "val a = \"${x /* } \" // */}\" // c\nval b = \"${x /* \" */}\" // c\nval c = 1 // d\n";
    assert_eq!(
        squeeze(Lang::Kotlin, src),
        "val a = \"${x /* } \" // */}\"\nval b = \"${x /* \" */}\"\nval c = 1\n"
    );
    let src = "let a = \"\\(x /* ) \" */)\" // c\nlet b = 1 // d\n";
    assert_eq!(
        squeeze(Lang::Swift, src),
        "let a = \"\\(x /* ) \" */)\"\nlet b = 1\n"
    );
    let src = "a = \"${x /* \" */}\" # c\nb = 1 # d\n";
    assert_eq!(squeeze(Lang::Hcl, src), "a = \"${x /* \" */}\"\nb = 1\n");
}

#[test]
fn csharp_holes_read_comments_but_not_format_strings() {
    let src = "var a = $\"{x /* \" */}\"; // c\nvar b = $\"{d:dd//MM}\"; // c\nvar c = $\"{(p ? q : r)}\"; // c\n";
    assert_eq!(
        squeeze(Lang::CSharp, src),
        "var a = $\"{x /* \" */}\";\nvar b = $\"{d:dd//MM}\";\nvar c = $\"{(p ? q : r)}\";\n"
    );
}

#[test]
fn elixir_character_literals_in_interpolation() {
    let src = "a = \"#{?#} x\" # c\nb = \"#{?\"}\" # c\n";
    assert_eq!(
        squeeze(Lang::Elixir, src),
        "a = \"#{?#} x\"\nb = \"#{?\"}\"\n"
    );
}

#[test]
fn swift_raw_strings_follow_escapes_and_interpolation() {
    let src = "let a = #\"x\\#\"# // y\"# // c\nlet b = #\"p \\#(\"#\") q // r\"# // c\nlet c = ##\"s \\#\"# t\"## // c\n";
    assert_eq!(
        squeeze(Lang::Swift, src),
        "let a = #\"x\\#\"# // y\"#\nlet b = #\"p \\#(\"#\") q // r\"#\nlet c = ##\"s \\#\"# t\"##\n"
    );
}

#[test]
fn scala_xml_code_skips_comments() {
    let src = "val x = <a>{ /* } </a> */ y }</a> // c\nval z = 1\n";
    assert_eq!(
        squeeze_with(Lang::Scala, src, TIGHT),
        "val x= <a>{ /* } </a> */ y }</a>\nval z=1\n"
    );
}

#[test]
fn scala_symbols_are_not_char_literals() {
    // `'sym` is a symbol, in code and in XML code alike; `'c'` is a
    // character.
    let src = "val x = <b>{'sym} // t</b> // c\nval s = 'sym // c\nval c = '{' // c\n";
    assert_eq!(
        squeeze(Lang::Scala, src),
        "val x = <b>{'sym} // t</b>\nval s = 'sym\nval c = '{'\n"
    );
}

#[test]
fn string_whose_code_runs_past_its_line_is_refused() {
    // Embedded code that never closes would make the rest of the file
    // part of a single-line string.
    let src = "val a = \"${x\nval b = 1 // c\n";
    let (outcome, _) = attempt(Lang::Kotlin, src, Options::default());
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::UnterminatedLiteral,
            ..
        }
    ));
}

#[test]
fn swift_regex_literal_may_start_with_a_slash() {
    let src = "let r = #//^ab/# // c\nlet e = #//# // d\n";
    assert_eq!(
        squeeze(Lang::Swift, src),
        "let r = #//^ab/#\nlet e = #//#\n"
    );
}

#[test]
fn csharp_raw_strings_inside_interpolation_holes() {
    let src = "var a = $\"v{f($\"\"\"a\"b//c\"\"\")}w\"; // c\nvar b = $\"{g(\"\"\"x}\"y\"\"\")}\"; // d\n";
    assert_eq!(
        squeeze(Lang::CSharp, src),
        "var a = $\"v{f($\"\"\"a\"b//c\"\"\")}w\";\nvar b = $\"{g(\"\"\"x}\"y\"\"\")}\";\n"
    );
}

#[test]
fn sql_psql_copy_from_stdin_rows_are_copied_unchanged() {
    let src = "\\copy t (a, b) from stdin;\n1\t-- data\n2\t  x\n\\.\nselect 1; -- c\n\\copy t from pstdin\nselect 2; -- d\n";
    assert_eq!(
        squeeze_with(Lang::Sql, src, TIGHT),
        "\\copy t (a, b) from stdin;\n1\t-- data\n2\t  x\n\\.\nselect 1;\n\\copy t from pstdin\nselect 2;\n"
    );
}

#[test]
fn hcl_escaped_template_openers_are_text() {
    let src = "a = \"x $${#arr[@]} y\" # c\nb = \"%%{#a} $${V//a/b}\" # d\nc = \"$$${x}\" # e\n";
    assert_eq!(
        squeeze(Lang::Hcl, src),
        "a = \"x $${#arr[@]} y\"\nb = \"%%{#a} $${V//a/b}\"\nc = \"$$${x}\"\n"
    );
}

#[test]
fn csharp_raw_interpolated_strings_read_their_holes() {
    // The quotes of a string in a hole do not end the raw string.
    let src = "var a = $\"\"\"{ @\"a\"\"\"\"b\" } x // y\"\"\"; // c\nvar b = $$\"\"\"{x} {{ y }} {{q:dd//MM}}\"\"\"; // d\n";
    assert_eq!(
        squeeze(Lang::CSharp, src),
        "var a = $\"\"\"{ @\"a\"\"\"\"b\" } x // y\"\"\";\nvar b = $$\"\"\"{x} {{ y }} {{q:dd//MM}}\"\"\";\n"
    );
}

#[test]
fn swift_postfix_unwrap_ends_an_operand() {
    let src = "let c = x!/y /* c */ /2\nlet d = !/a/.matches(s) // e\n";
    assert_eq!(
        squeeze(Lang::Swift, src),
        "let c = x!/y /2\nlet d = !/a/.matches(s)\n"
    );
}

#[test]
fn swift_extended_regex_honors_escapes() {
    let src = "let r = #/a\\/# // x /#\nlet y = 2 // z\n";
    assert_eq!(
        squeeze(Lang::Swift, src),
        "let r = #/a\\/# // x /#\nlet y = 2\n"
    );
}

#[test]
fn erlang_and_elixir_refuse_a_lone_carriage_return() {
    // Both read a lone CR inside a comment as part of it.
    for (lang, src) in [
        (Lang::Erlang, "a() -> 1. % c\rb() -> 2.\n"),
        (Lang::Elixir, "x = 1 # c\ry = 2\n"),
    ] {
        let (outcome, out) = attempt(lang, src, Options::default());
        assert_eq!(out, src);
        assert!(
            matches!(
                outcome,
                Outcome::Verbatim {
                    anomaly: Anomaly::AmbiguousComment,
                    ..
                }
            ),
            "{lang:?}"
        );
    }
}

#[test]
fn tight_sql_keeps_unicode_escape_prefixes_apart() {
    let src = "select U & 'd\\0061t', u & \"x\", a & 'b';\n";
    assert_eq!(
        squeeze_with(Lang::Sql, src, TIGHT),
        "select U& 'd\\0061t',u& \"x\",a&'b';\n"
    );
}

#[test]
fn sql_quoted_names_may_span_lines() {
    let src = "select \"a\n--b\" from t; -- c\nselect \"x\ry\"; -- d\n";
    assert_eq!(
        squeeze(Lang::Sql, src),
        "select \"a\n--b\" from t;\nselect \"x\ry\";\n"
    );
}

#[test]
fn kotlin_backtick_identifiers_keep_their_bytes() {
    let src = "fun `sum  large`() {}\nfun `sum large`() {}\nfun `1 + 2`() {}\n";
    assert_eq!(squeeze(Lang::Kotlin, src), src);
    assert_eq!(
        squeeze_with(Lang::Kotlin, src, TIGHT),
        "fun `sum  large`(){}\nfun `sum large`(){}\nfun `1 + 2`(){}\n"
    );
}

#[test]
fn sql_concatenated_strings_keep_their_line_break() {
    let src = "SELECT ('a'\n  'b'), f(E'x' -- note\n 'y',\n 'z');\n";
    for opts in [Options::default(), TIGHT] {
        let out = squeeze_with(Lang::Sql, src, opts);
        assert!(
            out.contains("'a'\n'b'") && out.contains("E'x'\n'y'"),
            "{out}"
        );
        assert!(!out.contains(",\n'z'"), "{out}");
    }
}
