//! The command-line pipeline: select files, read and compress each one,
//! and write a single stream.

use std::{
    borrow::Cow,
    fs::File,
    io::{self, BufWriter, Read, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        mpsc::{self, Receiver, Sender},
    },
    thread,
};

use anyhow::{Context, Result, bail};
use memchr::{memchr, memchr_iter, memrchr};

use crate::{
    bytes::{is_blank, trim_start},
    compress::{Options, Outcome, compress},
    discover::{Entry, Selection, Source},
    frame::Format,
    lang::Lang,
    scan::{Anomaly, coding},
};

/// Everything one run needs.
#[derive(Clone, Debug, Default)]
pub struct Config {
    /// Which files to read.
    pub selection: Selection,
    /// Output file; standard output when `None`.
    pub output: Option<PathBuf>,
    /// How files are introduced.
    pub format: Format,
    /// What the compressed code keeps.
    pub options: Options,
    /// Files larger than this many bytes are skipped; 0 disables the limit.
    pub max_size: u64,
    /// Compress files that declare themselves generated.
    pub include_generated: bool,
}

/// What a run did.
#[derive(Clone, Debug)]
pub struct Summary {
    /// Files written, per language, in [`Lang::ALL`] order.
    pub files: [usize; Lang::ALL.len()],
    /// Bytes read from the written files.
    pub bytes_in: u64,
    /// Bytes of compressed code written, without file headers.
    pub bytes_out: u64,
    /// Files copied unchanged because their scanner gave up.
    pub verbatim: Vec<(String, Anomaly, u32)>,
    /// Files that were not valid UTF-8 and had bytes replaced.
    pub lossy: Vec<String>,
    /// Skipped because they contain NUL bytes.
    pub binary: usize,
    /// Skipped because they exceed the size limit.
    pub too_large: usize,
    /// Skipped because they are marked as generated.
    pub generated: usize,
    /// Unreadable files and directory walk errors.
    pub warnings: Vec<String>,
}

impl Default for Summary {
    fn default() -> Self {
        Self {
            files: [0; Lang::ALL.len()],
            bytes_in: 0,
            bytes_out: 0,
            verbatim: Vec::new(),
            lossy: Vec::new(),
            binary: 0,
            too_large: 0,
            generated: 0,
            warnings: Vec::new(),
        }
    }
}

/// Runs the pipeline.
///
/// Files are read and compressed on every available core, and written in
/// display order, so the output does not depend on the thread count.
///
/// # Errors
///
/// Fails if the selection is invalid, no file matches, or the output
/// cannot be written.
pub fn run(config: &Config) -> Result<Summary> {
    let mut summary = Summary::default();
    // The inputs are known before the output is truncated, so that an
    // existing output file is never read as an input; it is truncated
    // only once there is something to write.
    let mut entries = Vec::new();
    config.selection.collect(
        config.output.as_deref(),
        &mut entries,
        &mut summary.warnings,
    )?;
    if entries.is_empty() {
        bail!("no matching files");
    }
    let mut sink = Sink::new(config.output.as_deref());
    let workers = thread::available_parallelism()
        .map_or(1, NonZeroUsize::get)
        .min(entries.len());
    Schedule::new(config, &entries, workers).run(&mut sink, &mut summary)?;
    sink.flush()?;
    if summary.total() == 0 {
        bail!(
            "no file left to compress ({} binary, {} too large, {} generated, \
             {} unreadable)",
            summary.binary,
            summary.too_large,
            summary.generated,
            summary.warnings.len()
        );
    }
    Ok(summary)
}

/// What happened to one entry.
enum Report {
    /// The framed file is ready to write.
    Written {
        bytes_in: u64,
        bytes_out: u64,
        outcome: Outcome,
        lossy: bool,
    },
    Binary,
    TooLarge,
    Generated,
    Unreadable(String),
}

impl Summary {
    /// Total number of files written.
    #[must_use]
    pub fn total(&self) -> usize {
        self.files.iter().sum()
    }

    /// Adds the outcome for `entry`. Called in display order, so the lists
    /// read the same whatever the thread count.
    fn record(&mut self, entry: &Entry, report: Report) {
        match report {
            Report::Written {
                bytes_in,
                bytes_out,
                outcome,
                lossy,
            } => {
                if lossy {
                    self.lossy.push(entry.display.clone());
                }
                if let Outcome::Verbatim { anomaly, line } = outcome {
                    self.verbatim.push((entry.display.clone(), anomaly, line));
                }
                // `Lang::ALL` lists the languages in declaration order.
                if let Some(count) = self.files.get_mut(entry.lang as usize) {
                    *count += 1;
                }
                self.bytes_in += bytes_in;
                self.bytes_out += bytes_out;
            }
            Report::Binary => self.binary += 1,
            Report::TooLarge => self.too_large += 1,
            Report::Generated => self.generated += 1,
            Report::Unreadable(message) => self.warnings.push(message),
        }
    }
}

