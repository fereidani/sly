#![allow(missing_docs)]

mod common;

use common::{DOCS, TIGHT, attempt, squeeze, squeeze_with};
use sly::{Lang, Options, Outcome};

fn ps(src: &str) -> String {
    squeeze(Lang::PowerShell, src)
}

fn verbatim(src: &str) -> bool {
    let (outcome, _) = attempt(Lang::PowerShell, src, Options::default());
    matches!(outcome, Outcome::Verbatim { .. })
}

const STRIP: Options = Options {
    keep_docs: false,
    strip_directives: true,
    line_numbers: false,
    tight: false,
};

#[test]
fn extensions_and_names_select_powershell() {
    for ext in ["ps1", "psm1", "psd1", "PS1"] {
        assert_eq!(Lang::from_extension(ext), Some(Lang::PowerShell));
    }
    assert_eq!(Lang::from_name("powershell"), Some(Lang::PowerShell));
    assert_eq!(Lang::from_name("pwsh"), Some(Lang::PowerShell));
    assert!(!Lang::PowerShell.tight_safe());
}

#[test]
fn line_comments_and_indentation_go() {
    let src = "# head\nif ($a) {  # why\n    Write-Host  'x'\n}\n";
    assert_eq!(ps(src), "if ($a) {\nWrite-Host 'x'\n}\n");
}

#[test]
fn every_line_break_stays() {
    let src = "$a = @(\n  1,\n  2\n)\n";
    assert_eq!(ps(src), "$a = @(\n1,\n2\n)\n");
}

#[test]
fn hash_inside_a_word_is_not_a_comment() {
    assert_eq!(ps("echo a#b # c\n"), "echo a#b # c\n");
    assert_eq!(ps("echo -a#b\n"), "echo -a#b\n");
}

#[test]
fn hash_after_a_word_with_quotes_later_is_refused() {
    assert!(verbatim("foo $a#'x\n'\n"));
    assert!(verbatim("foo $a#\"x\n"));
}

#[test]
fn hash_after_a_token_end_starts_a_comment() {
    assert_eq!(ps("\"a\"#c\n(1)#c\n{x}#c\n"), "\"a\"\n(1)\n{x}\n");
}

#[test]
fn escaped_hash_is_text() {
    assert_eq!(ps("echo `#x # c\n"), "echo `#x\n");
    assert_eq!(ps("echo `#x#c\n"), "echo `#x#c\n");
}

#[test]
fn block_comments_read_as_a_space() {
    assert_eq!(ps("a <# x #> b\n"), "a b\n");
    assert_eq!(ps("a <# x\n y #> b\n"), "a b\n");
    assert_eq!(ps("a <# <# x #> b\n"), "a b\n");
}

#[test]
fn glued_block_comment_is_refused() {
    assert!(verbatim("$a<#x#>\n"));
}

#[test]
fn unterminated_forms_are_copied() {
    assert!(verbatim("a <# x\n"));
    assert!(verbatim("'abc\n"));
    assert!(verbatim("\"abc\n"));
    assert!(verbatim("@\"\nabc\n"));
    assert!(verbatim("${abc\n"));
}

#[test]
fn comment_based_help_is_documentation() {
    let src = "<#\n.SYNOPSIS\n    Does x.\n#>\nfunction f { }\n";
    assert_eq!(ps(src), "function f { }\n");
    let kept = squeeze_with(Lang::PowerShell, src, DOCS);
    assert_eq!(kept, src);
    assert_eq!(squeeze_with(Lang::PowerShell, "<# x #>\n1\n", DOCS), "1\n");
}

#[test]
fn line_comment_help_groups_are_documentation() {
    let src = "function f {\n  # .SYNOPSIS\n  #   Does x.\n  # note\n  param()\n}\n# plain\n";
    assert_eq!(ps(src), "function f {\nparam()\n}\n");
    let kept = squeeze_with(Lang::PowerShell, src, DOCS);
    assert_eq!(
        kept,
        "function f {\n# .SYNOPSIS\n#   Does x.\n# note\nparam()\n}\n"
    );
}

#[test]
fn requires_and_regions_are_directives() {
    let src = "#Requires -Version 5\n#REQUIRES -Modules X\n#region Setup\n$a = 1 # c\n#endregion\n";
    assert_eq!(
        ps(src),
        "#Requires -Version 5\n#REQUIRES -Modules X\n#region Setup\n$a = 1\n#endregion\n"
    );
    assert_eq!(squeeze_with(Lang::PowerShell, src, STRIP), "$a = 1\n");
    assert_eq!(ps("#regional\n1\n"), "1\n");
}

#[test]
fn signature_blocks_stay_byte_for_byte() {
    let sig = "# SIG # Begin signature block\r\n# MIIa  \r\n#   b\r\n# SIG # End signature block";
    let src = format!("Write-Host 1  # c\r\n\r\n{sig}\r\n");
    let out = squeeze_with(Lang::PowerShell, &src, STRIP);
    assert_eq!(out, format!("Write-Host 1\n{sig}\n"));
}

#[test]
fn shebang_is_a_directive() {
    assert_eq!(
        ps("#!/usr/bin/env pwsh\n# c\n1\n"),
        "#!/usr/bin/env pwsh\n1\n"
    );
}

#[test]
fn single_quoted_strings_keep_their_bytes() {
    let src = "$a = 'it''s # not  a comment\n  <# nor this'\n";
    assert_eq!(ps(src), src);
}

