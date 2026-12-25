use serde::{Deserialize, Serialize};

use crate::graphics::{GraphArtifact, GraphExportOptions, GraphInfo};

/// Current IPC protocol version.
pub const PROTOCOL_VERSION: u32 = 1;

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
}

/// Message sent from the worker to the host.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "message")]
#[serde(rename_all = "snake_case")]
pub enum WorkerMessage {
    Response(Response),
    Event(Event),
}
