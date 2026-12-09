#![allow(missing_docs)]

mod common;

use common::{attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

fn gas(src: &str) -> String {
    squeeze(Lang::Asm, src)
}

fn cpp(src: &str) -> String {
    squeeze(Lang::AsmCpp, src)
}

#[test]
fn x86_hash_comments_go_anywhere() {
    let src = "# header\n\t.text\nf:\tmovq\t%rdi, %rax   # copy\n\tret\t/* done */\n\n";
    assert_eq!(gas(src), ".text\nf: movq %rdi, %rax\nret\n");
}

#[test]
fn arm_and_arm64_comment_characters() {
    let arm = "\t.syntax unified\nf:\tmov r0, #1 @ one\n\tbx lr\n";
    assert_eq!(gas(arm), ".syntax unified\nf: mov r0, #1\nbx lr\n");
    let arm64 = "f:\tadrp x0, sym // page\n\tldp x29, x30, [sp], #16\n";
    assert_eq!(gas(arm64), "f: adrp x0, sym\nldp x29, x30, [sp], #16\n");
}

#[test]
fn unknown_targets_keep_target_comments() {
    // No register or mnemonic tells the target, so neither `@` nor `;`
    // nor a `/*` after them can be read as a comment.
    let src = "\tfoo r1, 2 @ note /* x\n\tbar ; baz\n\t/* plain */ op\n";
    assert_eq!(gas(src), "foo r1, 2 @ note /* x\nbar ; baz\nop\n");
}

#[test]
fn mixed_targets_keep_target_comments() {
    let src = "\tmovl %eax, %ebx # x86\n\tbx lr @ arm\n";
    assert_eq!(gas(src), "movl %eax, %ebx # x86\nbx lr @ arm\n");
}

#[test]
fn names_with_at_rule_out_arm() {
    let src = "\t.thumb\n\tbl foo@PLT\n\tbx lr\n";
    assert_eq!(gas(src), ".thumb\nbl foo@PLT\nbx lr\n");
}

#[test]
fn line_markers_and_app_switches_are_directives() {
    let src = "#NO_APP\n# 3 \"f.c\"\n\t# note\n\tnop\n";
    assert_eq!(gas(src), "#NO_APP\n# 3 \"f.c\"\nnop\n");
    let stripped = Options {
        strip_directives: true,
        ..Options::default()
    };
    assert_eq!(squeeze_with(Lang::Asm, src, stripped), "nop\n");
}

#[test]
fn comments_holding_block_delimiters_stay() {
    let src = "\tmovl %eax, %ebx # see /* here\n\tnop\n";
    assert_eq!(gas(src), "movl %eax, %ebx # see /* here\nnop\n");
}

#[test]
fn block_comment_between_code_on_two_lines_stays() {
    // The assembler reads the comment as one space, so `nop` and `ret`
    // are one statement.
    let src = "\tnop /*\n*/ ret\n/*\n */ nop\n";
    assert_eq!(gas(src), "nop /*\n*/ ret\nnop\n");
}

#[test]
fn literals_hide_comment_characters() {
    let src = "\tmovb $'#, %al\n\tmovb $'a', %bl # c\n\t.ascii \"a#b\" # d\n";
    assert_eq!(gas(src), "movb $'#, %al\nmovb $'a', %bl\n.ascii \"a#b\"\n");
}

#[test]
fn preprocessor_directives_and_comments() {
    let src = "#include <x.h>\n#define S(x) #x // str\n/* c\n * d */\n  # passes through\nENTRY(f)\n\tmovl $1, %eax # one\nEND(f)\n";
    assert_eq!(
        cpp(src),
        "#include <x.h>\n#define S(x) #x\nENTRY(f)\nmovl $1, %eax\nEND(f)\n"
    );
}

#[test]
fn splices_and_the_blank_line_that_ends_a_macro() {
    let src = "#define M \\\n\tnop; \\\n\tret; \\\n\n#define N 1\n";
    assert_eq!(
        cpp(src),
        "#define M \\\n nop; \\\n ret; \\\n\n#define N 1\n"
    );
    // A comment ending in a backslash takes the next line with it.
    let src = "\tnop // a \\\n\tnop\n\tret\n";
    assert_eq!(cpp(src), "nop // a \\\nnop\nret\n");
}

#[test]
fn preprocessor_char_constants_pair_on_a_line() {
    let src = "\tcmpb $'/', %al // slash\n";
    assert_eq!(cpp(src), "cmpb $'/', %al\n");
    let (outcome, _) =
        attempt(Lang::AsmCpp, "\tmovb $'\", %al\n", Options::default());
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::AmbiguousLiteral,
            ..
        }
    ));
}

