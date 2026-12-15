//! HTTP assets and a bounded, one-connection-per-viewer Syncplay bridge.
//! The bridge neither interprets playback nor accepts an upstream from the browser.
use anyhow::{Context, ensure};
use axum::{
    Router,
    body::Bytes,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use sorotte_protocol::SOROTTE_MAX_PROTOCOL_LINE_BYTES as LIMIT;
use std::{env, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::timeout,
};

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone)]
struct Site {
    upstream: SocketAddr,
    origin: HeaderValue,
    wasm: Bytes,
    permits: Arc<Semaphore>,
}

fn player_path() -> anyhow::Result<PathBuf> {
    if let Some(path) = env::var_os("SOROTTE_WEB_WASM") {
        return Ok(path.into());
    }
    let exe = env::current_exe()?;
    let target = exe
        .parent()
        .and_then(|dir| dir.parent())
        .context("missing target directory")?;
    Ok(target.join("wasm32-unknown-unknown/release/sorotte_web_player.wasm"))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let listen: SocketAddr = env::var("SOROTTE_WEB_LISTEN")
        .unwrap_or_else(|_| "127.0.0.1:8090".into())
        .parse()?;
    let upstream: SocketAddr = env::var("SOROTTE_WEB_SERVER")
        .unwrap_or_else(|_| "127.0.0.1:8999".into())
        .parse()?;
    let listener = TcpListener::bind(listen).await?;
    let origin = env::var("SOROTTE_WEB_ORIGIN")
        .unwrap_or_else(|_| format!("http://{}", listener.local_addr().unwrap_or(listen)));
    let url = url::Url::parse(&origin)?;
    ensure!(
        url.origin().ascii_serialization() == origin
            && (url.scheme() == "https"
                || (listen.ip().is_loopback()
                    && url.scheme() == "http"
                    && url
                        .host_str()
                        .is_some_and(|host| matches!(host, "localhost" | "127.0.0.1" | "[::1]")))),
        "Use a canonical HTTPS origin behind a reverse proxy or a local HTTP loopback origin"
    );
    let path = player_path()?;
    let wasm = std::fs::read(&path).with_context(|| {
        format!(
            "Missing player at {}. Run cargo build --locked --release -p sorotte-web --lib --target wasm32-unknown-unknown",
            path.display()
        )
    })?;
    ensure!(wasm.starts_with(b"\0asm"), "Invalid browser player");
    let site = Site {
        upstream,
        origin: origin.parse()?,
        wasm: wasm.into(),
        permits: Arc::new(Semaphore::new(64)),
    };
    println!("Sorotte Web at {origin} (Sorotte server {upstream})");
    axum::serve(listener, router(site))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

async fn browser_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(concat!(
            "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; ",
            "style-src 'self'; img-src 'self'; media-src blob: https://*.plex.direct:*; ",
            "connect-src 'self' https://plex.tv https://*.plex.direct:*; ",
            "base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
        )),
    );
    response
}

async fn wasm(State(site): State<Site>) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/wasm")], site.wasm)
}

