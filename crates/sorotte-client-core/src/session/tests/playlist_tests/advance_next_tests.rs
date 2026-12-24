use super::*;
use crate::{LogicalMediaId, MediaTransportKind, PlaybackBarrierStartConfig};
use sorotte_protocol::{MediaLoadIntent, PlaybackBarrierPolicy};

#[test]
fn client_runtime_advance_playlist_index_dispatches_protocol_message() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session
            .apply_message_json(
                r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv"],"user":"alice"}}}"#,
            )
            .expect("playlist change should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":0,"user":"alice"}}}"#)
        .expect("playlist index should apply");
    session
        .apply_message_json(
            r#"{"Set":{"user":{"alice":{"file":{"name":"episode1.mkv","duration":240.0}}}}}"#,
        )
        .expect("local file update should apply");

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        runtime
            .run_advance_playlist_index()
            .expect("next playlist command should not fail"),
        "next playlist command should emit outbound Set.playlistIndex"
    );
    assert!(
        runtime
            .session()
            .recently_advanced(unix_wall_clock_time_seconds()),
        "playlist advance should immediately enter the recently-advanced grace window"
    );
    assert_eq!(
        runtime
            .session_mut_for_test()
            .take_pending_playlist_index_reset_intent(),
        Some(true),
        "playlist advance should queue a pause-and-rewind reset intent before the server echo"
    );
    let playlist = runtime
        .session()
        .current_room_playlist()
        .expect("playlist advance should update the current room playlist immediately");
    assert_eq!(playlist.files, vec!["episode1.mkv", "episode2.mkv"]);
    assert_eq!(playlist.index, Some(1));

    let (_, _, control) = runtime.into_parts();
    assert_eq!(control.outbound_messages().len(), 2);
    let ProtocolMessage::Set(set_message) = &control.outbound_messages()[0] else {
        panic!("expected queued Set protocol message");
    };
    let playlist_index = set_message
        .set
        .playlist_index
        .as_ref()
        .expect("Set message should contain playlistIndex payload");
    assert_eq!(playlist_index.index, 1);
    assert!(playlist_index.user.is_none());
    let ProtocolMessage::State(state_message) = &control.outbound_messages()[1] else {
        panic!("expected queued State protocol message after playlist advance");
    };
    let playstate = state_message
        .state
        .playstate
        .as_ref()
        .expect("reset state should include a playstate payload");
    assert_eq!(playstate.position, Some(0.0));
    assert_eq!(playstate.paused, Some(true));
    assert_eq!(playstate.do_seek, Some(true));
}

#[test]
fn client_runtime_advance_playlist_index_is_omitted_for_untrusted_url_target() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session
            .apply_message_json(
                r#"{"Set":{"playlistChange":{"files":["episode1.mkv","https://example.com/video.mp4"],"user":"alice"}}}"#,
            )
            .expect("playlist change should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":0,"user":"alice"}}}"#)
        .expect("playlist index should apply");
    session
        .apply_message_json(
            r#"{"Set":{"user":{"alice":{"file":{"name":"episode1.mkv","duration":240.0}}}}}"#,
        )
        .expect("local file update should apply");

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        !runtime
            .run_advance_playlist_index()
            .expect("next playlist command should not fail"),
        "next playlist command should be suppressed for untrusted URL targets"
    );
    assert!(runtime.control().outbound_messages().is_empty());
}

#[test]
fn client_runtime_advance_playlist_index_is_omitted_without_next_item() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session
        .apply_message_json(
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv"],"user":"alice"}}}"#,
        )
        .expect("playlist change should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":0,"user":"alice"}}}"#)
        .expect("playlist index should apply");
    session
        .apply_message_json(
            r#"{"Set":{"user":{"alice":{"file":{"name":"episode1.mkv","duration":240.0}}}}}"#,
        )
        .expect("local file update should apply");

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        !runtime
            .run_advance_playlist_index()
            .expect("next playlist command should not fail"),
        "next playlist command should be suppressed when no next item exists"
    );
    assert!(runtime.control().outbound_messages().is_empty());
}

