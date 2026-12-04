//! Languages sly understands and how file names map to them.

use std::{fmt, path::Path, str::FromStr};

use crate::emit::Join;

/// A language with its own scanner or lexical table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Lang {
    /// Rust.
    Rust,
    /// C. Shares the scanner with C++, which accepts a superset.
    C,
    /// C++.
    Cpp,
    /// Objective-C and Objective-C++, on the C++ scanner.
    ObjC,
    /// Go.
    Go,
    /// Python 2 and 3.
    Python,
    /// PHP, including the inline HTML around its tags.
    Php,
    /// JavaScript, including JSX.
    Js,
    /// JavaScript known to be an ES module, where `<!--` is not a comment.
    JsModule,
    /// TypeScript without JSX, so `<T>x` is a type assertion.
    Ts,
    /// TypeScript with JSX.
    Tsx,
    /// Java.
    Java,
    /// C#.
    CSharp,
    /// Kotlin.
    Kotlin,
    /// Swift.
    Swift,
    /// Scala 2 and 3.
    Scala,
    /// Dart.
    Dart,
    /// Solidity.
    Solidity,
    /// Lua.
    Lua,
    /// Luau, the typed Lua of Roblox.
    Luau,
    /// Zig.
    Zig,
    /// SQL, in the common subset of its dialects.
    Sql,
    /// HCL, including Terraform.
    Hcl,
    /// R.
    R,
    /// Julia.
    Julia,
    /// Haskell.
    Haskell,
    /// Elixir.
    Elixir,
    /// Erlang.
    Erlang,
    /// Ruby.
    Ruby,
    /// Perl.
    Perl,
    /// POSIX shell and Bash.
    Shell,
    /// JSON, with the comments JSONC allows.
    Json,
    /// TOML.
    Toml,
    /// YAML.
    Yaml,
    /// HTML, with its `<script>` and `<style>` blocks handed to the
    /// JavaScript and CSS scanners.
    Html,
    /// CSS.
    Css,
    /// SCSS, the brace syntax of Sass.
    Scss,
    /// Less.
    Less,
    /// Vue single-file components.
    Vue,
    /// Svelte components.
    Svelte,
    /// GNU assembler source; Go assembler files are recognized.
    Asm,
    /// GNU assembler source that goes through the C preprocessor first.
    AsmCpp,
    /// Go assembler source, in Plan 9 syntax.
    GoAsm,
    /// NASM and YASM source; MASM files are recognized.
    Nasm,
    /// Microsoft MASM source.
    Masm,
    /// XML, including SVG, XSLT, property lists and `MSBuild` projects.
    Xml,
    /// GNU and BSD make.
    Make,
    /// CMake scripts and `CMakeLists.txt`.
    CMake,
    /// Dockerfiles and Containerfiles.
    Dockerfile,
    /// Fortran 90 and later, in free source form.
    Fortran,
    /// Free-form Fortran that goes through the C preprocessor first.
    FortranCpp,
    /// Fortran in fixed source form, as FORTRAN 77 wrote it.
    FortranFixed,
    /// Fixed-form Fortran that goes through the C preprocessor first.
    FortranFixedCpp,
    /// OCaml.
    OCaml,
    /// F#.
    FSharp,
    /// The Nix expression language.
    Nix,
    /// PowerShell scripts, modules and data files.
    PowerShell,
    /// Windows batch files for `cmd.exe`.
    Batch,
    /// Common Lisp.
    Lisp,
    /// Scheme, R6RS and R7RS, and Racket.
    Scheme,
    /// Emacs Lisp.
    Elisp,
    /// Clojure, `ClojureScript` and EDN.
    Clojure,
    /// GLSL, including OpenGL ES and Vulkan GLSL.
    Glsl,
    /// HLSL, including Cg and Unreal shader files.
    Hlsl,
    /// The Metal Shading Language.
    Metal,
    /// Slang.
    Slang,
    /// WGSL, the WebGPU Shading Language.
    Wgsl,
    /// Unity `ShaderLab`, with its embedded HLSL and Cg programs.
    ShaderLab,
    /// The Godot shading language.
    GodotShader,
    /// `GDScript`, the scripting language of Godot.
    GdScript,
    /// Godot's text scenes, resources and project settings.
    GodotResource,
    /// Pascal, including Delphi and Free Pascal.
    Pascal,
    /// Visual Basic .NET.
    VisualBasic,
    /// Visual Basic for Applications and Visual Basic 6 modules.
    Vba,
    /// `VBScript`.
    VbScript,
    /// `AngelScript`.
    AngelScript,
    /// `ActionScript` 3, which shares the `.as` extension with
    /// `AngelScript`.
    ActionScript,
    /// Odin.
    Odin,
    /// Haxe.
    Haxe,
    /// `GameMaker` Language.
    Gml,
}

