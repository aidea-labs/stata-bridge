mod input;

use clap::{Args, ValueEnum};
use rustyline::DefaultEditor;
use stata_bridge::{
    StataWorkerConfig,
    config::StataBridgeConfig,
    discovery::{DiscoveryTrait, StataDiscovery, StataInstallation},
    execution::{ExecutionError, RunLog, RunOptions, RunSession, do_command, read_codeblock},
};
use std::{
    env,
    io::{self, IsTerminal, Write},
    path::PathBuf,
};

type Result<T> = std::result::Result<T, ExecutionError>;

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

fn default_database_path() -> io::Result<PathBuf> {
    match env::var_os("STATA_BRIDGE_DATA_PATH").filter(|var| !var.is_empty()) {
        Some(path) => Ok(std::path::absolute(path)?.join(".stata-bridge/worker.db")),
        None => Ok(StataBridgeConfig::data_dir()?.join("worker.db")),
    }
}

pub(super) fn run(args: RunArgs) -> Result<()> {
    let db = default_database_path()?;
    if args.db_path {
        println!("{}", db.display());
        return Ok(());
    }
    let batch = !args.batch.is_empty();
    let interactive = !batch && io::stdin().is_terminal() && io::stdout().is_terminal();
    let editor = interactive.then(DefaultEditor::new).transpose()?;
    let mut options = RunOptions::new(db);
    let interrupt = options.interrupt_handle();
    let signal = interrupt.clone();
    ctrlc::set_handler(move || {
        if batch {
            signal.cancel();
        } else {
            signal.interrupt();
        }
    })?;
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
    let worker = env::current_exe()?
        .with_file_name("stata-worker")
        .with_extension(env::consts::EXE_EXTENSION);
    if !worker.is_file() {
        return Err(format!(
            "Install stata-worker alongside stata-cli: {}",
            worker.display()
        )
        .into());
    }
    let mut config = StataWorkerConfig::new(worker, stata);
    config.current_dir = Some(working_dir.clone());
    if batch || args.log.is_some() {
        options.log = Some(args.log.flatten().map_or(RunLog::InWorkspace, RunLog::Path));
    }
    let mut session = match RunSession::spawn(&config, options) {
        Err(_) if interrupt.is_cancelled() => return Err("Stata batch cancelled.".into()),
        result => result?,
    };
    let outcome = (|| {
        for (path, command) in startup_commands {
            let rc = print_run(&mut session, &command)?;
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
            Transport::Stdio => stdio(&mut session, editor),
        }
    })();
    let shutdown = session.shutdown();
    if interrupt.is_cancelled() {
        return Err("Stata batch cancelled.".into());
    }
    outcome?;
    shutdown
}

fn print_run(session: &mut RunSession, code: &str) -> Result<i32> {
    let mut stdout = io::stdout().lock();
    let receipt = session.run(code, |output| {
        stdout.write_all(output.text.as_bytes())?;
        stdout.flush()
    })?;
    Ok(receipt.return_code)
}

fn stdio(session: &mut RunSession, mut editor: Option<DefaultEditor>) -> Result<()> {
    let interactive = editor.is_some();
    let mut failed = false;
    let mut paste = input::Paste::default();
    loop {
        let input = if let Some(editor) = editor.as_mut() {
            paste.read(editor)
        } else {
            read_codeblock(&mut io::stdin().lock())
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
        failed |= print_run(session, &code)? != 0;
    }
    if failed && !interactive {
        return Err("At least one Stata command failed.".into());
    }
    Ok(())
}