#[test]
fn go_assembler_files_are_recognized() {
    let src = "//go:build amd64\n\n// Copyright\n\n#include \"textflag.h\"\n\n// func f() int\nTEXT \u{b7}f(SB), NOSPLIT, $0-8   // c\n\tMOVQ\t$1, ret+0(FP) /* x */\n\tRET\n";
    let want = "//go:build amd64\n\n#include \"textflag.h\"\nTEXT \u{b7}f(SB), NOSPLIT, $0-8\nMOVQ $1, ret+0(FP)\nRET\n";
    assert_eq!(gas(src), want);
    assert_eq!(squeeze(Lang::GoAsm, src), want);
}

#[test]
fn go_macros_end_at_a_blank_line() {
    let src = "#define A \\\n\tMOVQ AX, BX; \\\n\n#define B \\\n\tRET\n\nTEXT f(SB), 0, $0\n";
    assert_eq!(
        gas(src),
        "#define A \\\nMOVQ AX, BX; \\\n\n#define B \\\nRET\nTEXT f(SB), 0, $0\n"
    );
}

#[test]
fn nasm_comments_strings_and_splices() {
    let src = "; header\nsection .text\nf:  mov eax, `a;b` ; c\n    db \"x;y\", 'z;' ; d\n    %define X 1 ; e \\\n    continued\n";
    assert_eq!(
        squeeze(Lang::Nasm, src),
        "section .text\nf: mov eax, `a;b`\ndb \"x;y\", 'z;'\n%define X 1 ; e \\\ncontinued\n"
    );
}

#[test]
fn masm_comment_blocks_and_angle_text() {
    let src = "COMMENT !\nall this\n! tail\n.code\nf PROC ; c\n  %OUT <a;b> ; x\nf ENDP\nEND\n";
    let want = ".code\nf PROC\n%OUT <a;b>\nf ENDP\nEND\n";
    assert_eq!(squeeze(Lang::Masm, src), want);
    let src = "f PROC\n  mov eax, 1 ; c\nf ENDP\n";
    assert_eq!(squeeze(Lang::Nasm, src), "f PROC\nmov eax, 1\nf ENDP\n");
}

#[test]
fn escaped_quote_constant_stops_at_line_end() {
    let src = "\tmov $'\\\n\tnop\n";
    assert_eq!(gas(src), "mov $'\\\nnop\n");
    let numbered = Options {
        line_numbers: true,
        ..Options::default()
    };
    assert_eq!(
        squeeze_with(Lang::Asm, src, numbered),
        "1|mov $'\\\n2|nop\n"
    );
}

#[test]
fn unterminated_block_comment_is_copied() {
    let (outcome, out) =
        attempt(Lang::Asm, "nop /* open\n", Options::default());
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::UnterminatedComment,
            ..
        }
    ));
    assert_eq!(out, "nop /* open\n");
}

#[test]
fn nasm_and_masm_quotes_take_no_escapes() {
    let src = "x: db 'a\\', 1 ; c\ny: db \"a\\\" ; d\nz: db `a\\`` ; e\n";
    assert_eq!(
        squeeze(Lang::Nasm, src),
        "x: db 'a\\', 1\ny: db \"a\\\"\nz: db `a\\``\n"
    );
    let src = "s db 'a\\', 0 ; c\n";
    assert_eq!(squeeze(Lang::Masm, src), "s db 'a\\', 0\n");
}
