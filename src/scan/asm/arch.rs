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
    cursor::{ByteSet, byte_set, is_word_byte, is_word_start},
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

/// The longest word in the lists, `.eabi_attribute`.
const LONGEST: usize = 15;

/// x86 register names, as written after `%`, in lower case.
const fn x86_register(word: &[u8]) -> bool {
    matches!(
        word,
        b"rax"
            | b"rbx"
            | b"rcx"
            | b"rdx"
            | b"rsi"
            | b"rdi"
            | b"rsp"
            | b"rbp"
            | b"rip"
            | b"eax"
            | b"ebx"
            | b"ecx"
            | b"edx"
            | b"esi"
            | b"edi"
            | b"esp"
            | b"ebp"
            | b"eip"
            | b"ax"
            | b"bx"
            | b"cx"
            | b"dx"
            | b"si"
            | b"di"
            | b"bp"
            | b"al"
            | b"ah"
            | b"bl"
            | b"bh"
            | b"cl"
            | b"ch"
            | b"dl"
            | b"dh"
            | b"sil"
            | b"dil"
            | b"spl"
            | b"bpl"
            | b"cs"
            | b"ds"
            | b"es"
            | b"fs"
            | b"gs"
            | b"ss"
    )
}

/// MIPS and LoongArch register names, as written after `$`, in lower case.
const fn dollar_register(word: &[u8]) -> bool {
    matches!(
        word,
        b"zero"
            | b"at"
            | b"v0"
            | b"v1"
            | b"gp"
            | b"sp"
            | b"fp"
            | b"ra"
            | b"k0"
            | b"k1"
    )
}

/// Words only the `#` families use, in lower case.
const fn hash_word(word: &[u8]) -> bool {
    matches!(
        word,
        b".intel_syntax"
            | b".att_syntax"
            | b".code16"
            | b".code32"
            | b".code64"
            | b".option"
            | b".attribute"
            | b"auipc"
            | b"jalr"
            | b"ecall"
            | b"csrr"
            | b"csrw"
            | b"mflr"
            | b"mtlr"
            | b"mtctr"
            | b"bctr"
            | b"lwz"
            | b"stwu"
            | b"stdu"
            | b"addis"
    )
}

/// Words only 32-bit ARM uses, in lower case.
const fn arm_word(word: &[u8]) -> bool {
    matches!(
        word,
        b".syntax"
            | b".thumb"
            | b".thumb_func"
            | b".arm"
            | b".fpu"
            | b".eabi_attribute"
            | b"ldmia"
            | b"ldmfd"
            | b"stmdb"
            | b"stmfd"
            | b"stmia"
            | b"movw"
            | b"movt"
            | b"bx"
            | b"blx"
    )
}

/// Words only AArch64 uses, in lower case.
const fn arm64_word(word: &[u8]) -> bool {
    matches!(
        word,
        b"xzr"
            | b"wzr"
            | b"adrp"
            | b"ldp"
            | b"stp"
            | b"ldnp"
            | b"stnp"
            | b"ldxr"
            | b"stxr"
            | b"ldaxr"
            | b"stlxr"
            | b"csel"
            | b"csinc"
            | b"csneg"
            | b"umulh"
            | b"smulh"
    )
}

/// Bytes that are a token of their own showing no sign, and that start
/// nothing any view skips.
const QUIET: ByteSet = byte_set!(|b| !is_word_byte(b)
    && !matches!(b, b'.' | b'@' | b'#' | b'"' | b'\'' | b'/'));

/// How many views `family` reads the file in: a neutral one and one per
/// family.
const VIEWS: usize = 4;

