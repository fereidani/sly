//! Which comment character a GNU assembler file uses.
//!
//! The character that starts a comment anywhere on a line depends on the
//! target: `#` on x86, RISC-V, MIPS, PowerPC, s390 and LoongArch, `@` on
//! 32-bit ARM, `//` on AArch64. The file does not name its target, so it
//! is guessed from registers, mnemonics and directives that only one
//! family uses. A file with signs of several families, or of none, gets
//! no comment character, so only the comments every target agrees on are
//! removed.

use memchr::{memchr, memchr2, memmem};

use crate::{
    bytes::leading,
    cursor::{is_word_byte, is_word_start},
};

/// The comment syntax a target family adds to the common one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    /// `#` starts a comment anywhere.
    Hash,
    /// `@` starts a comment anywhere (32-bit ARM).
    Arm,
    /// `//` starts a comment anywhere (AArch64).
    Arm64,
    /// No target-specific comment character is known.
    Unknown,
}

/// What the file says about its target.
#[derive(Clone, Copy, Debug, Default)]
#[allow(clippy::struct_excessive_bools)]
struct Signs {
    hash: bool,
    arm: bool,
    arm64: bool,
    /// An `@` right after a name, as in `foo@PLT`, so `@` is not a
    /// comment character.
    at_after_name: bool,
    /// A `#` inside a line right before a number, as ARM writes
    /// immediates, so `#` is not a comment character.
    hash_immediate: bool,
    /// `.altmacro`, under which `<...>` quotes text.
    altmacro: bool,
}

/// x86 register names, as written after `%`.
const X86_REGISTERS: &[&[u8]] = &[
    b"rax", b"rbx", b"rcx", b"rdx", b"rsi", b"rdi", b"rsp", b"rbp", b"rip",
    b"eax", b"ebx", b"ecx", b"edx", b"esi", b"edi", b"esp", b"ebp", b"eip",
    b"ax", b"bx", b"cx", b"dx", b"si", b"di", b"bp", b"al", b"ah", b"bl",
    b"bh", b"cl", b"ch", b"dl", b"dh", b"sil", b"dil", b"spl", b"bpl", b"cs",
    b"ds", b"es", b"fs", b"gs", b"ss",
];

/// MIPS and LoongArch register names, as written after `$`.
const DOLLAR_REGISTERS: &[&[u8]] = &[
    b"zero", b"at", b"v0", b"v1", b"gp", b"sp", b"fp", b"ra", b"k0", b"k1",
];

/// Words only the `#` families use.
const HASH_WORDS: &[&[u8]] = &[
    b".intel_syntax",
    b".att_syntax",
    b".code16",
    b".code32",
    b".code64",
    b".option",
    b".attribute",
    b"auipc",
    b"jalr",
    b"ecall",
    b"csrr",
    b"csrw",
    b"mflr",
    b"mtlr",
    b"mtctr",
    b"bctr",
    b"lwz",
    b"stwu",
    b"stdu",
    b"addis",
];

/// Words only 32-bit ARM uses.
const ARM_WORDS: &[&[u8]] = &[
    b".syntax",
    b".thumb",
    b".thumb_func",
    b".arm",
    b".fpu",
    b".eabi_attribute",
    b"ldmia",
    b"ldmfd",
    b"stmdb",
    b"stmfd",
    b"stmia",
    b"movw",
    b"movt",
    b"bx",
    b"blx",
];

/// Words only AArch64 uses.
const ARM64_WORDS: &[&[u8]] = &[
    b"xzr", b"wzr", b"adrp", b"ldp", b"stp", b"ldnp", b"stnp", b"ldxr",
    b"stxr", b"ldaxr", b"stlxr", b"csel", b"csinc", b"csneg", b"umulh",
    b"smulh",
];

/// Guesses the target family of GNU assembler source; `cpp` means the C
/// preprocessor removes `//` comments first.
///
/// Each family is judged by the text outside its own comments, so that
/// removing them cannot change the guess, and must be the only one with
/// signs there.
pub fn family(src: &[u8], cpp: bool) -> Family {
    let neutral = Signs::read(src, View::new(cpp, None, false));
    if neutral.altmacro {
        return Family::Unknown;
    }
    let mut found = Family::Unknown;
    for family in [Family::Hash, Family::Arm, Family::Arm64] {
        let view = match family {
            Family::Hash => View::new(cpp, Some(b'#'), false),
            Family::Arm => View::new(cpp, Some(b'@'), false),
            Family::Arm64 | Family::Unknown => View::new(cpp, None, true),
        };
        let signs = Signs::read(src, view);
        let only = match family {
            Family::Hash => {
                signs.hash
                    && !signs.arm
                    && !signs.arm64
                    && !neutral.hash_immediate
            }
            Family::Arm => {
                signs.arm
                    && !signs.hash
                    && !signs.arm64
                    && !neutral.at_after_name
            }
            Family::Arm64 | Family::Unknown => {
                signs.arm64 && !signs.hash && !signs.arm
            }
        };
        if only {
            if found != Family::Unknown {
                return Family::Unknown;
            }
            found = family;
        }
    }
    found
}

