use super::log::SessionLog;
use super::{ExportFormat, Result, RunInterrupt, RunStatus, export::write_dofile};
use crate::discovery::StataInstallation;
use crate::fs_security;
use crate::graphics::{GraphBatch, GraphStore, store};
use chrono::{DateTime, Local};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const APPLICATION_ID: i32 = i32::from_be_bytes(*b"STBR");
// Graphs extend the v1 journal without changing any existing tables. Keep
// user_version readable by clients that predate the optional graph archive.
const SCHEMA_VERSION: i32 = 1;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

// Times are UTC microseconds since the Unix epoch. Use an immutable session ID
// even when two processes happen to have workers with the same display name.
const SCHEMA: &str = "
CREATE TABLE workers (
    session_id TEXT PRIMARY KEY, worker_id TEXT NOT NULL, pid INTEGER NOT NULL,
    workspace TEXT NOT NULL, author TEXT NOT NULL,
    stata_path TEXT NOT NULL, stata_version TEXT NOT NULL, stata_edition TEXT NOT NULL,
    created_at INTEGER NOT NULL, closed_at INTEGER
) WITHOUT ROWID;
CREATE INDEX worker_names ON workers(worker_id);
CREATE TABLE runs (
    session_id TEXT NOT NULL, run_id INTEGER NOT NULL, command TEXT NOT NULL,
    status TEXT NOT NULL, submitted_at INTEGER NOT NULL, started_at INTEGER,
    finished_at INTEGER, return_code INTEGER, failure_reason TEXT,
    previous_failed_run_id INTEGER, PRIMARY KEY(session_id,run_id)
) WITHOUT ROWID;
CREATE INDEX recent_runs ON runs(submitted_at DESC,run_id DESC);
CREATE TABLE outputs (
    session_id TEXT NOT NULL, run_id INTEGER NOT NULL, sequence INTEGER NOT NULL,
    timestamp INTEGER NOT NULL, kind TEXT NOT NULL, mime_type TEXT,
    content NOT NULL, PRIMARY KEY(session_id,run_id,sequence),
    FOREIGN KEY(session_id,run_id) REFERENCES runs(session_id,run_id)
) WITHOUT ROWID;
";

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as i64
}

pub(super) struct History {
    pub(super) store: GraphStore,
    database: PathBuf,
    session: String,
    startup: Option<Arc<Startup>>,
    first_incomplete: Arc<OnceLock<u64>>,
    run: u64,
    sequence: u64,
    log: Option<SessionLog>,
    log_error: Option<io::Error>,
}

/// A session-scoped reader that can be used while the worker is busy.
#[derive(Clone)]
pub struct RunHistory {
    database: PathBuf,
    session_id: String,
    startup: Option<Arc<Startup>>,
    first_incomplete: Arc<OnceLock<u64>>,
}

/// One contiguous range reserved before any command in an MCP call executes.
pub(crate) struct SubmittedBatch {
    history: RunHistory,
    pub first: u64,
    pub interrupt: RunInterrupt,
    last: u64,
    cancel_on_drop: bool,
}

impl SubmittedBatch {
    fn skip_pending_in(&self, db: &Connection, failed: Option<u64>, reason: &str) -> Result<()> {
        db.execute(
            "UPDATE runs SET status='Skipped',finished_at=?1,failure_reason=?2,
                    previous_failed_run_id=?3
             WHERE session_id=?4 AND run_id BETWEEN ?5 AND ?6 AND status='Pending'",
            params![
                now(),
                reason,
                failed,
                self.history.session_id,
                self.first,
                self.last
            ],
        )?;
        Ok(())
    }

    pub fn skip_pending(&mut self, reason: &str) -> Result<()> {
        self.skip_pending_in(&self.history.writer()?, None, reason)?;
        self.cancel_on_drop = false;
        Ok(())
    }