/// Guesses the target family of GNU assembler source; `cpp` means the C
/// preprocessor removes `//` comments first.
///
/// Each family is judged by the text outside its own comments, so that
/// removing them cannot change the guess, and must be the only one with
/// signs there.
pub fn family(src: &[u8], cpp: bool) -> Family {
    let reader = Reader::new(
        src,
        [
            View::new(cpp, None, false),
            View::new(cpp, Some(b'#'), false),
            View::new(cpp, Some(b'@'), false),
            View::new(cpp, None, true),
        ],
    );
    let [neutral, hash, arm, arm64] = reader.read();
    if neutral.altmacro {
        return Family::Unknown;
    }
    let only = [
        (
            Family::Hash,
            hash.hash && !hash.arm && !hash.arm64 && !neutral.hash_immediate,
        ),
        (
            Family::Arm,
            arm.arm && !arm.hash && !arm.arm64 && !neutral.at_after_name,
        ),
        (Family::Arm64, arm64.arm64 && !arm64.hash && !arm64.arm),
    ];
    let mut found = Family::Unknown;
    for (family, only) in only {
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

    /// Length of the comment at the start of `rest` that this view may see
    /// and another may not: a `//` comment or one opened by its comment
    /// character. Zero if none.
    fn comment_len(self, rest: &[u8]) -> usize {
        let slashes = self.slashes && rest.starts_with(b"//");
        if slashes || rest.first().is_some_and(|&b| Some(b) == self.comment) {
            line_len(rest)
        } else {
            0
        }
    }
}

/// Reads the signs in the code of a file as each view sees it: outside
/// strings, character constants, lines starting with `#` and the comments
/// of that view.
///
/// Views at the same position walk on as one group, so a token is read
/// once however many views see it. A group parts where its views disagree
/// about a comment, and views join again where their walks meet.
struct Reader<'a> {
    src: &'a [u8],
    views: [View; VIEWS],
    /// Bytes at which some view may see a comment another does not.
    parting: ByteSet,
    /// Bytes every view reads as a token of one byte showing no sign.
    quiet: ByteSet,
}

impl<'a> Reader<'a> {
    fn new(src: &'a [u8], views: [View; VIEWS]) -> Self {
        let mut parting = ByteSet([false; 256]);
        let mut quiet = QUIET;
        for view in views {
            let slash = view.slashes.then_some(b'/');
            for b in [slash, view.comment].into_iter().flatten() {
                let at = usize::from(b);
                if let (Some(part), Some(still)) =
                    (parting.0.get_mut(at), quiet.0.get_mut(at))
                {
                    *part = true;
                    *still = false;
                }
            }
        }
        Self {
            src,
            views,
            parting,
            quiet,
        }
    }

    /// Reads the signs each view sees.
    fn read(&self) -> [Signs; VIEWS] {
        let len = self.src.len();
        let mut signs = [Signs::default(); VIEWS];
        let mut at = [0; VIEWS];
        // Each round moves every view at the lowest position at least one
        // byte, so no view takes part in more than `len` rounds.
        for _ in 0..len.saturating_mul(VIEWS) {
            let i = at.iter().copied().min().unwrap_or(len);
            if i >= len {
                break;
            }
            let group = at.map(|pos| pos == i);
            let limit = at
                .iter()
                .copied()
                .filter(|&pos| pos > i)
                .min()
                .unwrap_or(len);
            let (end, parted, found) = self.walk(i, limit, group);
            for (((pos, signs), member), view) in
                at.iter_mut().zip(&mut signs).zip(group).zip(self.views)
            {
                if !member {
                    continue;
                }
                signs.merge(found);
                *pos = end;
                if parted {
                    let (step, found) = self.step(view, end);
                    signs.merge(found);
                    *pos = end + step;
                }
            }
        }
        signs
    }

    /// Walks the views of `group`, which stand at `i`, as one until they
    /// reach `limit` or disagree about a comment. Returns where they
    /// stopped, whether they disagree there and the signs they saw.
    fn walk(
        &self,
        i: usize,
        limit: usize,
        group: [bool; VIEWS],
    ) -> (usize, bool, Signs) {
        let mut signs = Signs::default();
        let mut pos = i;
        // Every turn moves at least one byte towards `limit`.
        for _ in i..limit {
            let rest = self.src.get(pos..).unwrap_or_default();
            let Some(&b) = rest.first().filter(|_| pos < limit) else {
                break;
            };
            if self.quiet.contains(b) {
                pos += 1;
                continue;
            }
            let mut step = self.shared_len(pos, rest);
            if step == 0 && self.parting.contains(b) {
                let mut lens = self
                    .views
                    .iter()
                    .zip(group)
                    .filter(|&(_, member)| member)
                    .map(|(view, _)| view.comment_len(rest));
                let first = lens.next().unwrap_or(0);
                if lens.any(|len| len != first) {
                    return (pos, true, signs);
                }
                step = first;
            }
            if step == 0 {
                step = signs.token(self.src, pos);
            }
            debug_assert!(step > 0, "the walk must advance");
            pos += step;
        }
        (pos, false, signs)
    }

