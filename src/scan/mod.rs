//! One scanner per language family. Each walks the input once, hands
//! code, literals and comments to the [`Emitter`](crate::emit::Emitter),
//! and reports an [`Anomaly`] instead of guessing when the input stops
//! making sense.

pub(crate) mod asm;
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

use crate::{emit::Emitter, lang::Lang};

/// Runs the scanner for `lang` over `src`.
///
/// # Errors
///
/// Returns an [`Anomaly`] when the input cannot be compressed safely; the
/// caller then copies the file unchanged.
pub fn run(
    lang: Lang,
    src: &[u8],
    emit: &mut Emitter<'_>,
) -> Result<(), Anomaly> {
    let table = match lang {
        Lang::Rust => return rust::run(src, emit),
        Lang::C | Lang::ObjC => return c::run(src, c::Dialect::C, emit),
        Lang::Cpp => return c::run(src, c::Dialect::Cpp, emit),
        Lang::Go => return go::run(src, emit),
        Lang::Python => {
            coding::guard(lang, src)?;
            return python::run(src, emit);
        }
        Lang::Php => return php::run(src, emit),
        Lang::Js => return js::run(src, js::Dialect::Js, emit),
        Lang::JsModule => return js::run(src, js::Dialect::Module, emit),
        Lang::Ts => return js::run(src, js::Dialect::Ts, emit),
        Lang::Tsx => return js::run(src, js::Dialect::Tsx, emit),
        Lang::Ruby => {
            coding::guard(lang, src)?;
            return script::run(src, script::Dialect::Ruby, emit);
        }
        Lang::Perl => return script::run(src, script::Dialect::Perl, emit),
        Lang::Shell => return shell::run(src, emit),
        Lang::Yaml => return yaml::run(src, emit),
        Lang::Java => &specs::JAVA,
        Lang::CSharp => &specs::CSHARP,
        Lang::Kotlin => &specs::KOTLIN,
        Lang::Swift => &specs::SWIFT,
        Lang::Scala => &specs::SCALA,
        Lang::Dart => &specs::DART,
        Lang::Solidity => &specs::SOLIDITY,
        Lang::Lua => &specs::LUA,
        Lang::Zig => &specs::ZIG,
        Lang::Sql => &specs::SQL,
        Lang::Hcl => &specs::HCL,
        Lang::R => &specs::R,
        Lang::Julia => &specs::JULIA,
        Lang::Haskell => &specs::HASKELL,
        Lang::Elixir => &specs::ELIXIR,
        Lang::Erlang => &specs::ERLANG,
        Lang::Json => &specs::JSON,
        Lang::Toml => &specs::TOML,
        Lang::Css => &specs::CSS,
        Lang::Scss => &specs::SCSS,
        Lang::Less => &specs::LESS,
        Lang::Vue => return html::run_as(src, html::Dialect::Vue, emit),
        Lang::Svelte => {
            return html::run_as(src, html::Dialect::Svelte, emit);
        }
        Lang::Html => return html::run(src, emit),
        Lang::Asm => return asm::run(src, asm::Dialect::Gas, emit),
        Lang::AsmCpp => return asm::run(src, asm::Dialect::GasCpp, emit),
        Lang::GoAsm => return asm::run(src, asm::Dialect::Go, emit),
        Lang::Nasm => return asm::run(src, asm::Dialect::Nasm, emit),
        Lang::Masm => return asm::run(src, asm::Dialect::Masm, emit),
        Lang::Xml => return xml::run(src, emit),
        Lang::Make => return make::run(src, emit),
        Lang::CMake => return cmake::run(src, emit),
        Lang::Dockerfile => return docker::run(src, emit),
        Lang::Fortran => {
            return fortran::run(src, fortran::Dialect::FREE, emit);
        }
        Lang::FortranCpp => {
            return fortran::run(src, fortran::Dialect::FREE_CPP, emit);
        }
        Lang::FortranFixed => {
            return fortran::run(src, fortran::Dialect::FIXED, emit);
        }
        Lang::FortranFixedCpp => {
            return fortran::run(src, fortran::Dialect::FIXED_CPP, emit);
        }
        Lang::OCaml => return ml::run(src, ml::Dialect::OCaml, emit),
        Lang::FSharp => return ml::run(src, ml::Dialect::FSharp, emit),
        Lang::Nix => return nix::run(src, emit),
        Lang::PowerShell => return powershell::run(src, emit),
        Lang::Lisp => return lisp::run(src, lisp::Dialect::Common, emit),
        Lang::Scheme => return lisp::run(src, lisp::Dialect::Scheme, emit),
        Lang::Elisp => return lisp::run(src, lisp::Dialect::Emacs, emit),
        Lang::Clojure => return lisp::run(src, lisp::Dialect::Clojure, emit),
    };
    table::run(src, table, emit)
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
    /// Python indentation is inconsistent.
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
        })
    }
}

impl std::error::Error for Anomaly {}
