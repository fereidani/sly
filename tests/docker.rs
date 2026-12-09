#![allow(missing_docs)]

mod common;

use common::{DOCS, attempt, squeeze, squeeze_with};
use sly::{Lang, Options, Outcome};

fn df(src: &str) -> String {
    squeeze(Lang::Dockerfile, src)
}

fn verbatim(src: &str) -> bool {
    let (outcome, _) = attempt(Lang::Dockerfile, src, Options::default());
    matches!(outcome, Outcome::Verbatim { .. })
}

#[test]
fn names_select_dockerfile() {
    for name in [
        "Dockerfile",
        "Containerfile",
        "dockerfile",
        "containerfile",
        "Dockerfile.dev",
        "dockerfile.prod",
        "CONTAINERFILE.ci",
    ] {
        assert_eq!(
            Lang::from_file_name(name),
            Some(Lang::Dockerfile),
            "{name}"
        );
    }
    assert_eq!(Lang::from_extension("dockerfile"), Some(Lang::Dockerfile));
    assert_eq!(Lang::from_extension("Dockerfile"), Some(Lang::Dockerfile));
    for name in ["Dockerfile.dockerignore", "Dockerfile.j2", "Dockerfile.py"] {
        assert_ne!(
            Lang::from_file_name(name),
            Some(Lang::Dockerfile),
            "{name}"
        );
    }
    assert!(!Lang::Dockerfile.tight_safe());
}

#[test]
fn comment_lines_blank_lines_and_indentation_go() {
    let src = "# build\nFROM alpine\n\n   # note\n   RUN make\n";
    assert_eq!(df(src), "FROM alpine\nRUN make\n");
}

#[test]
fn hash_inside_an_instruction_is_not_a_comment() {
    let src = "RUN echo a # b\nENV A=1#2\n";
    assert_eq!(df(src), src);
}

#[test]
fn parser_directives_stay_first() {
    let src = "# syntax=docker/dockerfile:1\n# check=skip=all\n\nFROM a\n";
    assert_eq!(
        df(src),
        "# syntax=docker/dockerfile:1\n# check=skip=all\nFROM a\n"
    );
}

#[test]
fn directive_lookalikes_after_the_header_always_go() {
    let src = "# hello\n# escape=`\nFROM a\n";
    assert_eq!(df(src), "FROM a\n");
    let docs = squeeze_with(Lang::Dockerfile, "# x\n# syntax=y\nARG A\n", DOCS);
    assert_eq!(docs, "# x\nARG A\n");
}

#[test]
fn escape_directive_sets_the_continuation_marker() {
    let src = "# escape=`\nFROM a\nRUN dir c:\\ `\n    && echo hi\n";
    assert_eq!(
        df(src),
        "# escape=`\nFROM a\nRUN dir c:\\ `\n    && echo hi\n"
    );
}

#[test]
fn continuation_drops_inner_comment_and_blank_lines() {
    let src = "RUN apt-get update && \\\n    # why\n\n    apt-get install -y \\\n        curl\n";
    assert_eq!(
        df(src),
        "RUN apt-get update && \\\napt-get install -y \\\ncurl\n"
    );
}

#[test]
fn continuation_without_blank_keeps_the_words_joined() {
    assert_eq!(df("RUN echo a\\\n  b\n"), "RUN echo a\\\n b\n");
    assert_eq!(df("RUN echo a\\\nb\n"), "RUN echo a\\\nb\n");
}

#[test]
fn double_escape_is_not_a_continuation() {
    assert_eq!(df("RUN echo a\\\\\n  RUN b\n"), "RUN echo a\\\\\nRUN b\n");
}

#[test]
fn quoted_shell_text_keeps_its_blanks_across_lines() {
    let src = "RUN echo \"a   \\\n    b\"   'c  d'  e\n";
    assert_eq!(df(src), "RUN echo \"a   \\\n    b\" 'c  d' e\n");
}

