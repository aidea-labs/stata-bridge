use serde::{Deserialize, Serialize};

/// Current IPC protocol version.
pub const PROTOCOL_VERSION: u32 = 1;

/// Unique identifier of a request within a worker connection.
pub type RequestId = u64;

/// Unique identifier of an execution task.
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
}
