use std::net::SocketAddr;

use super::{ExecutionError, StataInstallation, StataMcp, Transport};
use axum::Router;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use tokio::net::TcpListener;
#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal};

fn service(
    installation: StataInstallation,
    address: SocketAddr,
) -> StreamableHttpService<StataMcp, LocalSessionManager> {
    let config = StreamableHttpServerConfig::default().with_allowed_origins([
        format!("http://{address}"),
        format!("http://localhost:{}", address.port()),
    ]);
    // Each negotiated MCP session owns its Stata worker, history and tasks.
    StreamableHttpService::new(
        move || Ok(StataMcp::new(installation.clone(), Transport::Http)),
        LocalSessionManager::default().into(),
        config,
    )
}

pub(super) async fn serve(installation: StataInstallation) -> Result<(), ExecutionError> {
    let listener = TcpListener::bind(("127.0.0.1", 8765)).await?;
    let address = listener.local_addr()?;
    let service = service(installation, address);
    let shutdown = service.config.cancellation_token.clone();
    let app = Router::new().route_service("/mcp", service);
    #[cfg(unix)]
    let mut terminate = signal(SignalKind::terminate())?;
    #[cfg(unix)]
    let mut interrupt = signal(SignalKind::interrupt())?;
    #[cfg(windows)]
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    eprintln!("Stata MCP listening on http://{address}/mcp");
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            #[cfg(unix)]
            tokio::select! {
                _ = interrupt.recv() => {},
                _ = terminate.recv() => {},
            }
            #[cfg(windows)]
            interrupt.recv().await;
            shutdown.cancel();
        })
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::StataEdition;
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use serde_json::json;

    #[tokio::test]
    async fn streamable_http_negotiates_and_closes_a_session() {
        let installation = StataInstallation {
            version: "test".into(),
            edition: StataEdition::MP,
            entry_path: "unused".into(),
            install_dir: "unused".into(),
            executable: "unused".into(),
            library: None,
            license: None,
        };
        let service = service(installation, "127.0.0.1:8765".parse().unwrap());
        let post = || {
            Request::post("/mcp")
                .header("host", "127.0.0.1:8765")
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream")
        };
        let init = json!({
            "jsonrpc":"2.0", "id":1, "method":"initialize",
            "params":{"protocolVersion":"2025-11-25","capabilities":{},
                "clientInfo":{"name":"test","version":"1"}}
        })
        .to_string();
        let foreign = post()
            .header("origin", "https://unrelated.invalid")
            .body(Body::from(init.clone()))
            .unwrap();
        assert_eq!(
            service.handle(foreign).await.status(),
            StatusCode::FORBIDDEN
        );
        let reply = service.handle(post().body(Body::from(init)).unwrap()).await;
        assert_eq!(reply.status(), StatusCode::OK);
        let session = reply.headers()["mcp-session-id"].clone();
        let request = |value: serde_json::Value| {
            post()
                .header("mcp-session-id", &session)
                .header("mcp-protocol-version", "2025-11-25")
                .body(Body::from(value.to_string()))
                .unwrap()
        };
        let ready = request(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        assert_eq!(service.handle(ready).await.status(), StatusCode::ACCEPTED);
        let list = || request(json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}));
        let tools = service.handle(list()).await;
        assert_eq!(tools.status(), StatusCode::OK);
        let bytes = to_bytes(Body::new(tools.into_body()), 1024 * 1024)
            .await
            .unwrap();
        let stream = std::str::from_utf8(&bytes).unwrap();
        let reply: serde_json::Value = stream
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .find_map(|s| serde_json::from_str(s).ok())
            .unwrap();
        assert!(
            reply["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "run")
        );
        let delete = Request::delete("/mcp")
            .header("host", "127.0.0.1:8765")
            .header("mcp-session-id", &session)
            .body(Body::empty())
            .unwrap();
        assert_eq!(service.handle(delete).await.status(), StatusCode::ACCEPTED);
        assert_eq!(service.handle(list()).await.status(), StatusCode::NOT_FOUND);
    }
}