/// What the emitter must know of a language's tokens to write them apart
/// and to join its lines.
#[derive(Clone, Copy, Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of one language"
)]
pub(crate) struct Lexis {
    /// Punctuation that identifiers may contain, such as `$` in
    /// JavaScript or `.` in R.
    pub word_bytes: &'static [u8],
    /// Bytes after which a space must stay even in tight mode, such as the
    /// Erlang `.` that ends a form only before whitespace.
    pub space_after: &'static [u8],
    /// Which line breaks inside brackets may be joined into one line.
    pub join: Join,
    /// A lone CR ends a line, except where the language reads it as
    /// whitespace, as Go, Rust and Odin do, or deletes it, as `cmd.exe`
    /// does.
    pub cr_breaks: bool,
    /// The C preprocessor runs over the code: whitespace inside
    /// parentheses may reach a string through `#` stringification, and a
    /// number followed by `.` lexes as one preprocessing number.
    pub preprocessor: bool,
    /// A binary operator must have the same spacing on both sides, so
    /// tight mode keeps every space that may sit beside an operator (Zig).
    pub spaced_operators: bool,
    /// A `.` after a numeral continues it, whatever its last digit, as Lua
    /// reads `0xF..` as one malformed number, so tight mode keeps a space
    /// between them.
    pub dotted_numbers: bool,
    /// Tight mode keeps a float apart from a sign after it, and a sign
    /// that starts an operand apart from a numeral after it. Odin reads
    /// `1.0-a` as a subtraction, but tree-sitter-odin, which editors and
    /// GitHub use to read Odin, takes it for a member access, `1e9-x` for
    /// an error and `- 1` without its space for a negative literal.
    pub signed_numbers_apart: bool,
    /// Words that keep the space after them in tight mode when they start
    /// a line: tree-sitter-odin reads Odin's `else{` and `where!x` there
    /// as identifiers.
    pub line_words: &'static [&'static [u8]],
}

/// Per-language facts, in [`Lang::ALL`] order.
#[derive(Clone, Copy, Debug)]
struct Info {
    lang: Lang,
    name: &'static str,
    fence: &'static str,
    /// `--tight` keeps the program's meaning.
    tight_safe: bool,
    lexis: Lexis,
}

/// The facts for a language, with the defaults most share: the fence is
/// the name, tight mode is safe, identifiers hold no punctuation and no
/// other quirk of [`Lexis`] applies.
const fn info(lang: Lang, name: &'static str, join: Join) -> Info {
    Info {
        lang,
        name,
        fence: name,
        tight_safe: true,
        lexis: Lexis {
            word_bytes: b"",
            space_after: b"",
            join,
            cr_breaks: true,
            preprocessor: false,
            spaced_operators: false,
            dotted_numbers: false,
            signed_numbers_apart: false,
            line_words: &[],
        },
    }
}

impl Info {
    /// A Markdown fence info string other than the name.
    const fn fence(self, fence: &'static str) -> Self {
        Self { fence, ..self }
    }

    /// Tight mode would change the program's meaning.
    const fn not_tight(self) -> Self {
        Self {
            tight_safe: false,
            ..self
        }
    }

    /// Sets [`Lexis::word_bytes`].
    const fn word(self, word_bytes: &'static [u8]) -> Self {
        Self {
            lexis: Lexis {
                word_bytes,
                ..self.lexis
            },
            ..self
        }
    }

    /// Sets [`Lexis::space_after`].
    const fn space_after(self, space_after: &'static [u8]) -> Self {
        Self {
            lexis: Lexis {
                space_after,
                ..self.lexis
            },
            ..self
        }
    }

    /// Clears [`Lexis::cr_breaks`].
    const fn lone_cr_blank(self) -> Self {
        Self {
            lexis: Lexis {
                cr_breaks: false,
                ..self.lexis
            },
            ..self
        }
    }

    /// Sets [`Lexis::preprocessor`].
    const fn preprocessed(self) -> Self {
        Self {
            lexis: Lexis {
                preprocessor: true,
                ..self.lexis
            },
            ..self
        }
    }

    /// Sets [`Lexis::spaced_operators`].
    const fn spaced_operators(self) -> Self {
        Self {
            lexis: Lexis {
                spaced_operators: true,
                ..self.lexis
            },
            ..self
        }
    }

    /// Sets [`Lexis::dotted_numbers`].
    const fn dotted_numbers(self) -> Self {
        Self {
            lexis: Lexis {
                dotted_numbers: true,
                ..self.lexis
            },
            ..self
        }
    }

