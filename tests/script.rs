#![allow(missing_docs)]

mod common;

use common::{attempt, squeeze};
use sly::{
    Anomaly, Lang, Options, Outcome, compress, scan::coding::keeps_bytes,
};

#[test]
fn ruby_regex_percent_and_heredoc() {
    let src = "x = a / b # c\ny = foo /#{z}#/ # c\nw = %w[a #b] # c\ns = <<~EOS\n  # body\nEOS\nv = $' + ?# # c\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "x = a / b\ny = foo /#{z}#/\nw = %w[a #b]\ns = <<~EOS\n  # body\nEOS\nv = $' + ?#\n"
    );
}

#[test]
fn ruby_interpolation_and_embedded_docs() {
    let src = "=begin\ndocs\n=end\nputs \"#{h[\"k\"]} # no\" # yes\n__END__\n# data\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "puts \"#{h[\"k\"]} # no\"\n__END__\n# data\n"
    );
}

#[test]
fn perl_quote_like_operators() {
    let src = "my @a = qw(a #b); # c\n$s =~ s{#}{x}g; # c\nmy $n = $#a; # c\nmy %h = (q => 1); # c\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "my @a = qw(a #b);\n$s =~ s{#}{x}g;\nmy $n = $#a;\nmy %h = (q => 1);\n"
    );
}

#[test]
fn perl_pod_heredoc_and_split() {
    let src = "use strict;\n\n=pod\n\ndocs\n\n=cut\nprint <<\"E\";\n# body\nE\nmy @f = split /#/, $x; # c\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "use strict;\nprint <<\"E\";\n# body\nE\nmy @f = split /#/, $x;\n"
    );
}

#[test]
fn regex_after_keyword_on_next_line_survives_recompression() {
    let src = "next unless\n    /^x\\s*# not a comment/;\n";
    let once = squeeze(Lang::Perl, src);
    assert_eq!(once, "next unless\n/^x\\s*# not a comment/;\n");
    assert_eq!(squeeze(Lang::Perl, &once), once);
}

#[test]
fn perl_defined_or_and_punctuation_globs() {
    let src = "$^H{sort} //= 0; # c\n*LIST_SEPARATOR = *\" ; # c\nmy $x = $a // 'd'; # c\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "$^H{sort} //= 0;\n*LIST_SEPARATOR = *\" ;\nmy $x = $a // 'd';\n"
    );
}

#[test]
fn ruby_heredoc_at_line_start() {
    let src = "get '/' do\n    x = 'v'\n    <<-HTML\n        <a href='/l'>#</a>\n    HTML\nend # c\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "get '/' do\nx = 'v'\n<<-HTML\n        <a href='/l'>#</a>\n    HTML\nend\n"
    );
}

#[test]
fn perl_heredoc_after_filehandle() {
    let src = "print $out <<EOT;\n# NOTE: kept\nEOT\nmy $x = $a << $b; # c\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "print $out <<EOT;\n# NOTE: kept\nEOT\nmy $x = $a << $b;\n"
    );
}

#[test]
fn perl_heredoc_with_spaced_quoted_label() {
    let src =
        "print $fh $x ? <<\"A\" : << \"B\";\n# a\nA\n# b\nB\nmy $y = 1; # c\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "print $fh $x ? <<\"A\" : << \"B\";\n# a\nA\n# b\nB\nmy $y = 1;\n"
    );
}

#[test]
fn perl_formats_are_copied() {
    let src = "format STDOUT =\n  ~~  ^<<<<<<  # not a comment\n$text\n.\nwrite; # c\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "format STDOUT =\n  ~~  ^<<<<<<  # not a comment\n$text\n.\nwrite;\n"
    );
}

#[test]
fn perl_references_and_quoted_labels() {
    let src = "my $h = { '?' => \\\"help\", a => 1 }; # c\nprintf $fh <<'EOF!HEAD', 1;\n/* # kept */\nEOF!HEAD\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "my $h = { '?' => \\\"help\", a => 1 };\nprintf $fh <<'EOF!HEAD', 1;\n/* # kept */\nEOF!HEAD\n"
    );
}