    // Never turn an uncertain execution into a cancellation. Only the untouched
    // tail can be marked Skipped, independently of the failed final transaction.
    pub fn history_failed(&mut self, run_id: u64) -> Result<()> {
        self.cancel_on_drop = false;
        // SQLite itself may be unavailable. Warn later exports from this session
        // without mistaking genuinely active requests for missing history.
        self.history.first_incomplete.get_or_init(|| run_id);
        if run_id < self.last {
            self.skip_pending_in(&self.history.writer()?, None, "HistoryWriteFailed")?;
        }
        Ok(())
    }

    pub fn complete(&mut self) {
        self.cancel_on_drop = false;
    }
}

impl Drop for SubmittedBatch {
    fn drop(&mut self) {
        // A queued request can be cancelled before it acquires the worker.
        if self.cancel_on_drop {
            let _ = self.skip_pending("Cancelled");
        }
    }
}

impl RunHistory {
    fn writer(&self) -> Result<Connection> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let db = Connection::open_with_flags(&self.database, flags)?;
        db.busy_timeout(BUSY_TIMEOUT)?;
        Ok(db)
    }

    pub(crate) fn submit(
        &self,
        commands: &[String],
        interrupt: RunInterrupt,
    ) -> Result<SubmittedBatch> {
        if commands.is_empty() {
            return Err("Expected at least one command".into());
        }
        let submitted = now();
        let mut db = self.writer()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous: u64 = tx.query_row(
            "SELECT coalesce(max(run_id),0) FROM runs WHERE session_id=?",
            [&self.session_id],
            |row| row.get(0),
        )?;
        let last = previous
            .checked_add(commands.len() as u64)
            .filter(|id| *id <= i64::MAX as u64)
            .ok_or("Stata run ID overflow")?;
        if previous == 0 {
            insert_startup(&tx, &self.session_id, self.startup.as_deref())?;
        }
        let first = previous + 1;
        {
            let mut insert = tx.prepare(
                "INSERT INTO runs(session_id,run_id,command,status,submitted_at)
                 VALUES (?,?,?,'Pending',?)",
            )?;
            for (id, command) in (first..=last).zip(commands) {
                insert.execute(params![self.session_id, id, command, submitted])?;
            }
        }
        tx.commit()?;
        Ok(SubmittedBatch {
            history: self.clone(),
            interrupt,
            first,
            last,
            cancel_on_drop: true,
        })
    }

    /// Export a new text log relative to the session's original working directory.
    pub fn export_as_log(&self, path: impl AsRef<Path>) -> Result<PathBuf> {
        self.export(ExportFormat::Log, Some(path.as_ref()), Path::new("."))
    }

    /// Write the submitted commands in run order, commenting out unsuccessful blocks.
    pub fn export_to_dofile(&self, path: impl AsRef<Path>) -> Result<PathBuf> {
        self.export(ExportFormat::DoFile, Some(path.as_ref()), Path::new("."))
    }

    pub(crate) fn export(
        &self,
        format: ExportFormat,
        requested: Option<&Path>,
        default_dir: &Path,
    ) -> Result<PathBuf> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let mut db = Connection::open_with_flags(&self.database, flags)?;
        db.busy_timeout(BUSY_TIMEOUT)?;
        // Both exports see the same snapshot throughout the write, including a retry.
        let tx = db.transaction()?;
        let empty = "No finished Stata commands to export in this session.";
        let (workspace, started): (String, i64) = tx
            .query_row(
                "SELECT workspace, created_at FROM workers WHERE session_id=?",
                [&self.session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(empty)?;
        let workspace = PathBuf::from(workspace);
        let requested = requested.map(|path| workspace.join(path));
        let include_skipped = matches!(format, ExportFormat::DoFile);
        let mut commands = tx.prepare(
            "SELECT run_id, command, status, return_code, previous_failed_run_id FROM runs
             WHERE session_id=? AND run_id>0 AND finished_at IS NOT NULL
               AND (? OR status<>'Skipped') ORDER BY run_id",
        )?;
        if !commands.exists(params![self.session_id, include_skipped])? {
            return Err(empty.into());
        }
        let warning = self.first_incomplete.get().map(|id| {
            format!("* WARNING: Incomplete history. Recording failed at run {id}. Check commands and output before replay.\n")
        });
        format.write_new(
            requested.as_deref(),
            &workspace.join(default_dir),
            |mut file, path| {
                let mut runs = commands.query(params![self.session_id, include_skipped])?;
                if matches!(format, ExportFormat::DoFile) {
                    if let Some(message) = &warning {
                        file.write_all(message.as_bytes())?;
                    }
                    return write_dofile(file, runs);
                }
                let started = DateTime::from_timestamp_micros(started)
                    .ok_or("Invalid session start time")?
                    .with_timezone(&Local);
                let mut log = SessionLog::start(file, path.to_owned(), &started, &self.session_id)?;
                if let Some(message) = &warning {
                    log.write_output(message)?;
                }
                let mut outputs = tx.prepare(
                    "SELECT content FROM outputs WHERE session_id=? AND run_id=?
                     AND kind IN ('text','error') ORDER BY sequence",
                )?;
                while let Some(run) = runs.next()? {
                    let run_id: u64 = run.get("run_id")?;
                    log.write_command(run.get_ref("command")?.as_str()?)?;
                    let mut chunks = outputs.query(params![self.session_id, run_id])?;
                    while let Some(chunk) = chunks.next()? {
                        log.write_output(chunk.get_ref(0)?.as_str()?)?;
                    }
                }
                log.close()?;
                Ok(())
            },
        )
    }
}