    /// Sets [`Lexis::signed_numbers_apart`].
    const fn signed_numbers_apart(self) -> Self {
        Self {
            lexis: Lexis {
                signed_numbers_apart: true,
                ..self.lexis
            },
            ..self
        }
    }

    /// Sets [`Lexis::line_words`].
    const fn line_words(self, line_words: &'static [&'static [u8]]) -> Self {
        Self {
            lexis: Lexis {
                line_words,
                ..self.lexis
            },
            ..self
        }
    }
}

const INFO: [Info; 80] = [
    info(Lang::Rust, "rust", Join::Brackets).lone_cr_blank(),
    info(Lang::C, "c", Join::Brackets).word(b"$").preprocessed(),
    info(Lang::Cpp, "cpp", Join::Brackets)
        .word(b"$")
        .preprocessed(),
    info(Lang::ObjC, "objc", Join::Brackets)
        .fence("objectivec")
        .word(b"$")
        .preprocessed(),
    info(Lang::Go, "go", Join::Continued).lone_cr_blank(),
    info(Lang::Python, "python", Join::AllBrackets),
    info(Lang::Php, "php", Join::Brackets).word(b"$"),
    info(Lang::Js, "js", Join::Brackets)
        .fence("javascript")
        .word(b"$"),
    info(Lang::JsModule, "mjs", Join::Brackets)
        .fence("javascript")
        .word(b"$"),
    info(Lang::Ts, "ts", Join::Brackets)
        .fence("typescript")
        .word(b"$"),
    info(Lang::Tsx, "tsx", Join::Brackets).word(b"$"),
    info(Lang::Java, "java", Join::Brackets).word(b"$"),
    info(Lang::CSharp, "csharp", Join::Brackets),
    info(Lang::Kotlin, "kotlin", Join::Brackets),
    info(Lang::Swift, "swift", Join::Brackets).not_tight(),
    info(Lang::Scala, "scala", Join::Never)
        .word(b"$")
        .space_after(b"_"),
    info(Lang::Dart, "dart", Join::Brackets).word(b"$"),
    info(Lang::Solidity, "solidity", Join::Brackets)
        .not_tight()
        .word(b"$"),
    info(Lang::Lua, "lua", Join::Brackets).dotted_numbers(),
    info(Lang::Luau, "luau", Join::Brackets).dotted_numbers(),
    info(Lang::Zig, "zig", Join::Brackets).spaced_operators(),
    info(Lang::Sql, "sql", Join::Brackets).word(b"$"),
    info(Lang::Hcl, "hcl", Join::Brackets).word(b"-"),
    info(Lang::R, "r", Join::Brackets).word(b"."),
    info(Lang::Julia, "julia", Join::Separated).not_tight(),
    info(Lang::Haskell, "haskell", Join::Never).not_tight(),
    info(Lang::Elixir, "elixir", Join::Separated).not_tight(),
    info(Lang::Erlang, "erlang", Join::Brackets).space_after(b"."),
    info(Lang::Ruby, "ruby", Join::Separated).not_tight(),
    info(Lang::Perl, "perl", Join::Brackets).not_tight(),
    info(Lang::Shell, "shell", Join::Never)
        .fence("bash")
        .not_tight(),
    info(Lang::Json, "json", Join::Brackets),
    info(Lang::Toml, "toml", Join::Brackets),
    info(Lang::Yaml, "yaml", Join::Never).not_tight(),
    info(Lang::Html, "html", Join::Never).not_tight().word(b"-"),
    info(Lang::Css, "css", Join::Brackets)
        .not_tight()
        .word(b"-"),
    info(Lang::Scss, "scss", Join::Brackets)
        .not_tight()
        .word(b"-$"),
    info(Lang::Less, "less", Join::Brackets)
        .not_tight()
        .word(b"-@"),
    info(Lang::Vue, "vue", Join::Never).not_tight().word(b"-"),
    info(Lang::Svelte, "svelte", Join::Never)
        .not_tight()
        .word(b"-"),
    info(Lang::Asm, "asm", Join::Never).not_tight(),
    info(Lang::AsmCpp, "asm-cpp", Join::Never)
        .fence("asm")
        .not_tight(),
    info(Lang::GoAsm, "goasm", Join::Never)
        .fence("asm")
        .not_tight(),
    info(Lang::Nasm, "nasm", Join::Never).not_tight(),
    info(Lang::Masm, "masm", Join::Never)
        .fence("asm")
        .not_tight(),
    info(Lang::Xml, "xml", Join::Never).not_tight(),
    info(Lang::Make, "make", Join::Never)
        .fence("makefile")
        .not_tight(),
    info(Lang::CMake, "cmake", Join::Never).not_tight(),
    info(Lang::Dockerfile, "dockerfile", Join::Never).not_tight(),
    info(Lang::Fortran, "fortran", Join::Never).not_tight(),
    info(Lang::FortranCpp, "fortran-cpp", Join::Never)
        .fence("fortran")
        .not_tight(),
    info(Lang::FortranFixed, "fortran-fixed", Join::Never)
        .fence("fortran")
        .not_tight(),
    info(Lang::FortranFixedCpp, "fortran-fixed-cpp", Join::Never)
        .fence("fortran")
        .not_tight(),
    info(Lang::OCaml, "ocaml", Join::Never).not_tight(),
    info(Lang::FSharp, "fsharp", Join::Never).not_tight(),
    info(Lang::Nix, "nix", Join::Brackets)
        .not_tight()
        .word(b"-"),
    info(Lang::PowerShell, "powershell", Join::Never).not_tight(),
    info(Lang::Batch, "batch", Join::Never)
        .not_tight()
        .lone_cr_blank(),
    info(Lang::Lisp, "lisp", Join::Never).not_tight(),
    info(Lang::Scheme, "scheme", Join::Never).not_tight(),
    info(Lang::Elisp, "elisp", Join::Never).not_tight(),
    info(Lang::Clojure, "clojure", Join::Never).not_tight(),
    info(Lang::Glsl, "glsl", Join::Brackets)
        .word(b"$")
        .preprocessed(),
    info(Lang::Hlsl, "hlsl", Join::Brackets)
        .word(b"$")
        .preprocessed(),
    info(Lang::Metal, "metal", Join::Brackets)
        .word(b"$")
        .preprocessed(),
    info(Lang::Slang, "slang", Join::Brackets)
        .word(b"$")
        .preprocessed(),
    info(Lang::Wgsl, "wgsl", Join::Brackets),
    info(Lang::ShaderLab, "shaderlab", Join::Brackets)
        .word(b"$")
        .preprocessed(),
    info(Lang::GodotShader, "gdshader", Join::Brackets)
        .word(b"$")
        .preprocessed(),
    info(Lang::GdScript, "gdscript", Join::AllBrackets),
    info(Lang::GodotResource, "gdresource", Join::Never),
    info(Lang::Pascal, "pascal", Join::Brackets).word(b"$%&@"),
    info(Lang::VisualBasic, "vb", Join::Never)
        .fence("vbnet")
        .word(b"$%&!#@^:"),
    info(Lang::Vba, "vba", Join::Never).word(b"$%&!#@^:"),
    info(Lang::VbScript, "vbscript", Join::Never).word(b"$%&!#@^:"),
    info(Lang::AngelScript, "angelscript", Join::Brackets),
    info(Lang::ActionScript, "actionscript", Join::Brackets).word(b"$"),
    info(Lang::Odin, "odin", Join::Continued)
        .lone_cr_blank()
        .signed_numbers_apart()
        .line_words(&[b"else", b"where"]),
    info(Lang::Haxe, "haxe", Join::Brackets).word(b"$"),
    info(Lang::Gml, "gml", Join::Brackets)
        .not_tight()
        .word(b"$@#"),
];

