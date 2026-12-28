mod history;
mod input;
mod log;
mod output;

use clap::{Args, ValueEnum};
use history::History;
use rustyline::DefaultEditor;
use stata_bridge::{
    StataSession, StataTask, StataWorkerConfig,
    config::StataBridgeConfig,
    discovery::{DiscoveryTrait, StataDiscovery, StataInstallation},
};
use std::{
    env,
    io::{self, IsTerminal},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Transport {
    Stdio,
}

#[derive(Args)]
pub(super) struct RunArgs {
    /// How to read commands and return output.
    #[arg(short, long, value_enum, default_value_t = Transport::Stdio)]
    transport: Transport,
    /// Start Stata in this directory. Defaults to the current directory.
    #[arg(long, value_name = "DIR", value_hint = clap::ValueHint::DirPath)]
    working_dir: Option<PathBuf>,
    /// Mirror SQLite history to FILE, or to a dated log under .stata when omitted.
    #[arg(long, num_args = 0..=1, value_name = "FILE", value_hint = clap::ValueHint::FilePath)]
    log: Option<Option<PathBuf>>,
    /// Run a setup do-file before accepting commands or running batch files.
    #[arg(long = "do", value_name = "FILE", value_hint = clap::ValueHint::FilePath)]
    setup: Option<PathBuf>,
    /// Run do-files in order, write a session log, and exit.
    #[arg(long, num_args = 1.., value_name = "FILE", value_hint = clap::ValueHint::FilePath)]
    batch: Vec<PathBuf>,
    /// Print the local SQLite history path without starting Stata.
    /// Set STATA_BRIDGE_DATA_PATH to override the data directory.
    #[arg(long)]
    db_path: bool,
}

fn installation() -> Result<StataInstallation> {
    let path = match env::var_os("STATA_APP_PATH") {
        Some(p) => Some(PathBuf::from(p)),
        None => StataBridgeConfig::get_stata_path()?,
    };
    if let Some(path) = path {
        return StataDiscovery
            .discover_from_path(&path)
            .filter(|s| s.library.as_ref().is_some_and(|p| p.is_file()))
            .ok_or_else(|| {
                format!(
                    "Invalid Stata installation: {}. Check STATA_APP_PATH or stata-cli config.",
                    path.display()
                )
                .into()
            });
    }
    StataDiscovery
        .auto_select_installation(&StataDiscovery.discover())
        .ok_or_else(|| "Stata not found. Set STATA_APP_PATH or use stata-cli discovery use.".into())
}

fn do_command(path: &Path) -> Result<String> {
    // Stata expands macros inside quoted strings. Only pass literal paths here.
    let literal = path
        .to_str()
        .filter(|value| {
            !value.is_empty()
                && !value.contains(['"', '`', '$', '\\'])
                && !value.chars().any(char::is_control)
        })
        .ok_or_else(|| {
            format!(
                "Cannot pass do-file path literally to Stata: {}",
                path.display()
            )
        })?;
    Ok(format!("do \"{literal}\""))
}

#[derive(Default)]
struct Active {
    task: Option<StataTask>,
    interrupted: bool,
}

pub(super) fn run(args: RunArgs) -> Result<()> {
    let db = history::default_cli_database_path()?;
    if args.db_path {
        println!("{}", db.display());
        return Ok(());
    }
    let batch = !args.batch.is_empty();
    let startup_commands = args
        .setup
        .iter()
        .chain(&args.batch)
        .map(|path| Ok((path, do_command(path)?)))
        .collect::<Result<Vec<_>>>()?;
    let working_dir = match args.working_dir {
        Some(path) => {
            let directory = path
                .canonicalize()
                .map_err(|err| format!("Cannot open --working-dir {}: {err}", path.display()))?;
            if !directory.is_dir() {
                return Err(format!("--working-dir is not a directory: {}", path.display()).into());
            }
            directory
        }
        None => env::current_dir()?,
    };
    let stata = installation()?;
    let worker = env::current_exe()?.with_file_name("stata-worker");
    if !worker.is_file() {
        return Err(format!(
            "Install stata-worker alongside stata-cli: {}",
            worker.display()
        )
        .into());
    }
    let mut config = StataWorkerConfig::new(worker, stata);
    config.current_dir = Some(working_dir.clone());
    let mut history = History::open(&db)?;
    let interactive = !batch && io::stdin().is_terminal() && io::stdout().is_terminal();
    let editor = interactive.then(DefaultEditor::new).transpose()?;
    let active = Arc::new(Mutex::new(Active::default()));
    let handler = Arc::clone(&active);
    ctrlc::set_handler(move || {
        let mut current = handler.lock().unwrap();
        if let Some(task) = &current.task
            && task.interrupt().is_ok()
        {
            current.interrupted = true;
        }
    })?;
    let started = chrono::Local::now();
    if batch || args.log.is_some() {
        let path = args.log.as_ref().and_then(|path| path.as_deref());
        history.open_log(path, &working_dir, &started)?;
    }
    let mut session = StataSession::spawn_journaled(&config, Default::default())?;
    history.start(
        &config.installation,
        session.pid().ok_or("No worker PID")?,
        started.timestamp_micros(),
        &working_dir,
    )?;
    let outcome = (|| {
        history.check_log()?;
        for (path, command) in startup_commands {
            let rc = run_command(&mut session, &mut history, &active, &command)?;
            if rc != 0 {
                return Err(format!(
                    "Do-file {} failed with Stata return code {rc}.",
                    path.display()
                )
                .into());
            }
        }
        if batch {
            return Ok(());
        }
        match args.transport {
            Transport::Stdio => stdio(&mut session, &mut history, &active, editor),
        }
    })();
    let shutdown = session.shutdown();
    let closed = history.close();
    outcome?;
    shutdown?;
    closed
}

fn run_command(
    session: &mut StataSession,
    history: &mut History,
    active: &Mutex<Active>,
    code: &str,
) -> Result<i32> {
    history.begin(code)?;
    let outcome = output::execute(session, history, active, code);
    let was_interrupted = std::mem::take(&mut *active.lock().unwrap()).interrupted;
    match outcome {
        Ok(rc) => {
            history.finish(Some(rc), was_interrupted)?;
            history.check_log()?;
            Ok(rc)
        }
        Err(err) => {
            let recorded = history.append("error", &err.to_string());
            history.finish(None, was_interrupted)?;
            recorded?;
            Err(err)
        }
    }
}

fn stdio(
    session: &mut StataSession,
    history: &mut History,
    active: &Mutex<Active>,
    mut editor: Option<DefaultEditor>,
) -> Result<()> {
    let interactive = editor.is_some();
    let mut failed = false;
    let mut paste = input::Paste::default();
    loop {
        let input = if let Some(editor) = editor.as_mut() {
            paste.read(editor)
        } else {
            input::read_codeblock(&mut io::stdin().lock())
        };
        let code = match input {
            Ok(None) => break,
            Ok(Some(line)) if line.trim().eq_ignore_ascii_case("exit") => break,
            Ok(Some(line)) if line.trim().is_empty() => continue,
            Ok(Some(line)) => line,
            Err(e) if interactive && e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if interactive && e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) if interactive && e.kind() == io::ErrorKind::InvalidInput => {
                eprintln!("{e}");
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        if let Some(editor) = editor.as_mut() {
            editor.add_history_entry(code.as_str())?;
        }
        failed |= run_command(session, history, active, &code)? != 0;
    }
    if failed && !interactive {
        return Err("At least one Stata command failed.".into());
    }
    Ok(())
}
