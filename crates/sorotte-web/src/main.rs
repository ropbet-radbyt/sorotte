//! HTTP assets and a bounded, one-connection-per-viewer Syncplay bridge.
//! The bridge neither interprets playback nor accepts an upstream from the browser.
mod desktop;
use anyhow::{Context, ensure};
use axum::{
    Router,
    body::Bytes,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use desktop::DesktopServer;
use sorotte_client_app::app_boundary::transport::{
    DEFAULT_CONNECT_TIMEOUT, DEFAULT_INITIAL_HELLO_TIMEOUT, StartTlsNegotiationResult, connect_tcp,
    framing::{InboundProtocolLineReader, write_protocol_line},
    read_inbound_or_prefetched_protocol_line,
};
use sorotte_protocol::{
    ProtocolMessage, SOROTTE_MAX_PROTOCOL_LINE_BYTES as LIMIT, encode_message_line,
};
use std::{env, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};
use tokio::{io::BufReader, net::TcpListener, sync::Semaphore, time::timeout};

const TIMEOUT: Duration = Duration::from_secs(10);

enum Destination {
    Preview(SocketAddr, Option<DesktopServer>),
    Hosted(DesktopServer),
}

impl Destination {
    fn select(
        &self,
        query: Option<&str>,
    ) -> Result<(String, Option<&DesktopServer>), &'static str> {
        match (self, query) {
            (Self::Preview(addr, _), None) => Ok((addr.to_string(), None)),
            (Self::Hosted(server), None) => Ok((server.endpoint.clone(), Some(server))),
            (Self::Preview(_, Some(server)), Some(query)) if server.matches(query) => {
                Ok((server.endpoint.clone(), Some(server)))
            }
            _ => Err("The desktop server changed. Reload Sorotte and join again."),
        }
    }
}

fn player_origin(app: &url::Url, configured: Option<&str>) -> anyhow::Result<String> {
    if app.scheme() == "http" {
        ensure!(
            configured.is_none(),
            "The local player uses its own loopback address"
        );
        let mut player = app.clone();
        player.set_host(Some("sorotte-player.localhost"))?;
        return Ok(player.origin().ascii_serialization());
    }
    let origin = configured.context("Set SOROTTE_WEB_PLAYER_ORIGIN to an isolated HTTPS origin")?;
    let player = url::Url::parse(origin)?;
    ensure!(
        player.scheme() == "https"
            && player.origin().ascii_serialization() == origin
            && player.host() != app.host()
            && player.domain().is_some_and(|host| host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))),
        "Use a separate HTTPS hostname for the YouTube player"
    );
    Ok(origin.into())
}

