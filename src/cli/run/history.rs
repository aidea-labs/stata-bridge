use super::Result;
use super::log::SessionLog;
use chrono::{DateTime, Local};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use stata_bridge::config::StataBridgeConfig;
use stata_bridge::discovery::StataInstallation;
use std::{
    env,
    fs::{self, DirBuilder, OpenOptions},
    io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const APPLICATION_ID: i32 = i32::from_be_bytes(*b"STBR");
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

pub fn cli_database_path(data_path: &Path) -> PathBuf {
    data_path.join(".stata-bridge/worker.db")
}

pub fn default_cli_database_path() -> io::Result<PathBuf> {
    match env::var_os("STATA_BRIDGE_DATA_PATH").filter(|var| !var.is_empty()) {
        Some(path) => Ok(cli_database_path(&std::path::absolute(path)?)),
        None => Ok(StataBridgeConfig::data_dir()?.join("worker.db")),
    }
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as i64
}

pub struct History {
    db: Connection,
    session: String,
    startup: Option<Startup>,
    run: i64,
    sequence: i64,
    log: Option<SessionLog>,
    log_error: Option<io::Error>,
}

struct Startup {
    installation: StataInstallation,
    workspace: PathBuf,
    author: String,
    pid: u32,
    started: i64,
    ready: i64,
}

impl History {
    pub fn open(path: &Path) -> Result<Self> {
        let path = std::path::absolute(path)?;
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("Expected a database file"))?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        // SQLite derives WAL/SHM permissions from the database file. Create it
        // privately before opening SQLite, without changing the process umask.
        // Never open then close an existing DB outside SQLite: a plain close
        // would release this process's POSIX locks on another live connection.
        let created = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path);
        match created {
            Ok(file) => drop(file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if !path.symlink_metadata()?.is_file() {
                    return Err(io::Error::other("Expected a regular database file").into());
                }
            }
            Err(e) => return Err(e.into()),
        }
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::other("Invalid database file name"))?;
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
        tx.commit()?;
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(io::Error::other)?;
        Ok(Self {
            db,
            session: format!("{:032x}", u128::from_be_bytes(nonce)),
            startup: None,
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

    fn mirror(&mut self, text: &str, line: bool) {
        if self.log_error.is_none()
            && let Some(log) = &mut self.log
        {
            self.log_error = log.record(text, line).err();
        }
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
        self.startup = Some(Startup {
            installation: stata.clone(),
            workspace: workspace.to_owned(),
            author,
            pid,
            started,
            ready,
        });
    }

    /// Record the first command and its worker together. A cancellation before
    /// dispatch rolls back both. The callback can return an execution error as
    /// its value to commit the command for later failure reporting.
    pub fn begin<T>(
        &mut self,
        command: &str,
        prepared: bool,
        submit: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let run = self.run + 1;
        let submitted = now();
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(startup) = &self.startup {
            tx.execute(
                "INSERT INTO workers(session_id,worker_id,pid,workspace,author,stata_path,stata_version,stata_edition,created_at)
                 VALUES (?,?,?,?,?,?,?,?,?)",
                params![self.session, &self.session[..8], startup.pid, startup.workspace.to_string_lossy(),
                        startup.author, startup.installation.entry_path.to_string_lossy(), startup.installation.version,
                        format!("{:?}", startup.installation.edition), startup.started],
            )?;
            tx.execute(
                "INSERT INTO runs(session_id,run_id,command,status,submitted_at,started_at,finished_at,return_code)
                 VALUES (?1,0,'Stata initialization','Done',?2,?2,?3,0)",
                params![self.session, startup.started, startup.ready],
            )?;
        }
        tx.execute(
            "INSERT INTO runs(session_id,run_id,command,status,submitted_at,started_at)
                    VALUES (?1,?2,?3,'Running',?4,?5)",
            params![
                self.session,
                run,
                command,
                submitted,
                prepared.then_some(now())
            ],
        )?;
        let result = submit()?;
        tx.commit()?;
        self.startup = None;
        self.run = run;
        self.sequence = 0;
        Ok(result)
    }

    pub fn mirror_start(&mut self) {
        if self.log.is_some() {
            if self.run == 1 {
                self.mirror_run(0);
            }
            self.mirror_run(self.run);
        }
    }

    pub fn append(&mut self, kind: &str, chunk: &str) -> Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        self.db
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
        if self.log.is_some() && self.log_error.is_none() {
            let content = self.db.query_row(
                "SELECT content FROM outputs WHERE session_id=? AND run_id=? AND sequence=?",
                params![self.session, self.run, self.sequence],
                |row| row.get::<_, String>(0),
            );
            match content {
                Ok(text) => self.mirror(&text, false),
                Err(err) => self.log_error = Some(io::Error::other(err)),
            }
        }
        self.sequence += 1;
        Ok(())
    }

    pub fn finish(&mut self, rc: Option<i32>, interrupted: bool) -> Result<()> {
        let (status, reason) = match rc {
            Some(0) => ("Done", None),
            Some(1) if interrupted => ("Interrupt", None),
            Some(_) => ("Fail", Some("StataError")),
            None => ("Fail", Some("BridgeError")),
        };
        self.db.execute("UPDATE runs SET status=?,failure_reason=?,return_code=?,finished_at=? WHERE session_id=? AND run_id=?",
            params![status,reason,rc,now(),self.session,self.run])?;
        if self.log.is_some() {
            self.mirror_run(self.run);
        }
        Ok(())
    }

    fn mirror_run(&mut self, run_id: i64) {
        if self.log_error.is_some() {
            return;
        }
        let run = self.db.query_row(
            "SELECT command, status, return_code FROM runs WHERE session_id=? AND run_id=?",
            params![self.session, run_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i32>>(2)?,
                ))
            },
        );
        match run {
            Ok((command, status, _)) if status == "Running" => {
                self.mirror(&format!(". {command}"), true)
            }
            Ok((_, status, Some(code))) => {
                self.mirror(&format!("[run {run_id} {status} r({code})]"), true)
            }
            Ok((_, status, None)) => self.mirror(&format!("[run {run_id} {status}]"), true),
            Err(err) => self.log_error = Some(io::Error::other(err)),
        }
    }

    pub fn close(&mut self) -> Result<()> {
        if self.run != 0 {
            self.db.execute(
                "UPDATE workers SET closed_at=? WHERE session_id=?",
                params![now(), self.session],
            )?;
        }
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
    use std::os::unix::fs::PermissionsExt;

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
        let path = cli_database_path(root.path());
        let mut first = History::open(&path).unwrap();
        let mut second = History::open(&path).unwrap();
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
        assert_ne!(first.session, second.session);
        first.begin("do long.do", true, || Ok(())).unwrap();
        first.append("text", "running").unwrap();
        second.begin("display 42", true, || Ok(())).unwrap();
        second.append("text", "42\n").unwrap();
        second.finish(Some(0), false).unwrap();
        first.finish(Some(1), true).unwrap();
        let statuses = first
            .db
            .prepare("SELECT status FROM runs WHERE run_id=1 ORDER BY status")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(statuses, ["Done", "Interrupt"]);
    }
}