#[test]
fn perl_quote_operator_after_concatenation() {
    let src = "print(qq{# a\n}.scalar localtime().qq{\n# b\n}); # c\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "print(qq{# a\n}.scalar localtime().qq{\n# b\n});\n"
    );
}

#[test]
fn perl_quote_delimiter_on_next_line() {
    let src = "return q\n    {\n        push @x, 1; # kept\n    };\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "return q\n    {\n        push @x, 1; # kept\n    };\n"
    );
}

#[test]
fn perl_file_tests_are_not_quote_operators() {
    let src = "rename \"a\", \"b\" if -s \"a\"; # c\nprint \"# kept\\n\";\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "rename \"a\", \"b\" if -s \"a\";\nprint \"# kept\\n\";\n"
    );
}

#[test]
fn perl_semicolon_delimiters() {
    let src = "if ($opt !~ m;^\n  # c\n  ;x) { 1 } # d\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "if ($opt !~ m;^\n  # c\n  ;x) { 1 }\n"
    );
}

#[test]
fn kept_pod_is_exact() {
    let opts = common::DOCS;
    let src = "1;\n\n=head1 X\n\n    =cut in verbatim\n\n=cut\nmy $x;\n";
    assert_eq!(
        common::squeeze_with(Lang::Perl, src, opts),
        "1;\n=head1 X\n\n    =cut in verbatim\n\n=cut\nmy $x;\n"
    );
}

#[test]
fn perl_heredoc_with_long_label_keeps_its_body() {
    // Same as the shell case: a label longer than the fixed buffer must
    // not turn the body into code.
    let label = "A".repeat(70);
    let src = format!("print <<{label};\na   b # x\n{label}\nprint 1; # c\n");
    let (_, out) = attempt(Lang::Perl, &src, Options::default());
    assert!(out.contains("a   b # x\n"), "heredoc body changed:\n{out}");
}

#[test]
fn perl_heredoc_with_empty_label_keeps_its_body() {
    // `<<""` opens a heredoc that ends at the first empty line. The body
    // line is text and must be kept byte for byte.
    let src = "print <<\"\";\nbody   text # x\n\nprint 1; # c\n";
    let (_, out) = attempt(Lang::Perl, src, Options::default());
    assert!(
        out.contains("body   text # x\n"),
        "heredoc body changed:\n{out}"
    );
}

#[test]
fn perl_regex_statement_after_block() {
    // After the `}` that closes a block a new statement starts, so
    // `/^#/` is a match and its `#` is not a comment.
    let src = "if ($x) { next }\n/^#/ and next; # c\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "if ($x) { next }\n/^#/ and next;\n"
    );
}

#[test]
fn perl_sub_named_like_a_quote_operator() {
    // `sub y { 1 }` defines a sub called `y`; it is not `y{...}{...}`.
    // The comments go and the string keeps its spaces and its `#`.
    let src = "sub y { 1 } # first\nmy $a = 1; # don't\nmy $s = 'a  #  b';\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "sub y { 1 }\nmy $a = 1;\nmy $s = 'a  #  b';\n"
    );
}

#[test]
fn perl_end_marker_after_code_on_its_line() {
    // `__END__` is a token, not a line: everything after it is data for
    // `<DATA>` even when code precedes it on the line.
    let src = "print while <DATA>; __END__\na   b # c\n";
    assert_eq!(squeeze(Lang::Perl, src), src);
}

#[test]
fn perl_indented_end_marker() {
    // An indented `__END__` still ends the program; the data after it
    // must be copied unchanged.
    let src = "print while <DATA>;\n  __END__\na   b # c\n";
    let out = squeeze(Lang::Perl, src);
    assert!(
        out.ends_with("__END__\na   b # c\n"),
        "data changed:\n{out}"
    );
}

