#![allow(missing_docs)]

mod common;

use common::{attempt, squeeze};
use sly::{Lang, Options, Outcome};

fn sh(src: &str) -> String {
    squeeze(Lang::Shell, src)
}

#[test]
fn hash_starts_a_comment_only_at_a_word() {
    let src = "#!/bin/sh\n# note\necho $# ${#a} a#b \\# 'x # y' # gone\n";
    assert_eq!(sh(src), "#!/bin/sh\necho $# ${#a} a#b \\# 'x # y'\n");
}

#[test]
fn double_quotes_hold_substitutions() {
    let src = "x=\"$(echo \"#\" ) # kept\" # gone\n";
    assert_eq!(sh(src), "x=\"$(echo \"#\" ) # kept\"\n");
}

#[test]
fn heredoc_bodies_are_untouched() {
    let src = "cat <<-EOF; cat <<'X'\n\t# body one\n\tEOF\n  # body two\nX\necho done # c\n";
    assert_eq!(
        sh(src),
        "cat <<-EOF; cat <<'X'\n\t# body one\n\tEOF\n  # body two\nX\necho done\n"
    );
}

#[test]
fn arithmetic_shift_is_not_a_heredoc() {
    let src = "  y=$(( x << 2 )) # c\n  (( z <<= 1 ))\n";
    assert_eq!(sh(src), "y=$(( x << 2 ))\n(( z <<= 1 ))\n");
}

#[test]
fn shellcheck_directives_stay() {
    assert_eq!(
        sh("# shellcheck disable=SC2086\necho $x\n"),
        "# shellcheck disable=SC2086\necho $x\n"
    );
}

#[test]
fn shell_hash_inside_unquoted_parameter_expansion_is_not_a_comment() {
    // `${x/ #/-}` replaces " #" with "-". The `#` follows a space but is
    // inside the expansion, so it must stay and only `# c` is removed.
    let src = "echo ${x/ #/-} # c\n";
    assert_eq!(squeeze(Lang::Shell, src), "echo ${x/ #/-}\n");
}

#[test]
fn shell_spaces_inside_unquoted_parameter_expansion_are_kept() {
    // `${x//  /_}` replaces every run of two spaces. Collapsing the
    // pattern to one space changes what the expansion matches.
    let src = "echo ${x//  /_} # c\n";
    assert_eq!(squeeze(Lang::Shell, src), "echo ${x//  /_}\n");
}

#[test]
fn shell_hash_after_escaped_space_is_not_a_comment() {
    // `a\ #b` is the single word "a #b": the escaped space does not end
    // the word, so `#b` is not a comment.
    let src = "echo a\\ #b # c\n";
    assert_eq!(squeeze(Lang::Shell, src), "echo a\\ #b\n");
}

#[test]
fn shell_hash_after_paren_in_regex_is_not_a_comment() {
    // Inside `[[ =~ ]]` the `(` groups a regex, so `#` after it is part
    // of the pattern.
    let src = "[[ $x =~ ^(#|;) ]] && echo y # c\n";
    assert_eq!(squeeze(Lang::Shell, src), "[[ $x =~ ^(#|;) ]] && echo y\n");
}

#[test]
fn shell_case_pattern_inside_quoted_command_substitution() {
    // The `)` of the case pattern `a)` does not close `$(`. The inner
    // string "a   b" is a literal and must keep its three spaces.
    let src = "x=\"$(case $y in a) echo \"a   b\";; esac)\" # c\n";
    assert_eq!(
        squeeze(Lang::Shell, src),
        "x=\"$(case $y in a) echo \"a   b\";; esac)\"\n"
    );
}

#[test]
fn shell_hash_inside_quoted_parameter_expansion() {
    // Valid Bash: the `#` belongs to the pattern of `${x/ #/-}`. The file
    // must be compressed, not copied with an anomaly.
    let src = "echo \"${x/ #/-}\" # c\n";
    assert_eq!(squeeze(Lang::Shell, src), "echo \"${x/ #/-}\"\n");
}

#[test]
fn shell_heredoc_inside_quoted_command_substitution() {
    // The apostrophe is heredoc text, not the start of a quoted string,
    // so the file is valid and must be compressed.
    let src = "y=\"$(cat <<EOF\nit's\nEOF\n)\" # c\n";
    assert_eq!(
        squeeze(Lang::Shell, src),
        "y=\"$(cat <<EOF\nit's\nEOF\n)\"\n"
    );
}