#[test]
fn client_runtime_advance_playlist_index_loops_to_start_when_loop_at_end_enabled() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session
            .apply_message_json(
                r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv"],"user":"alice"}}}"#,
            )
            .expect("playlist change should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":1,"user":"alice"}}}"#)
        .expect("playlist index should apply");
    session
        .apply_message_json(
            r#"{"Set":{"user":{"alice":{"file":{"name":"episode2.mkv","duration":240.0}}}}}"#,
        )
        .expect("local file update should apply");
    session.behavior_config_mut().loop_at_end_of_playlist = true;

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        runtime
            .run_advance_playlist_index()
            .expect("next playlist command should not fail"),
        "next playlist command should loop back to first item when loop-at-end is enabled"
    );

    let (_, _, control) = runtime.into_parts();
    assert_eq!(control.outbound_messages().len(), 2);
    let ProtocolMessage::Set(set_message) = &control.outbound_messages()[0] else {
        panic!("expected queued Set protocol message");
    };
    let playlist_index = set_message
        .set
        .playlist_index
        .as_ref()
        .expect("Set message should contain playlistIndex payload");
    assert_eq!(playlist_index.index, 0);
    assert!(playlist_index.user.is_none());
    let ProtocolMessage::State(state_message) = &control.outbound_messages()[1] else {
        panic!("expected queued State protocol message after playlist loop");
    };
    let playstate = state_message
        .state
        .playstate
        .as_ref()
        .expect("reset state should include a playstate payload");
    assert_eq!(playstate.position, Some(0.0));
    assert_eq!(playstate.paused, Some(true));
    assert_eq!(playstate.do_seek, Some(true));
}

#[test]
fn client_runtime_advance_playlist_index_rewinds_single_music_file_legacy_style() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistChange":{"files":["song.flac"],"user":"alice"}}}"#)
        .expect("playlist change should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":0,"user":"alice"}}}"#)
        .expect("playlist index should apply");
    session
        .apply_message_json(
            r#"{"Set":{"user":{"alice":{"file":{"name":"song.flac","duration":240.0}}}}}"#,
        )
        .expect("local file update should apply");

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        runtime
            .run_advance_playlist_index()
            .expect("next playlist command should not fail"),
        "next playlist command should rewind/unpause for single music playlist entries"
    );
    assert_eq!(runtime.player().position, Some(0.0));
    assert_eq!(runtime.player().paused, Some(false));
    assert!(runtime.control().outbound_messages().is_empty());
}

#[test]
fn private_music_next_loops_only_while_the_local_track_is_loaded() {
    for mode in [
        PrivacyMode::SendRaw,
        PrivacyMode::DoNotSend,
        PrivacyMode::SendHashed,
    ] {
        let mut session = ClientSession::default();
        session
            .apply_hello_json(
                r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
            )
            .unwrap();
        session
            .apply_message_json(r#"{"Set":{"playlistChange":{"files":["song.flac"],"user":"alice"},"playlistIndex":{"index":0,"user":"alice"}}}"#)
            .unwrap();
        assert!(
            session
                .runtime_actions_for_explicit_playlist_next()
                .is_empty()
        );
        let actions = session.runtime_actions_for_local_file_publish(
            &json!({"name": "song.flac", "duration": 240.0}),
            mode,
            PrivacyMode::DoNotSend,
        );
        let ClientRuntimeAction::SetFile { file } = &actions[0] else {
            panic!("expected a file publication");
        };
        assert_eq!(
            file.name.as_deref() == Some("song.flac"),
            mode == PrivacyMode::SendRaw
        );
        assert_eq!(file.name.as_deref(), session.current_user_file_name());
        assert!(file.extra.is_empty());
        let echo = json!({"List":{"room1":{"alice":{"file": file}}}});
        session.apply_message_json(&echo.to_string()).unwrap();
        let mut runtime = ClientRuntime::new(
            session,
            RecordingPlayer::default(),
            QueuedRuntimeControl::default(),
        );
        assert!(runtime.run_advance_playlist_index().unwrap(), "{mode:?}");
        assert_eq!(runtime.player().position, Some(0.0));
        assert_eq!(runtime.player().paused, Some(false));
        runtime
            .publish_local_file(
                &json!({"name": "movie.mkv", "duration": 240.0}),
                mode,
                PrivacyMode::DoNotSend,
            )
            .unwrap();
        assert!(!runtime.run_advance_playlist_index().unwrap());
    }
}

#[test]
fn client_runtime_advance_playlist_index_rewinds_single_file_when_loop_single_enabled() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session
        .apply_message_json(
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv"],"user":"alice"}}}"#,
        )
        .expect("playlist change should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":0,"user":"alice"}}}"#)
        .expect("playlist index should apply");
    session
        .apply_message_json(
            r#"{"Set":{"user":{"alice":{"file":{"name":"episode1.mkv","duration":240.0}}}}}"#,
        )
        .expect("local file update should apply");
    session.behavior_config_mut().loop_single_files = true;

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        runtime
            .run_advance_playlist_index()
            .expect("next playlist command should not fail"),
        "next playlist command should rewind/unpause when loop-single-files is enabled"
    );
    assert_eq!(runtime.player().position, Some(0.0));
    assert_eq!(runtime.player().paused, Some(false));
    assert!(runtime.control().outbound_messages().is_empty());
}