/// Per-thread scratch buffers for reading and compressing one file.
struct Worker<'c> {
    config: &'c Config,
    raw: Vec<u8>,
    body: Vec<u8>,
}

impl<'c> Worker<'c> {
    const fn new(config: &'c Config) -> Self {
        Self {
            config,
            raw: Vec::new(),
            body: Vec::new(),
        }
    }

    /// Reads and compresses `entry`, appending its framed form to
    /// `framed` unless it is skipped.
    fn compress_entry(
        &mut self,
        entry: &Entry,
        framed: &mut Vec<u8>,
    ) -> Report {
        let config = self.config;
        if let Err(report) = read(entry, config.max_size, &mut self.raw) {
            return report;
        }
        let raw = &self.raw;
        if memchr(0, raw.get(..8192).unwrap_or(raw)).is_some() {
            return Report::Binary;
        }
        if !config.include_generated && is_generated(&entry.display, raw) {
            return Report::Generated;
        }
        // A declared legacy encoding is read as bytes: decoding it as
        // UTF-8 would replace the characters it spells.
        let lossy = std::str::from_utf8(raw).is_err()
            && !coding::keeps_bytes(entry.lang, raw);
        let text = if lossy {
            Cow::Owned(String::from_utf8_lossy(raw).into_owned().into_bytes())
        } else {
            Cow::Borrowed(raw.as_slice())
        };
        self.body.clear();
        let outcome =
            compress(entry.lang, &text, &config.options, &mut self.body);
        config
            .format
            .wrap(&entry.display, entry.lang, &self.body, framed);
        Report::Written {
            bytes_in: raw.len() as u64,
            bytes_out: self.body.len() as u64,
            outcome,
            lossy,
        }
    }
}

/// Batches a thread may finish ahead of the oldest unwritten one. Bounds
/// the memory held by out-of-order results while keeping every thread
/// busy when file sizes vary.
const AHEAD_PER_WORKER: usize = 4;

/// Most entries in one batch. Batching pays the hand-off between threads
/// once per batch instead of once per file, which dominates for trees of
/// many small files.
const MAX_BATCH: usize = 32;

/// Batches per worker that the batch size aims for, so the last batches
/// still spread over every thread.
const BATCHES_PER_WORKER: usize = 8;

/// Most input bytes in one batch, unless a single file is larger. Large
/// files then run on separate threads instead of queueing on one while
/// the others wait for the writer.
const MAX_BATCH_BYTES: u64 = 1 << 20;

/// A run of consecutive entries and the results of compressing them. The
/// same buffers travel back and forth between the writer and the workers,
/// so their allocations are reused.
struct Batch {
    /// Which batch this is; `Schedule::entries_of` gives its entries.
    index: usize,
    /// The framed files, back to back.
    framed: Vec<u8>,
    /// One report per entry, in entry order.
    reports: Vec<Report>,
}

/// Hands batches of entries to worker threads and writes their results in
/// order.
///
/// The writer owns the schedule: it only releases batch `i` once batch
/// `i - window` is written, so at most `window` batches are in flight and
/// each in-flight index has its own slot in a ring of that size.
struct Schedule<'r> {
    config: &'r Config,
    entries: &'r [Entry],
    workers: usize,
    /// Where each batch starts in `entries`, then where the last ends.
    bounds: Vec<usize>,
    /// Number of batches.
    count: usize,
    /// Batches in flight; at least 1.
    window: usize,
}

impl<'r> Schedule<'r> {
    fn new(config: &'r Config, entries: &'r [Entry], workers: usize) -> Self {
        let workers = workers.max(1);
        let wanted = entries.len() / (workers * BATCHES_PER_WORKER);
        let files = wanted.clamp(1, MAX_BATCH);
        let mut bounds = vec![0];
        let (mut len, mut bytes) = (0, 0_u64);
        for (i, entry) in entries.iter().enumerate() {
            let heavy = bytes.saturating_add(entry.size) > MAX_BATCH_BYTES;
            if len == files || (len > 0 && heavy) {
                bounds.push(i);
                (len, bytes) = (0, 0);
            }
            len += 1;
            bytes = bytes.saturating_add(entry.size);
        }
        if len > 0 {
            bounds.push(entries.len());
        }
        Self {
            config,
            entries,
            workers,
            count: bounds.len().saturating_sub(1),
            bounds,
            window: workers.saturating_mul(AHEAD_PER_WORKER),
        }
    }