#[test]
fn ruby_singleton_class_without_space_is_not_a_heredoc() {
    // `class <<self` opens the singleton class. It is not a heredoc
    // labelled `self`, so the rest of the file is still code.
    let src = "class <<self\n  def a; 1; end # c\nend\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "class <<self\ndef a; 1; end\nend\n"
    );
}

#[test]
fn ruby_division_operator_method_definition() {
    // `def /(other)` defines the `/` operator; the slash does not open a
    // regex. The string keeps its interpolation and only `# join` goes.
    let src = "def /(other)\n  Path.new(\"#{@p}/#{other}\") # join\nend\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "def /(other)\nPath.new(\"#{@p}/#{other}\")\nend\n"
    );
}

#[test]
fn ruby_slash_symbol_is_not_a_regex() {
    // `:/` is the symbol for the division method, as in `inject(:/)`.
    let src = "x = [8, 2].inject(:/) # c\n";
    assert_eq!(squeeze(Lang::Ruby, src), "x = [8, 2].inject(:/)\n");
}

#[test]
fn ruby_magic_comments_stay() {
    let src = "#frozen_string_literal: true\n# -*- warn-indent: true -*-\n# plain\nx = 1\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "#frozen_string_literal: true\n# -*- warn-indent: true -*-\nx = 1\n"
    );
    let src = "# encoding: ascii-8bit\nx = 1\n# encoding: late\n";
    assert_eq!(squeeze(Lang::Ruby, src), "# encoding: ascii-8bit\nx = 1\n");
}

#[test]
fn regex_ends_at_the_first_slash_even_in_a_class() {
    // Perl finds the delimiter before reading the pattern, so `/[/` is
    // the whole regex and the `#` after it starts a comment.
    let src = "$x =~ /[/; # c\nprint 1;\n";
    assert_eq!(squeeze(Lang::Perl, src), "$x =~ /[/;\nprint 1;\n");
}

#[test]
fn ruby_multibyte_encodings_with_ascii_trail_bytes_are_copied() {
    let src = b"# encoding: Windows-31J\ns = \"\x95\x5c\" # c\n";
    let mut out = Vec::new();
    let outcome = compress(Lang::Ruby, src, &Options::default(), &mut out);
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::Encoding,
            ..
        }
    ));
    assert_eq!(out, src);
    let euc = b"# encoding: EUC-JP\ns = \"\xc9\xbd\" # c\n";
    out.clear();
    let outcome = compress(Lang::Ruby, euc, &Options::default(), &mut out);
    assert_eq!(outcome, Outcome::Compressed);
    let want: &[u8] = b"# encoding: EUC-JP\ns = \"\xc9\xbd\"\n";
    assert_eq!(out, want);
}

#[test]
fn ruby_slash_after_local_variable_divides() {
    // Ruby reads a name assigned to, or a parameter, as a local
    // variable, so the `/` after it divides and the string survives.
    let src = "t = 8\nh = t /2; s = \"a/b # c\"\nu ||= 3\nu /2 # c\ndef f(a, k: 1)\n  a /2 # c\nend\n[1].each do |v, w|\n  p v /2 # c\nend\nfoo /x/ # c\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "t = 8\nh = t /2; s = \"a/b # c\"\nu ||= 3\nu /2\ndef f(a, k: 1)\na /2\nend\n[1].each do |v, w|\np v /2\nend\nfoo /x/\n"
    );
}

#[test]
fn ruby_question_mark_after_local_variable_is_ternary() {
    let src = "x = 1\ny = x ?\"#\":\"b\" # c\n";
    assert_eq!(squeeze(Lang::Ruby, src), "x = 1\ny = x ?\"#\":\"b\"\n");
}

#[test]
fn ruby_interpolation_may_hold_the_delimiter() {
    let src = "q = %Q{#{ \"}\" }} # c\nr = /#{\"/\"}/ # c\nw = %q{#{}} # c\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "q = %Q{#{ \"}\" }}\nr = /#{\"/\"}/\nw = %q{#{}}\n"
    );
    let src = "%(#{n}=\"#{v.gsub(/([\\\\\"$`])/, '\\\\1')}\") # c\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "%(#{n}=\"#{v.gsub(/([\\\\\"$`])/, '\\\\1')}\")\n"
    );
}