#[derive(Clone)]
struct Site {
    destination: Arc<Destination>,
    origin: HeaderValue,
    player: String,
    policy: HeaderValue,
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
    let upstream = env::var("SOROTTE_WEB_SERVER").unwrap_or_else(|_| "127.0.0.1:8999".into());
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
    let player = player_origin(&url, env::var("SOROTTE_WEB_PLAYER_ORIGIN").ok().as_deref())?;
    let desktop = match env::var("SOROTTE_WEB_DESKTOP_SERVER").as_deref() {
        Ok("1") => {
            desktop::check_listener(listener.local_addr()?, &origin)?;
            Some(DesktopServer::load()?)
        }
        Ok("0") | Err(env::VarError::NotPresent) => None,
        _ => anyhow::bail!("Set SOROTTE_WEB_DESKTOP_SERVER to 1 or 0"),
    };
    let destination = if url.scheme() == "https" {
        let name = env::var("SOROTTE_WEB_TLS_NAME")
            .context("Set SOROTTE_WEB_TLS_NAME to the Sorotte certificate hostname")?;
        Destination::Hosted(DesktopServer::hosted(upstream.clone(), name)?)
    } else {
        let addr: SocketAddr = upstream.parse()?;
        ensure!(
            desktop.is_none() || addr.ip().is_loopback(),
            "The local preview server must be on loopback when desktop access is enabled"
        );
        Destination::Preview(addr, desktop)
    };
    let path = player_path()?;
    let wasm = std::fs::read(&path).with_context(|| {
        format!(
            "Missing player at {}. Run cargo build --locked --release -p sorotte-web --lib --target wasm32-unknown-unknown",
            path.display()
        )
    })?;
    ensure!(wasm.starts_with(b"\0asm"), "Invalid browser player");
    let site = Site {
        destination: Arc::new(destination),
        origin: origin.parse()?,
        policy: browser_policy(&player, &origin)?,
        player,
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

fn browser_policy(player: &str, origin: &str) -> anyhow::Result<HeaderValue> {
    let socket = origin.replacen("http", "ws", 1);
    Ok(format!(
        "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; \
         style-src 'self'; img-src 'self'; media-src blob: https://*.plex.direct:*; \
         worker-src 'self'; connect-src 'self' blob: {socket} https://plex.tv https://*.plex.direct:*; \
         frame-src {player}; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    )
    .parse()?)
}

async fn browser_headers(State(site): State<Site>, mut response: Response) -> Response {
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
    headers.insert(header::CONTENT_SECURITY_POLICY, site.policy);
    response
}

async fn wasm(State(site): State<Site>) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/wasm")], site.wasm)
}

// The IFrame API executes JavaScript in its caller. Give the player its own
// origin, with no access to the app's IndexedDB or authenticated socket.
async fn youtube_player(State(site): State<Site>) -> Response {
    let Ok(origin) = site.origin.to_str() else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let policy = format!(
        "default-src 'none'; frame-ancestors {origin}; base-uri 'none'; form-action 'none'; \
         script-src 'self' https://www.youtube.com https://s.ytimg.com; style-src 'unsafe-inline'; \
         frame-src https://www.youtube.com"
    );
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_SECURITY_POLICY, &policy),
            (header::REFERRER_POLICY, "strict-origin"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Html(include_str!("../static/youtube-frame.html")),
    )
        .into_response()
}

async fn check_host(
    State(site): State<Site>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let Some(host) = request
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
    else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let player_asset = matches!(
        request.uri().path(),
        "/youtube-player" | "/youtube-frame.js"
    );
    let expected = if player_asset {
        &site.player[..]
    } else {
        site.origin.to_str().unwrap_or_default()
    };
    if expected.split_once("://").map(|(_, authority)| authority) != Some(host) {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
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
    // Only publish the pinned browser bundles. The rest of node_modules
    // and files named by a viewer are never addressable via the gateway.
    let modules = env::var_os("SOROTTE_WEB_NODE_MODULES").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("node_modules"),
        PathBuf::from,
    );
    for (route, bundle) in [
        ("/libpgs.js", "libpgs/dist/libpgs.js"),
        ("/libpgs.worker.js", "libpgs/dist/libpgs.worker.js"),
        ("/hls.js", "hls.js/dist/hls.light.min.js"),
        (
            "/default.woff2",
            "@fontsource/noto-sans/files/noto-sans-latin-400-normal.woff2",
        ),
        (
            "/subtitles-octopus.js",
            "libass-wasm/dist/js/subtitles-octopus.js",
        ),
        (
            "/subtitles-octopus-worker.js",
            "libass-wasm/dist/js/subtitles-octopus-worker.js",
        ),
        (
            "/subtitles-octopus-worker.wasm",
            "libass-wasm/dist/js/subtitles-octopus-worker.wasm",
        ),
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
            eprintln!(
                "Missing {bundle}. Run npm ci in crates/sorotte-web to enable optional playback features."
            );
            continue;
        };
        let mime = if route.ends_with(".wasm") {
            "application/wasm"
        } else if route.ends_with(".woff2") {
            "font/woff2"
        } else {
            "text/javascript"
        };
        router = router.route(
            route,
            get(move || async move { ([(header::CONTENT_TYPE, mime)], bytes) }),
        );
    }
    router
        .route(
            "/",
            get(|State(site): State<Site>| async move {
                Html(include_str!("../static/index.html").replace("PLAYER_ORIGIN", &site.player))
            }),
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
            "/tracks.js",
            asset!("tracks.js", "text/javascript; charset=utf-8"),
        )
        .route(
            "/matroska.js",
            asset!("matroska.js", "text/javascript; charset=utf-8"),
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
        .route(
            "/plex-playback.js",
            asset!("plex-playback.js", "text/javascript; charset=utf-8"),
        )
        .route("/player.wasm", get(wasm))
        .route(
            "/youtube.js",
            asset!("youtube.js", "text/javascript; charset=utf-8"),
        )
        .route(
            "/youtube-frame.js",
            asset!("youtube-frame.js", "text/javascript; charset=utf-8"),
        )
        .route("/desktop-server", get(desktop_server))
        .route("/session", get(upgrade))
        .layer(axum::middleware::map_response_with_state(
            site.clone(),
            browser_headers,
        ))
        .route("/youtube-player", get(youtube_player))
        .layer(axum::middleware::from_fn_with_state(
            site.clone(),
            check_host,
        ))
        .with_state(site)
}

async fn desktop_server(State(site): State<Site>) -> Response {
    match site.destination.as_ref() {
        Destination::Preview(_, Some(server)) => server.endpoint.clone().into_response(),
        _ => "".into_response(),
    }
}

async fn upgrade(
    State(site): State<Site>,
    uri: Uri,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if headers.get(header::ORIGIN) != Some(&site.origin) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(permit) = site.permits.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    ws.max_message_size(LIMIT)
        .max_frame_size(LIMIT)
        .on_upgrade(move |mut socket| async move {
            let _permit = permit;
            if let Err(reason) = serve_session(&mut socket, &site, uri.query()).await {
                let error = ProtocolMessage::error_message(reason);
                if let Ok(line) = encode_message_line(&error) {
                    let _ = timeout(TIMEOUT, socket.send(Message::Text(line.into()))).await;
                }
            }
        })
}

async fn serve_session(
    ws: &mut WebSocket,
    site: &Site,
    query: Option<&str>,
) -> Result<(), &'static str> {
    let (endpoint, server) = site.destination.select(query)?;
    let login = if let Some(server) = server {
        let Ok(Some(Ok(Message::Text(line)))) = timeout(TIMEOUT, ws.recv()).await else {
            return Err("Expected a Sorotte login.");
        };
        let hello = desktop::browser_hello(&line).ok_or("Invalid Sorotte login.")?;
        Some((server, hello))
    } else {
        None
    };
    let Ok(tcp) = connect_tcp(&endpoint, DEFAULT_CONNECT_TIMEOUT).await else {
        // A closed connection is retryable. Sending a protocol Error here
        // would make an established viewer leave during a brief outage.
        return Ok(());
    };
    let _ = tcp.set_nodelay(true);
    if let Some((desktop, hello)) = login {
        let connection = desktop.authenticate(tcp, hello).await?;
        return bridge(ws, connection, true).await;
    }
    let connection = StartTlsNegotiationResult {
        stream: Box::new(tcp),
        prefetched_plaintext_lines: Default::default(),
    };
    bridge(ws, connection, false).await
}

