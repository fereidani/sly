//! Picks the files to compress: walks directories with gitignore rules,
//! maps extensions to languages, and orders the result by path so the
//! output is the same on every run.

use std::{
    fs,
    io::Read as _,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    thread,
};

use anyhow::{Context, Result, bail};
use ignore::{WalkBuilder, overrides::OverrideBuilder};

use crate::{
    frame::opens_frame,
    lang::{Lang, extension},
};

/// Where an input is read from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// Standard input.
    Stdin,
    /// A file on disk.
    File(PathBuf),
}

/// One input to compress.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Where to read it.
    pub source: Source,
    /// Path shown in the output, with `/` separators.
    pub display: String,
    /// Scanner to use.
    pub lang: Lang,
    /// Size in bytes when the input was listed; 0 for standard input and
    /// for a file that could not be read then.
    pub size: u64,
}

impl Entry {
    fn file(path: &Path, lang: Lang) -> Self {
        Self {
            source: Source::File(path.to_path_buf()),
            display: display(path),
            lang,
            size: 0,
        }
    }
}

/// Rules for choosing inputs.
#[derive(Clone, Debug, Default)]
pub struct Selection {
    /// Files and directories to read; `-` is standard input.
    pub paths: Vec<PathBuf>,
    /// Language for standard input and for files named explicitly.
    pub lang: Option<Lang>,
    /// Extensions to include while walking; empty includes every known
    /// one.
    pub exts: Vec<String>,
    /// Extra extension mappings, consulted before the defaults.
    pub map: Vec<(String, Lang)>,
    /// Globs to leave out while walking.
    pub excludes: Vec<String>,
    /// Include hidden files and directories.
    pub hidden: bool,
    /// Ignore `.gitignore`, `.ignore` and git exclude files.
    pub no_ignore: bool,
}

impl Selection {
    /// Appends the selected inputs to `entries`, sorted by display path
    /// and without duplicates, leaving out the file at `output`, which is
    /// never read back. Problems with single directory entries go to
    /// `warnings`.
    ///
    /// # Errors
    ///
    /// Fails if a named path cannot be read or is the output file, if
    /// standard input is used without a language, if an explicit file has
    /// no known language, or if an exclude glob is invalid.
    pub fn collect(
        &self,
        output: Option<&Path>,
        entries: &mut Vec<Entry>,
        warnings: &mut Vec<String>,
    ) -> Result<()> {
        let output = output.and_then(output_file);
        let output = output.as_ref().map(|(id, path)| (*id, path.as_path()));
        for path in &self.paths {
            if path.as_os_str() == "-" {
                let lang =
                    self.lang.context("reading standard input needs --lang")?;
                entries.push(Entry {
                    source: Source::Stdin,
                    display: "<stdin>".to_owned(),
                    lang,
                    size: 0,
                });
                continue;
            }
            let meta = fs::metadata(path)
                .with_context(|| format!("cannot read {}", path.display()))?;
            if meta.is_dir() {
                self.walk(path, entries, warnings)?;
                continue;
            }
            if output.is_some_and(|out| is_output(path, file_id(&meta), out)) {
                bail!("{} is also the output file", path.display());
            }
            let lang = self.lang.or_else(|| self.lang_of(path)).with_context(
                || {
                    format!(
                        "cannot tell the language of {}; use --lang or --map",
                        path.display()
                    )
                },
            )?;
            entries.push(Entry::file(path, lang));
        }
        entries.sort_by(|a, b| a.display.cmp(&b.display));
        entries.dedup_by(|a, b| a.display == b.display);
        let mut ids = Vec::new();
        measure(entries, &mut ids);
        let mut gone = vec![false; entries.len()];
        if let Some(out) = output {
            mark_output(entries, &ids, out, &mut gone)?;
        }
        drop_aliases(entries, &mut ids, gone);
        Ok(())
    }