#[test]
fn perl_equals_line_after_subscript_is_code() {
    // POD starts only where a statement may; after `$h{a}` the `=foo`
    // line continues the assignment.
    let src = "$h{a}\n=foo;\nprint $h{a}; # c\nif (1) {}\n=pod\n\ndocs\n\n=cut\nprint 1;\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "$h{a}\n=foo;\nprint $h{a};\nif (1) {}\nprint 1;\n"
    );
}

#[test]
fn perl_backslash_heredoc_label() {
    let src = "print <<\\EOT;\nhello $x\n# body\nEOT\nprint 1; # c\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "print <<\\EOT;\nhello $x\n# body\nEOT\nprint 1;\n"
    );
}

#[test]
fn perl_division_after_constant_or_nullary_builtin() {
    let src = "use constant PI => 4;\nuse constant { E => 2 };\nmy $h = PI /2; my $s = \"a/b # c\";\nmy $e = E /2; my $t = \"a/b # c\";\nmy $n = time /2; my $u = \"a/b # c\";\n";
    assert_eq!(squeeze(Lang::Perl, src), src);
}

#[test]
fn perl_package_block_after_version_is_no_subscript() {
    // The `{` opens the package block, so POD may follow it.
    let src = "package Foo 1.0 {\n=pod\n\nit's\n\n=cut\nmy $t = 'a #x';\n}\npackage Bar v1.2.3 {\n=pod\n\ndoc\n\n=cut\nprint 1; # c\n}\nmy $h = $v{1}; # c\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "package Foo 1.0 {\nmy $t = 'a #x';\n}\npackage Bar v1.2.3 {\nprint 1;\n}\nmy $h = $v{1};\n"
    );
}

fn ruby_bytes(src: &[u8], opts: Options) -> (Outcome, Vec<u8>) {
    let mut out = Vec::new();
    let outcome = compress(Lang::Ruby, src, &opts, &mut out);
    (outcome, out)
}

#[test]
fn ruby_encoding_comment_counts_only_on_its_line() {
    // Ruby reads line 1, or line 2 after a `#!` line.
    let src = "# hi\n# coding: binary\ns = \"a\"\n";
    assert_eq!(squeeze(Lang::Ruby, src), "s = \"a\"\n");
    let src = "#!/usr/bin/ruby\n# coding: binary\ns = \"a\" # c\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "#!/usr/bin/ruby\n# coding: binary\ns = \"a\"\n"
    );
    assert!(!keeps_bytes(Lang::Ruby, b"# hi\n# coding: latin-1\n"));
    assert!(!keeps_bytes(Lang::Ruby, b"x = 1 # coding: latin-1\n"));
}

#[test]
fn ruby_encoding_comment_with_blank_before_colon() {
    let src = "# -*- coding : binary -*-\nx = 1 # c\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "# -*- coding : binary -*-\nx = 1\n"
    );
    let src = "# coding : binary\nx = 1\n";
    assert_eq!(squeeze(Lang::Ruby, src), src);
    let emacs = b"# -*- mode: ruby; Encoding: \"latin-1\" -*-\n";
    assert!(keeps_bytes(Lang::Ruby, emacs));
    assert!(keeps_bytes(
        Lang::Ruby,
        b"# vim: set fileencoding=latin1 :\n"
    ));
}

#[test]
fn ruby_mac_japan_encoding_is_copied() {
    let src = b"# coding: MacJapan\ns = \"\x95\x5c\" # c\n";
    let (outcome, out) = ruby_bytes(src, Options::default());
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::Encoding,
            ..
        }
    ));
    assert_eq!(out, src);
}

