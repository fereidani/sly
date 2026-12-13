---
name: sly
description: >-
  Packs source files into one compact file for LLM code review or security
  review with the sly command-line tool, which removes comments, indentation
  and blank lines without changing a single token. Use when the user asks to
  pack, bundle, flatten, concatenate or squeeze a repository, folder or files
  into one file or prompt for a language model; to cut the tokens of code
  before a review; to fit a codebase into a context window; or to prepare
  code to paste into another model or chat. Also use when the agent itself
  must read a large source tree for a review, and when the user mentions sly
  or a repomix-style pack.
license: MIT
compatibility: >-
  Needs the sly command-line tool on PATH (install it with cargo install sly,
  which needs a recent stable Rust) and a shell.
---

# sly

sly packs a source tree into one file for a language model to read. It
removes comments, indentation, blank lines and redundant spaces. It keeps
every token, so the packed code means the same as the code on disk. With
`-n`, each line starts with its number in the original file:

```text
==> src/session.rs <==
3|use crate::crypto::{constant_time_eq, sha256};
6|pub fn verify(token: &str, stored: &[u8; 32]) -> bool {
9|let digest = sha256(token.as_bytes());
11|constant_time_eq(&digest, stored)
12|}
```

## When to use it

- Use sly to read or hand over many files, or large files.
- For one or two small files, read them directly unless the user asks for sly.
- When comments or exact whitespace are what is under review, read the files
  directly. When doc comments matter, pass `--keep-docs`.
- Its output is for reading. Never build, ship or patch from it.

## Check that sly is installed

Run `sly --version`. If the command is missing, tell the user and offer to
install it with `cargo install sly`, which needs Rust from https://rustup.rs
and a C linker. Do not install anything without the user's consent.

## Pick the command

| Goal                         | Command                                       |
| ---------------------------- | --------------------------------------------- |
| Pack a project for a chat    | `sly -n -o sly-review.txt`                    |
| Pack some folders for a chat | `sly -n src lib -o sly-review.txt`            |
| Read a tree for your review  | `sly --tight src -o "$dir/src.txt"`           |
| Only some languages          | `-e rs,toml`                                  |
| Leave paths out              | `-x 'tests/**'`                               |
| Framing for a chat UI        | `-f markdown`                                 |
| XML-tagged prompt framing    | `-f xml`                                      |
| Size before reading          | `--stats` (on standard error)                 |
| Keep doc comments            | `--keep-docs`                                 |
| Smallest output              | `--tight`                                     |
| Read standard input          | `sly -l c - < main.c`                         |
| An unknown extension         | `--map inc=php`                               |
| Hidden or ignored files      | `--hidden`, `--no-ignore`                     |
| Generated or big files       | `--include-generated`, `--max-size 0`         |

Add the rows that show only options to one of the first three commands.

- Use `-n` when the pack goes to another model or chat, which cannot open
  the original files, so its findings point at real lines.
- For your own review, use `--tight` without `-n`. It is smaller, and you
  can open the original files to cite each finding.
- Write the pack where the user asks, else in the current folder. Tell the
  user its path and that it should not be committed.
- For your own reading, make a private folder outside the project with
  `dir=$(mktemp -d)`, write the pack into it, and delete the folder with
  `rm -r "$dir"` when you are done.
- Do not print a large pack to standard output, where it fills your context.
  Use `-o` and read the file in parts.

## Read the output and report findings

Plain framing, the default, puts a line `==> path <==` before each file.
`-f markdown` puts `## path` before each file, then a fenced block tagged
with the language. `-f xml` wraps each file in `<file path="path">` and
`</file>`. With `-n`, each line starts with `N|`, where N is the number of
that line in the original file. sly can join a statement that spans several
lines, such as a call with one argument per line, into one line; that line
carries the number of the statement's first line, so check the original file
for the exact line of a finding inside it.

Cite each finding as `path:N`, with N the line in the original file, never
a position in the pack. In a pack made with `-n`, N is the prefix of the
line. In a pack made for your own review without `-n`, open the original
file and take the line from there; search it for a short fragment, such as
an identifier or a string, because `--tight` removes spaces and a whole
packed line rarely matches the file on disk. When the exact text matters,
as in a quote or a patch, read the original file at that line, because
comments and spacing are gone from the pack.

## Know what is left out

- A walk leaves out Markdown, plain text and other file types sly does not
  know, with no message and no count. Read the docs separately when they
  matter, and tell the user which kinds of files the pack does not hold.
- A walk skips hidden files, files that `.gitignore` (inside a git repository)
  or `.ignore` leaves out, binary files, files over 4 MiB, generated files,
  minified JavaScript bundles, and npm and pnpm lockfiles. `--stats` counts
  the binary, too large and generated files it skipped.
- Doc comments, such as Rust `///`, Javadoc and Python docstrings, are
  removed unless you pass `--keep-docs`.
- Toolchain directives, such as `//go:build` and `// eslint-disable`, stay
  unless you pass `--strip-directives`.

## Handle warnings and errors

- `sly: PATH:LINE: ...; copied unchanged` on standard error means that file
  is in the pack as is, not compressed. The exit code stays 0. It is not a
  failure.
- Do not pass `-q` during a review. Those warnings say which files were not
  compressed.
- Exit 1 with `sly: cannot tell the language of FILE; use --lang or --map`
  for a file named on the command line: pass `-l LANG` or `--map EXT=LANG`.
- Exit 1 with `sly: cannot read PATH: ...`: fix the path.
- Exit 1 with `sly: no matching files`: the walk found no file of a known
  type. Check the paths, `-e` and `-x`.
- Output too large for your context window: check its size with `--stats`,
  then narrow it with folders, `-e` or `-x`, or pack one folder at a time.

## Rules

- Never write the pack over source files, and never edit code through it.
- Cite line numbers of the original files, never positions in the pack.
- sly keeps the indentation of YAML, Haskell and Makefiles, and shortens
  Python's to one space per level, because their parsers read it. Keep it
  as sly prints it.
- Say in your answer what the pack leaves out when that matters to the
  user's goal.
- Do not install sly or change the user's environment without consent.