    fn walk(
        &self,
        root: &Path,
        entries: &mut Vec<Entry>,
        warnings: &mut Vec<String>,
    ) -> Result<()> {
        let mut overrides = OverrideBuilder::new(root);
        for glob in &self.excludes {
            overrides
                .add(&format!("!{glob}"))
                .with_context(|| format!("invalid exclude glob `{glob}`"))?;
        }
        let respect = !self.no_ignore;
        let walker = WalkBuilder::new(root)
            .hidden(!self.hidden)
            .ignore(respect)
            .git_ignore(respect)
            .git_global(respect)
            .git_exclude(respect)
            .parents(respect)
            .follow_links(false)
            .overrides(overrides.build()?)
            .build();
        for item in walker {
            let dirent = match item {
                Ok(dirent) => dirent,
                Err(err) => {
                    warnings.push(err.to_string());
                    continue;
                }
            };
            let path = dirent.path();
            if !dirent.file_type().is_some_and(|t| t.is_file())
                || !self.wanted(path)
            {
                continue;
            }
            if let Some(lang) = self.lang_of(path) {
                entries.push(Entry::file(path, lang));
            }
        }
        Ok(())
    }

    /// Language of `path` from the user's mappings for its extension,
    /// then the defaults for its whole name and for its extension.
    fn lang_of(&self, path: &Path) -> Option<Lang> {
        let ext = extension(path);
        ext.and_then(|ext| {
            self.map
                .iter()
                .find(|(e, _)| e == ext)
                .or_else(|| {
                    self.map.iter().find(|(e, _)| e.eq_ignore_ascii_case(ext))
                })
                .map(|&(_, lang)| lang)
        })
        .or_else(|| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(Lang::from_file_name)
        })
        .or_else(|| ext.and_then(Lang::from_extension))
    }

    fn wanted(&self, path: &Path) -> bool {
        self.exts.is_empty()
            || extension(path).is_some_and(|ext| {
                self.exts.iter().any(|want| want.eq_ignore_ascii_case(ext))
            })
    }
}

/// True if `path`, a file with identity `id`, is the output file `out`
/// under any name, such as a symbolic or hard link to it.
/// Identity and canonical path of the output file at `path`, if it exists.
fn output_file(path: &Path) -> Option<(FileId, PathBuf)> {
    let canonical = fs::canonicalize(path).ok()?;
    let meta = fs::metadata(&canonical).ok()?;
    Some((file_id(&meta), canonical))
}

fn is_output(path: &Path, id: FileId, out: (FileId, &Path)) -> bool {
    let (out_id, canonical) = out;
    id == out_id
        && (cfg!(unix) || fs::canonicalize(path).is_ok_and(|p| p == canonical))
}

/// Fewest entries per thread worth a thread of its own while measuring.
const MEASURE_CHUNK: usize = 512;

/// Records the size of each file in `entries` and pushes its identity
/// with its index to `ids`. One `stat` per file serves both; the calls
/// are spread over threads, since each resolves a whole path.
fn measure(entries: &mut [Entry], ids: &mut Vec<(FileId, usize)>) {
    let threads = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let chunk = entries.len().div_ceil(threads).max(MEASURE_CHUNK);
    if entries.len() <= chunk {
        measure_part(entries, 0, ids);
        return;
    }
    let mut found = vec![Vec::new(); entries.len().div_ceil(chunk)];
    thread::scope(|scope| {
        for ((n, part), found) in
            entries.chunks_mut(chunk).enumerate().zip(&mut found)
        {
            scope.spawn(move || measure_part(part, n * chunk, found));
        }
    });
    for part in found {
        ids.extend(part);
    }
}

/// Measures `part`, which starts at index `offset` of the entries.
fn measure_part(
    part: &mut [Entry],
    offset: usize,
    ids: &mut Vec<(FileId, usize)>,
) {
    for (i, entry) in part.iter_mut().enumerate() {
        let Source::File(path) = &entry.source else {
            continue;
        };
        if let Ok(meta) = fs::metadata(path) {
            entry.size = meta.len();
            ids.push((file_id(&meta), offset + i));
        }
    }
}