    /// The entries batch `index` covers.
    fn entries_of(&self, index: usize) -> &'r [Entry] {
        let start = self.bounds.get(index).copied().unwrap_or_default();
        let end = self.bounds.get(index + 1).copied().unwrap_or(start);
        self.entries.get(start..end).unwrap_or_default()
    }

    fn run(&self, sink: &mut Sink<'_>, summary: &mut Summary) -> Result<()> {
        let (job_tx, job_rx) = mpsc::channel::<Batch>();
        // Workers share one job queue; the lock is held only while a
        // worker waits for its next batch.
        let job_rx = Mutex::new(job_rx);
        let (done_tx, done_rx) = mpsc::channel::<Batch>();
        thread::scope(|scope| {
            for _ in 0..self.workers {
                let done_tx = done_tx.clone();
                let job_rx = &job_rx;
                scope.spawn(move || self.work(job_rx, &done_tx));
            }
            drop(done_tx);
            let written = self.write(&job_tx, &done_rx, sink, summary);
            // Closing the queue, even after an error, lets every worker
            // run out of jobs and exit before the scope joins them.
            drop(job_tx);
            written
        })
    }

    /// One worker thread: compresses batches until the queue closes.
    fn work(&self, jobs: &Mutex<Receiver<Batch>>, done: &Sender<Batch>) {
        let mut worker = Worker::new(self.config);
        // Each batch is handed out once, so a thread runs at most one job
        // per batch.
        for _ in 0..self.count {
            let job = match jobs.lock() {
                Ok(queue) => queue.recv(),
                Err(_) => return,
            };
            let Ok(mut batch) = job else {
                return;
            };
            for entry in self.entries_of(batch.index) {
                let report = worker.compress_entry(entry, &mut batch.framed);
                batch.reports.push(report);
            }
            if done.send(batch).is_err() {
                return;
            }
        }
    }

    /// Releases batches, then writes results in entry order as they
    /// arrive.
    fn write(
        &self,
        jobs: &Sender<Batch>,
        done: &Receiver<Batch>,
        sink: &mut Sink<'_>,
        summary: &mut Summary,
    ) -> Result<()> {
        let mut released = 0;
        for _ in 0..self.window.min(self.count) {
            let batch = Batch {
                index: released,
                framed: Vec::new(),
                reports: Vec::new(),
            };
            jobs.send(batch).context("worker thread stopped")?;
            released += 1;
        }
        let mut ring: Vec<Option<Batch>> =
            (0..self.window).map(|_| None).collect();
        let mut written = 0;
        for _ in 0..self.count {
            let batch = done.recv().context("worker thread stopped")?;
            debug_assert!(
                (written..written + self.window).contains(&batch.index),
                "batch outside the window"
            );
            if let Some(slot) = ring.get_mut(batch.index % self.window) {
                *slot = Some(batch);
            }
            while let Some(mut batch) =
                ring.get_mut(written % self.window).and_then(Option::take)
            {
                self.record(&mut batch, summary);
                sink.write(&batch.framed)?;
                written += 1;
                if released < self.count {
                    batch.index = released;
                    batch.framed.clear();
                    jobs.send(batch).context("worker thread stopped")?;
                    released += 1;
                }
            }
        }
        debug_assert_eq!(written, self.count, "every batch is written once");
        Ok(())
    }

    /// Adds the reports of `batch` to `summary`, leaving its report list
    /// empty for reuse.
    fn record(&self, batch: &mut Batch, summary: &mut Summary) {
        let entries = self.entries_of(batch.index);
        debug_assert_eq!(entries.len(), batch.reports.len(), "one report each");
        for (entry, report) in entries.iter().zip(batch.reports.drain(..)) {
            summary.record(entry, report);
        }
    }
}

/// Reads one entry into `raw`, or says why it is skipped.
fn read(entry: &Entry, max_size: u64, raw: &mut Vec<u8>) -> Result<(), Report> {
    raw.clear();
    let result = match &entry.source {
        Source::Stdin => io::stdin().lock().read_to_end(raw).map(|_| ()),
        Source::File(path) => read_file(path, max_size, raw),
    };
    result.map_err(|err| {
        if err.kind() == io::ErrorKind::FileTooLarge {
            Report::TooLarge
        } else {
            Report::Unreadable(format!("{}: {err}", entry.display))
        }
    })
}

