use super::*;

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::io::AsyncReadExt;

struct StartupPlaylistMaintenancePlayer(Arc<AtomicUsize>);

impl PlayerAdapter for StartupPlaylistMaintenancePlayer {
    fn name(&self) -> &'static str {
        "startup-playlist-maintenance-player"
    }

    fn maintain_runtime_leases_nonblocking(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn protocol_lines_for_startup_playlist_load_from_file_emits_playlist_change_then_index() {
    let unique_suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time should be monotonic enough for test")
        .as_nanos();
    let temp_dir =
        std::env::temp_dir().join(format!("sorotte-cli-playlist-load-test-{unique_suffix}"));
    std::fs::create_dir_all(&temp_dir).expect("temp dir should be created");
    let playlist_path = temp_dir.join("startup-playlist.txt");
    std::fs::write(&playlist_path, "\u{feff}episode1.mkv\r\nepisode2.mkv\r\n")
        .expect("playlist file should write");

    let lines = protocol_lines_for_startup_playlist_load_from_file(playlist_path.as_path())
        .expect("playlist file should load");
    assert_eq!(lines.len(), 2);

    let first = decode_message_line(&lines[0]).expect("playlist change line should decode");
    let second = decode_message_line(&lines[1]).expect("playlist index line should decode");
    let ProtocolMessage::Set(first_set) = first else {
        panic!("first startup playlist line should be Set");
    };
    let ProtocolMessage::Set(second_set) = second else {
        panic!("second startup playlist line should be Set");
    };
    let playlist_change = first_set
        .set
        .playlist_change
        .expect("first set should contain playlistChange");
    assert_eq!(
        playlist_change.files,
        vec!["episode1.mkv".to_owned(), "episode2.mkv".to_owned()]
    );
    assert!(
        first_set.set.playlist_index.is_none(),
        "playlistChange message should not also contain playlistIndex"
    );
    let playlist_index = second_set
        .set
        .playlist_index
        .expect("second set should contain playlistIndex");
    assert_eq!(playlist_index.index, 0);
    assert!(
        second_set.set.playlist_change.is_none(),
        "playlistIndex message should not also contain playlistChange"
    );

    let _ = std::fs::remove_file(&playlist_path);
    let _ = std::fs::remove_dir(&temp_dir);
}

#[test]
fn startup_playlist_skips_blank_and_placeholder_only_input() {
    let path = std::env::temp_dir().join(format!("sorotte-blank-{}.txt", std::process::id()));
    std::fs::write(&path, "\u{feff} \r\n(unset)\r\n\t\r\n").unwrap();
    let lines = protocol_lines_for_startup_playlist_load_from_file(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(lines.is_empty(), "empty input sent {lines:?}");
}

#[test]
fn startup_playlist_reads_media_rows_without_m3u_directives() {
    let path = std::env::temp_dir().join(format!("sorotte-extended-{}.M3U", std::process::id()));
    std::fs::write(
        &path,
        "\u{feff}#EXTM3U\r\n#EXTINF:20,Intro\r\nIntro.mp4\r\n\r\n# comment\r\n./#2.mkv\n",
    )
    .unwrap();
    let lines = protocol_lines_for_startup_playlist_load_from_file(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let ProtocolMessage::Set(change) = decode_message_line(&lines[0]).unwrap() else {
        panic!()
    };
    assert_eq!(
        change.set.playlist_change.unwrap().files,
        ["Intro.mp4", "#2.mkv"]
    );
}

#[test]
fn startup_playlist_reads_cr_delimited_extended_text_playlist() {
    let path = std::env::temp_dir().join(format!("sorotte-cr-{}.txt", std::process::id()));
    std::fs::write(&path, "#EXTM3U\r#EXTINF:20,Intro\rIntro.mp4\rOutro.mp4\r").unwrap();
    let lines = protocol_lines_for_startup_playlist_load_from_file(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let ProtocolMessage::Set(change) = decode_message_line(&lines[0]).unwrap() else {
        panic!()
    };
    assert_eq!(
        change.set.playlist_change.unwrap().files,
        ["Intro.mp4", "Outro.mp4"]
    );
}

#[test]
fn startup_playlist_never_queues_stream_segments() {
    let mut sent = Vec::new();
    for extension in ["m3u8", "m3u", "txt"] {
        let path =
            std::env::temp_dir().join(format!("sorotte-stream-{}.{extension}", std::process::id()));
        std::fs::write(
            &path,
            "#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:10,\nchunk1.ts\n#EXT-X-ENDLIST\n",
        )
        .unwrap();
        let lines = protocol_lines_for_startup_playlist_load_from_file(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        if !lines.is_empty() {
            sent.push((extension, lines));
        }
    }
    assert!(sent.is_empty(), "stream entries sent: {sent:?}");
}

#[test]
fn oversized_startup_playlist_cannot_reset_the_existing_room_selection() {
    let mut server = sorotte_server::ServerRuntime::new();
    let join = |name: &str| {
        serde_json::json!({"Hello":{"username":name,"room":{"name":"room"},"version":"1.7.5",
            "features":{"sharedPlaylists":true}}})
        .to_string()
    };
    server.handle_line("host", &join("host")).unwrap();
    server
        .handle_line(
            "host",
            r#"{"Set":{"playlistChange":{"files":["one.mkv","two.mkv"]},"playlistIndex":{"index":1}}}"#,
        )
        .unwrap();
    let selected = |lines: Vec<String>| {
        lines.iter().find_map(|line| {
            let ProtocolMessage::Set(set) = decode_message_line(line).unwrap() else {
                return None;
            };
            set.set.playlist_index.map(|index| index.index)
        })
    };
    assert_eq!(
        selected(server.handle_line("cli", &join("cli")).unwrap()),
        Some(1)
    );

    let path = std::env::temp_dir().join(format!(
        "sorotte-cli-oversized-playlist-{}.txt",
        std::process::id()
    ));
    let count = sorotte_protocol::DEFAULT_PLAYLIST_MAX_ITEMS + 1;
    std::fs::write(&path, "episode.mkv\n".repeat(count)).unwrap();
    let lines = protocol_lines_for_startup_playlist_load_from_file(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    for line in &lines {
        server.handle_line("cli", line).unwrap();
    }
    let snapshot = server.handle_line("viewer", &join("viewer")).unwrap();
    assert_eq!(
        selected(snapshot),
        Some(1),
        "a late joiner should still see episode two"
    );
    assert!(
        lines.is_empty(),
        "neither the change nor the index is valid"
    );
}

#[tokio::test]
async fn blocked_startup_playlist_write_maintains_player_integrations() {
    let unique_suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time should be monotonic enough for test")
        .as_nanos();
    let temp_dir = std::env::temp_dir().join(format!(
        "sorotte-cli-startup-playlist-maintenance-{unique_suffix}"
    ));
    std::fs::create_dir_all(&temp_dir).expect("temp dir should be created");
    let playlist_path = temp_dir.join("startup-playlist.txt");
    std::fs::write(&playlist_path, format!("{}.mkv\n", "episode".repeat(128)))
        .expect("playlist file should write");

    let maintenance_calls = Arc::new(AtomicUsize::new(0));
    let mut runtime = ClientApplication::with_default_session(StartupPlaylistMaintenancePlayer(
        Arc::clone(&maintenance_calls),
    ));
    let (mut reader, mut writer) = tokio::io::duplex(1);
    let reader_maintenance_calls = Arc::clone(&maintenance_calls);
    let drain = tokio::spawn(async move {
        while reader_maintenance_calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        let mut received = Vec::new();
        let mut byte = [0_u8; 1];
        while received
            .windows(2)
            .filter(|window| *window == b"\r\n")
            .count()
            < 2
        {
            reader
                .read_exact(&mut byte)
                .await
                .expect("blocked startup playlist writer should remain readable");
            received.push(byte[0]);
        }
        received
    });

    let emitted = tokio::time::timeout(
        Duration::from_secs(2),
        crate::startup_playlist::emit_startup_playlist_load_from_file(
            &mut runtime,
            &mut writer,
            &playlist_path.to_string_lossy(),
        ),
    )
    .await
    .expect("maintenance should unblock the delayed reader")
    .expect("startup playlist lines should write");

    assert!(emitted);
    assert!(
        maintenance_calls.load(Ordering::SeqCst) >= 1,
        "maintenance must run before the blocked writer is allowed to continue"
    );
    let received = drain.await.expect("reader task should finish");
    assert_eq!(
        received
            .windows(2)
            .filter(|window| *window == b"\r\n")
            .count(),
        2,
        "both startup playlist protocol lines should be emitted"
    );

    let _ = std::fs::remove_file(&playlist_path);
    let _ = std::fs::remove_dir(&temp_dir);
}

#[tokio::test]
async fn connected_client_session_sends_startup_playlist_from_legacy_file_after_server_hello() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener should bind");
    let addr = listener
        .local_addr()
        .expect("listener should have local addr");

    let unique_suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time should be monotonic enough for test")
        .as_nanos();
    let temp_dir = std::env::temp_dir().join(format!(
        "sorotte-cli-startup-playlist-session-{unique_suffix}"
    ));
    std::fs::create_dir_all(&temp_dir).expect("temp dir should be created");
    let playlist_path = temp_dir.join("startup-playlist.txt");
    std::fs::write(&playlist_path, "episode1.mkv\nepisode2.mkv\n")
        .expect("playlist file should write");

    let server_future = async move {
        let (socket, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
            .await
            .expect("client connection should not timeout")
            .expect("server should accept");
        let (reader, mut writer) = socket.into_split();
        let mut lines = BufReader::new(reader).lines();

        let hello_line = tokio::time::timeout(Duration::from_secs(2), lines.next_line())
            .await
            .expect("client Hello should not timeout")
            .expect("hello line read should succeed")
            .expect("hello line should be present");
        assert!(hello_line.contains("\"Hello\""));
        tokio::time::timeout(
            Duration::from_secs(2),
            writer.write_all(
                br#"{"Hello":{"username":"cli-user","room":{"name":"cli-room"},"version":"1.2.255","features":{"sharedPlaylists":true}}}
"#,
            ),
        )
        .await
        .expect("server Hello delivery should not timeout")
        .expect("server hello write should succeed");

        let mut saw_playlist_change = None;
        let mut saw_playlist_index = None;
        for _ in 0..6 {
            let Some(line) = tokio::time::timeout(Duration::from_secs(1), lines.next_line())
                .await
                .expect("client line should not timeout")
                .expect("client line read should succeed")
            else {
                break;
            };
            let message = decode_message_line(&line).expect("line should decode");
            let ProtocolMessage::Set(set_payload) = message else {
                continue;
            };
            if let Some(change) = set_payload.set.playlist_change {
                saw_playlist_change = Some(change.files);
            }
            if let Some(index) = set_payload.set.playlist_index {
                saw_playlist_index = Some(index.index);
            }
            if saw_playlist_change.is_some() && saw_playlist_index.is_some() {
                break;
            }
        }

        assert_eq!(
            saw_playlist_change,
            Some(vec!["episode1.mkv".to_owned(), "episode2.mkv".to_owned()])
        );
        assert_eq!(saw_playlist_index, Some(0));
    };

    let config = test_client_loop_config_with_addr(addr);
    let mut runtime = create_client_runtime(&config);
    let stream = tokio::time::timeout(Duration::from_secs(2), TcpStream::connect(addr))
        .await
        .expect("client connection should not timeout")
        .expect("client should connect to test listener");
    let mut notification_sink = ignore_autoplay_notification;
    let mut file_difference_sink = ignore_file_difference_notification;
    let mut startup_playlist = Some(playlist_path.to_string_lossy().into_owned());

    let client_future = run_connected_client_session_with_startup_overrides(
        stream,
        &mut runtime,
        &config,
        None,
        &mut startup_playlist,
        None,
        &mut notification_sink,
        &mut file_difference_sink,
    );
    // Poll both owners together so a failed protocol phase cancels its peer,
    // instead of leaving a detached server blocked on a missing greeting.
    let ((), exit) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(server_future, client_future)
    })
    .await
    .expect("startup playlist exchange should finish");
    let exit = exit.expect("connected session should run");
    assert!(
        matches!(
            exit,
            ConnectedSessionExit::TransportClosed | ConnectedSessionExit::RuntimeWindowElapsed
        ),
        "session should either observe peer close or runtime window exit"
    );
    assert!(
        startup_playlist.is_none(),
        "startup playlist flag should be consumed after server hello"
    );

    let _ = std::fs::remove_file(&playlist_path);
    let _ = std::fs::remove_dir(&temp_dir);
}