/// Default extension table. Lookups try the exact spelling first and then
/// the lowercase form, so `.C` stays C++ while `.PY` still means Python.
const EXTENSIONS: &[(&str, Lang)] = &[
    ("rs", Lang::Rust),
    ("c", Lang::C),
    ("h", Lang::Cpp),
    ("C", Lang::Cpp),
    ("H", Lang::Cpp),
    ("cc", Lang::Cpp),
    ("cp", Lang::Cpp),
    ("cpp", Lang::Cpp),
    ("cxx", Lang::Cpp),
    ("c++", Lang::Cpp),
    ("hh", Lang::Cpp),
    ("hpp", Lang::Cpp),
    ("hxx", Lang::Cpp),
    ("h++", Lang::Cpp),
    ("ipp", Lang::Cpp),
    ("tpp", Lang::Cpp),
    ("inl", Lang::Cpp),
    ("ixx", Lang::Cpp),
    ("cppm", Lang::Cpp),
    ("cu", Lang::Cpp),
    ("cuh", Lang::Cpp),
    ("ino", Lang::Cpp),
    ("m", Lang::ObjC),
    ("mm", Lang::ObjC),
    ("go", Lang::Go),
    ("py", Lang::Python),
    ("pyi", Lang::Python),
    ("pyw", Lang::Python),
    ("bzl", Lang::Python),
    ("bazel", Lang::Python),
    ("star", Lang::Python),
    ("gyp", Lang::Python),
    ("gypi", Lang::Python),
    ("php", Lang::Php),
    ("phtml", Lang::Php),
    ("php5", Lang::Php),
    ("php7", Lang::Php),
    ("php8", Lang::Php),
    ("js", Lang::Js),
    ("mjs", Lang::JsModule),
    ("cjs", Lang::Js),
    ("jsx", Lang::Js),
    ("ts", Lang::Ts),
    ("mts", Lang::Ts),
    ("cts", Lang::Ts),
    ("tsx", Lang::Tsx),
    ("java", Lang::Java),
    ("cs", Lang::CSharp),
    ("csx", Lang::CSharp),
    ("cake", Lang::CSharp),
    ("kt", Lang::Kotlin),
    ("kts", Lang::Kotlin),
    ("swift", Lang::Swift),
    ("scala", Lang::Scala),
    ("sc", Lang::Scala),
    ("dart", Lang::Dart),
    ("sol", Lang::Solidity),
    ("lua", Lang::Lua),
    ("rockspec", Lang::Lua),
    ("luau", Lang::Luau),
    ("zig", Lang::Zig),
    ("sql", Lang::Sql),
    ("tf", Lang::Hcl),
    ("tfvars", Lang::Hcl),
    ("hcl", Lang::Hcl),
    ("r", Lang::R),
    ("jl", Lang::Julia),
    ("hs", Lang::Haskell),
    ("ex", Lang::Elixir),
    ("exs", Lang::Elixir),
    ("erl", Lang::Erlang),
    ("hrl", Lang::Erlang),
    ("rb", Lang::Ruby),
    ("rake", Lang::Ruby),
    ("gemspec", Lang::Ruby),
    ("ru", Lang::Ruby),
    ("podspec", Lang::Ruby),
    ("pl", Lang::Perl),
    ("pm", Lang::Perl),
    ("psgi", Lang::Perl),
    ("sh", Lang::Shell),
    ("bash", Lang::Shell),
    ("zsh", Lang::Shell),
    ("ksh", Lang::Shell),
    ("json", Lang::Json),
    ("jsonc", Lang::Json),
    ("asmdef", Lang::Json),
    ("asmref", Lang::Json),
    ("inputactions", Lang::Json),
    ("uproject", Lang::Json),
    ("uplugin", Lang::Json),
    ("toml", Lang::Toml),
    ("yaml", Lang::Yaml),
    ("yml", Lang::Yaml),
    ("html", Lang::Html),
    ("htm", Lang::Html),
    ("xhtml", Lang::Html),
    ("css", Lang::Css),
    ("uss", Lang::Css),
    ("scss", Lang::Scss),
    ("less", Lang::Less),
    ("vue", Lang::Vue),
    ("svelte", Lang::Svelte),
    ("s", Lang::Asm),
    ("S", Lang::AsmCpp),
    ("sx", Lang::AsmCpp),
    ("asm", Lang::Nasm),
    ("nasm", Lang::Nasm),
    ("xml", Lang::Xml),
    ("xsd", Lang::Xml),
    ("xsl", Lang::Xml),
    ("xslt", Lang::Xml),
    ("svg", Lang::Xml),
    ("plist", Lang::Xml),
    ("xaml", Lang::Xml),
    ("axaml", Lang::Xml),
    ("uxml", Lang::Xml),
    ("tmx", Lang::Xml),
    ("vcxproj", Lang::Xml),
    ("csproj", Lang::Xml),
    ("vbproj", Lang::Xml),
    ("fsproj", Lang::Xml),
    ("props", Lang::Xml),
    ("targets", Lang::Xml),
    ("nuspec", Lang::Xml),
    ("resx", Lang::Xml),
    ("wsdl", Lang::Xml),
    ("rss", Lang::Xml),
    ("atom", Lang::Xml),
    ("kml", Lang::Xml),
    ("gpx", Lang::Xml),
    ("xul", Lang::Xml),
    ("pom", Lang::Xml),
    ("mk", Lang::Make),
    ("make", Lang::Make),
    ("cmake", Lang::CMake),
    ("dockerfile", Lang::Dockerfile),
    ("f90", Lang::Fortran),
    ("f95", Lang::Fortran),
    ("f03", Lang::Fortran),
    ("f08", Lang::Fortran),
    ("F90", Lang::FortranCpp),
    ("F95", Lang::FortranCpp),
    ("F03", Lang::FortranCpp),
    ("F08", Lang::FortranCpp),
    ("f", Lang::FortranFixed),
    ("for", Lang::FortranFixed),
    ("ftn", Lang::FortranFixed),
    ("f77", Lang::FortranFixed),
    ("F", Lang::FortranFixedCpp),
    ("FOR", Lang::FortranFixedCpp),
    ("FTN", Lang::FortranFixedCpp),
    ("fpp", Lang::FortranFixedCpp),
    ("FPP", Lang::FortranFixedCpp),
    ("ml", Lang::OCaml),
    ("mli", Lang::OCaml),
    ("fs", Lang::FSharp),
    ("fsi", Lang::FSharp),
    ("fsx", Lang::FSharp),
    ("nix", Lang::Nix),
    ("ps1", Lang::PowerShell),
    ("psm1", Lang::PowerShell),
    ("psd1", Lang::PowerShell),
    ("bat", Lang::Batch),
    ("cmd", Lang::Batch),
    ("lisp", Lang::Lisp),
    ("lsp", Lang::Lisp),
    ("cl", Lang::Lisp),
    ("asd", Lang::Lisp),
    ("scm", Lang::Scheme),
    ("ss", Lang::Scheme),
    ("sld", Lang::Scheme),
    ("sls", Lang::Scheme),
    ("rkt", Lang::Scheme),
    ("el", Lang::Elisp),
    ("clj", Lang::Clojure),
    ("cljs", Lang::Clojure),
    ("cljc", Lang::Clojure),
    ("edn", Lang::Clojure),
    ("glsl", Lang::Glsl),
    ("vert", Lang::Glsl),
    ("frag", Lang::Glsl),
    ("geom", Lang::Glsl),
    ("tesc", Lang::Glsl),
    ("tese", Lang::Glsl),
    ("comp", Lang::Glsl),
    ("mesh", Lang::Glsl),
    ("task", Lang::Glsl),
    ("rgen", Lang::Glsl),
    ("rint", Lang::Glsl),
    ("rahit", Lang::Glsl),
    ("rchit", Lang::Glsl),
    ("rmiss", Lang::Glsl),
    ("rcall", Lang::Glsl),
    ("vsh", Lang::Glsl),
    ("fsh", Lang::Glsl),
    ("gsh", Lang::Glsl),
    ("hlsl", Lang::Hlsl),
    ("hlsli", Lang::Hlsl),
    ("fx", Lang::Hlsl),
    ("fxh", Lang::Hlsl),
    ("cg", Lang::Hlsl),
    ("cginc", Lang::Hlsl),
    ("compute", Lang::Hlsl),
    ("raytrace", Lang::Hlsl),
    ("usf", Lang::Hlsl),
    ("ush", Lang::Hlsl),
    ("metal", Lang::Metal),
    ("slang", Lang::Slang),
    ("slangh", Lang::Slang),
    ("wgsl", Lang::Wgsl),
    ("shader", Lang::ShaderLab),
    ("gdshader", Lang::GodotShader),
    ("gdshaderinc", Lang::GodotShader),
    ("gd", Lang::GdScript),
    ("tscn", Lang::GodotResource),
    ("tres", Lang::GodotResource),
    ("godot", Lang::GodotResource),
    ("gdextension", Lang::GodotResource),
    ("gdns", Lang::GodotResource),
    ("gdnlib", Lang::GodotResource),
    ("pas", Lang::Pascal),
    ("pp", Lang::Pascal),
    ("dpr", Lang::Pascal),
    ("dpk", Lang::Pascal),
    ("lpr", Lang::Pascal),
    ("vb", Lang::VisualBasic),
    ("bas", Lang::Vba),
    ("vba", Lang::Vba),
    ("vbs", Lang::VbScript),
    ("as", Lang::AngelScript),
    ("odin", Lang::Odin),
    ("hx", Lang::Haxe),
    ("gml", Lang::Gml),
];