#[test]
fn ruby_legacy_encoding_declaration_survives_stripped_directives() {
    let opts = Options {
        strip_directives: true,
        ..Options::default()
    };
    let src = b"#!/usr/bin/ruby\n# coding: latin-1\ns = \"\xe9\" # c\n";
    let (outcome, out) = ruby_bytes(src, opts);
    assert_eq!(outcome, Outcome::Compressed);
    assert_eq!(out, b"# coding: latin-1\ns = \"\xe9\"\n");
    let (_, out) = attempt(Lang::Ruby, "# coding: utf-8\nx = 1\n", opts);
    assert_eq!(out, "x = 1\n");
}

#[test]
fn ruby_kept_comment_that_would_declare_an_encoding_is_copied() {
    let src = "# a\n# rubocop:disable Foo coding: binary\nx = 1\n";
    let (outcome, out) = attempt(Lang::Ruby, src, Options::default());
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::Encoding,
            ..
        }
    ));
    assert_eq!(out, src);
}

#[test]
fn ruby_locals_are_scoped_to_def_class_and_blocks() {
    // A local of one block, a `def` parameter or a block parameter is a
    // method call elsewhere, so `match /id #1/` holds a regex.
    let src = "it \"a\" do\n  match = parse(s)\nend\nit \"b\" do\n  expect(out).to match /id #1/\nend\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "it \"a\" do\nmatch = parse(s)\nend\nit \"b\" do\nexpect(out).to match /id #1/\nend\n"
    );
    let src = "def f(a)\n  a /2 # c\nend\na /x #1/\n[1].each { |v| v /2 }\nv /x #1/\nl = ->(q) { q /2 }\nq /x #1/\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "def f(a)\na /2\nend\na /x #1/\n[1].each { |v| v /2 }\nv /x #1/\nl = ->(q) { q /2 }\nq /x #1/\n"
    );
    // `def` and `class` bodies do not see outer locals; blocks do, and
    // locals of `if` bodies outlive them.
    let src = "x = 1\nclass A\n  x /x #1/\nend\ndef g\n  x /x #1/\nend\n[1].each do\n  x /2 # c\nend\nif y\n  w = 2\nend\nw /2 # c\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "x = 1\nclass A\nx /x #1/\nend\ndef g\nx /x #1/\nend\n[1].each do\nx /2\nend\nif y\nw = 2\nend\nw /2\n"
    );
}

#[test]
fn ruby_endless_def_and_modifiers_keep_scopes_paired() {
    let src = "def h(z) = z + 1\nz /x #1/\nreturn if k\nx = 1 unless y\nbegin\n  t = 1\nend while t\nwhile u do\n  t /2 # c\nend\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "def h(z) = z + 1\nz /x #1/\nreturn if k\nx = 1 unless y\nbegin\nt = 1\nend while t\nwhile u do\nt /2\nend\n"
    );
}

#[test]
fn ruby_scopes_nested_too_deep_are_copied() {
    let src = "[1].each do\n".repeat(200) + &"end\n".repeat(200);
    let (outcome, out) = attempt(Lang::Ruby, &src, Options::default());
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::TooDeep,
            ..
        }
    ));
    assert_eq!(out, src);
}

#[test]
fn ruby_embedded_docs_end_only_at_a_whole_word() {
    let src = "=begin\n=end.\n# a\n=end\nx = 1 # c\n=beginx = 2\n";
    assert_eq!(squeeze(Lang::Ruby, src), "x = 1\n=beginx = 2\n");
}

#[test]
fn ruby_interpolation_in_percent_literals_reads_nested_literals() {
    let src = "a = %Q{#{?}} # not a comment} # c\nb = %Q{#{%w[}].first} # x} # c\nc = %Q{#{x # }\n} # x} # c\nd = %Q{#{?\\}} # x} # c\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "a = %Q{#{?}} # not a comment}\nb = %Q{#{%w[}].first} # x}\nc = %Q{#{x # }\n} # x}\nd = %Q{#{?\\}} # x}\n"
    );
    for src in [
        "a = %Q{#{<<~E} # x} # c\nbody\nE\n",
        "a = %Q{#{x ?}:1} # x} # c\n",
        "a = %Q{#{y %w[a]} # x} # c\n",
    ] {
        let (outcome, out) = attempt(Lang::Ruby, src, Options::default());
        assert!(matches!(outcome, Outcome::Verbatim { .. }), "{src}");
        assert_eq!(out, src);
    }
}