struct Startup {
    installation: StataInstallation,
    workspace: PathBuf,
    author: String,
    pid: u32,
    started: i64,
    ready: i64,
}

fn insert_startup(
    tx: &rusqlite::Transaction<'_>,
    session: &str,
    startup: Option<&Startup>,
) -> Result<()> {
    let Some(startup) = startup else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO workers(session_id,worker_id,pid,workspace,author,stata_path,stata_version,stata_edition,created_at)
         VALUES (?,?,?,?,?,?,?,?,?)",
        params![session, &session[..8], startup.pid, startup.workspace.to_string_lossy(),
                startup.author, startup.installation.entry_path.to_string_lossy(), startup.installation.version,
                format!("{:?}", startup.installation.edition), startup.started],
    )?;
    tx.execute(
        "INSERT INTO runs(session_id,run_id,command,status,submitted_at,started_at,finished_at,return_code)
         VALUES (?1,0,'Stata initialization','Done',?2,?2,?3,0)",
        params![session, startup.started, startup.ready],
    )?;
    Ok(())
}

impl GraphStore {
    /// Open or initialize a private worker.db, upgrading existing version 1 histories.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = std::path::absolute(path)?;
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("Expected a database file"))?;
        fs_security::create_private_dirs(parent)?;
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::other("Invalid database file name"))?;
        #[cfg(windows)]
        fs_security::validate_database_files(&fs::canonicalize(parent)?.join(name))?;
        // Create the file privately before opening SQLite, without changing
        // the process umask. On Windows the parent also protects sidecars.
        // Never open then close an existing DB outside SQLite: a plain close
        // would release this process's POSIX locks on another live connection.
        let created = fs_security::new_database_file(&path);
        match created {
            Ok(file) => drop(file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if !path.symlink_metadata()?.is_file() {
                    return Err(io::Error::other("Expected a regular database file").into());
                }
            }
            Err(e) => return Err(e.into()),
        }
        let path = fs::canonicalize(parent)?.join(name);
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let db = Connection::open_with_flags(path, flags)?;
        let store = Self::initialize(db)?;
        // Concurrent first launches may race on the read -> exclusive lock
        // upgrade here. SQLite can return SQLITE_BUSY without invoking its
        // busy handler during that upgrade. Retry only that pragma.
        let start = Instant::now();
        let mode: String = loop {
            match store
                .db
                .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
            {
                Err(e)
                    if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                        && start.elapsed() < BUSY_TIMEOUT =>
                {
                    std::thread::sleep(Duration::from_millis(10))
                }
                result => break result?,
            }
        };
        if mode != "wal" {
            return Err(io::Error::other("SQLite WAL is unavailable in this directory").into());
        }
        Ok(store)
    }

    fn initialize(mut db: Connection) -> Result<Self> {
        db.busy_timeout(BUSY_TIMEOUT)?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;")?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id: i32 = tx.query_row("PRAGMA application_id", [], |row| row.get(0))?;
        let version: i32 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        match (id, version) {
            (APPLICATION_ID, SCHEMA_VERSION) => (),
            // Early graph builds used version 2 for the same additive schema.
            (APPLICATION_ID, 2) if tx.table_exists(None, "graphs")? => (),
            (0, 0) if !tx.prepare("SELECT 1 FROM sqlite_schema")?.exists([])? => {
                tx.execute_batch(SCHEMA)?;
                tx.pragma_update(None, "application_id", APPLICATION_ID)?;
                tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            }
            _ => {
                return Err(io::Error::other(format!(
                    "Unrecognized or incompatible worker.db (application {id}, version {version})"
                ))
                .into());
            }
        }
        if !tx.table_exists(None, "graphs")? {
            tx.execute_batch(store::SCHEMA)?;
        }
        tx.commit()?;
        Ok(Self { db })
    }
}