/// Marks in `gone` the output file `out` where a walk met it, if it is
/// empty or the output of an earlier run, which is not read back. `ids`
/// holds the identity of each entry with its index.
///
/// # Errors
///
/// Fails if an entry is the output file and holds anything else, or
/// reaches it under another name, such as a hard link, since the output
/// would replace that input.
fn mark_output(
    entries: &[Entry],
    ids: &[(FileId, usize)],
    out: (FileId, &Path),
    gone: &mut [bool],
) -> Result<()> {
    let (out_id, canonical) = out;
    for &(_, i) in ids.iter().filter(|&&(id, _)| id == out_id) {
        let Some(Entry {
            source: Source::File(path),
            display,
            ..
        }) = entries.get(i)
        else {
            continue;
        };
        let same = fs::canonicalize(path).is_ok_and(|p| p == canonical);
        if same && earlier_output(path) {
            if let Some(slot) = gone.get_mut(i) {
                *slot = true;
            }
        } else if same || cfg!(unix) {
            bail!("{display} is also the output file");
        }
    }
    Ok(())
}

/// Bytes read to recognize an earlier run's output: enough for a header
/// with a path of the longest length common systems allow.
const HEADER_PEEK: u64 = 16 << 10;

/// True if the file at `path` is empty or starts like the output of an
/// earlier run, so writing over it loses no input.
fn earlier_output(path: &Path) -> bool {
    let mut head = Vec::new();
    let read = fs::File::open(path)
        .and_then(|file| file.take(HEADER_PEEK).read_to_end(&mut head));
    read.is_ok() && (head.is_empty() || opens_frame(&head))
}

/// Removes the entries flagged in `gone` and files already listed under
/// another path, such as `sub/../a.c` next to `a.c`, keeping the first in
/// display order. `entries` must be sorted by display path, and `ids`
/// holds the identity of each file with its index there.
///
/// Two paths can only resolve to the same canonical path if they name the
/// same file, so only entries that share a file identity are resolved,
/// which is far cheaper than resolving every path.
fn drop_aliases(
    entries: &mut Vec<Entry>,
    ids: &mut [(FileId, usize)],
    mut gone: Vec<bool>,
) {
    ids.sort_unstable();
    let mut keys: Vec<(PathBuf, usize)> = Vec::new();
    for group in ids.chunk_by(|a, b| a.0 == b.0).filter(|g| g.len() > 1) {
        keys.clear();
        keys.extend(group.iter().filter_map(|&(_, i)| {
            match &entries.get(i)?.source {
                Source::File(path) => {
                    fs::canonicalize(path).ok().map(|c| (c, i))
                }
                Source::Stdin => None,
            }
        }));
        keys.sort_unstable();
        for pair in keys.windows(2) {
            if let [(a, _), (b, later)] = pair
                && a == b
                && let Some(slot) = gone.get_mut(*later)
            {
                *slot = true;
            }
        }
    }
    let mut flags = gone.into_iter();
    entries.retain(|_| !flags.next().unwrap_or(false));
}

/// What identifies a file regardless of the path that reaches it.
#[cfg(unix)]
type FileId = (u64, u64);

/// Device and inode of a file.
#[cfg(unix)]
fn file_id(meta: &fs::Metadata) -> FileId {
    use std::os::unix::fs::MetadataExt as _;
    (meta.dev(), meta.ino())
}

/// Without a portable file identity, the length stands in for one: every
/// path to a file sees the same length, so only files of equal length
/// have their paths resolved.
#[cfg(not(unix))]
type FileId = u64;

/// Length of a file.
#[cfg(not(unix))]
fn file_id(meta: &fs::Metadata) -> FileId {
    meta.len()
}

/// The path as shown in the output: lossy UTF-8, `/` separators, no
/// leading `./`.
#[must_use]
fn display(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut text = if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    };
    if text.starts_with("./") {
        text.drain(..2);
    }
    text
}