/// Files known by their whole name, which wins over the extension.
const FILE_NAMES: &[(&str, Lang)] = &[
    ("Rakefile", Lang::Ruby),
    ("Gemfile", Lang::Ruby),
    ("Guardfile", Lang::Ruby),
    ("Podfile", Lang::Ruby),
    ("Vagrantfile", Lang::Ruby),
    ("Brewfile", Lang::Ruby),
    ("Fastfile", Lang::Ruby),
    ("Dangerfile", Lang::Ruby),
    ("Berksfile", Lang::Ruby),
    ("PKGBUILD", Lang::Shell),
    (".bashrc", Lang::Shell),
    (".bash_profile", Lang::Shell),
    (".bash_logout", Lang::Shell),
    (".profile", Lang::Shell),
    (".zshrc", Lang::Shell),
    (".zprofile", Lang::Shell),
    (".zshenv", Lang::Shell),
    (".kshrc", Lang::Shell),
    ("Makefile", Lang::Make),
    ("makefile", Lang::Make),
    ("GNUmakefile", Lang::Make),
    ("BSDmakefile", Lang::Make),
    // PHP extensions keep make fragments under this name.
    ("Makefile.frag", Lang::Make),
    ("CMakeLists.txt", Lang::CMake),
    // Bazel, Buck and Tilt read Starlark, a dialect of Python, and SCons
    // reads Python.
    ("BUILD", Lang::Python),
    ("WORKSPACE", Lang::Python),
    ("BUCK", Lang::Python),
    ("Tiltfile", Lang::Python),
    ("SConstruct", Lang::Python),
    ("SConscript", Lang::Python),
    ("SCsub", Lang::Python),
    ("Dockerfile", Lang::Dockerfile),
    ("dockerfile", Lang::Dockerfile),
    ("Containerfile", Lang::Dockerfile),
    (".emacs", Lang::Elisp),
];