    /// Moves `view` one step from `i`, past what it skips or past the
    /// token there; returns the length of the step and the signs it saw.
    fn step(&self, view: View, i: usize) -> (usize, Signs) {
        let rest = self.src.get(i..).unwrap_or_default();
        let skip = match self.shared_len(i, rest) {
            0 => view.comment_len(rest),
            len => len,
        };
        let mut signs = Signs::default();
        if skip == 0 {
            return (signs.token(self.src, i), signs);
        }
        (skip, signs)
    }

    /// Length of what every view skips at `i`, the start of `rest`: a line
    /// starting with `#`, a string, a character constant or a block
    /// comment. Zero if none.
    fn shared_len(&self, i: usize, rest: &[u8]) -> usize {
        let line_start = i == 0 || self.src.get(i - 1) == Some(&b'\n');
        match rest.first() {
            Some(b'#') if line_start => line_len(rest),
            Some(b'"') => 1 + quoted_len(rest.get(1..).unwrap_or_default()),
            Some(b'\'') => 2 + usize::from(rest.get(2) == Some(&b'\'')),
            Some(b'/') if rest.get(1) == Some(&b'*') => {
                memmem::find(rest, b"*/").map_or(rest.len(), |n| n + 2)
            }
            _ => 0,
        }
    }
}

/// `word` in lower case, or `None` if it is longer than every listed word.
fn lowercase<'b>(word: &[u8], buf: &'b mut [u8; LONGEST]) -> Option<&'b [u8]> {
    let lower = buf.get_mut(..word.len())?;
    for (slot, &b) in lower.iter_mut().zip(word) {
        *slot = b.to_ascii_lowercase();
    }
    Some(lower)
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

    /// Adds the signs of `other`.
    const fn merge(&mut self, other: Self) {
        self.hash |= other.hash;
        self.arm |= other.arm;
        self.arm64 |= other.arm64;
        self.at_after_name |= other.at_after_name;
        self.hash_immediate |= other.hash_immediate;
        self.altmacro |= other.altmacro;
    }

    /// Records what `word`, which follows `before`, says about the target.
    /// A sign already seen is not looked for again.
    fn note(&mut self, word: &[u8], before: Option<u8>) {
        let settled = match before {
            Some(b'%' | b'$') => self.hash,
            _ => self.hash && self.arm && self.arm64 && self.altmacro,
        };
        if settled {
            return;
        }
        let mut buf = [0; LONGEST];
        let lower = lowercase(word, &mut buf).unwrap_or_default();
        match before {
            Some(b'%') => {
                self.hash = x86_register(lower)
                    || numbered(word, b'r', 31)
                    || word.get(..3).is_some_and(|head| {
                        word.len() > 3
                            && [b"xmm", b"ymm", b"zmm"]
                                .iter()
                                .any(|name| head.eq_ignore_ascii_case(*name))
                    });
            }
            Some(b'$') => {
                self.hash = dollar_register(lower)
                    || numbered(word, b'a', 7)
                    || numbered(word, b't', 9)
                    || numbered(word, b's', 8)
                    || numbered(word, b'r', 31);
            }
            _ => {
                self.hash = self.hash || hash_word(lower);
                self.arm = self.arm || arm_word(lower);
                self.arm64 =
                    self.arm64 || arm64_word(lower) || numbered(word, b'w', 30);
                self.altmacro = self.altmacro || lower == b".altmacro";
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
