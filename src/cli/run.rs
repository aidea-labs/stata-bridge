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
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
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

#[derive(Default)]
struct RunControl {
    batch: bool,
    cancelled: AtomicBool,
    active: Mutex<Active>,
}

impl RunControl {
    fn interrupt(&self) {
        if self.batch {
            // Latch before waiting on a command submission or interrupt reply.
            self.cancelled.store(true, Ordering::SeqCst);
        }
        let mut current = self.active.lock().unwrap();
        if let Some(task) = &current.task
            && task.interrupt().is_ok()
        {
            current.interrupted = true;
        }
    }

    fn check(&self) -> io::Result<()> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Stata batch cancelled.",
            ));
        }
        Ok(())
    }
}

pub(super) fn run(args: RunArgs) -> Result<()> {
    let db = history::default_cli_database_path()?;
    if args.db_path {
        println!("{}", db.display());
        return Ok(());
    }
    let batch = !args.batch.is_empty();
    let interactive = !batch && io::stdin().is_terminal() && io::stdout().is_terminal();
    let editor = interactive.then(DefaultEditor::new).transpose()?;
    let control = Arc::new(RunControl {
        batch,
        ..RunControl::default()
    });
    let handler = Arc::clone(&control);
    ctrlc::set_handler(move || handler.interrupt())?;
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
    control.check()?;
    let mut history = History::open(&db)?;
    let started = chrono::Local::now();
    if batch || args.log.is_some() {
        let path = args.log.as_ref().and_then(|path| path.as_deref());
        history.open_log(path, &working_dir, &started)?;
    }
    control.check()?;
    let mut session = StataSession::spawn_journaled(&config, Default::default())?;
    history.remember_start(
        &config.installation,
        session.pid().ok_or("No worker PID")?,
        started.timestamp_micros(),
        &working_dir,
    );
    let outcome = (|| {
        history.check_log()?;
        control.check()?;
        for (path, command) in startup_commands {
            let rc = run_command(&mut session, &mut history, &control, &command)?;
            control.check()?;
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
            Transport::Stdio => stdio(&mut session, &mut history, &control, editor),
        }
    })();
    let shutdown = session.shutdown();
    let closed = history.close();
    outcome?;
    shutdown?;
    closed?;
    control.check()?;
    Ok(())
}

fn run_command(
    session: &mut StataSession,
    history: &mut History,
    control: &RunControl,
    code: &str,
) -> Result<i32> {
    control.check()?;
    let prepared = output::prepare(code);
    let submitted = {
        let mut current = control.active.lock().unwrap();
        control.check()?;
        history.begin(code, prepared.is_ok(), || {
            // Recheck after SQLite's writer wait. Cancel before sending any Stata IPC.
            control.check()?;
            Ok(prepared.and_then(|(command, source)| {
                let (task, stream) = output::submit(session, command)?;
                current.task = Some(task.clone());
                Ok((task, stream, source))
            }))
        })?
    };
    history.mirror_start();
    let outcome = submitted.and_then(|(task, stream, source)| {
        output::relay(history, code, source.is_some(), task, stream)
    });
    let was_interrupted = std::mem::take(&mut *control.active.lock().unwrap()).interrupted;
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
    control: &RunControl,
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
        failed |= run_command(session, history, control, &code)? != 0;
    }
    if failed && !interactive {
        return Err("At least one Stata command failed.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupt_between_commands_cancels_only_batch_mode() {
        let batch = RunControl {
            batch: true,
            ..RunControl::default()
        };
        batch.check().unwrap();
        batch.interrupt();
        assert_eq!(
            batch.check().unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert!(batch.active.lock().unwrap().task.is_none());

        let interactive = RunControl::default();
        interactive.interrupt();
        interactive.check().unwrap();
    }
}