impl History {
    pub fn open(path: &Path) -> Result<Self> {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(io::Error::other)?;
        Ok(Self {
            store: GraphStore::open(path)?,
            database: fs::canonicalize(path)?,
            session: format!("{:032x}", u128::from_be_bytes(nonce)),
            startup: None,
            first_incomplete: Arc::default(),
            run: 0,
            sequence: 0,
            log: None,
            log_error: None,
        })
    }

    pub fn open_log(
        &mut self,
        path: Option<&Path>,
        working_dir: &Path,
        started: &DateTime<Local>,
    ) -> Result<()> {
        self.log = Some(SessionLog::open(path, working_dir, started, &self.session)?);
        Ok(())
    }

    pub fn check_log(&self) -> io::Result<()> {
        match &self.log_error {
            Some(err) => Err(io::Error::new(err.kind(), err.to_string())),
            None => Ok(()),
        }
    }

    pub fn remember_start(
        &mut self,
        stata: &StataInstallation,
        pid: u32,
        started: i64,
        workspace: &Path,
    ) {
        let ready = now();
        let author = whoami::username()
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "StataUser".into());
        self.startup = Some(Arc::new(Startup {
            installation: stata.clone(),
            workspace: workspace.to_owned(),
            author,
            pid,
            started,
            ready,
        }));
    }

    pub fn session_id(&self) -> &str {
        &self.session
    }

    pub fn reader(&self) -> RunHistory {
        RunHistory {
            database: self.database.clone(),
            session_id: self.session.clone(),
            startup: self.startup.clone(),
            first_incomplete: self.first_incomplete.clone(),
        }
    }

    /// Commit initialization and the first command in the same transaction.
    /// A dispatch cancellation rolls back the tentative rows.
    pub fn begin<T>(
        &mut self,
        command: &str,
        prepared: bool,
        reserved_id: Option<u64>,
        submit: impl FnOnce() -> Result<T>,
    ) -> Result<(u64, T)> {
        let submitted = now();
        let tx = self
            .store
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let run_id = if let Some(id) = reserved_id {
            let started = tx.execute(
                "UPDATE runs SET status='Running',started_at=?
                 WHERE session_id=? AND run_id=? AND status='Pending' AND command=?",
                params![now(), self.session, id, command],
            )?;
            if started != 1 {
                return Err("Expected a pending Stata command in this session".into());
            }
            id
        } else {
            let id = self.run.checked_add(1).ok_or("Stata run ID overflow")?;
            insert_startup(&tx, &self.session, self.startup.as_deref())?;
            tx.execute(
                "INSERT INTO runs(session_id,run_id,command,status,submitted_at,started_at)
                 VALUES (?1,?2,?3,'Running',?4,?5)",
                params![
                    self.session,
                    id,
                    command,
                    submitted,
                    prepared.then_some(now())
                ],
            )?;
            id
        };
        let result = submit()?;
        tx.commit()?;
        self.startup = None;
        self.run = run_id;
        self.sequence = 0;
        Ok((run_id, result))
    }

    pub fn next_sequence(&self) -> u64 {
        self.sequence
    }

    pub fn append(&mut self, kind: &str, chunk: &str) -> Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        self.store
            .db
            .prepare_cached(
                "INSERT INTO outputs(session_id,run_id,sequence,timestamp,kind,content)
                VALUES (?,?,?,?,?,?)",
            )?
            .execute(params![
                self.session,
                self.run,
                self.sequence,
                now(),
                kind,
                chunk
            ])?;
        if let Some(log) = &mut self.log
            && self.log_error.is_none()
        {
            let content = self.store.db.query_row(
                "SELECT content FROM outputs WHERE session_id=? AND run_id=? AND sequence=?",
                params![self.session, self.run, self.sequence],
                |row| row.get::<_, String>(0),
            );
            match content {
                Ok(text) => self.log_error = log.write_output(&text).err(),
                Err(err) => self.log_error = Some(io::Error::other(err)),
            }
        }
        self.sequence += 1;
        Ok(())
    }

    pub fn finish(
        &mut self,
        rc: Option<i32>,
        interrupted: bool,
        mut batch: GraphBatch,
        submitted: Option<&SubmittedBatch>,
    ) -> Result<RunStatus> {
        let status = rc.map_or(RunStatus::Fail, |code| {
            RunStatus::from_return_code(code, interrupted)
        });
        let reason = match (status, rc) {
            (RunStatus::Fail, Some(_)) => Some("StataError"),
            (RunStatus::Fail, None) => Some("BridgeError"),
            _ => None,
        };
        // Finish compression before taking the SQLite writer lock.
        let previews = batch
            .graphs
            .iter()
            .map(store::compress_preview)
            .collect::<Vec<_>>();
        let tx = self
            .store
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (graph, preview) in batch.graphs.iter().zip(previews) {
            let name = graph.name.as_deref().unwrap_or("Graph");
            let preview = preview.unwrap_or_else(|error| {
                batch
                    .errors
                    .push(format!("{name}: SVG compression failed: {error}"));
                None
            });
            if let Err(error) =
                store::insert_graph(&tx, &self.session, self.run, graph, preview.as_deref())
            {
                if tx.is_autocommit() {
                    return Err(error);
                }
                batch.errors.push(format!("{name}: {error}"));
            }
        }
        // Diagnostics are separate from Stata text, its return code and the log.
        for (offset, message) in batch.errors.iter().enumerate() {
            tx.execute(
                "INSERT INTO outputs(session_id,run_id,sequence,timestamp,kind,content)
                 VALUES (?,?,?,?,'graph_error',?)",
                params![
                    self.session,
                    self.run,
                    self.sequence + offset as u64,
                    now(),
                    message
                ],
            )?;
        }
        let updated = tx.execute(
            "UPDATE runs SET status=?,failure_reason=?,return_code=?,finished_at=? WHERE session_id=? AND run_id=?",
            params![status.database_name(), reason, rc, now(), self.session, self.run],
        )?;
        if updated != 1 {
            return Err("Failed to finalize the Stata history record".into());
        }
        // Publish the terminal status and the skipped tail together. Queued
        // requests for the same session own separate ranges and stay pending.
        if let Some(submitted) = submitted
            && status != RunStatus::Done
            && self.run < submitted.last
        {
            submitted.skip_pending_in(&tx, Some(self.run), "PreviousRunFailed")?;
        }
        tx.commit()?;
        Ok(status)
    }

    pub fn mirror_command(&mut self) {
        let Some(log) = &mut self.log else { return };
        if self.log_error.is_some() {
            return;
        }
        let command = self.store.db.query_row(
            "SELECT command FROM runs WHERE session_id=? AND run_id=?",
            params![self.session, self.run],
            |row| row.get::<_, String>(0),
        );
        match command {
            Ok(command) => self.log_error = log.write_command(&command).err(),
            Err(err) => self.log_error = Some(io::Error::other(err)),
        }
    }

    pub fn close(&mut self) -> Result<()> {
        self.store.db.execute(
            "UPDATE workers SET closed_at=? WHERE session_id=?",
            params![now(), self.session],
        )?;
        self.check_log()?;
        if let Some(mut log) = self.log.take() {
            log.close()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StataGraph;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn submitted_ranges_are_atomic_and_skip_only_the_failing_batch() {
        let dir = tempfile::tempdir().unwrap();
        let mut history = History::open(&dir.path().join("worker.db")).unwrap();
        let queue = history.reader();
        let commands = ["bad".into(), "skip".into(), "skip".into()];
        history
            .store
            .db
            .execute_batch(
                "CREATE TRIGGER reject_second BEFORE INSERT ON runs WHEN NEW.run_id=2
             BEGIN SELECT RAISE(ABORT, 'rejected'); END;",
            )
            .unwrap();
        assert!(queue.submit(&commands, RunInterrupt::default()).is_err());
        history
            .store
            .db
            .execute_batch("DROP TRIGGER reject_second")
            .unwrap();
        let mut batch = queue.submit(&commands, RunInterrupt::default()).unwrap();
        let later = queue
            .submit(&["next".into()], RunInterrupt::default())
            .unwrap();
        assert_eq!((batch.first, batch.last, later.first), (1, 3, 4));
        history.begin("bad", true, Some(1), || Ok(())).unwrap();
        history
            .finish(Some(111), false, GraphBatch::default(), Some(&batch))
            .unwrap();
        batch.complete();
        let states = || {
            history
                .store
                .db
                .prepare("SELECT status,previous_failed_run_id FROM runs ORDER BY run_id")
                .unwrap()
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<u64>>(1)?))
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        assert_eq!(
            states(),
            [
                ("Fail".into(), None),
                ("Skipped".into(), Some(1)),
                ("Skipped".into(), Some(1)),
                ("Pending".into(), None),
            ]
        );
        drop(later);
        assert_eq!(states()[3], ("Skipped".into(), None));
    }

    #[test]
    fn extends_v1_without_breaking_older_clients_or_losing_runs_on_graph_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("worker.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(SCHEMA).unwrap();
        db.pragma_update(None, "application_id", APPLICATION_ID)
            .unwrap();
        db.pragma_update(None, "user_version", 1).unwrap();
        db.execute_batch(
            "INSERT INTO runs(session_id,run_id,command,status,submitted_at)
                          VALUES ('before',1,'display 42','Done',1);
                          INSERT INTO outputs(session_id,run_id,sequence,timestamp,kind,content)
                          VALUES ('before',1,0,1,'text','42')",
        )
        .unwrap();
        drop(db);
        let mut history = History::open(&path).unwrap();
        let db = &history.store.db;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))
                .unwrap(),
            SCHEMA_VERSION
        );
        assert_eq!(
            db.query_row("SELECT content FROM outputs", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "42"
        );
        let gph = b"StataFileTM:00001:01000:LiveGPH:  :\n00008:00008:\n*! family: twoway\n*! command: scatter y x\n*! end\n<EndItem>\n";
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"><rect width="120" height="60"/></svg>"#;
        let graph = StataGraph::from_bytes(gph.as_slice())
            .unwrap()
            .with_svg(svg.to_vec())
            .unwrap();
        history.begin("scatter y x", true, None, || Ok(())).unwrap();
        history
            .store
            .db
            .execute_batch(
                "CREATE TEMP TRIGGER reject_graph BEFORE INSERT ON graphs
            BEGIN SELECT RAISE(ABORT, 'graph rejected'); END;",
            )
            .unwrap();
        let batch = GraphBatch {
            graphs: vec![graph],
            ..Default::default()
        };
        assert_eq!(
            history.finish(Some(459), false, batch, None).unwrap(),
            RunStatus::Fail
        );
        let db = &history.store.db;
        let (rc, reason, detail): (i32,String,String) = db.query_row(
            "SELECT return_code,failure_reason,content FROM runs JOIN outputs USING(session_id,run_id)
             WHERE kind='graph_error'", [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))
        ).unwrap();
        assert_eq!(rc, 459);
        assert_eq!(reason, "StataError");
        assert!(detail.contains("graph rejected"));
        db.execute_batch("DROP TRIGGER reject_graph").unwrap();
        let graph = StataGraph::from_bytes(gph.as_slice())
            .unwrap()
            .with_svg(svg.to_vec())
            .unwrap();
        let id = &history.session;
        let mut store = GraphStore::open(&path).unwrap();
        assert!(store.list(id, None).unwrap().is_empty());
        store.insert(id, 1, &graph).unwrap();
        let rows = store.list(id, Some(1)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(store.get(&rows[0].graph_id).unwrap(), graph);
        assert!(store.insert("missing", 1, &graph).is_err());
        let raw = StataGraph::from_bytes(gph.as_slice()).unwrap();
        let other = store.insert(id, 1, &raw).unwrap();
        assert_eq!(store.list(id, None).unwrap()[1].sequence, 2);
        assert!(store.get(&other).unwrap().to_svg().is_err());
        assert!(store.delete(&other).unwrap());
        assert!(!store.delete(&other).unwrap());
        assert!(store.list("before", None).unwrap().is_empty());
    }

    #[test]
    fn never_change_an_unrelated_database() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("worker.db");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE existing(value INTEGER); INSERT INTO existing VALUES(42)")
            .unwrap();
        drop(conn);
        assert!(History::open(&db).is_err());
        let conn = Connection::open(&db).unwrap();
        assert_eq!(
            conn.query_row("SELECT value FROM existing", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            42
        );
        assert_eq!(
            conn.query_row("PRAGMA application_id", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn new_history_is_private_and_sessions_do_not_collide() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(".stata-bridge/worker.db");
        let mut first = History::open(&path).unwrap();
        let mut second = History::open(&path).unwrap();
        #[cfg(unix)]
        {
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
            assert_eq!(
                path.parent()
                    .unwrap()
                    .metadata()
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o077,
                0
            );
        }
        #[cfg(windows)]
        fs_security::validate_database_files(&path).unwrap();
        assert_ne!(first.session, second.session);
        first.begin("do long.do", true, None, || Ok(())).unwrap();
        first.append("text", "running").unwrap();
        second.begin("display 42", true, None, || Ok(())).unwrap();
        second.append("text", "42\n").unwrap();
        second
            .finish(Some(0), false, GraphBatch::default(), None)
            .unwrap();
        first
            .finish(Some(1), true, GraphBatch::default(), None)
            .unwrap();
        let statuses = first
            .store
            .db
            .prepare("SELECT status FROM runs WHERE run_id=1 ORDER BY status")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(statuses, ["Done", "Interrupt"]);
    }

    #[cfg(windows)]
    #[test]
    fn windows_sharing_lock_cannot_replace_or_reinitialize_a_history() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("项目 history").join("worker.db");
        drop(History::open(&path).unwrap());
        let before = fs::read(&path).unwrap();
        let exclusive = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert!(History::open(&path).is_err());
        drop(exclusive);
        assert_eq!(fs::read(&path).unwrap(), before);
        drop(History::open(&path).unwrap());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