/// Suffixes after `Dockerfile.` that mark another kind of file: an ignore
/// file for the build context, or a template or backup to be filled in.
const NOT_DOCKERFILE: &[&str] = &[
    "dockerignore",
    "j2",
    "jinja",
    "jinja2",
    "tmpl",
    "tpl",
    "template",
    "in",
    "erb",
    "ejs",
    "mustache",
    "hbs",
    "liquid",
    "bak",
    "orig",
    "rej",
    "swp",
    "md",
    "txt",
    "patch",
    "diff",
];

/// Names accepted by [`Lang::from_name`] besides the canonical ones.
const ALIASES: &[(&str, Lang)] = &[
    ("rs", Lang::Rust),
    ("c++", Lang::Cpp),
    ("cxx", Lang::Cpp),
    ("objective-c", Lang::ObjC),
    ("golang", Lang::Go),
    ("py", Lang::Python),
    ("python3", Lang::Python),
    ("javascript", Lang::Js),
    ("jsx", Lang::Js),
    ("node", Lang::Js),
    ("typescript", Lang::Ts),
    ("mts", Lang::Ts),
    ("cts", Lang::Ts),
    ("c#", Lang::CSharp),
    ("cs", Lang::CSharp),
    ("kt", Lang::Kotlin),
    ("sol", Lang::Solidity),
    ("terraform", Lang::Hcl),
    ("tf", Lang::Hcl),
    ("jl", Lang::Julia),
    ("hs", Lang::Haskell),
    ("ex", Lang::Elixir),
    ("erl", Lang::Erlang),
    ("rb", Lang::Ruby),
    ("pl", Lang::Perl),
    ("sh", Lang::Shell),
    ("bash", Lang::Shell),
    ("zsh", Lang::Shell),
    ("docker", Lang::Dockerfile),
    ("containerfile", Lang::Dockerfile),
    ("yml", Lang::Yaml),
    ("htm", Lang::Html),
    ("gas", Lang::Asm),
    ("s", Lang::Asm),
    ("plan9", Lang::GoAsm),
    ("yasm", Lang::Nasm),
    ("xsd", Lang::Xml),
    ("xsl", Lang::Xml),
    ("xslt", Lang::Xml),
    ("svg", Lang::Xml),
    ("plist", Lang::Xml),
    ("makefile", Lang::Make),
    ("mk", Lang::Make),
    ("f90", Lang::Fortran),
    ("f95", Lang::Fortran),
    ("f03", Lang::Fortran),
    ("f08", Lang::Fortran),
    ("f77", Lang::FortranFixed),
    ("for", Lang::FortranFixed),
    ("ml", Lang::OCaml),
    ("f#", Lang::FSharp),
    ("fs", Lang::FSharp),
    ("ps1", Lang::PowerShell),
    ("pwsh", Lang::PowerShell),
    ("posh", Lang::PowerShell),
    ("common-lisp", Lang::Lisp),
    ("commonlisp", Lang::Lisp),
    ("cl", Lang::Lisp),
    ("scm", Lang::Scheme),
    ("racket", Lang::Scheme),
    ("rkt", Lang::Scheme),
    ("emacs-lisp", Lang::Elisp),
    ("el", Lang::Elisp),
    ("clj", Lang::Clojure),
    ("cljs", Lang::Clojure),
    ("clojurescript", Lang::Clojure),
    ("edn", Lang::Clojure),
    ("cg", Lang::Hlsl),
    ("msl", Lang::Metal),
    ("webgpu", Lang::Wgsl),
    ("starlark", Lang::Python),
    ("bazel", Lang::Python),
    ("unity-shader", Lang::ShaderLab),
    ("godot-shader", Lang::GodotShader),
    ("gd", Lang::GdScript),
    ("godot-resource", Lang::GodotResource),
    ("tscn", Lang::GodotResource),
    ("tres", Lang::GodotResource),
    ("delphi", Lang::Pascal),
    ("objectpascal", Lang::Pascal),
    ("freepascal", Lang::Pascal),
    ("pas", Lang::Pascal),
    ("vbnet", Lang::VisualBasic),
    ("vb.net", Lang::VisualBasic),
    ("visualbasic", Lang::VisualBasic),
    ("vb6", Lang::Vba),
    ("vbs", Lang::VbScript),
    ("as", Lang::AngelScript),
    ("as3", Lang::ActionScript),
    ("hx", Lang::Haxe),
    ("gamemaker", Lang::Gml),
    ("bat", Lang::Batch),
    ("cmd", Lang::Batch),
    ("batchfile", Lang::Batch),
    ("dosbatch", Lang::Batch),
];

