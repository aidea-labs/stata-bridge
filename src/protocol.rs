use serde::{Deserialize, Serialize};

use crate::graphics::{GraphArtifact, GraphExportOptions, GraphInfo};

/// Current IPC protocol version.
pub const PROTOCOL_VERSION: u32 = 1;

/// Version of the negotiated streaming protocol with an explicit OutputEnd.
pub const STREAMING_PROTOCOL_VERSION: u32 = 1;

/// Unique identifier of a request within a worker connection.
pub type RequestId = u64;

/// Unique identifier of an execution task within a worker connection.
pub type TaskId = u64;

/// Request sent from the host to a Stata worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub version: u32,
    pub id: RequestId,

    #[serde(flatten)]
    pub method: RequestMethod,
}

/// Supported worker operations.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
#[serde(rename_all = "snake_case")]
pub enum RequestMethod {
    Execute {
        task_id: TaskId,
        command: String,
    },
    /// Opt in to output chunks and a stream terminator before the Execution reply.
    ExecuteStreaming {
        task_id: TaskId,
        command: String,
        /// Required for execution. Missing versions are decoded so the worker
        /// can reject legacy streaming requests without closing the connection.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        streaming_protocol_version: Option<u32>,
    },
    Interrupt {
        task_id: TaskId,
    },
    Shutdown,
    Ping,
    ListGraphs,
    ExportGraph {
        name: String,
        #[serde(default)]
        options: GraphExportOptions,
    },
}

/// Response sent from the worker to the host.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub version: u32,
    pub id: RequestId,

    #[serde(flatten)]
    pub result: ResponseResult,
}

/// Supported response types.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
#[serde(rename_all = "snake_case")]
pub enum ResponseResult {
    Execution {
        task_id: TaskId,
        return_code: i32,
        output: String,
    },
    /// A break was requested. The task still reports its own execution result.
    InterruptAccepted {
        task_id: TaskId,
    },
    Pong,
    GraphList {
        graphs: Vec<GraphInfo>,
    },
    GraphExport {
        artifact: GraphArtifact,
    },
    /// The worker stopped accepting requests and will finish any admitted task.
    ShutdownAccepted,
    Error {
        code: String,
        message: String,
    },
}

/// Unsolicited event sent from the worker to the host.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub version: u32,

    /// Legacy indication of native streaming capability. This does not select
    /// a streaming protocol version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub streaming: Option<bool>,

    /// Streaming protocol offered on Ready. A missing version is incompatible
    /// with negotiated streaming, even if the legacy flag is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub streaming_protocol_version: Option<u32>,

    #[serde(flatten)]
    pub event: EventKind,
}

/// Supported worker events.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", content = "data")]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Ready {
        pid: u32,
    },
    /// The worker is about to enter the native command.
    TaskStarted {
        task_id: TaskId,
    },
    /// Incremental command output, sequenced from zero within each task.
    OutputChunk(OutputChunk),
    /// All output for this task has been captured. A successful capture sends
    /// this event before its Execution response, even when it emitted no chunks.
    OutputEnd {
        task_id: TaskId,
        /// Number of emitted chunks, or the next sequence if there were more.
        next_sequence: u64,
    },
}

/// Message sent from the worker to the host.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "message")]
#[serde(rename_all = "snake_case")]
pub enum WorkerMessage {
    Response(Response),
    Event(Event),
}

/// One UTF-8 segment of a streaming command's output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputChunk {
    pub task_id: TaskId,
    pub sequence: u64,
    pub output: String,
}

pub(crate) const MAX_CHUNK_BYTES: usize = 32 * 1024;
pub(crate) const MAX_STREAM_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_STREAM_CHUNKS: u64 = 65_536;