#[test]
fn double_quoted_strings_keep_their_bytes() {
    let src = "$a = \"a`\"b # c \"\" `$x  $(1 # in code\n)\"\n";
    assert_eq!(ps(src), src);
}

#[test]
fn subexpressions_in_strings_count_parentheses_only() {
    let src = "$a = \"$(')')\" # c\n$b = \"$(\"\")\" # d\n";
    assert_eq!(ps(src), "$a = \"$(')')\"\n$b = \"$(\"\")\"\n");
}

#[test]
fn typographic_quotes_delimit_strings() {
    let src = "$a = \u{2018}x # y\u{2019} # c\n$b = \u{201c}x # y\u{201d}\n";
    assert_eq!(
        ps(src),
        "$a = \u{2018}x # y\u{2019}\n$b = \u{201c}x # y\u{201d}\n"
    );
}

#[test]
fn here_strings_keep_their_bytes() {
    let src =
        "$a = @\"\n  x # y\n  \"@\n  <# z #>\n\"@ # c\n$b = @'\n a '@\n'@\n";
    assert_eq!(
        ps(src),
        "$a = @\"\n  x # y\n  \"@\n  <# z #>\n\"@\n$b = @'\n a '@\n'@\n"
    );
}

#[test]
fn here_string_subexpressions_hide_the_closer() {
    let src = "$a = @\"\n$(\n\"@\n)\n\"@\n";
    assert_eq!(ps(src), src);
    let escaped = "$a = @\"\nx`\n\"@\n\"@\n";
    assert_eq!(ps(escaped), escaped);
}

#[test]
fn here_string_header_must_end_its_line() {
    assert!(verbatim("$a = @\" x\n\"@\n"));
}

#[test]
fn glued_here_string_needs_both_readings_to_agree() {
    let plain = "$x =@'\n  plain # text\n'@ # c\n";
    assert_eq!(ps(plain), "$x =@'\n  plain # text\n'@\n");
    assert_eq!(ps("$x =@'\na\n'@#c\n"), "$x =@'\na\n'@#c\n");
    assert!(verbatim("$x =@\"\n\"q\"\n\"@\n"));
    assert!(verbatim("$x =@\"\n$(1)\n\"@\n"));
}

#[test]
fn backtick_continues_lines() {
    let src = "Get-Item `\n    -Path x `\r\n  -Force\n";
    assert_eq!(ps(src), "Get-Item `\n -Path x `\r\n -Force\n");
    assert_eq!(ps("a`\n  b\n"), "a`\n b\n");
}

#[test]
fn comment_after_backtick_space_ends_the_line() {
    assert_eq!(ps("foo ` # c\nbar\n"), "foo ` \nbar\n");
}

#[test]
fn braced_variables_hold_any_byte() {
    assert_eq!(ps("${a #b} # c\n"), "${a #b}\n");
    assert_eq!(ps("${a}#c\n"), "${a}#c\n");
    assert_eq!(ps("${a`}b} # c\n"), "${a`}b}\n");
}

#[test]
fn glued_subexpression_counts_parentheses() {
    assert_eq!(ps("echo a$(1 + 1)#c\n"), "echo a$(1 + 1)#c\n");
    assert!(verbatim("echo a$(\")\")\n"));
}

#[test]
fn spaces_stay_in_tight_mode() {
    let src = "$a = 1 + 2\nGet-Item -Path x\n";
    assert_eq!(squeeze_with(Lang::PowerShell, src, TIGHT), src);
}

#[test]
fn crlf_line_endings() {
    assert_eq!(ps("$a = 1 # c\r\n$b = 2\r\n"), "$a = 1\n$b = 2\n");
}

#[test]
fn hash_after_a_number_or_variable_opening_a_pipeline_is_a_comment() {
    // Expression mode ends a number or variable before `#`; command mode
    // reads `42#` or `$a#b` as one argument.
    let src = "$n = $max# note\n$x# c\n$s += 1#c\n(42#c\n";
    assert_eq!(ps(src), "$n = $max\n$x\n$s += 1\n(42\n");
    let src = "Write-Output 42# arg\nfoo $a#b\nWrite-Output `\n  $y#z\nfoo | # c\n\n$q#r\n";
    assert_eq!(
        ps(src),
        "Write-Output 42# arg\nfoo $a#b\nWrite-Output `\n $y#z\nfoo |\n$q#r\n"
    );
}

#[test]
fn stop_parsing_passes_the_line_on_as_written() {
    let src = "icacls x --% /grant \"a | b\" # not a comment | Out-Null # c\ncmd --% a  #b && echo z # d\n";
    assert_eq!(
        squeeze(Lang::PowerShell, src),
        "icacls x --% /grant \"a | b\" # not a comment | Out-Null\ncmd --% a  #b && echo z\n"
    );
}

#[test]
fn glued_comment_after_an_expression_statement() {
    // A statement that opens with a variable or a number is read in
    // expression mode, where a variable or a number ends before `#`.
    let src = "$a=1#c\n$x -ne $y# c\n$i++# c\n$a -= 2#c\nfoo; $v = 1#c\n";
    assert_eq!(
        squeeze(Lang::PowerShell, src),
        "$a=1\n$x -ne $y\n$i++\n$a -= 2\nfoo; $v = 1\n"
    );
    let src =
        "Write-Output 42# x\n$a = foo $b#c\n@{a=1#c}\nWrite-Output $a#b\n";
    assert_eq!(squeeze(Lang::PowerShell, src), src);
}
