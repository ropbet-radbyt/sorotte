use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::{
    client_async,
    tungstenite::{Message as Packet, client::IntoClientRequest},
};

async fn site() -> (SocketAddr, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    let player = format!("http://sorotte-player.localhost:{}", addr.port());
    let router = router(Site {
        destination: Arc::new(Destination::Preview(upstream.local_addr().unwrap(), None)),
        origin: origin.parse().unwrap(),
        policy: browser_policy(&player, &origin).unwrap(),
        player,
        wasm: Bytes::from_static(b"\0asm"),
        permits: Arc::new(Semaphore::new(1)),
    });
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (addr, upstream)
}

async fn get(addr: SocketAddr, host: &str, path: &str) -> String {
    let mut socket = TcpStream::connect(addr).await.unwrap();
    socket
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    timeout(TIMEOUT, socket.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    String::from_utf8_lossy(&response).into_owned()
}

#[tokio::test]
async fn room_and_embed_assets_are_served_only_by_their_own_host() {
    let (addr, _) = site().await;
    let main = addr.to_string();
    let player = format!("sorotte-player.localhost:{}", addr.port());
    for path in [
        "/",
        "/desktop-server",
        "/app.css",
        "/still.svg",
        "/bootstrap.js",
        "/app.js",
        "/core.js",
        "/folders.js",
        "/storage.js",
        "/player.js",
        "/tracks.js",
        "/matroska.js",
        "/sound.js",
        "/plex.js",
        "/plex-match.js",
        "/plex-playback.js",
        "/youtube.js",
        "/player.wasm",
    ] {
        let result = get(addr, &main, path).await;
        assert!(result.starts_with("HTTP/1.1 200"), "{path}");
        assert!(
            result.contains("content-security-policy:")
                && result.contains("referrer-policy: no-referrer")
        );
        assert!(get(addr, &player, path).await.starts_with("HTTP/1.1 403"));
    }
    for path in ["/youtube-player", "/youtube-frame.js"] {
        assert!(get(addr, &player, path).await.starts_with("HTTP/1.1 200"));
        assert!(get(addr, &main, path).await.starts_with("HTTP/1.1 403"));
    }
    assert!(
        get(addr, &main, "/node_modules/playwright")
            .await
            .starts_with("HTTP/1.1 404")
    );
}

#[tokio::test]
async fn websocket_upgrade_checks_origin_capacity_and_both_directions() {
    let (addr, upstream) = site().await;
    let connect = |origin: String| async move {
        let mut request = format!("ws://{addr}/session")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert(header::ORIGIN, origin.parse().unwrap());
        client_async(request, TcpStream::connect(addr).await.unwrap()).await
    };
    let origin = format!("http://{addr}");
    let error = connect("https://other.invalid".into()).await.unwrap_err();
    assert!(error.to_string().contains("403"));
    let (mut client, _) = connect(origin.clone()).await.unwrap();
    let (stream, _) = timeout(TIMEOUT, upstream.accept()).await.unwrap().unwrap();
    let error = connect(origin).await.unwrap_err();
    assert!(error.to_string().contains("503"));
    let mut server = BufReader::new(stream);
    let line = r#"{"List":null}"#;
    client.send(Packet::text(line)).await.unwrap();
    let mut buffer = String::new();
    timeout(TIMEOUT, server.read_line(&mut buffer))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(buffer.trim_end(), line);
    server
        .get_mut()
        .write_all(b"{\"List\":{}}\n")
        .await
        .unwrap();
    let reply = timeout(TIMEOUT, client.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(reply.to_text().unwrap(), r#"{"List":{}}"#);
    client.close(None).await.unwrap();
}