// `Lang::info` indexes `INFO` by discriminant, so the orders must agree.
// Indexing here is checked at compile time.
#[allow(clippy::indexing_slicing)]
const _: () = {
    let mut i = 0;
    while i < INFO.len() {
        assert!(INFO[i].lang as usize == i, "INFO is out of enum order");
        i += 1;
    }
};

impl Lang {
    /// Every supported language, in display order.
    #[allow(clippy::indexing_slicing)]
    pub const ALL: [Self; INFO.len()] = {
        let mut all = [Self::Rust; INFO.len()];
        let mut i = 0;
        while i < INFO.len() {
            all[i] = INFO[i].lang;
            i += 1;
        }
        all
    };

    #[allow(clippy::indexing_slicing)]
    const fn info(self) -> Info {
        // In bounds: every discriminant indexes its own row, as the
        // assertion above checks at compile time.
        INFO[self as usize]
    }

    /// What the emitter must know of the language's tokens.
    pub(crate) const fn lexis(self) -> Lexis {
        self.info().lexis
    }

    /// Canonical name, as accepted on the command line.
    #[must_use]
    pub const fn name(self) -> &'static str {
        self.info().name
    }

    /// Info string for a Markdown code fence.
    #[must_use]
    pub const fn fence(self) -> &'static str {
        self.info().fence
    }

    /// True if removing every space tokens do not need keeps the
    /// program's meaning. Languages where spacing changes how operators
    /// or arguments parse, such as Swift and Ruby, say no.
    #[must_use]
    pub const fn tight_safe(self) -> bool {
        self.info().tight_safe
    }

    /// Looks up a language by canonical name or alias, ignoring case.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|lang| lang.name() == name)
            .or_else(|| lookup(ALIASES, &name))
    }

    /// Looks up the default language for a file extension without the dot.
    #[must_use]
    pub fn from_extension(ext: &str) -> Option<Self> {
        lookup(EXTENSIONS, ext).or_else(|| {
            ext.bytes()
                .any(|b| b.is_ascii_uppercase())
                .then(|| lookup(EXTENSIONS, &ext.to_ascii_lowercase()))?
        })
    }

    /// Looks up the default language for a file known by its whole name,
    /// such as `Rakefile`.
    #[must_use]
    pub fn from_file_name(name: &str) -> Option<Self> {
        lookup(FILE_NAMES, name).or_else(|| dockerfile_variant(name))
    }

    /// Default extensions, in table order.
    pub fn extensions() -> impl Iterator<Item = (&'static str, Self)> {
        EXTENSIONS.iter().copied()
    }
}

