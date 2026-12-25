use serde_json::json;
use stata_bridge::protocol::*;

#[test]
fn serialize_execute_request() {
    let request = Request {
        version: PROTOCOL_VERSION,
        id: 1,
        method: RequestMethod::Execute {
            task_id: 100,
            command: "display 1+1".into(),
        },
    };

    let value = serde_json::to_value(request).unwrap();

    assert_eq!(
        value,
        json!({
            "version": 1,
            "id": 1,
            "method": "execute",
            "params": {
                "task_id": 100,
                "command": "display 1+1"
            }
        })
    );
}

#[test]
fn deserialize_interrupt_request() {
    let raw = r#"{
        "version": 1,
        "id": 2,
        "method": "interrupt",
        "params": {
            "task_id": 100
        }
    }"#;

    let request: Request = serde_json::from_str(raw).unwrap();

    assert_eq!(request.id, 2);

    match request.method {
        RequestMethod::Interrupt { task_id } => {
            assert_eq!(task_id, 100);
        }
        _ => panic!("Expected interrupt request"),
    }
}

#[test]
fn serialize_execution_response() {
    let message = WorkerMessage::Response(Response {
        version: PROTOCOL_VERSION,
        id: 1,
        result: ResponseResult::Execution {
            task_id: 100,
            return_code: 0,
            output: "2\n".into(),
        },
    });

    let value = serde_json::to_value(message).unwrap();

    assert_eq!(
        value,
        json!({
            "kind": "response",
            "message": {
                "version": 1,
                "id": 1,
                "type": "execution",
                "data": {
                    "task_id": 100,
                    "return_code": 0,
                    "output": "2\n"
                }
            }
        })
    );
}

#[test]
fn serialize_ready_event() {
    let message = WorkerMessage::Event(Event {
        version: PROTOCOL_VERSION,
        event: EventKind::Ready { pid: 12345 },
    });

    let value = serde_json::to_value(message).unwrap();

    assert_eq!(
        value,
        json!({
            "kind": "event",
            "message": {
                "version": 1,
                "event": "ready",
                "data": {
                    "pid": 12345
                }
            }
        })
    );
}

#[test]
fn reject_unknown_method() {
    let raw = r#"{
        "version": 1,
        "id": 1,
        "method": "unknown"
    }"#;

    let result = serde_json::from_str::<Request>(raw);

    assert!(result.is_err());
}

#[test]
fn reject_invalid_json() {
    let result = serde_json::from_str::<Request>("invalid");

    assert!(result.is_err());
}

#[test]
fn streams_output_without_changing_protocol_version() {
    let request: Request = serde_json::from_value(json!({
        "version": 1,
        "id": 9,
        "method": "execute_streaming",
        "params": {"task_id": 7, "command": "do job.do"}
    }))
    .unwrap();
    assert!(matches!(
        request.method,
        RequestMethod::ExecuteStreaming { task_id: 7, .. }
    ));
    let event = WorkerMessage::Event(Event {
        version: PROTOCOL_VERSION,
        event: EventKind::OutputChunk(OutputChunk {
            task_id: 7,
            sequence: 12,
            output: "行\n".into(),
        }),
    });
    assert_eq!(
        serde_json::to_value(event).unwrap(),
        json!({
            "kind": "event",
            "message": {
                "version": 1,
                "event": "output_chunk",
                "data": {"task_id": 7, "sequence": 12, "output": "行\n"}
            }
        })
    );
}