#[test]
fn client_runtime_replay_uses_fresh_server_episode_with_readiness_v2() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5","features":{"sorotteReadinessV2":true,"sorottePlaybackBarrierV1":true}}}"#,
        )
        .expect("hello should apply");
    session
        .apply_message_json(
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv"],"user":"alice"}}}"#,
        )
        .expect("playlist change should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":0,"user":"alice"}}}"#)
        .expect("playlist index should apply");
    session
        .apply_message_json(
            r#"{"Set":{"user":{"alice":{"file":{"name":"episode1.mkv","duration":240.0}}}}}"#,
        )
        .expect("local file update should apply");
    session.behavior_config_mut().loop_single_files = true;

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    runtime.set_playback_barrier_start_config(PlaybackBarrierStartConfig {
        policy: Some(PlaybackBarrierPolicy::AllEligible),
        ..PlaybackBarrierStartConfig::default()
    });
    let initial_plan = runtime.prepare_playback_media(
        LogicalMediaId::new("episode1-logical-id").expect("logical ID should be valid"),
        MediaTransportKind::LocalFile,
        10.0,
    );
    runtime.deliver_queued_protocol_messages();
    assert!(
        runtime
            .run_advance_playlist_index()
            .expect("V2 replay should not fail"),
        "V2 replay should request the canonical playlist episode"
    );

    assert_eq!(runtime.player().position, None);
    assert_eq!(runtime.player().paused, None);
    let replay_generation = runtime
        .playback_coordination_snapshot()
        .media_generation
        .expect("replay should retain an active media generation");
    assert!(
        replay_generation > initial_plan.media_generation,
        "replay must create a fresh local playback episode"
    );
    assert_eq!(
        runtime
            .session_mut_for_test()
            .take_pending_playlist_index_reset_intent(),
        Some(true),
        "V2 replay should queue a fresh pause-and-rewind media episode"
    );
    let messages = runtime.control().outbound_messages();
    assert_eq!(messages.len(), 3);
    let set_message = messages
        .iter()
        .find_map(|message| match message {
            ProtocolMessage::Set(set) if set.set.playlist_index.is_some() => Some(set),
            _ => None,
        })
        .expect("expected canonical playlist replay request");
    assert_eq!(
        set_message
            .set
            .playlist_index
            .as_ref()
            .map(|playlist_index| playlist_index.index),
        Some(0)
    );
    let state_message = messages
        .iter()
        .find_map(|message| match message {
            ProtocolMessage::State(state) if state.state.playstate.is_some() => Some(state),
            _ => None,
        })
        .expect("expected gate-preserving paused state");
    assert_eq!(
        state_message
            .state
            .playstate
            .as_ref()
            .and_then(|playstate| playstate.paused),
        Some(true)
    );
    let barrier_message = messages
        .iter()
        .find_map(|message| match message {
            ProtocolMessage::Set(set) if set.set.playback_barrier_v1().ok().flatten().is_some() => {
                Some(set)
            }
            _ => None,
        })
        .expect("expected fresh replay barrier request");
    let prepare = barrier_message
        .set
        .playback_barrier_v1()
        .expect("barrier extension should decode")
        .and_then(|extension| extension.prepare)
        .expect("V2 replay should request a server start gate");
    assert_eq!(prepare.load_intent, MediaLoadIntent::Replay);
    assert_eq!(prepare.policy, PlaybackBarrierPolicy::AllEligible);
}

#[test]
fn client_runtime_playlist_next_is_omitted_when_local_file_mismatches_current_index() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session
            .apply_message_json(
                r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv"],"user":"alice"}}}"#,
            )
            .expect("playlist change should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":0,"user":"alice"}}}"#)
        .expect("playlist index should apply");
    session
        .apply_message_json(
            r#"{"Set":{"user":{"alice":{"file":{"name":"episode2.mkv","duration":240.0}}}}}"#,
        )
        .expect("local file update should apply");

    assert!(
        session.runtime_actions_for_local_playlist_next().is_empty(),
        "playlist next should be suppressed until the local player reports the current shared-playlist item"
    );
}
