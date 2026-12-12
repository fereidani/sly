//! One scanner per language family. Each walks the input once, hands
//! code, literals and comments to the `Emitter`, and reports an
//! [`Anomaly`] instead of guessing when the input stops making sense.

pub(crate) mod asm;
pub(crate) mod basic;
pub(crate) mod batch;
pub(crate) mod c;
pub(crate) mod cmake;
pub mod coding;
pub(crate) mod docker;
pub(crate) mod fortran;
pub(crate) mod go;
mod heredoc;
pub(crate) mod html;
pub(crate) mod js;
pub(crate) mod lisp;
pub(crate) mod make;
pub(crate) mod ml;
pub(crate) mod nix;
pub(crate) mod php;
pub(crate) mod powershell;
pub(crate) mod python;
pub(crate) mod rust;
pub(crate) mod script;
pub(crate) mod shell;
pub(crate) mod table;
pub(crate) mod xml;
pub(crate) mod yaml;

use std::fmt;

use table::specs;

use crate::{
    cursor::{Cursor, Run},
    emit::Emitter,
    lang::Lang,
};

/// A scanner over one source that emits plain code in runs, so that the
/// emitter sees one call per run, and copies literals whole.
pub(crate) trait Lexer<'a, 'o> {
    /// The cursor over the input, the run of code not yet emitted, and the
    /// emitter of the output.
    fn parts(&mut self) -> (&mut Cursor<'a>, &mut Run, &mut Emitter<'o>);

    /// Emits the run of code up to the cursor.
    #[inline]
    fn flush(&mut self) {
        let (cur, run, emit) = self.parts();
        run.flush(cur, emit);
    }

    /// Takes the space at the cursor into the run of code, if a byte for
    /// which `code` holds, one that continues the run, follows it. Returns
    /// whether it did (see [`Run::space`]).
    #[inline]
    fn space_in_run(&mut self, code: impl Fn(u8) -> bool) -> bool {
        let (cur, run, emit) = self.parts();
        run.space(cur, emit, code)
    }

    /// Emits the run of code, then the bytes from the cursor to `end` as
    /// one literal, and moves to `end`.
    #[inline]
    fn literal_until(&mut self, end: usize) {
        self.flush();
        let (cur, _, emit) = self.parts();
        let start = cur.pos();
        cur.set(end);
        emit.literal(cur.since(start));
    }

