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
        streaming: None,
        streaming_protocol_version: None,
        graphics_protocol_version: None,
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
fn graphics_chunks_use_v1_framing() {
    let wire = json!({
        "kind":"event",
        "message":{"version":1,"event":"graph_chunk","data":{
            "request_id":2,"sequence":0,"base64":"U1ZH"
        }}
    });
    let reply: WorkerMessage = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(reply).unwrap(), wire);
}

#[test]
fn streams_output_without_changing_protocol_version() {
    let mut legacy = json!({
        "version": 1,
        "id": 9,
        "method": "execute_streaming",
        "params": {"task_id": 7, "command": "do job.do"}
    });
    let request: Request = serde_json::from_value(legacy.clone()).unwrap();
    assert!(matches!(
        request.method,
        RequestMethod::ExecuteStreaming {
            task_id: 7,
            streaming_protocol_version: None,
            ..
        }
    ));
    assert_eq!(serde_json::to_value(request).unwrap(), legacy);

    legacy["params"]["streaming_protocol_version"] = json!(STREAMING_PROTOCOL_VERSION);
    let request: Request = serde_json::from_value(legacy.clone()).unwrap();
    assert!(matches!(
        request.method,
        RequestMethod::ExecuteStreaming {
            task_id: 7,
            streaming_protocol_version: Some(STREAMING_PROTOCOL_VERSION),
            ..
        }
    ));
    assert_eq!(serde_json::to_value(request).unwrap(), legacy);
    let event = WorkerMessage::Event(Event {
        version: PROTOCOL_VERSION,
        streaming: None,
        streaming_protocol_version: None,
        graphics_protocol_version: None,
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

#[test]
fn ready_capability_round_trips_and_legacy_readers_accept_it() {
    // This models the version-1 Ready wire type before it knew about streaming.
    #[derive(serde::Deserialize)]
    struct LegacyReady {
        version: u32,
        #[serde(flatten)]
        event: LegacyEvent,
    }

    #[derive(serde::Deserialize)]
    #[serde(tag = "event", content = "data", rename_all = "snake_case")]
    enum LegacyEvent {
        Ready { pid: u32 },
    }

    let mut lines = include_str!("fixtures/streaming-v1.jsonl").lines();
    for (capability, protocol_version) in [
        (None, None),
        (Some(false), None),
        (Some(true), None),
        (Some(true), Some(STREAMING_PROTOCOL_VERSION)),
    ] {
        let raw: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        let legacy: LegacyReady = serde_json::from_value(raw["message"].clone()).unwrap();
        assert_eq!(legacy.version, 1);
        assert!(matches!(legacy.event, LegacyEvent::Ready { pid: 12345 }));

        let message: WorkerMessage = serde_json::from_value(raw.clone()).unwrap();
        assert!(matches!(
            &message,
            WorkerMessage::Event(Event { streaming, streaming_protocol_version, event: EventKind::Ready { pid: 12345 }, .. })
            if (*streaming, *streaming_protocol_version) == (capability, protocol_version)
        ));
        assert_eq!(serde_json::to_value(message).unwrap(), raw);

        if protocol_version == Some(STREAMING_PROTOCOL_VERSION) {
            let mut graphics_ready = raw;
            graphics_ready["message"]["graphics_protocol_version"] =
                json!(GRAPHICS_PROTOCOL_VERSION);
            let legacy: LegacyReady =
                serde_json::from_value(graphics_ready["message"].clone()).unwrap();
            assert_eq!(legacy.version, PROTOCOL_VERSION);
            assert!(matches!(legacy.event, LegacyEvent::Ready { pid: 12345 }));

            let message: WorkerMessage = serde_json::from_value(graphics_ready.clone()).unwrap();
            assert!(matches!(
                &message,
                WorkerMessage::Event(Event {
                    graphics_protocol_version: Some(GRAPHICS_PROTOCOL_VERSION),
                    ..
                })
            ));
            assert_eq!(serde_json::to_value(message).unwrap(), graphics_ready);
        }
    }

    for line in lines {
        let raw: serde_json::Value = serde_json::from_str(line).unwrap();
        let message: WorkerMessage = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(serde_json::to_value(message).unwrap(), raw);
    }
}
