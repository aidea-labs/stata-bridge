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
fn graph_messages_use_protocol_one_and_only_send_metadata() {
    let request: Request = serde_json::from_value(json!({
        "version": 1, "id": 2, "method": "export_graph", "params": {"name": "g1"}
    }))
    .unwrap();
    let RequestMethod::ExportGraph { name, options } = request.method else {
        panic!("expected graph export");
    };
    assert_eq!(name, "g1");
    assert_eq!(options, stata_bridge::GraphExportOptions::default());

    let wire = json!({
        "kind": "response",
        "message": {
            "version": 1, "id": 2, "type": "graph_export",
            "data": {"artifact": {
                "graph": {"name": "g1"},
                "format": "svg",
                "mime_type": "image/svg+xml",
                "size_bytes": 400,
                "path": "/local/graph.svg",
                "managed": true
            }}
        }
    });
    let reply: WorkerMessage = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(reply).unwrap(), wire);
}