#[test]
fn shell_heredoc_with_long_label_keeps_its_body() {
    // A label of any length is legal, and its body is text.
    let label = "A".repeat(300);
    let src = format!("cat <<{label}\na   b # x\n{label}\necho d # c\n");
    let want = format!("cat <<{label}\na   b # x\n{label}\necho d\n");
    assert_eq!(sh(&src), want);
}

#[test]
fn many_heredocs_on_one_line() {
    let labels = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"];
    let mut src = String::from("cat");
    for label in labels {
        src.push_str(" <<");
        src.push_str(label);
    }
    let mut want = src.clone();
    src.push_str(" # c\n");
    want.push('\n');
    for label in labels {
        let body = format!("  {label} # body\n{label}\n");
        src.push_str(&body);
        want.push_str(&body);
    }
    src.push_str("echo d # c\n");
    want.push_str("echo d\n");
    assert_eq!(sh(&src), want);
}

#[test]
fn a_lone_carriage_return_is_refused() {
    // The shell reads a lone CR as a byte of a word, which ends no
    // command and no comment.
    let src = "echo a\reb # c\necho z\n";
    let (outcome, out) = attempt(Lang::Shell, src, Options::default());
    assert_eq!(out, src);
    assert!(matches!(outcome, Outcome::Verbatim { .. }));
    let opts = Options {
        line_numbers: true,
        ..Options::default()
    };
    let (_, out) = attempt(Lang::Shell, "echo a\recho b\n", opts);
    assert_eq!(out, "1|echo a\recho b\n");
}

#[test]
fn case_in_a_function_body_inside_a_substitution() {
    // The body after `function NAME` starts a command, so its `case`
    // pattern does not close the substitution.
    let src =
        "x=$(function f { case $1 in a) echo \"a   b\";; esac; }; f a)#c # d\n";
    assert_eq!(
        sh(src),
        "x=$(function f { case $1 in a) echo \"a   b\";; esac; }; f a)#c\n"
    );
}

#[test]
fn here_string_opens_no_heredoc() {
    let src = "read -r x <<< \"\"\ncat <<EOF\n  -h  # help\n\nEOF\n";
    assert_eq!(sh(src), src);
    let src = "x=\"$(cat <<< \"\")\"\ncat <<EOF\n  # body\nEOF\n";
    assert_eq!(sh(src), src);
}

#[test]
fn hash_after_substitution_is_part_of_the_word() {
    let src = "echo $(echo q)#r $((1+2))#c <(x)#y # gone\n(echo a)#c\n";
    assert_eq!(sh(src), "echo $(echo q)#r $((1+2))#c <(x)#y\n(echo a)\n");
    let src = "a=$(case a in a) echo;; esac)#c\n";
    assert_eq!(sh(src), src);
    let src = "x=\"$(echo $((1))#c <(y)#z)\" # gone\n";
    assert_eq!(sh(src), "x=\"$(echo $((1))#c <(y)#z)\"\n");
}

#[test]
fn ansi_quote_inside_substitution_has_escapes() {
    let src = "a=\"$(echo $'\\'' \"q  r\")\"   # c\necho ${x:-$'\\''}  # c\n";
    assert_eq!(
        sh(src),
        "a=\"$(echo $'\\'' \"q  r\")\"\necho ${x:-$'\\''}\n"
    );
}

#[test]
fn hash_after_line_continuation_in_a_word() {
    assert_eq!(sh("echo a\\\n#b\necho z\n"), "echo a\\\n#b\necho z\n");
    assert_eq!(sh("echo a \\\n#b\necho z\n"), "echo a \\\n\necho z\n");
    let src = "echo \"$(echo a\\\n#b)\"\n";
    assert_eq!(sh(src), src);
}

#[test]
fn carriage_return_is_part_of_a_heredoc_line() {
    let src = "cat <<EOF\n  a\nEOF\r\n  # c\nEOF\n";
    assert_eq!(sh(src), src);
    let src = "cat <<EOF\r\nbody\r\nEOF\r\necho   after # c\r\n";
    assert_eq!(sh(src), "cat <<EOF\r\nbody\r\nEOF\r\necho after\n");
}

