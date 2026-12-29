mod catalog;
mod smcl;

use clap::{Args, CommandFactory};
use regex::Regex;
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};
use tempfile::NamedTempFile;

use self::catalog::{Catalog, topic_key};

#[derive(Args)]
pub(super) struct HelpArgs {
    /// Stata command or topic, for example regress or graph twoway.
    #[arg(value_name = "TOPIC")]
    topic: Vec<String>,
    /// Print only lines matching this regular expression.
    #[arg(long, value_name = "PATTERN", requires = "topic")]
    grep: Option<String>,
    /// Also save the displayed help to a new file.
    #[arg(short, long, value_name = "FILE", value_hint = clap::ValueHint::FilePath, requires = "topic")]
    output: Option<PathBuf>,
}

pub(super) fn run(args: HelpArgs) -> ExitCode {
    match lookup(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

fn lookup(args: HelpArgs) -> Result<(), Box<dyn std::error::Error>> {
    if args.topic.is_empty() {
        super::Cli::command().print_help()?;
        return Ok(());
    }
    let topic = args.topic.join(" ");
    let key =
        topic_key(&topic).ok_or("Expected a Stata command or help topic, not a file path.")?;
    let pattern = args.grep.as_deref().map(Regex::new).transpose()?;
    let catalog = Catalog::discover()?;
    let Some(source) = catalog.document(&key)? else {
        let suggestions = catalog.suggestions(&key);
        let error = format!("Stata help for {topic:?} not found.");
        return if suggestions.is_empty() {
            Err(error.into())
        } else {
            Err(format!("{error}\nDid you mean: {}?", suggestions.join(", ")).into())
        };
    };

    let rendered = smcl::render(&source, &catalog);
    let output = if let Some(pattern) = pattern {
        let matches: String = rendered
            .split_inclusive('\n')
            .filter(|line| pattern.is_match(line.trim_end_matches('\n')))
            .collect();
        if matches.is_empty() {
            return Err("No matching lines in the help text.".into());
        }
        matches
    } else {
        rendered
    };

    if let Some(path) = args.output {
        save(&path, output.as_bytes())?;
    }
    io::stdout().lock().write_all(output.as_bytes())?;
    Ok(())
}

fn save(path: &Path, text: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = NamedTempFile::new_in(parent)?;
    file.write_all(text)?;
    file.persist_noclobber(path).map_err(|err| {
        io::Error::new(
            err.error.kind(),
            format!("Cannot save help to {}: {}", path.display(), err.error),
        )
    })?;
    Ok(())
}