/// Which bytes start comments while the signs are read.
#[derive(Clone, Copy, Debug)]
struct View {
    /// A comment character that applies anywhere.
    comment: Option<u8>,
    /// `//` starts a comment.
    slashes: bool,
}

impl View {
    const fn new(cpp: bool, comment: Option<u8>, slashes: bool) -> Self {
        Self {
            comment,
            slashes: slashes || cpp,
        }
    }
}

/// True if `word` names something in `list`, ignoring case.
fn listed(list: &[&[u8]], word: &[u8]) -> bool {
    list.iter().any(|w| w.eq_ignore_ascii_case(word))
}

/// True if `word` is `prefix` followed by a decimal number up to `max`.
fn numbered(word: &[u8], prefix: u8, max: u32) -> bool {
    let Some((&first, digits)) = word.split_first() else {
        return false;
    };
    if !first.eq_ignore_ascii_case(&prefix)
        || digits.is_empty()
        || digits.len() > 2
        || !digits.iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    let n = digits
        .iter()
        .fold(0u32, |n, &d| n * 10 + u32::from(d - b'0'));
    n <= max
}

impl Signs {
    /// Reads the signs in the code of `src`, outside strings, character
    /// constants, lines starting with `#` and the comments `view` sees.
    fn read(src: &[u8], view: View) -> Self {
        let mut signs = Self::default();
        let mut i = 0;
        for _ in 0..src.len() {
            let Some(&b) = src.get(i) else {
                break;
            };
            let rest = src.get(i..).unwrap_or_default();
            let line_start = i == 0 || src.get(i - 1) == Some(&b'\n');
            let skip = match b {
                b'#' if line_start => line_len(rest),
                b'"' => 1 + quoted_len(rest.get(1..).unwrap_or_default()),
                b'\'' => 2 + usize::from(rest.get(2) == Some(&b'\'')),
                b'/' if rest.get(1) == Some(&b'*') => {
                    memmem::find(rest, b"*/").map_or(rest.len(), |n| n + 2)
                }
                b'/' if view.slashes && rest.get(1) == Some(&b'/') => {
                    line_len(rest)
                }
                b if Some(b) == view.comment => line_len(rest),
                _ => 0,
            };
            if skip > 0 {
                i += skip;
                continue;
            }
            i += signs.token(src, i);
        }
        signs
    }

    /// Notes the token at `i` and returns its length.
    fn token(&mut self, src: &[u8], i: usize) -> usize {
        let before = i.checked_sub(1).and_then(|j| src.get(j)).copied();
        let tail = src.get(i + 1..).unwrap_or_default();
        match src.get(i) {
            Some(b'@') => {
                self.at_after_name |= before.is_some_and(is_word_byte);
                1
            }
            Some(b'#') => {
                self.hash_immediate |= tail.first().is_some_and(|&b| {
                    b.is_ascii_digit() || matches!(b, b'-' | b'(')
                });
                1
            }
            Some(&b) if is_word_start(b) || b == b'.' => {
                let len = 1 + leading(tail, |b| is_word_byte(b) || b == b'.');
                let word = src.get(i..i + len).unwrap_or_default();
                self.note(word, before);
                len
            }
            Some(&b) if is_word_byte(b) => {
                1 + leading(tail, |b| is_word_byte(b) || b == b'.')
            }
            _ => 1,
        }
    }

    /// Records what `word`, which follows `before`, says about the target.
    fn note(&mut self, word: &[u8], before: Option<u8>) {
        match before {
            Some(b'%') => {
                self.hash |= listed(X86_REGISTERS, word)
                    || numbered(word, b'r', 31)
                    || word.get(..3).is_some_and(|head| {
                        word.len() > 3
                            && listed(&[b"xmm", b"ymm", b"zmm"], head)
                    });
            }
            Some(b'$') => {
                self.hash |= listed(DOLLAR_REGISTERS, word)
                    || numbered(word, b'a', 7)
                    || numbered(word, b't', 9)
                    || numbered(word, b's', 8)
                    || numbered(word, b'r', 31);
            }
            _ => {
                self.hash |= listed(HASH_WORDS, word);
                self.arm |= listed(ARM_WORDS, word);
                self.arm64 |=
                    listed(ARM64_WORDS, word) || numbered(word, b'w', 30);
                self.altmacro |= word.eq_ignore_ascii_case(b".altmacro");
            }
        }
    }
}

/// Length of the line that starts `rest`, without its line break.
fn line_len(rest: &[u8]) -> usize {
    memchr(b'\n', rest).unwrap_or(rest.len())
}

/// Length of a string body up to and including its closing quote, or up
/// to the end of its line.
fn quoted_len(body: &[u8]) -> usize {
    let mut i = 0;
    for _ in 0..=body.len() {
        let Some(at) = memchr2(b'"', b'\\', body.get(i..).unwrap_or_default())
        else {
            return line_len(body);
        };
        let at = i + at;
        if memchr(b'\n', body.get(i..at).unwrap_or_default()).is_some() {
            return line_len(body);
        }
        if body.get(at) == Some(&b'"') {
            return at + 1;
        }
        i = at + 2;
    }
    body.len()
}
