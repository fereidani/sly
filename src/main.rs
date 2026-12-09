//! Command-line entry point for sly.

mod cli;

use std::{
    io::{self, Write},
    process::ExitCode,
};

use clap::Parser as _;
use sly::{Lang, app};

fn main() -> ExitCode {
    let cli = cli::Cli::parse();
    let (quiet, stats) = (cli.quiet, cli.stats);
    match app::run(&cli.into_config()) {
        Ok(summary) => {
            // Standard error may refuse the notes, as a full disk does;
            // the output is complete, and there is nowhere to say so.
            notes(&summary, quiet, stats).ok();
            ExitCode::SUCCESS
        }
        Err(err) => {
            let broken_pipe = err
                .chain()
                .filter_map(|cause| cause.downcast_ref::<io::Error>())
                .any(|e| e.kind() == io::ErrorKind::BrokenPipe);
            if broken_pipe {
                return ExitCode::SUCCESS;
            }
            // The exit code reports the failure if the message cannot.
            writeln!(io::stderr(), "sly: {err:#}").ok();
            ExitCode::FAILURE
        }
    }
}

/// Writes the warnings unless `quiet`, then the summary if `stats`.
fn notes(summary: &app::Summary, quiet: bool, stats: bool) -> io::Result<()> {
    let mut err = io::stderr().lock();
    if !quiet {
        warn(&mut err, summary)?;
    }
    if stats {
        report(&mut err, summary)?;
    }
    Ok(())
}

fn warn(err: &mut impl Write, summary: &app::Summary) -> io::Result<()> {
    for message in &summary.warnings {
        writeln!(err, "sly: {message}")?;
    }
    for name in &summary.lossy {
        writeln!(err, "sly: {name}: not valid UTF-8, invalid bytes replaced")?;
    }
    for (name, anomaly, line) in &summary.verbatim {
        writeln!(err, "sly: {name}:{line}: {anomaly}; copied unchanged")?;
    }
    Ok(())
}

fn report(err: &mut impl Write, summary: &app::Summary) -> io::Result<()> {
    let langs: Vec<String> = Lang::ALL
        .iter()
        .zip(summary.files)
        .filter(|&(_, n)| n > 0)
        .map(|(lang, n)| format!("{lang} {n}"))
        .collect();
    writeln!(err, "files: {} ({})", summary.total(), langs.join(", "))?;
    let (before, after) = (summary.bytes_in, summary.bytes_out);
    // Line numbers can make the output larger than the input.
    let (change, word) = if after > before {
        (after - before, "larger")
    } else {
        (before - after, "smaller")
    };
    let tenths = (u128::from(change) * 1000 + u128::from(before) / 2)
        .checked_div(u128::from(before))
        .unwrap_or(0);
    writeln!(
        err,
        "bytes: {before} -> {after} ({}.{}% {word})",
        tenths / 10,
        tenths % 10
    )?;
    writeln!(
        err,
        "skipped: {} binary, {} too large, {} generated",
        summary.binary, summary.too_large, summary.generated
    )?;
    if !summary.verbatim.is_empty() {
        writeln!(err, "copied unchanged: {}", summary.verbatim.len())?;
    }
    Ok(())
}
