//! Command-line arguments.

use std::path::PathBuf;

use clap::Parser;
use sly::{Lang, Options, app::Config, discover::Selection, frame::Format};

/// Squeeze source code for LLM review: strip comments, indentation and
/// blank lines without changing a single token.
#[derive(Debug, Parser)]
#[command(name = "sly", version, about)]
#[allow(clippy::struct_excessive_bools)]
pub struct Cli {
    /// Files or directories to compress; `-` reads standard input
    #[arg(default_value = ".")]
    paths: Vec<PathBuf>,

    /// Only include these extensions while walking, such as `rs,go,py`
    #[arg(
        short,
        long = "ext",
        value_delimiter = ',',
        value_name = "EXT",
        value_parser = parse_extension
    )]
    ext: Vec<String>,

    /// Language for standard input and for explicitly named files
    #[arg(short, long, value_name = "LANG")]
    lang: Option<Lang>,

    /// Treat an extension as a language, such as `inc=php`
    #[arg(long = "map", value_name = "EXT=LANG", value_parser = parse_mapping)]
    map: Vec<(String, Lang)>,

    /// Leave out paths matching a gitignore-style glob
    #[arg(short = 'x', long = "exclude", value_name = "GLOB")]
    exclude: Vec<String>,

    /// Write to FILE instead of standard output
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,

    /// How each file is introduced: plain, markdown or xml
    #[arg(short, long, default_value = "plain", value_name = "FORMAT")]
    format: Format,

    /// Prefix each line with its line number in the original file
    #[arg(short = 'n', long)]
    line_numbers: bool,

    /// Keep documentation comments
    #[arg(long)]
    keep_docs: bool,

    /// Also remove comments that toolchains read, such as `//go:build`
    #[arg(long)]
    strip_directives: bool,

    /// Remove every space that is not needed to keep tokens apart
    #[arg(long)]
    tight: bool,

    /// Include hidden files and directories
    #[arg(long)]
    hidden: bool,

    /// Do not respect .gitignore and .ignore files
    #[arg(long)]
    no_ignore: bool,

    /// Include files marked as generated
    #[arg(long)]
    include_generated: bool,

    /// Limit each file and standard input (e.g. `512K` or `8M`, 0 disables)
    #[arg(long, default_value = "4M", value_name = "SIZE", value_parser = parse_size)]
    max_size: u64,

    /// Print a summary to standard error
    #[arg(long)]
    pub stats: bool,

    /// Do not print warnings
    #[arg(short, long)]
    pub quiet: bool,
}

impl Cli {
    /// Turns the arguments into a pipeline configuration.
    pub fn into_config(self) -> Config {
        Config {
            selection: Selection {
                paths: self.paths,
                lang: self.lang,
                exts: self.ext,
                map: self.map,
                excludes: self.exclude,
                hidden: self.hidden,
                no_ignore: self.no_ignore,
            },
            output: self.output,
            format: self.format,
            options: Options {
                keep_docs: self.keep_docs,
                strip_directives: self.strip_directives,
                line_numbers: self.line_numbers,
                tight: self.tight,
            },
            max_size: self.max_size,
            include_generated: self.include_generated,
        }
    }
}

/// An extension with or without its leading dot. Blanks around it, as
/// after the comma in `rs, go`, are not part of it.
fn parse_extension(text: &str) -> Result<String, String> {
    let ext = text.trim().trim_start_matches('.');
    if ext.is_empty() {
        return Err(format!("missing extension in `{text}`"));
    }
    Ok(ext.to_owned())
}

fn parse_mapping(text: &str) -> Result<(String, Lang), String> {
    let (ext, lang) = text
        .split_once('=')
        .ok_or_else(|| format!("expected EXT=LANG, got `{text}`"))?;
    Ok((parse_extension(ext)?, lang.trim().parse()?))
}

fn parse_size(text: &str) -> Result<u64, String> {
    let text = text.trim();
    let (digits, unit) = text
        .find(|c: char| !c.is_ascii_digit())
        .map_or((text, ""), |i| text.split_at(i));
    let shift = match unit.to_ascii_uppercase().as_str() {
        "" | "B" => 0,
        "K" | "KB" | "KIB" => 10,
        "M" | "MB" | "MIB" => 20,
        "G" | "GB" | "GIB" => 30,
        _ => return Err(format!("unknown size unit in `{text}`")),
    };
    let value: u64 = digits
        .parse()
        .map_err(|_| format!("invalid size `{text}`"))?;
    value
        .checked_mul(1 << shift)
        .ok_or_else(|| format!("size `{text}` is too large"))
}