fn router(site: Site) -> Router {
    macro_rules! asset {
        ($name:literal, $mime:literal) => {
            get(|| async {
                (
                    [(header::CONTENT_TYPE, $mime)],
                    include_str!(concat!("../static/", $name)),
                )
            })
        };
    }
    let mut router = Router::new();
    // Only publish the three pinned distributions. The rest of node_modules
    // and files named by a viewer are never addressable via the gateway.
    let modules = env::var_os("SOROTTE_WEB_NODE_MODULES").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("node_modules"),
        PathBuf::from,
    );
    for (route, bundle) in [
        (
            "/mediabunny.js",
            "mediabunny/dist/bundles/mediabunny.min.cjs",
        ),
        (
            "/ac3.js",
            "@mediabunny/ac3/dist/bundles/mediabunny-ac3.min.js",
        ),
        (
            "/ac3.worker.js",
            "@mediabunny/ac3/dist/bundles/mediabunny-ac3.worker.js",
        ),
    ] {
        let Ok(bytes) = std::fs::read(modules.join(bundle)).map(Bytes::from) else {
            eprintln!("Missing {bundle}. Run npm ci in crates/sorotte-web for AC-3 playback.");
            continue;
        };
        router = router.route(
            route,
            get(move || async move { ([(header::CONTENT_TYPE, "text/javascript")], bytes) }),
        );
    }
    router
        .route(
            "/",
            get(|| async { Html(include_str!("../static/index.html")) }),
        )
        .route("/app.css", asset!("app.css", "text/css; charset=utf-8"))
        .route("/still.svg", asset!("still.svg", "image/svg+xml"))
        .route(
            "/app.js",
            asset!("app.js", "text/javascript; charset=utf-8"),
        )
        .route(
            "/core.js",
            asset!("core.js", "text/javascript; charset=utf-8"),
        )
        .route(
            "/folders.js",
            asset!("folders.js", "text/javascript; charset=utf-8"),
        )
        .route(
            "/storage.js",
            asset!("storage.js", "text/javascript; charset=utf-8"),
        )
        .route(
            "/player.js",
            asset!("player.js", "text/javascript; charset=utf-8"),
        )
        .route(
            "/sound.js",
            asset!("sound.js", "text/javascript; charset=utf-8"),
        )
        .route(
            "/plex.js",
            asset!("plex.js", "text/javascript; charset=utf-8"),
        )
        .route(
            "/plex-match.js",
            asset!("plex-match.js", "text/javascript; charset=utf-8"),
        )
        .route("/player.wasm", get(wasm))
        .route("/session", get(upgrade))
        .layer(axum::middleware::map_response(browser_headers))
        .with_state(site)
}

async fn upgrade(State(site): State<Site>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    if headers.get(header::ORIGIN) != Some(&site.origin) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(permit) = site.permits.try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    ws.max_message_size(LIMIT)
        .max_frame_size(LIMIT)
        .on_upgrade(move |socket| async move {
            let _permit = permit;
            if let Ok(Ok(tcp)) = timeout(TIMEOUT, TcpStream::connect(site.upstream)).await {
                let _ = tcp.set_nodelay(true);
                bridge(socket, tcp).await;
            }
        })
}

fn client_line(text: &str) -> bool {
    !text.is_empty() && text.len() <= LIMIT && !text.contains(['\r', '\n'])
}

async fn bridge(mut ws: WebSocket, tcp: TcpStream) {
    let (read, mut write) = tcp.into_split();
    let mut reader = BufReader::new(read);
    let mut line = Vec::new();
    loop {
        // read_until is cancellation safe. Preserve any partial line and deduct it
        // from the budget if a browser frame wins this iteration.
        let mut bounded = (&mut reader).take((LIMIT + 2 - line.len()) as u64);
        tokio::select! {
            packet = ws.recv() => match packet {
                Some(Ok(Message::Text(text))) if client_line(&text) => {
                    let result = timeout(TIMEOUT, async {
                        write.write_all(text.as_bytes()).await?;
                        write.write_all(b"\n").await
                    }).await;
                    if !matches!(result, Ok(Ok(()))) { break; }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => break,
            },
            result = bounded.read_until(b'\n', &mut line) => {
                if result.is_err() || line.pop() != Some(b'\n') { break; }
                if line.last() == Some(&b'\r') { line.pop(); }
                if line.len() > LIMIT { break; }
                let Ok(text) = String::from_utf8(std::mem::take(&mut line)) else { break };
                let result = timeout(TIMEOUT, ws.send(Message::Text(text.into()))).await;
                if !matches!(result, Ok(Ok(()))) { break; }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn browser_frames_are_one_bounded_line() {
        assert!(client_line(r#"{"Chat":"one\ntwo"}"#));
        assert!(!client_line("{}\r{}"));
        assert!(!client_line("{}\n{}"));
        assert!(!client_line(""));
        assert!(client_line(&"x".repeat(LIMIT)));
        assert!(!client_line(&"é".repeat(LIMIT / 2 + 1)));
    }
}