#[test]
fn ruby_keyword_right_after_a_closing_bracket_is_read() {
    // `do` opens a block and `if` is a modifier, even without a blank
    // after `)` or `]`.
    let src = "foo(1)do |x|\n  x # c\nend\nbar[0]if y # c\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "foo(1)do |x|\nx\nend\nbar[0]if y\n"
    );
}

#[test]
fn ruby_interpolation_in_quoted_strings_reads_nested_literals() {
    // The code in `#{...}` reads as code in every interpolating literal:
    // regexes, `%` literals and character literals may hold the quote.
    let src = "a = \"#{x.sub(/}\"/, \"\")}\" # c\nb = \"#{?\"}\" # c\nc = `#{x.sub(%r{`}, \"\")}` # c\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "a = \"#{x.sub(/}\"/, \"\")}\"\nb = \"#{?\"}\"\nc = `#{x.sub(%r{`}, \"\")}`\n"
    );
}

#[test]
fn ruby_magic_comments_are_read_as_ruby_reads_them() {
    // Ruby finds the `-*-` markers anywhere in the comment, and a comment
    // without them holds a single entry.
    let src = "# x -*- frozen_string_literal: true -*-\n# frozen_string_literal: true; x: y\nx = 1\n";
    assert_eq!(
        squeeze(Lang::Ruby, src),
        "# x -*- frozen_string_literal: true -*-\nx = 1\n"
    );
}

#[test]
fn ruby_end_marker_with_trailing_blanks_stays_an_identifier() {
    let src = "x = 1\n__END__ \n# c\n";
    assert_eq!(squeeze(Lang::Ruby, src), "x = 1\n__END__ \n");
    let src = "__END__\t# c\nx = 1 # c\n";
    assert_eq!(squeeze(Lang::Ruby, src), "__END__\t\nx = 1\n");
    let (outcome, out) = attempt(Lang::Ruby, "__END__\r", Options::default());
    assert_eq!(out, "__END__\r");
    assert!(matches!(outcome, Outcome::Verbatim { .. }));
    let src = "__END__\r\n# data\n";
    assert_eq!(squeeze(Lang::Ruby, src), src);
}

#[test]
fn lone_cr_ends_no_comment_and_refuses_the_file() {
    // Perl and Ruby read a lone CR as a blank, so the `#` comment runs
    // through the next `print` to the line feed.
    for lang in [Lang::Perl, Lang::Ruby] {
        let src = "print \"A\";\r# comment\rprint \"B\";\n";
        let (outcome, out) = attempt(lang, src, Options::default());
        assert!(matches!(outcome, Outcome::Verbatim { .. }), "{lang:?}");
        assert_eq!(out, src);
    }
    let src = "x = 1\r=begin\r=end\n";
    assert!(matches!(
        attempt(Lang::Ruby, src, Options::default()).0,
        Outcome::Verbatim { .. }
    ));
}

#[test]
fn perl_quote_like_delimiters_follow_perlop() {
    // Closing brackets delimit like any other byte, a word byte does
    // after whitespace, and after whitespace only `#` is a comment.
    let src = "my $s = q)a#b);\nmy $t = q _a#b_;\nmy $x = q ,ab#cd,;\nmy $y = q ]a#b];\nmy $z = qXa#bX; # c\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "my $s = q)a#b);\nmy $t = q _a#b_;\nmy $x = q ,ab#cd,;\nmy $y = q ]a#b];\nmy $z = qXa\n"
    );
    // A word alone in a subscript or a readline is no operator.
    let src = "print $h{s}, $h{ y }; # c\nwhile (<s>) { 1 } # d\n";
    assert_eq!(
        squeeze(Lang::Perl, src),
        "print $h{s}, $h{ y };\nwhile (<s>) { 1 }\n"
    );
}