fn client_line(text: &str) -> bool {
    !text.is_empty() && text.len() <= LIMIT && !text.contains(['\r', '\n'])
}

async fn bridge(
    ws: &mut WebSocket,
    connection: StartTlsNegotiationResult,
    mut awaiting_hello: bool,
) -> Result<(), &'static str> {
    let (read, mut write) = tokio::io::split(connection.stream);
    let mut reader = BufReader::new(read);
    let mut prefetched = connection.prefetched_plaintext_lines;
    let mut lines = InboundProtocolLineReader::default();
    let deadline = tokio::time::Instant::now() + DEFAULT_INITIAL_HELLO_TIMEOUT;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline), if awaiting_hello => return Err("The Sorotte server did not finish logging in."),
            packet = ws.recv() => match packet {
                Some(Ok(Message::Text(text))) if !awaiting_hello && client_line(&text) => {
                    let result = timeout(TIMEOUT, write_protocol_line(&mut write, &text)).await;
                    if !matches!(result, Ok(Ok(()))) { break; }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => break,
            },
            result = read_inbound_or_prefetched_protocol_line(&mut reader, &mut prefetched, &mut lines) => {
                let Ok(Some(text)) = result else {
                    if awaiting_hello { return Err("The Sorotte server closed the connection during login."); }
                    break;
                };
                if awaiting_hello && desktop::login_response(&text)? {
                    awaiting_hello = false;
                }
                let result = timeout(TIMEOUT, ws.send(Message::Text(text.into()))).await;
                if !matches!(result, Ok(Ok(()))) { break; }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hosted_sessions_always_use_the_pinned_tls_destination() {
        let server = DesktopServer::hosted("backend:8999".into(), "rooms.example".into()).unwrap();
        let site = Destination::Hosted(server);
        let (endpoint, login) = site.select(None).unwrap();
        assert_eq!(endpoint, "backend:8999");
        assert!(login.is_some());
        for query in ["", "desktop=backend:8999", "server=local", "host=elsewhere"] {
            assert!(site.select(Some(query)).is_err());
        }
        assert!(DesktopServer::hosted("bad".into(), "rooms.example".into()).is_err());
        assert!(DesktopServer::hosted("backend:8999".into(), "".into()).is_err());
    }

    #[test]
    fn only_an_isolated_player_origin_is_allowed() {
        let local = url::Url::parse("http://127.0.0.1:8090").unwrap();
        assert_eq!(
            player_origin(&local, None).unwrap(),
            "http://sorotte-player.localhost:8090"
        );
        let app = url::Url::parse("https://watch.example").unwrap();
        assert!(player_origin(&app, None).is_err());
        for invalid in [
            "https://watch.example",
            "https://watch.example:9443",
            "http://video.example",
            "https://video.example/path",
            "https://user@video.example",
            "https://video.example?x",
        ] {
            assert!(player_origin(&app, Some(invalid)).is_err(), "{invalid}");
        }
        let player = player_origin(&app, Some("https://video.example")).unwrap();
        let csp = browser_policy(&player, "https://watch.example").unwrap();
        let policy = csp.to_str().unwrap();
        assert!(policy.contains("frame-src https://video.example;"));
        assert!(policy.contains("wss://watch.example"));
        assert!(!policy.contains("localhost"));
    }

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
