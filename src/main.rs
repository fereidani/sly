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
    let saved = if summary.bytes_in == 0 {
        0.0
    } else {
        #[allow(clippy::cast_precision_loss)]
        let ratio = summary.bytes_out as f64 / summary.bytes_in as f64;
        100.0 * (1.0 - ratio)
    };
    eprintln!(
        "bytes: {} -> {} ({saved:.1}% smaller)",
        summary.bytes_in, summary.bytes_out
    );
    eprintln!(
        "skipped: {} binary, {} too large, {} generated",
        summary.binary, summary.too_large, summary.generated
    );
    if !summary.verbatim.is_empty() {
        eprintln!("copied unchanged: {}", summary.verbatim.len());
    }
}
