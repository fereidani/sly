<div align="center">

# sly

**Squeeze source trees for LLM review** without changing a single token

<img src="logo.svg" alt="sly logo" width="160" height="176">
<br><br>

[![Crates.io](https://img.shields.io/crates/v/sly.svg?style=for-the-badge)](https://crates.io/crates/sly)
[![License](https://img.shields.io/crates/l/sly.svg?style=for-the-badge)](https://github.com/fereidani/sly)
[![CI](https://img.shields.io/github/actions/workflow/status/fereidani/sly/tests.yml?branch=main&style=for-the-badge)](https://github.com/fereidani/sly/actions)
[![Docs](https://img.shields.io/docsrs/sly?style=for-the-badge)](https://docs.rs/sly)

</div>

## Introduction

sly packs a source tree into one file for a language model to review. It
removes comments, indentation, blank lines and redundant spaces, and it keeps
every token, so the code the model reads means the same as the code on disk.

I built sly to make security reviews and code reviews with LLMs more
efficient, by keeping the model focused on the code itself. In my experience,
a model gives better results when it reads fewer tokens of the same code.
Fewer tokens also fit more of a project into one context window and cost less
per run.

sly handles more than 70 languages with a small lexer for each. It needs no
runtime, no npm and no configuration, and it packs the 1,512 PHP files of
WordPress in 57 ms.

## Example

Given `src/session.rs`:

```rust
//! Session handling for the admin API.

use crate::crypto::{constant_time_eq, sha256};

/// Checks a session token against the stored hash.
pub fn verify(token: &str, stored: &[u8; 32]) -> bool {
    // Compare in constant time so the check does not leak
    // how many leading bytes matched.
    let digest = sha256(token.as_bytes());

    constant_time_eq(&digest, stored) // see RFC 2104, section 5
}
```

running `sly` in the project root prints:

```text
==> src/session.rs <==
use crate::crypto::{constant_time_eq, sha256};
pub fn verify(token: &str, stored: &[u8; 32]) -> bool {
let digest = sha256(token.as_bytes());
constant_time_eq(&digest, stored)
}
```

With `-n`, each line carries its number in the original file, so you can trace
a finding back to the source:

```text
==> src/session.rs <==
3|use crate::crypto::{constant_time_eq, sha256};
6|pub fn verify(token: &str, stored: &[u8; 32]) -> bool {
9|let digest = sha256(token.as_bytes());
11|constant_time_eq(&digest, stored)
12|}
```

## Installation

sly installs with Cargo, Rust's package manager, which builds it from source.
If you do not have Rust, install it with [rustup](https://rustup.rs):

- **Linux, macOS and WSL:** run the command below. Cargo needs a C linker to
  build sly: on macOS run `xcode-select --install`, and on Linux install GCC
  or Clang, such as the `build-essential` package on Debian and Ubuntu.

  ```sh
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
  ```

- **Windows:** download and run [rustup-init.exe](https://win.rustup.rs), and
  install the Visual Studio C++ Build Tools when it asks for them.

Open a new terminal so that `cargo` is on your `PATH`, and check it with
`cargo --version`. sly needs a recent stable Rust; if you installed Rust
earlier, run `rustup update`. Then install sly:

```sh
cargo install sly
```

## Usage

```sh
sly                             # the current directory, to standard output
sly src tests -o review.txt     # two directories, into one file
sly -e rs,toml -x 'tests/**'    # Rust and TOML files outside tests/
sly -n -f markdown              # original line numbers, Markdown framing
sly -l c - < main.c             # standard input, as C
```

| Option                    | Effect                                                              |
| ------------------------- | ------------------------------------------------------------------- |
| `-e, --ext rs,go,py`      | Limit the walk to these extensions                                  |
| `-x, --exclude GLOB`      | Leave out paths matching a gitignore-style glob                     |
| `-l, --lang LANG`         | Language for standard input and for files named on the command line |
| `--map EXT=LANG`          | Treat an extension as a language, such as `inc=php`                 |
| `-o, --output FILE`       | Write to FILE instead of standard output                            |
| `-f, --format FORMAT`     | Frame each file as `plain` (`==> path <==`), `markdown` or `xml`    |
| `-n, --line-numbers`      | Prefix each line with its number in the original file               |
| `--keep-docs`             | Keep documentation comments                                         |
| `--strip-directives`      | Remove comments that toolchains read, such as `//go:build`          |
| `--tight`                 | Remove every space that tokens do not need to stay apart            |
| `--hidden`, `--no-ignore` | Include hidden files; disregard `.gitignore` and `.ignore`          |
| `--include-generated`     | Include generated files, minified bundles and lockfiles             |
| `--max-size SIZE`         | Limit each file and standard input (default `4M`, `0` disables)     |
| `--stats`                 | Print files, bytes saved and skipped files to standard error        |

sly walks directories in sorted path order and respects `.gitignore` inside git
repositories. It skips hidden and binary files, files over 4 MiB, minified
JavaScript bundles, npm and pnpm lockfiles, and files whose header marks them
as generated, such as `// Code generated by protoc. DO NOT EDIT.` or
`// @generated`. If a directory walk finds a file you also named explicitly,
sly includes it once and honors `-l` for that file in either argument order.

When `-o` names a recognized source file, sly adds a marker to the pack so
later walks can safely replace it. If the walk finds an existing nonempty
output without that marker, including a pack from an older version, sly
refuses to overwrite it. Choose a fresh output path for the first run.

A final newline can change a YAML block scalar. When it is missing, plain
output preserves the end of the last file and uses `\ No newline at end of file`
before a following header. Markdown records `no-final-newline` on the opening
fence. XML puts the closing tag immediately after the last byte.

## What stays

- **Tokens.** Every token keeps its bytes, including strings, numbers and the
  comment markers inside them.
- **Directives.** Comments that toolchains read stay, such as `//go:build`,
  `// eslint-disable`, `# shellcheck`, `// NOLINT` and
  `# frozen_string_literal`. `--strip-directives` removes them.
- **Meaningful layout.** Python, YAML, Haskell and Makefiles keep the
  indentation and line breaks their parsers read.

Documentation comments, such as Rust `///`, Javadoc blocks and Python
docstrings, go with the other comments unless you pass `--keep-docs`. Runs of
spaces shrink to one; `--tight` drops the spaces no token needs, in languages
where spacing never changes meaning.

## How it works

Each language has a small hand-written lexer. A lexer needs to know where
comments and literals start and end: strings, raw strings, character literals,
heredocs, regular expressions and nested comments. sly builds no syntax tree,
so it makes one pass over the bytes and works on code that does not compile.

When a lexer reaches a state it cannot trust, such as a comment that never
closes, sly copies that file unchanged and tells you why:

```text
sly: x.c:1: unterminated block comment; copied unchanged
```

I tested the lexers on large real-world corpora. For most languages an
independent reader checks that the original and the output give the same
tokens, syntax tree or parsed data: go/scanner, Python's ast module, rustc's
lexer, PHP's tokenizer, clang, the TypeScript compiler and tree-sitter
grammars, among others.

### Languages

| Family         | Languages                                                                                                  |
| -------------- | ---------------------------------------------------------------------------------------------------------- |
| Systems        | Rust, C, C++, Objective-C, Go, Zig, Odin, Mojo, Fortran, Pascal and Delphi, assembly (GNU, Go, NASM, MASM) |
| Applications   | Java, Kotlin, Scala, C#, F#, Visual Basic .NET, Swift, Dart, Haxe, Solidity                                |
| Web            | JavaScript, TypeScript, JSX, TSX, HTML, CSS, SCSS, Less, Vue, Svelte, PHP, ActionScript                    |
| Scripting      | Python, Ruby, Perl, Lua, Luau, shell and Bash, PowerShell, batch files, VBA, VBScript, R, Julia            |
| Functional     | Haskell, OCaml, Elixir, Erlang, Common Lisp, Scheme, Racket, Emacs Lisp, Clojure                           |
| Game engines   | GDScript and Godot scenes and resources, AngelScript, GameMaker Language                                   |
| Data and build | JSON, TOML, YAML, XML, HCL and Terraform, Nix, SQL, Make, CMake, Dockerfile, Starlark                      |
| Shaders        | GLSL, HLSL and Cg, WGSL, Slang, Metal, Unity ShaderLab, Godot shaders                                      |

Files are also known by the names and extensions that engines and build tools
use, such as Unity's `.uss` and `.asmdef`, Unreal's `.uproject`, and Bazel's
`BUILD` and `.bzl`. `.as` files are read as AngelScript; `--map as=actionscript`
reads them as ActionScript. `--map` assigns any other extension to one of these
languages, such as `--map cls=vba` for VBA class modules.

## Agent skill

sly ships a skill that teaches coding agents when to pack code, which options
fit the job, and how to cite findings at the lines of the original files. It
lives in [`skills/sly`](skills/sly) and follows the
[Agent Skills](https://agentskills.io) standard, so most coding agents load
it. The skill runs the `sly` binary, so [install sly](#installation) first.

The [skills](https://github.com/vercel-labs/skills) CLI installs it for any
agent, in the current project or, with `-g`, for your user:

```sh
npx skills add fereidani/sly
```

Claude Code and Codex install it as a plugin:

```sh
claude plugin install sly --marketplace fereidani/sly
codex plugin marketplace add fereidani/sly && codex plugin add sly@sly
```

Or copy `skills/sly` into the agent's skills folder, such as
`~/.claude/skills/` for Claude Code or `~/.agents/skills/` for Codex.

Agents load the skill on their own when a request matches it, such as "Review
src/auth for security problems". To test it, run the eval cases in
`skills/sly/evals/` with `claude plugin eval . --scaffold` from `skills/sly`;
each run is a billed model run.

## sly and repomix

[repomix](https://github.com/yamadashy/repomix) is a popular tool for packing a
repository into one file for AI tools. It covers more ground than sly: remote
repositories, secret scanning, token counts, an MCP server, and a `--compress`
mode built on tree-sitter.

I did not like its design and complexity for this job. I wanted a fast,
npm-free and simple tool, so sly takes the simpler route: a small lexer per
language, compiled into one native binary.

|                            | sly                                    | repomix 1.19.0                              |
| -------------------------- | -------------------------------------- | ------------------------------------------- |
| Runs on                    | One native binary, 2.3 MB              | Node.js 22 or later                         |
| Dependencies               | 5 crates, 31 in total                  | 85 npm packages, 104 MB                     |
| Removes comments with      | A lexer per language, 70+ languages    | `strip-comments` and helpers, 39 extensions |
| Indentation                | Removed where the grammar allows       | Kept                                        |
| Keeps every token          | Yes; copies a file unchanged if unsure | No, see [Correctness](#correctness)         |
| WordPress, 1,512 PHP files | 57 ms, 14 MiB of memory                | 1.97 s, 602 MiB of memory                   |

### Correctness

repomix 1.19.0 removes Rust and Kotlin comments with its C rules, which do not
know Rust lifetimes or Kotlin raw strings. Given this Rust file:

```rust
fn first<'a>(s: &'a str) -> &'a str {
    s.split('"').next().unwrap_or(s)
}

const ADMIN_URL: &str = "https://example.com/admin"; // review this
```

`repomix --remove-comments` cuts the constant to

```rust
const ADMIN_URL: &str = "https:
```

and it turns the Kotlin line `val s = """// raw"""` into `val s = """`. sly
keeps the constant whole without its comment, and leaves the Kotlin line as it
is.

### Benchmark

Both tools packed the same files from four public codebases. repomix ran with
`--remove-comments --remove-empty-lines` and its leanest, fastest settings:
`--style plain --no-file-summary --no-directory-structure --no-security-check
--no-git-sort-by-changes`. sly used its default output options, plus
`--include-generated --hidden --max-size 0` to select the same files as
repomix. The token counts use o200k_base, the encoding repomix counts with by
default, and include each tool's per-file headers.

| Codebase              | Files |  Original |              sly |          repomix | repomix `--compress` |
| --------------------- | ----: | --------: | ---------------: | ---------------: | -------------------: |
| tokio 1.54.1 (Rust)   |   573 | 1,176,818 |   691,440 (-41%) |   756,464 (-36%) |       218,554 (-81%) |
| CPython 3.14.8 stdlib |   490 | 2,045,797 | 1,326,661 (-35%) | 1,390,773 (-32%) |       540,806 (-74%) |
| Git 2.56.0 (C)        |   986 | 3,466,156 | 2,667,131 (-23%) | 2,894,989 (-17%) |       441,251 (-87%) |
| WordPress 7.1.2 (PHP) | 1,512 | 6,111,062 | 3,549,736 (-42%) | 4,288,491 (-30%) |       446,068 (-93%) |

`--compress` keeps declarations and drops code from function bodies. On the
example above it keeps the signature of `verify` and drops
`let digest = sha256(token.as_bytes());`, the line that decides what gets
hashed. A security review needs those lines.

hyperfine timed both tools on an 8-vCPU AMD EPYC (Rome) virtual machine. The
table shows the median of 30 runs for sly and 6 for repomix:

| Codebase  |   sly | repomix | sly peak memory | repomix peak memory |
| --------- | ----: | ------: | --------------: | ------------------: |
| tokio     | 18 ms |  0.81 s |         6.7 MiB |             329 MiB |
| CPython   | 28 ms |  0.90 s |         9.6 MiB |             372 MiB |
| Git       | 60 ms |  1.59 s |        13.2 MiB |             507 MiB |
| WordPress | 57 ms |  1.97 s |        14.2 MiB |             602 MiB |

sly runs 26 to 45 times faster and peaks at 38 to 49 times less memory.

Both tools saw the same files. For CPython that is the standard library as
Fedora installs it (no test suite, IDLE or Tkinter), without the `venv`
package that repomix's default ignore list drops. For Git it leaves out five
generated headers that repomix skips through `.gitignore`.

## Library

The crate exposes the same scanners as a library:

```rust
use sly::{Lang, Options, Outcome, compress};

let mut out = Vec::new();
let src = b"fn main() {\n    // greet\n    println!(\"hi // there\");\n}\n";
let outcome = compress(Lang::Rust, src, &Options::default(), &mut out);
assert_eq!(outcome, Outcome::Compressed);
assert_eq!(out, b"fn main() {\nprintln!(\"hi // there\");\n}\n");
```

`compress` appends to a buffer you own, so one allocation serves many files.
`Outcome::Verbatim` reports the line where a scanner gave up; the buffer then
holds the input unchanged.

## License

Licensed under the MIT license. Contributions are welcome; open an issue first
to discuss the change.
