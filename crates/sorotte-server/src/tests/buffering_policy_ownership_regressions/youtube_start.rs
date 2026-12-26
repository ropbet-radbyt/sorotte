use super::*;

const ROW: &str = "https://www.youtube.com/watch?v=EoqHORKKzxc&list=RDEoqHORKKzxc&start_radio=1";
const VIDEO: &str = "https://www.youtube.com/watch?v=EoqHORKKzxc";

fn room_with_video() -> (ServerRuntime, String) {
    let room = controlled_room_name_for_test("video", "AB-123-456");
    let mut server = ServerRuntime::with_room_password_salt(DEFAULT_CONTROLLED_ROOM_HASH_SALT);
    server.set_clock_overrides_seconds(Some(100.0), Some(0.0));
    for client in ["alice", "desktop", "web", "remote", "legacy"] {
        exchange(
            &mut server,
            client,
            &json!({"Hello": {
                "username": client, "room": {"name": room}, "version": "1.7.5",
                "features": {
                    "sharedPlaylists": true, "sorotteRemoteOnly":client=="remote",
                    "sorottePlaybackBarrierV1": !matches!(client, "remote" | "legacy"),
                    "sorotteReadinessV2": client!="legacy"
                }
            }})
            .to_string(),
        );
    }
    exchange(
        &mut server,
        "alice",
        r#"{"Set":{"controllerAuth":{"password":"AB-123-456"}}}"#,
    );
    exchange(
        &mut server,
        "alice",
        &json!({"Set": {
            "playlistChange":{"files":[ROW]}, "playlistIndex":{"index":0}
        }})
        .to_string(),
    );
    assert_eq!(server.room_playlist_state(&room).index, Some(0));
    publish(&mut server, "web", VIDEO);
    (server, room)
}

fn publish(server: &mut ServerRuntime, client: &str, name: &str) {
    exchange(
        server,
        client,
        &json!({"Set":{"file":{"name":name,"duration":285.0}}}).to_string(),
    );
}

fn play(server: &mut ServerRuntime, seek: bool) -> Vec<DirectedOutboundLine> {
    let room = &server.sessions["alice"].room;
    let revision = server.transport_authority_revision_for_room(room).unwrap();
    exchange(
        server,
        "alice",
        &json!({"State":{"playstate":{
            "position":if seek {15.0} else {0.0}, "paused":false, "doSeek":seek,
            "sorotteTransportRevision":revision
        }}})
        .to_string(),
    )
}

#[test]
fn youtube_play_waits_for_the_last_desktop_in_both_message_orders() {
    for intent_first in [true, false] {
        for seek in [false, true] {
            let (mut server, room) = room_with_video();
            if intent_first {
                player_intent(&mut server, 1, false);
            }
            let replies = play(&mut server, seek);
            if !intent_first {
                player_intent(&mut server, 1, false);
            }
            assert!(
                server.room_playback_state(&room).paused,
                "two desktops still empty"
            );
            assert_eq!(server.room_playback_state(&room).position, 0.0);
            assert!(
                replies
                    .iter()
                    .any(|r| r.client_id == "alice" && r.line.contains("sorotteWaitingForMedia"))
            );
            assert!(
                !replies
                    .iter()
                    .any(|r| r.client_id != "alice" && r.line.contains("sorotteWaitingForMedia"))
            );
            publish(&mut server, "alice", VIDEO);
            player_intent(&mut server, 2, false);
            play(&mut server, seek);
            assert!(
                server.room_playback_state(&room).paused,
                "one desktop still empty"
            );
            publish(&mut server, "desktop", "https://youtu.be/eoqHORKKzxc");
            player_intent(&mut server, 3, false);
            play(&mut server, seek);
            assert!(
                server.room_playback_state(&room).paused,
                "different video ID"
            );
            publish(&mut server, "desktop", "https://youtu.be/EoqHORKKzxc?t=12");
            assert!(
                !server
                    .pending_user_transport_by_client
                    .contains_key("alice")
            );
            assert!(server.room_playback_state(&room).paused);
            player_intent(&mut server, 4, false);
            play(&mut server, seek);
            assert!(
                !server.room_playback_state(&room).paused,
                "fresh Play with all players loaded"
            );
        }
    }
}

#[test]
fn youtube_start_respects_privacy_and_only_current_player_failures() {
    use sorotte_protocol::{TechnicalBlockCause, TechnicalPlayability};
    let (mut server, room) = room_with_video();
    publish(&mut server, "alice", VIDEO);
    publish(
        &mut server,
        "desktop",
        sorotte_protocol::file_privacy::PRIVACY_HIDDEN_FILENAME,
    );
    let failed = |media_generation| TechnicalPlayability::TerminallyBlocked {
        media_generation,
        cause: TechnicalBlockCause::PlayerFailure,
    };
    let readiness = server.room_readiness.get_mut(&room).unwrap();
    readiness.media_generation = Some(2);
    readiness
        .participants
        .get_mut("desktop")
        .unwrap()
        .record
        .technical_state = failed(2);
    assert!(server.waiting_for_youtube_media(&room));
    let readiness = server.room_readiness.get_mut(&room).unwrap();
    readiness
        .participants
        .get_mut("desktop")
        .unwrap()
        .record
        .technical_state = failed(1);
    player_intent(&mut server, 1, false);
    play(&mut server, false);
    assert!(!server.room_playback_state(&room).paused);
}

#[test]
fn youtube_missing_player_does_not_stop_playback_or_block_pause_or_paused_seek() {
    let (mut server, room) = room_with_video();
    publish(&mut server, "alice", VIDEO);
    publish(&mut server, "desktop", VIDEO);
    player_intent(&mut server, 1, false);
    play(&mut server, false);
    exchange(&mut server, "desktop", r#"{"Set":{"file":{}}}"#);
    assert!(!server.room_playback_state(&room).paused);
    player_intent(&mut server, 2, true);
    transport(&mut server, 10.0, true);
    assert!(server.room_playback_state(&room).paused);
    transport(&mut server, 20.0, true);
    assert_eq!(server.room_playback_state(&room).position, 20.0);
    player_intent(&mut server, 3, false);
    play(&mut server, false);
    assert!(server.room_playback_state(&room).paused);
    assert_eq!(server.room_playback_state(&room).position, 20.0);
}

#[test]
fn youtube_play_rechecks_a_file_withdrawn_between_state_and_intent() {
    let (mut server, room) = room_with_video();
    publish(&mut server, "alice", VIDEO);
    publish(&mut server, "desktop", VIDEO);
    play(&mut server, false);
    assert!(server.room_playback_state(&room).paused);
    exchange(&mut server, "desktop", r#"{"Set":{"file":{}}}"#);
    assert!(server.sessions["desktop"].file.is_none());
    player_intent(&mut server, 1, false);
    assert!(server.room_playback_state(&room).paused);
}