    /// Emits the run of code, then the literal that opens with the next
    /// `open` bytes and runs through what `skip` reads after them. Returns
    /// whether `skip` found where the literal ends.
    #[inline]
    fn literal(
        &mut self,
        open: usize,
        skip: impl FnOnce(&mut Cursor<'a>) -> bool,
    ) -> bool {
        let mut probe = *self.parts().0;
        probe.bump(open);
        let closed = skip(&mut probe);
        self.literal_until(probe.pos());
        closed
    }

    /// Like [`Lexer::literal`] for a literal that must end, read by a
    /// `skip` that may fail.
    ///
    /// # Errors
    ///
    /// Fails with the anomaly of `skip`, or with
    /// [`Anomaly::UnterminatedLiteral`] if the literal does not end.
    #[inline]
    fn closed_literal(
        &mut self,
        open: usize,
        skip: impl FnOnce(&mut Cursor<'a>) -> Result<bool, Anomaly>,
    ) -> Result<(), Anomaly> {
        let mut probe = *self.parts().0;
        probe.bump(open);
        if !skip(&mut probe)? {
            return Err(Anomaly::UnterminatedLiteral);
        }
        self.literal_until(probe.pos());
        Ok(())
    }
}

/// A lexer that reads its input one token at a time.
pub(crate) trait Scan<'a, 'o>: Lexer<'a, 'o> {
    /// Reads the token that starts with `b` at the cursor and moves past
    /// it.
    fn step(&mut self, b: u8) -> Result<(), Anomaly>;

    /// Runs before each token. Returns true if it read input itself, so
    /// that no token is read this round.
    fn before_token(&mut self) -> Result<bool, Anomaly> {
        Ok(false)
    }

    /// Checks the state at the end of the input.
    fn finish(&mut self) -> Result<(), Anomaly> {
        Ok(())
    }

    /// Reads every token, then emits the code still pending.
    #[inline]
    fn scan(&mut self) -> Result<(), Anomaly> {
        // Every round moves the cursor, so the input bounds the rounds.
        for _ in 0..=self.parts().0.src_len() {
            if self.before_token()? {
                continue;
            }
            let Some(b) = self.parts().0.peek() else {
                self.flush();
                return self.finish();
            };
            let before = self.parts().0.pos();
            self.step(b)?;
            let after = self.parts().0.pos();
            debug_assert!(after > before, "scanner must advance");
        }
        Err(Anomaly::Stalled)
    }
}

/// True for a `///`, `//!`, `/**` or `/*!` documentation comment, but not
/// for `////`, `/***` or the empty `/**/`.
pub(crate) fn is_doc_comment(text: &[u8]) -> bool {
    (text.starts_with(b"///") && !text.starts_with(b"////"))
        || text.starts_with(b"//!")
        || (text.starts_with(b"/**")
            && !text.starts_with(b"/***")
            && text != b"/**/")
        || text.starts_with(b"/*!")
}

/// Runs the scanner for `lang` over `src`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
#[allow(clippy::too_many_lines, reason = "one arm per language")]
pub(crate) fn run(
    lang: Lang,
    src: &[u8],
    emit: &mut Emitter<'_>,
) -> Result<(), Anomaly> {
    match lang {
        Lang::Rust => rust::run(src, emit),
        Lang::C => c::run(src, c::Dialect::C, emit),
        Lang::ObjC => c::run(src, c::Dialect::ObjC, emit),
        Lang::Cpp => c::run(src, c::Dialect::Cpp, emit),
        Lang::Go => go::run(src, emit),
        Lang::Python => {
            coding::guard(lang, src)?;
            python::run(src, python::Dialect::Python, emit)
        }
        Lang::GdScript => python::run(src, python::Dialect::GdScript, emit),
        Lang::Mojo => python::run(src, python::Dialect::Mojo, emit),
        Lang::Php => php::run(src, emit),
        Lang::Js => js::run(src, js::Dialect::Js, emit),
        Lang::JsModule => js::run(src, js::Dialect::Module, emit),
        Lang::Ts => js::run(src, js::Dialect::Ts, emit),
        Lang::Tsx => js::run(src, js::Dialect::Tsx, emit),
        Lang::Ruby => {
            coding::guard(lang, src)?;
            script::run(src, script::Dialect::Ruby, emit)
        }
        Lang::Perl => script::run(src, script::Dialect::Perl, emit),
        Lang::Shell => shell::run(src, emit),
        Lang::Yaml => yaml::run(src, emit),
        Lang::Java => table::run(src, &specs::JAVA, emit),
        Lang::CSharp => table::run(src, &specs::CSHARP, emit),
        Lang::Kotlin => table::run(src, &specs::KOTLIN, emit),
        Lang::Swift => table::run(src, &specs::SWIFT, emit),
        Lang::Scala => table::run(src, &specs::SCALA, emit),
        Lang::Dart => table::run(src, &specs::DART, emit),
        Lang::Solidity => table::run(src, &specs::SOLIDITY, emit),
        Lang::Lua | Lang::Luau => table::run(src, &specs::LUA, emit),
        Lang::Zig => table::run(src, &specs::ZIG, emit),
        Lang::Sql => table::run(src, &specs::SQL, emit),
        Lang::Hcl => table::run(src, &specs::HCL, emit),
        Lang::R => table::run(src, &specs::R, emit),
        Lang::Julia => table::run(src, &specs::JULIA, emit),
        Lang::Haskell => table::run(src, &specs::HASKELL, emit),
        Lang::Elixir => table::run(src, &specs::ELIXIR, emit),
        Lang::Erlang => table::run(src, &specs::ERLANG, emit),
        Lang::Json => table::run(src, &specs::JSON, emit),
        Lang::Toml => table::run(src, &specs::TOML, emit),
        Lang::Css => table::run(src, &specs::CSS, emit),
        Lang::Scss => table::run(src, &specs::SCSS, emit),
        Lang::Less => table::run(src, &specs::LESS, emit),
        Lang::Vue => html::run(src, html::Dialect::Vue, emit),
        Lang::Svelte => html::run(src, html::Dialect::Svelte, emit),
        Lang::Html => html::run(src, html::Dialect::Html, emit),
        Lang::Asm => asm::run(src, asm::Dialect::Gas, emit),
        Lang::AsmCpp => asm::run(src, asm::Dialect::GasCpp, emit),
        Lang::GoAsm => asm::run(src, asm::Dialect::Go, emit),
        Lang::Nasm => asm::run(src, asm::Dialect::Nasm, emit),
        Lang::Masm => asm::run(src, asm::Dialect::Masm, emit),
        Lang::Xml => xml::run(src, emit),
        Lang::Make => make::run(src, emit),
        Lang::CMake => cmake::run(src, emit),
        Lang::Dockerfile => docker::run(src, emit),
        Lang::Fortran => fortran::run(src, fortran::Dialect::FREE, emit),
        Lang::FortranCpp => fortran::run(src, fortran::Dialect::FREE_CPP, emit),
        Lang::FortranFixed => fortran::run(src, fortran::Dialect::FIXED, emit),
        Lang::FortranFixedCpp => {
            fortran::run(src, fortran::Dialect::FIXED_CPP, emit)
        }
        Lang::OCaml => ml::run(src, ml::Dialect::OCaml, emit),
        Lang::FSharp => ml::run(src, ml::Dialect::FSharp, emit),
        Lang::Nix => nix::run(src, emit),
        Lang::PowerShell => powershell::run(src, emit),
        Lang::Batch => batch::run(src, emit),
        Lang::Lisp => lisp::run(src, lisp::Dialect::Common, emit),
        Lang::Scheme => lisp::run(src, lisp::Dialect::Scheme, emit),
        Lang::Elisp => lisp::run(src, lisp::Dialect::Emacs, emit),
        Lang::Clojure => lisp::run(src, lisp::Dialect::Clojure, emit),
        Lang::Glsl | Lang::GodotShader => c::run(src, c::Dialect::Glsl, emit),
        Lang::Hlsl | Lang::Metal | Lang::Slang | Lang::ShaderLab => {
            c::run(src, c::Dialect::Cpp, emit)
        }
        Lang::Wgsl => table::run(src, &specs::WGSL, emit),
        Lang::GodotResource => table::run(src, &specs::GODOT_RESOURCE, emit),
        Lang::Pascal => table::run(src, &specs::PASCAL, emit),
        Lang::VisualBasic => basic::run(src, basic::Dialect::Net, emit),
        Lang::Vba => basic::run(src, basic::Dialect::Vba, emit),
        Lang::VbScript => basic::run(src, basic::Dialect::Script, emit),
        Lang::AngelScript | Lang::ActionScript => {
            table::run(src, &specs::ANGELSCRIPT, emit)
        }
        Lang::Odin => table::run(src, &specs::ODIN, emit),
        Lang::Haxe => table::run(src, &specs::HAXE, emit),
        Lang::Gml => table::run(src, &specs::GML, emit),
    }
}

/// Why a scanner refused to compress a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anomaly {
    /// A block comment never closes.
    UnterminatedComment,
    /// A literal that may span lines never closes.
    UnterminatedLiteral,
    /// Brackets, tags or template braces do not pair up.
    Unbalanced,
    /// A bracket, template or JSX element is still open at the end.
    Unclosed,
    /// Nesting is deeper than the scanner's fixed stack.
    TooDeep,
    /// Python or Mojo indentation is inconsistent.
    Indentation,
    /// The scanner stopped making progress.
    Stalled,
    /// The language's dialects disagree on where a comment ends, as when
    /// a block comment holds another opener and only some dialects nest
    /// comments.
    AmbiguousComment,
    /// A literal ends in different places depending on the language
    /// edition or dialect.
    AmbiguousLiteral,
    /// The file declares a source encoding whose multibyte characters may
    /// hold ASCII bytes, such as Shift JIS.
    Encoding,
    /// The markup is not well-formed, so no reading of it can be kept.
    Malformed,
    /// The content is in another language that shares the extension,
    /// such as a GLSL shader named like F# source.
    OtherLanguage,
    /// A `<` may open a VB.NET XML literal, whose text the scanner does
    /// not follow.
    XmlLiteral,
}

impl fmt::Display for Anomaly {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnterminatedComment => "unterminated block comment",
            Self::UnterminatedLiteral => "unterminated literal",
            Self::Unbalanced => "unbalanced brackets",
            Self::Unclosed => "bracket still open at end of file",
            Self::TooDeep => "nesting too deep",
            Self::Indentation => "inconsistent indentation",
            Self::Stalled => "scanner stalled",
            Self::AmbiguousComment => "comment extent differs by dialect",
            Self::AmbiguousLiteral => {
                "literal extent differs by edition or dialect"
            }
            Self::Encoding => "declared encoding not readable byte by byte",
            Self::Malformed => "markup not well-formed",
            Self::OtherLanguage => "content is in another language",
            Self::XmlLiteral => "possible XML literal",
        })
    }
}

impl std::error::Error for Anomaly {}