#[test]
fn nested_shell_quotes_keep_every_byte() {
    let src = "RUN x=\"$(echo \"a  b\")\"  &&  y=${v//  /_}\n";
    assert_eq!(df(src), "RUN x=\"$(echo \"a  b\")\"  &&  y=${v//  /_}\n");
}

#[test]
fn opaque_values_keep_their_blanks() {
    let src = "ENV MSG hello   world\nWORKDIR /a  b\nLABEL a=\"x  y\"   b=c\n";
    assert_eq!(
        df(src),
        "ENV MSG hello   world\nWORKDIR /a  b\nLABEL a=\"x  y\" b=c\n"
    );
}

#[test]
fn exec_form_blanks_shrink_outside_strings() {
    let src = "CMD [ \"a  b\",   \"c\" ]\n";
    assert_eq!(df(src), "CMD [ \"a  b\", \"c\" ]\n");
}

#[test]
fn heredoc_bodies_stay_byte_for_byte() {
    let src = "RUN <<EOF   bash\n  # kept\n\n  echo  hi\nEOF\n# gone\nCOPY <<-\"END\" /x\n\tbody  \n\tEND\n";
    assert_eq!(
        df(src),
        "RUN <<EOF bash\n  # kept\n\n  echo  hi\nEOF\nCOPY <<-\"END\" /x\n\tbody  \n\tEND\n"
    );
}

#[test]
fn heredoc_word_needs_to_start_the_word() {
    let src = "RUN cat<<EOF\nFROM b\n";
    assert_eq!(df(src), src);
}

#[test]
fn backtick_escape_keeps_shell_text() {
    let src = "# escape=`\nRUN echo  \"a\"  b\n";
    assert_eq!(df(src), src);
}

#[test]
fn shell_instruction_keeps_later_shell_text() {
    let src = "SHELL [\"cmd\", \"/S\", \"/C\"]\nRUN echo  it's   x\n";
    assert_eq!(df(src), src);
}

#[test]
fn descriptions_of_args_and_stages_are_docs() {
    let src =
        "# plain\n\nRUN a\n# Version to build\nARG V=1\n# stage\nFROM x AS y\n";
    assert_eq!(df(src), "RUN a\nARG V=1\nFROM x AS y\n");
    assert_eq!(
        squeeze_with(Lang::Dockerfile, src, DOCS),
        "RUN a\n# Version to build\nARG V=1\n# stage\nFROM x AS y\n"
    );
}

#[test]
fn shebang_stays() {
    let src = "#!/usr/bin/env buildctl\n# syntax=a\nFROM b\n";
    assert_eq!(df(src), src);
}

#[test]
fn crlf_lines_lose_their_cr() {
    assert_eq!(df("FROM a\r\nRUN b \\\r\n  c\r\n"), "FROM a\nRUN b \\\nc\n");
}

#[test]
fn onbuild_heredoc_body_stays() {
    let src = "ONBUILD   RUN <<EOF\n# body\nEOF\n";
    assert_eq!(df(src), "ONBUILD RUN <<EOF\n# body\nEOF\n");
}

#[test]
fn simple_parameter_expansions_are_followed() {
    assert_eq!(
        df("RUN echo ${A}   \"${B}  c\"\n"),
        "RUN echo ${A} \"${B}  c\"\n"
    );
}

#[test]
fn malformed_input_is_copied() {
    assert!(verbatim("RUN --mount=\"a b\" <<EOF\nx\nEOF\n"));
    assert!(verbatim("RUN <<EOF\nbody\n"));
    assert!(verbatim("# escape=x\nFROM a\n"));
    assert!(verbatim("# syntax=a\n# syntax=b\nFROM a\n"));
    assert!(verbatim("RUN <<$X\nbody\n$X\n"));
    assert!(verbatim("\u{a0}# x \\\nFROM a\n"));
}