impl fmt::Display for Lang {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Lang {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::from_name(name).ok_or_else(|| {
            let known: Vec<&str> = Self::ALL.iter().map(|l| l.name()).collect();
            format!("unknown language `{name}`; known: {}", known.join(", "))
        })
    }
}

/// Returns the extension of `path` as UTF-8, if it has one.
#[must_use]
pub fn extension(path: &Path) -> Option<&str> {
    path.extension().and_then(|ext| ext.to_str())
}

/// `Dockerfile.dev` and the like, which `docker build -f` reads, unless
/// the last suffix is a known extension or marks another kind of file.
fn dockerfile_variant(name: &str) -> Option<Lang> {
    let (stem, suffix) = name.split_once('.')?;
    if !matches!(stem, "Dockerfile" | "Containerfile") {
        return None;
    }
    let last = suffix.rsplit('.').next().unwrap_or(suffix);
    let other = last.is_empty()
        || Lang::from_extension(last).is_some()
        || NOT_DOCKERFILE.iter().any(|s| s.eq_ignore_ascii_case(last));
    (!other).then_some(Lang::Dockerfile)
}

fn lookup(table: &[(&str, Lang)], key: &str) -> Option<Lang> {
    table.iter().find(|(k, _)| *k == key).map(|&(_, lang)| lang)
}
