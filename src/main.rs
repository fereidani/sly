//! Command-line entry point for sly.

mod cli;

use std::{io, process::ExitCode};

use clap::Parser as _;
use sly::{Lang, app};

fn main() -> ExitCode {
    let cli = cli::Cli::parse();
    let (quiet, stats) = (cli.quiet, cli.stats);
    match app::run(&cli.into_config()) {
        Ok(summary) => {
            if !quiet {
                warn(&summary);
            }
            if stats {
                report(&summary);
            }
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
            eprintln!("sly: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn warn(summary: &app::Summary) {
    for message in &summary.warnings {
        eprintln!("sly: {message}");
    }
    for name in &summary.lossy {
        eprintln!("sly: {name}: not valid UTF-8, invalid bytes replaced");
    }
    for (name, anomaly, line) in &summary.verbatim {
        eprintln!("sly: {name}:{line}: {anomaly}; copied unchanged");
    }
}

fn report(summary: &app::Summary) {
    let langs: Vec<String> = Lang::ALL
        .iter()
        .zip(summary.files)
        .filter(|&(_, n)| n > 0)
        .map(|(lang, n)| format!("{lang} {n}"))
        .collect();
    eprintln!("files: {} ({})", summary.total(), langs.join(", "));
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
    eprintln!(
        "bytes: {before} -> {after} ({}.{}% {word})",
        tenths / 10,
        tenths % 10
    );
    eprintln!(
        "skipped: {} binary, {} too large, {} generated",
        summary.binary, summary.too_large, summary.generated
    );
    if !summary.verbatim.is_empty() {
        eprintln!("copied unchanged: {}", summary.verbatim.len());
    }
}
