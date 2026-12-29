use super::{MAX_GRAPH_BYTES, StataGraph};
use crate::execution::ExecutionError;
use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use rusqlite::{Connection, TransactionBehavior, params};
use std::io::{self, Read, Write};

type Result<T> = std::result::Result<T, ExecutionError>;

pub(crate) const SCHEMA: &str = "
CREATE TABLE graphs (
    graph_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    run_id INTEGER NOT NULL,
    sequence INTEGER NOT NULL CHECK (sequence >= 1),
    name TEXT,
    title TEXT,
    family TEXT,
    graph_command TEXT,
    gph BLOB NOT NULL,
    svg_gzip BLOB,
    created_at INTEGER NOT NULL,
    UNIQUE (session_id,run_id,sequence),
    FOREIGN KEY (session_id,run_id) REFERENCES runs(session_id,run_id)
) WITHOUT ROWID;
";

/// Metadata only. Listing a session never loads the GPH or SVG payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphRecord {
    pub graph_id: String,
    pub session_id: String,
    pub run_id: u64,
    pub sequence: u64,
    pub name: Option<String>,
    pub title: Option<String>,
    pub family: Option<String>,
    pub graph_command: Option<String>,
    pub submitted_command: String,
    pub has_preview: bool,
    /// UTC microseconds since the Unix epoch.
    pub created_at: i64,
}

/// Access the graph archive in a Stata Bridge worker.db without starting Stata.
pub struct GraphStore {
    pub(crate) db: Connection,
}

impl GraphStore {
    /// Capture failures may exist even when no graph could be archived.
    pub fn capture_errors(&self, session_id: &str, run_id: u64) -> Result<Vec<String>> {
        let mut query = self.db.prepare_cached(
            "SELECT content FROM outputs WHERE session_id=? AND run_id=? AND kind='graph_error'
             ORDER BY sequence",
        )?;
        let rows = query.query_map(params![session_id, run_id], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn list(&self, session_id: &str, run_id: Option<u64>) -> Result<Vec<GraphRecord>> {
        let mut query = self.db.prepare_cached(
            "SELECT g.graph_id,g.run_id,g.sequence,g.name,g.title,g.family,g.graph_command,
                    r.command,g.svg_gzip IS NOT NULL,g.created_at
             FROM graphs g JOIN runs r USING(session_id,run_id)
             WHERE g.session_id=?1 AND (?2 IS NULL OR g.run_id=?2)
             ORDER BY g.run_id,g.sequence",
        )?;
        let rows = query.query_map(params![session_id, run_id], |row| {
            Ok(GraphRecord {
                graph_id: row.get(0)?,
                session_id: session_id.to_owned(),
                run_id: row.get(1)?,
                sequence: row.get(2)?,
                name: row.get(3)?,
                title: row.get(4)?,
                family: row.get(5)?,
                graph_command: row.get(6)?,
                submitted_command: row.get(7)?,
                has_preview: row.get(8)?,
                created_at: row.get(9)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn get(&self, graph_id: &str) -> Result<StataGraph> {
        let mut query = self.db.prepare_cached(
            "SELECT name,title,family,graph_command,gph,svg_gzip FROM graphs WHERE graph_id=?",
        )?;
        let mut rows = query.query([graph_id])?;
        let row = rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        let mut graph = StataGraph::from_bytes(row.get_ref(4)?.as_blob()?)?;
        graph.name = row.get(0)?;
        graph.title = row.get(1)?;
        graph.family = row.get(2)?;
        graph.graph_command = row.get(3)?;
        if let Some(bytes) = row.get_ref(5)?.as_blob_or_null()? {
            let mut svg = Vec::new();
            MultiGzDecoder::new(bytes)
                .take(MAX_GRAPH_BYTES as u64 + 1)
                .read_to_end(&mut svg)?;
            graph = graph.with_svg(svg)?;
        }
        Ok(graph)
    }

    /// Attach an additional graph to an existing run, returning its unique ID.
    pub fn insert(&mut self, session_id: &str, run_id: u64, graph: &StataGraph) -> Result<String> {
        let preview = compress_preview(graph)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = insert_graph(&tx, session_id, run_id, graph, preview.as_deref())?;
        tx.commit()?;
        Ok(id)
    }

    /// Remove one archived graph, preserving all other IDs and sequence numbers.
    pub fn delete(&mut self, graph_id: &str) -> Result<bool> {
        Ok(self
            .db
            .execute("DELETE FROM graphs WHERE graph_id=?", [graph_id])?
            != 0)
    }
}

pub(crate) fn compress_preview(graph: &StataGraph) -> io::Result<Option<Vec<u8>>> {
    let Some(svg) = &graph.svg else {
        return Ok(None);
    };
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(svg)?;
    encoder.finish().map(Some)
}

pub(crate) fn insert_graph(
    tx: &rusqlite::Transaction<'_>,
    session_id: &str,
    run_id: u64,
    graph: &StataGraph,
    preview: Option<&[u8]>,
) -> Result<String> {
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(io::Error::other)?;
    let id = format!("{:032x}", u128::from_be_bytes(nonce));
    tx.execute(
        "INSERT INTO graphs(graph_id,session_id,run_id,sequence,name,title,family,
                            graph_command,gph,svg_gzip,created_at)
         VALUES (?1,?2,?3,(SELECT COALESCE(MAX(sequence),0)+1 FROM graphs WHERE session_id=?2 AND run_id=?3),
                 ?4,?5,?6,?7,?8,?9,?10)",
        params![id,session_id,run_id,graph.name,graph.title,graph.family,
                graph.graph_command,graph.to_gph(),preview,chrono::Utc::now().timestamp_micros()]
    )?;
    Ok(id)
}