#[test]
fn crlf_heredoc_opener_keeps_the_cr_of_its_label() {
    // The label is `EOF\r`, so the LF-only `EOF` line is body text.
    let src = "cat <<EOF\r\nbody\nEOF\nx\nEOF\r\n# c\nEOF\n";
    assert_eq!(sh(src), "cat <<EOF\r\nbody\nEOF\nx\nEOF\r\nEOF\n");
    let src = "cat <<A <<'B'\r\na\nA\nb\nB\r\necho\n";
    assert_eq!(sh(src), src);
}

#[test]
fn backslash_before_carriage_return_escapes_it() {
    // Only an LF ends a shell line, so `\` CR is no line continuation
    // and `#b` starts a comment on the next line.
    assert_eq!(sh("echo a\\\r\n#b\necho z\n"), "echo a\\\r\necho z\n");
    let src = "x=\"$(echo a\\\r\n#b\n)\"\n";
    assert_eq!(sh(src), src);
}

#[test]
fn case_counts_only_as_a_command_word() {
    assert_eq!(sh("echo $(echo case)#x # c\n"), "echo $(echo case)#x\n");
    let src = "x=$(if :; then case a in a) echo;; esac; fi)#c\n";
    assert_eq!(sh(src), src);
    assert_eq!(sh("a=(case x)#y # c\n"), "a=(case x)#y\n");
}

#[test]
fn heredoc_labels_inside_substitutions() {
    let src = "x=$(cat <<\\EOF\n)\nEOF\n)#c\n";
    assert_eq!(sh(src), src);
    let src = "x=$(cat <<E-X\n)\nE-X\n)#c\n";
    assert_eq!(sh(src), src);
    let src = "x=$(cat <<A <<\"B\"\n)\nA\n)\nB\n)#c\n";
    assert_eq!(sh(src), src);
    let src = "x=$(echo $((1<<2)))#c # d\n";
    assert_eq!(sh(src), "x=$(echo $((1<<2)))#c\n");
}

#[test]
fn unfollowed_substitution_is_copied() {
    // Nine heredocs on one line exceed the tracker; the `#c` after the
    // `)` must not be taken for a comment.
    let labels = "<<A ".repeat(9);
    let src = format!("x=$(cat {labels}\nA\n)#c\n");
    let (outcome, out) = attempt(Lang::Shell, &src, Options::default());
    assert_ne!(outcome, Outcome::Compressed);
    assert_eq!(out, src);
}

#[test]
fn extended_glob_is_one_word() {
    assert_eq!(sh("ls !(#*) # c\n"), "ls !(#*)\n");
    let src = "echo @(#x|y  z)#w x!(y)#z +(a\nb)q\n";
    assert_eq!(sh(src), src);
    let src = "x=$(ls !(#a) @(b c))#d\n";
    assert_eq!(sh(src), src);
}

#[test]
fn unquoted_heredoc_matches_logical_lines() {
    for label in ["<<END", "<<-END"] {
        let src = format!(
            "cat {label}\nhello \\\nEND\n# still data\n  data     follows\nEND\necho ok # gone\n"
        );
        assert_eq!(sh(&src), src.replace(" # gone", ""));
    }
    let src = "cat <<END\nbody\nE\\\nND\necho ok # gone\n";
    assert_eq!(sh(src), src.replace(" # gone", ""));
    for src in [
        "cat <<'END'\nx\\\nEND\necho ok # gone\n",
        "cat <<END\nx\\\\\nEND\necho ok # gone\n",
        "x=\"$(cat <<END\nx\\\nEND\n)  # data\nEND\n)\" # gone\n",
    ] {
        assert_eq!(sh(src), src.replace(" # gone", ""));
    }
}

#[test]
fn empty_heredoc_delimiters_keep_the_closing_line() {
    for src in [
        "cat <<''\n\necho done # gone\n",
        "cat <<''\nhello\n\necho done # gone\n",
        "cat <<'' <<\"\"\n\n\necho done # gone\n",
        "cat <<''\nhello\n\n",
    ] {
        assert_eq!(sh(src), src.replace(" # gone", ""));
    }
}