/// Reads the file at `path` into `raw`, unless it holds more than
/// `max_size` bytes, which 0 leaves unlimited.
fn read_file(path: &Path, max_size: u64, raw: &mut Vec<u8>) -> io::Result<()> {
    let mut file = File::open(path)?;
    if max_size == 0 {
        return file.read_to_end(raw).map(|_| ());
    }
    if file.metadata()?.len() > max_size {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    // A pipe or a device has no length, and a file may grow, so the read
    // stops one byte past the limit as well.
    let read = file.take(max_size.saturating_add(1)).read_to_end(raw)?;
    if read as u64 > max_size {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(())
}

/// Dependency lockfiles that package managers write.
const LOCKFILES: [&str; 3] =
    ["package-lock.json", "npm-shrinkwrap.json", "pnpm-lock.yaml"];

/// Minified bundles, lockfiles, and files whose first lines say they are
/// generated and must not be edited.
fn is_generated(name: &str, src: &[u8]) -> bool {
    let file = name.rsplit('/').next().unwrap_or(name);
    if [".min.js", ".min.mjs", ".min.cjs"]
        .iter()
        .any(|ext| name.ends_with(ext))
        || LOCKFILES.contains(&file)
    {
        return true;
    }
    let head = src.get(..2048).unwrap_or(src);
    // The first 20 lines; no marker spans a line break.
    let end = memchr_iter(b'\n', head).nth(19).unwrap_or(head.len());
    let head = head.get(..end).unwrap_or(head);
    head.split(|&b| b == b'\n').any(|line| {
        marks(line, b"@generated")
            || (marks(line, b"DO NOT EDIT")
                && line
                    .windows(9)
                    .any(|w| w.eq_ignore_ascii_case(b"generated")))
    })
}

/// How comment lines start in the languages sly reads.
const COMMENT_STARTS: [&[u8]; 10] = [
    b"//", b"/*", b"*", b"#", b"--", b";", b"%", b"<!--", b"{-", b"(*",
];

/// True if `line` holds `marker` other than in a string that only names
/// it: one holding just the marker, as a constant does, or one starting
/// like a comment, as the header that a generator writes out does.
fn marks(line: &[u8], marker: &[u8]) -> bool {
    let Some(&first) = marker.first() else {
        return false;
    };
    memchr_iter(first, line).any(|at| {
        let names = |text: &[u8]| {
            let text = trim_start(text, is_blank);
            text == marker || COMMENT_STARTS.iter().any(|c| text.starts_with(c))
        };
        line.get(at..).is_some_and(|rest| rest.starts_with(marker))
            && !string_at(line, at).is_some_and(names)
    })
}

/// The text of the string that byte `at` of `line` is in, if an odd
/// number of double, single or back quotes come before it.
fn string_at(line: &[u8], at: usize) -> Option<&[u8]> {
    let before = line.get(..at)?;
    let (open, quote) = b"\"'`"
        .iter()
        .copied()
        .filter(|&q| !memchr_iter(q, before).count().is_multiple_of(2))
        .filter_map(|q| memrchr(q, before).map(|i| (i, q)))
        .max()?;
    let body = line.get(open + 1..)?;
    body.get(..memchr(quote, body).unwrap_or(body.len()))
}

/// Where the combined output goes.
enum Sink<'p> {
    Stdout(BufWriter<io::Stdout>),
    /// The output file, created at the first write, so that a run that
    /// writes nothing leaves an existing file as it was.
    File {
        path: &'p Path,
        writer: Option<BufWriter<File>>,
    },
}

impl<'p> Sink<'p> {
    /// Writes to the file at `path`, or to standard output.
    fn new(path: Option<&'p Path>) -> Self {
        path.map_or_else(
            || Self::Stdout(BufWriter::new(io::stdout())),
            |path| Self::File { path, writer: None },
        )
    }

    /// Appends `bytes`, creating the output file first if they are the
    /// first.
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let written = match self {
            Self::Stdout(out) => out.write_all(bytes),
            Self::File { path, writer } => {
                let out = if let Some(out) = writer {
                    out
                } else {
                    let file = File::create(&path).with_context(|| {
                        format!("cannot create {}", path.display())
                    })?;
                    writer.insert(BufWriter::new(file))
                };
                out.write_all(bytes)
            }
        };
        written.context("cannot write output")
    }

    fn flush(&mut self) -> Result<()> {
        let flushed = match self {
            Self::Stdout(out) => out.flush(),
            Self::File { writer, .. } => {
                writer.as_mut().map_or(Ok(()), BufWriter::flush)
            }
        };
        flushed.context("cannot write output")
    }
}
