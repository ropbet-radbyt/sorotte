use super::*;
use crate::{MAX_PENDING_LOCAL_PLAYLIST_ECHOES, PlaylistEditIntent};

#[test]
fn queued_runtime_control_set_playlist_and_index_emit_protocol_messages() {
    let mut control = QueuedRuntimeControl::default();
    control
        .emit(ClientEffect::SetPlaylist(vec![
            "episode1.mkv".to_owned(),
            "episode2.mkv".to_owned(),
        ]))
        .expect("playlist effect should be supported");
    control
        .emit(ClientEffect::SetPlaylistIndex(1))
        .expect("playlist index effect should be supported");

    assert_eq!(control.outbound_messages().len(), 2);
    let ProtocolMessage::Set(change_message) = &control.outbound_messages()[0] else {
        panic!("expected queued control playlist change to emit Set message");
    };
    let playlist_change = change_message
        .set
        .playlist_change
        .as_ref()
        .expect("Set message should contain playlistChange payload");
    assert_eq!(playlist_change.files, vec!["episode1.mkv", "episode2.mkv"]);
    assert!(playlist_change.user.is_none());

    let ProtocolMessage::Set(index_message) = &control.outbound_messages()[1] else {
        panic!("expected queued control playlist index to emit Set message");
    };
    let playlist_index = index_message
        .set
        .playlist_index
        .as_ref()
        .expect("Set message should contain playlistIndex payload");
    assert_eq!(playlist_index.index, 1);
    assert!(playlist_index.user.is_none());
}

#[test]
fn plex_playlist_sidecar_outbound_keeps_syncplay_files_baseline() {
    let plex_uri =
        "plex://server/metadata/14452?title=Episode%2011&file=Episode%2011%20%5B1080p%5D.mkv";
    let mut control = QueuedRuntimeControl::default();
    control
        .emit(ClientEffect::SetPlaylist(vec![plex_uri.to_owned()]))
        .expect("playlist effect should be supported");

    let ProtocolMessage::Set(change_message) = &control.outbound_messages()[0] else {
        panic!("expected queued control playlist change to emit Set message");
    };
    let playlist_change = change_message
        .set
        .playlist_change
        .as_ref()
        .expect("Set message should contain playlistChange payload");

    assert_eq!(
        playlist_change.files,
        vec!["Episode 11 [1080p].mkv".to_owned()]
    );
    assert_eq!(
        playlist_change.extra.get("sorottePlexPlaylistUris"),
        Some(&json!([plex_uri]))
    );
}

#[test]
fn plex_playlist_sidecar_inbound_restores_canonical_playlist_uri() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    let plex_uri =
        "plex://server/metadata/14452?title=Episode%2011&file=Episode%2011%20%5B1080p%5D.mkv";
    session
        .apply_message_json(&format!(
            r#"{{"Set":{{"playlistChange":{{"files":["Episode 11 [1080p].mkv"],"user":"alice","sorottePlexPlaylistUris":["{plex_uri}"]}}}}}}"#
        ))
        .expect("playlist sidecar should apply");

    let playlist = session
        .current_room_playlist()
        .expect("playlist should be available");
    assert_eq!(playlist.files, vec![plex_uri.to_owned()]);
}

#[test]
fn playlist_reorder_index_echo_does_not_queue_reset_when_active_target_is_unchanged() {
    let mut session = ClientSession::default();
    session
            .apply_hello_json(
                r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5","features":{"chat":true}}}"#,
            )
            .expect("hello should apply");
    session
            .apply_message_json(
                r#"{"Set":{"playlistChange":{"files":["episodeA.mkv","episodeB.mkv","episodeC.mkv","episodeD.mkv"],"user":"bob"}}}"#,
            )
            .expect("initial playlist should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":1,"user":"bob"}}}"#)
        .expect("initial playlist index should apply");
    assert_eq!(
        session.take_pending_playlist_index_reset_intent(),
        None,
        "the first playlist index should not queue a reset"
    );

    session
            .apply_message_json(
                r#"{"Set":{"playlistChange":{"files":["episodeD.mkv","episodeA.mkv","episodeB.mkv","episodeC.mkv"],"user":"bob"}}}"#,
            )
            .expect("reordered playlist should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":2,"user":"bob"}}}"#)
        .expect("reordered playlist index should apply");
    assert_eq!(
        session.take_pending_playlist_index_reset_intent(),
        None,
        "playlist reorders that preserve the active target should not queue a rewind/reset intent"
    );
}

#[test]
fn client_runtime_queue_playlist_item_preserves_existing_selection_without_select_after_queue() {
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

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        runtime
            .run_queue_playlist_item("episode3.mkv", false)
            .expect("queue playlist item should not fail"),
        "queueing a playlist item should emit protocol messages"
    );

    let playlist = runtime
        .session()
        .current_room_playlist()
        .expect("local queue should update the current room playlist immediately");
    assert_eq!(
        playlist.files,
        vec!["episode1.mkv", "episode2.mkv", "episode3.mkv"]
    );
    assert_eq!(
        playlist.index,
        Some(0),
        "plain queue should preserve the existing room playlist selection"
    );
    assert_eq!(
        runtime
            .session_mut_for_test()
            .take_pending_playlist_index_reset_intent(),
        None,
        "plain queue must not reload an unchanged selected row"
    );

    let (_, _, control) = runtime.into_parts();
    assert_eq!(control.outbound_messages().len(), 2);
    let ProtocolMessage::Set(playlist_change_message) = &control.outbound_messages()[0] else {
        panic!("expected queued Set protocol message");
    };
    let playlist_change = playlist_change_message
        .set
        .playlist_change
        .as_ref()
        .expect("playlist change payload should be present");
    assert_eq!(
        playlist_change.files,
        vec!["episode1.mkv", "episode2.mkv", "episode3.mkv"]
    );

    let ProtocolMessage::Set(playlist_index_message) = &control.outbound_messages()[1] else {
        panic!("expected queued Set playlist index protocol message");
    };
    let playlist_index = playlist_index_message
        .set
        .playlist_index
        .as_ref()
        .expect("playlist index payload should be present");
    assert_eq!(playlist_index.index, 0);
    assert!(playlist_index.user.is_none());
}

#[test]
fn client_runtime_replace_playlist_preserves_existing_selection_without_redundant_index_update() {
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

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        runtime
            .run_replace_playlist(
                vec![
                    "episode1.mkv".to_owned(),
                    "episode2.mkv".to_owned(),
                    "episode3.mkv".to_owned(),
                ],
                Some(0),
            )
            .expect("replace playlist should not fail"),
        "playlist replace should emit a protocol message when the playlist contents change"
    );
    assert_eq!(
        runtime
            .session_mut_for_test()
            .take_pending_playlist_index_reset_intent(),
        None,
        "preserving the existing selection during playlist replace should not queue a reset"
    );

    let playlist = runtime
        .session()
        .current_room_playlist()
        .expect("local playlist replace should update the current room playlist immediately");
    assert_eq!(
        playlist.files,
        vec!["episode1.mkv", "episode2.mkv", "episode3.mkv"]
    );
    assert_eq!(
        playlist.index,
        Some(0),
        "playlist replace should preserve the existing room playlist selection"
    );

    let (_, _, control) = runtime.into_parts();
    assert_eq!(
        control.outbound_messages().len(),
        1,
        "playlist replace should omit a redundant playlistIndex update when the selected index is unchanged"
    );
    let ProtocolMessage::Set(playlist_change_message) = &control.outbound_messages()[0] else {
        panic!("expected queued Set protocol message");
    };
    let playlist_change = playlist_change_message
        .set
        .playlist_change
        .as_ref()
        .expect("playlist change payload should be present");
    assert_eq!(
        playlist_change.files,
        vec!["episode1.mkv", "episode2.mkv", "episode3.mkv"]
    );
    assert!(
        playlist_change_message.set.playlist_index.is_none(),
        "playlist replace should not send playlistIndex when the selected row is already current"
    );
}

#[test]
fn client_runtime_replace_playlist_reorder_preserves_active_target_without_reset() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session
        .apply_message_json(
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv","episode3.mkv"],"user":"alice"}}}"#,
        )
        .expect("playlist change should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":1,"user":"alice"}}}"#)
        .expect("playlist index should apply");

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        runtime
            .run_replace_playlist(
                vec![
                    "episode3.mkv".to_owned(),
                    "episode1.mkv".to_owned(),
                    "episode2.mkv".to_owned(),
                ],
                None,
            )
            .expect("playlist reorder should not fail")
    );

    let playlist = runtime
        .session()
        .current_room_playlist()
        .expect("playlist reorder should project immediately");
    assert_eq!(playlist.index, Some(2));
    assert_eq!(playlist.files[2], "episode2.mkv");
    assert_eq!(
        runtime
            .session_mut_for_test()
            .take_pending_playlist_index_reset_intent(),
        None,
        "moving the active target to another row must not reopen or rewind the same media"
    );
    assert_eq!(runtime.control().outbound_messages().len(), 2);
    assert!(
        runtime
            .control()
            .outbound_messages()
            .iter()
            .all(|message| !matches!(message, ProtocolMessage::State(_))),
        "a pure reorder must not emit a reset playstate"
    );
}

#[test]
fn client_runtime_replace_playlist_finalizes_changed_target_at_same_index_before_and_after_echo() {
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

    let mut runtime = ClientRuntime::new(
        session,
        RecordingPlayer::default(),
        QueuedRuntimeControl::default(),
    );
    assert!(
        runtime
            .run_replace_playlist(
                vec!["replacement.mkv".to_owned(), "episode2.mkv".to_owned()],
                Some(0),
            )
            .expect("replace playlist should not fail")
    );
    let projected = runtime
        .session()
        .current_room_playlist()
        .expect("replacement should project immediately");
    assert_eq!(projected.index, Some(0));
    assert_eq!(projected.files[0], "replacement.mkv");
    assert_eq!(
        runtime
            .session_mut_for_test()
            .take_pending_playlist_index_reset_intent(),
        Some(true),
        "changing the selected target at the same numeric index must still finalize media"
    );

    runtime
        .session_mut_for_test()
        .apply_message_json(
            r#"{"Set":{"playlistChange":{"files":["replacement.mkv","episode2.mkv"],"user":"alice"}}}"#,
        )
        .expect("replacement echo should apply");
    assert_eq!(
        runtime
            .session_mut_for_test()
            .take_pending_playlist_index_reset_intent(),
        None,
        "the matching replacement echo must not create a second reset"
    );
    runtime
        .session_mut_for_test()
        .apply_message_json(
            r#"{"Set":{"playlistIndex":{"index":0,"user":"alice","sorottePlaylistEpoch":3}}}"#,
        )
        .expect("the server's same-index selection announcement should apply");
    assert_eq!(
        runtime
            .session_mut_for_test()
            .take_pending_playlist_index_reset_intent(),
        None,
        "the server confirmation for a locally projected replacement must not double-reset"
    );
    assert_eq!(runtime.control().outbound_messages().len(), 2);
    assert!(matches!(
        runtime.control().outbound_messages()[1],
        ProtocolMessage::State(_)
    ));
}

#[test]
fn client_runtime_queue_playlist_item_dispatches_playlist_change_and_preserves_index() {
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

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        runtime
            .run_queue_playlist_item("episode3.mkv", false)
            .expect("queue command should not fail"),
        "queue command should emit playlist change/index updates"
    );
    let playlist = runtime
        .session()
        .current_room_playlist()
        .expect("queue command should update the current room playlist immediately");
    assert_eq!(
        playlist.files,
        vec!["episode1.mkv", "episode2.mkv", "episode3.mkv"]
    );
    assert_eq!(playlist.index, Some(0));

    let (_, _, control) = runtime.into_parts();
    assert_eq!(control.outbound_messages().len(), 2);
    let ProtocolMessage::Set(change_message) = &control.outbound_messages()[0] else {
        panic!("first outbound queue message should be Set.playlistChange");
    };
    let playlist_change = change_message
        .set
        .playlist_change
        .as_ref()
        .expect("first outbound message should include playlistChange");
    assert_eq!(
        playlist_change.files,
        vec!["episode1.mkv", "episode2.mkv", "episode3.mkv"]
    );
    assert!(playlist_change.user.is_none());

    let ProtocolMessage::Set(index_message) = &control.outbound_messages()[1] else {
        panic!("second outbound queue message should be Set.playlistIndex");
    };
    let playlist_index = index_message
        .set
        .playlist_index
        .as_ref()
        .expect("second outbound message should include playlistIndex");
    assert_eq!(playlist_index.index, 0);
    assert!(playlist_index.user.is_none());
}

#[test]
fn local_playlist_revision_advances_once_across_matching_server_echo() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistChange":{"files":["episode1.mkv"],"user":"bob"}}}"#)
        .expect("initial remote playlist should apply");
    let initial_revision = session
        .current_room_playlist()
        .expect("initial playlist should be projected")
        .revision;
    let initial_remote_revision = session.current_room_playlist_remote_revision();

    let mut runtime = ClientRuntime::new(
        session,
        RecordingPlayer::default(),
        QueuedRuntimeControl::default(),
    );
    assert!(
        runtime
            .run_queue_playlist_item("episode2.mkv", false)
            .expect("local queue should not fail")
    );
    let optimistic_revision = runtime
        .session()
        .current_room_playlist()
        .expect("local queue should project immediately")
        .revision;
    assert_eq!(optimistic_revision, initial_revision.wrapping_add(1));

    runtime
        .session_mut()
        .apply_message_json(
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv"],"user":"alice"}}}"#,
        )
        .expect("matching local server echo should apply");
    assert_eq!(
        runtime
            .session()
            .current_room_playlist()
            .expect("echoed playlist should remain projected")
            .revision,
        optimistic_revision,
        "a matching self-echo acknowledges the optimistic mutation without creating a new revision"
    );
    assert_eq!(
        runtime.session().current_room_playlist_remote_revision(),
        initial_remote_revision,
        "a matching self-echo must not advance the remote playlist generation"
    );

    runtime
        .session_mut()
        .apply_message_json(
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv"],"user":"bob"}}}"#,
        )
        .expect("same-content remote replacement should apply");
    assert_eq!(
        runtime
            .session()
            .current_room_playlist()
            .expect("remote playlist should remain projected")
            .revision,
        optimistic_revision.wrapping_add(1),
        "a distinguishable same-content remote replacement remains a new revision"
    );
    assert_eq!(
        runtime.session().current_room_playlist_remote_revision(),
        initial_remote_revision.wrapping_add(1),
        "a distinguishable remote replacement advances the remote playlist generation"
    );

    assert!(
        runtime
            .run_queue_playlist_item("episode3.mkv", false)
            .expect("second local queue should not fail")
    );
    let second_optimistic_revision = runtime
        .session()
        .current_room_playlist()
        .expect("second local queue should project immediately")
        .revision;
    let remote_revision_before_omitted_user_echo =
        runtime.session().current_room_playlist_remote_revision();

    runtime
        .session_mut()
        .apply_message_json(
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv","episode3.mkv"]}}}"#,
        )
        .expect("matching omitted-user server echo should apply");
    assert_eq!(
        runtime
            .session()
            .current_room_playlist()
            .expect("omitted-user echo should remain projected")
            .revision,
        second_optimistic_revision,
        "a matching omitted-user echo acknowledges the optimistic mutation"
    );
    assert_eq!(
        runtime.session().current_room_playlist_remote_revision(),
        remote_revision_before_omitted_user_echo,
        "a matching omitted-user echo must not advance the remote playlist generation"
    );
}

#[test]
fn older_explicit_self_echoes_preserve_newer_optimistic_playlist_and_index_state() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistChange":{"files":["A"],"user":"bob"}}}"#)
        .expect("initial playlist should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":0,"user":"bob"}}}"#)
        .expect("initial index should apply");

    let initial_remote_revision = session.current_room_playlist_remote_revision();
    let mut runtime = ClientRuntime::new(
        session,
        RecordingPlayer::default(),
        QueuedRuntimeControl::default(),
    );
    assert!(
        runtime
            .run_queue_playlist_item("B", true)
            .expect("first local mutation should apply")
    );
    assert!(
        runtime
            .run_queue_playlist_item("C", true)
            .expect("second local mutation should apply")
    );

    let latest_optimistic_playlist = runtime
        .session()
        .current_room_playlist()
        .expect("latest optimistic playlist should exist")
        .clone();
    let latest_undo_snapshot = runtime
        .session()
        .model
        .playlist
        .undo_snapshots
        .get("room1")
        .cloned();
    let active_target_state = runtime
        .session()
        .model
        .playlist
        .active_targets_before_index_update
        .clone();
    assert_eq!(latest_optimistic_playlist.files, vec!["A", "B", "C"]);
    assert_eq!(latest_optimistic_playlist.index, Some(2));
    assert_eq!(latest_optimistic_playlist.set_by.as_deref(), Some("alice"));
    assert_eq!(
        runtime.session().model.playlist.pending_local_change_echoes["room1"]
            .pending
            .len(),
        2
    );
    assert_eq!(
        runtime.session().model.playlist.pending_local_index_echoes["room1"]
            .pending
            .len(),
        2
    );

    runtime
        .session_mut()
        .apply_message_json(r#"{"Set":{"playlistChange":{"files":["A","B"],"user":"alice"}}}"#)
        .expect("older explicit playlist echo should apply as an acknowledgement");
    assert_eq!(
        runtime.session().current_room_playlist(),
        Some(&latest_optimistic_playlist),
        "an older playlist echo must not roll back files, index, setter, or revision"
    );
    assert_eq!(
        runtime.session().model.playlist.undo_snapshots.get("room1"),
        latest_undo_snapshot.as_ref(),
        "an older playlist echo must not overwrite undo state"
    );
    assert_eq!(
        runtime
            .session()
            .model
            .playlist
            .active_targets_before_index_update,
        active_target_state,
        "an older playlist echo must not alter active-target bookkeeping"
    );
    assert_eq!(
        runtime.session().current_room_playlist_remote_revision(),
        initial_remote_revision
    );
    assert_eq!(
        runtime.session().model.playlist.pending_local_change_echoes["room1"]
            .pending
            .len(),
        1
    );

    runtime
        .session_mut()
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":1,"user":"alice"}}}"#)
        .expect("older explicit index echo should apply as an acknowledgement");
    assert_eq!(
        runtime.session().current_room_playlist(),
        Some(&latest_optimistic_playlist),
        "an older index echo must not roll back the latest optimistic index"
    );
    assert_eq!(
        runtime.session().model.playlist.pending_local_index_echoes["room1"]
            .pending
            .len(),
        1
    );

    runtime
        .session_mut()
        .apply_message_json(r#"{"Set":{"playlistChange":{"files":["A","B","C"],"user":"alice"}}}"#)
        .expect("latest explicit playlist echo should acknowledge the final mutation");
    runtime
        .session_mut()
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":2,"user":"alice"}}}"#)
        .expect("latest explicit index echo should acknowledge the final selection");
    assert_eq!(
        runtime.session().current_room_playlist(),
        Some(&latest_optimistic_playlist)
    );
    assert_eq!(
        runtime.session().current_room_playlist_remote_revision(),
        initial_remote_revision
    );
    assert!(
        !runtime
            .session()
            .model
            .playlist
            .pending_local_change_echoes
            .contains_key("room1"),
        "the final acknowledgement should release playlist echo tracking"
    );
    assert!(
        !runtime
            .session()
            .model
            .playlist
            .pending_local_index_echoes
            .contains_key("room1"),
        "the final acknowledgement should release index echo tracking"
    );
}

#[test]
fn older_omitted_user_echoes_preserve_newer_optimistic_setter_and_index() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistChange":{"files":["A"],"user":"bob"}}}"#)
        .expect("initial playlist should apply");
    let mut runtime = ClientRuntime::new(
        session,
        RecordingPlayer::default(),
        QueuedRuntimeControl::default(),
    );
    assert!(
        runtime
            .run_queue_playlist_item("B", true)
            .expect("first local mutation should apply")
    );
    assert!(
        runtime
            .run_queue_playlist_item("C", true)
            .expect("second local mutation should apply")
    );
    let optimistic_revision = runtime
        .session()
        .current_room_playlist()
        .expect("optimistic playlist should exist")
        .revision;
    let remote_revision = runtime.session().current_room_playlist_remote_revision();

    runtime
        .session_mut()
        .apply_message_json(r#"{"Set":{"playlistChange":{"files":["A","B"]}}}"#)
        .expect("older omitted-user playlist echo should be acknowledged");
    runtime
        .session_mut()
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":1}}}"#)
        .expect("older omitted-user index echo should be acknowledged");
    let playlist = runtime
        .session()
        .current_room_playlist()
        .expect("newer optimistic playlist should remain projected");
    assert_eq!(playlist.files, vec!["A", "B", "C"]);
    assert_eq!(playlist.index, Some(2));
    assert_eq!(playlist.set_by.as_deref(), Some("alice"));
    assert_eq!(playlist.revision, optimistic_revision);
    assert_eq!(
        runtime.session().current_room_playlist_remote_revision(),
        remote_revision
    );

    runtime
        .session_mut()
        .apply_message_json(r#"{"Set":{"playlistChange":{"files":["A","B","C"]}}}"#)
        .expect("latest omitted-user playlist echo should acknowledge the final mutation");
    runtime
        .session_mut()
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":2}}}"#)
        .expect("latest omitted-user index echo should acknowledge the final selection");
    assert_eq!(
        runtime
            .session()
            .current_room_playlist()
            .expect("final playlist should remain projected")
            .revision,
        optimistic_revision
    );
    assert_eq!(
        runtime.session().current_room_playlist_remote_revision(),
        remote_revision
    );
    assert!(
        runtime
            .session()
            .model
            .playlist
            .pending_local_change_echoes
            .is_empty()
    );
    assert!(
        runtime
            .session()
            .model
            .playlist
            .pending_local_index_echoes
            .is_empty()
    );
}

#[test]
fn local_playlist_echo_tracking_is_bounded_and_recovers_after_authoritative_overflow() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");

    let mut latest_files = Vec::new();
    for mutation in 0..=MAX_PENDING_LOCAL_PLAYLIST_ECHOES {
        latest_files = vec![format!("mutation-{mutation}.mkv")];
        session.apply_local_playlist_runtime_actions(&[ClientRuntimeAction::SetPlaylist {
            files: latest_files.clone(),
        }]);
    }

    let optimistic_revision = session
        .current_room_playlist()
        .expect("overflowing optimistic playlist should remain projected")
        .revision;
    let remote_revision = session.current_room_playlist_remote_revision();
    let tracker = &session.model.playlist.pending_local_change_echoes["room1"];
    assert!(tracker.invalidated);
    assert!(tracker.pending.is_empty());
    let model_debug = format!("{:?}", session.model.playlist);
    assert!(model_debug.contains("invalidated_local_change_echo_room_count: 1"));
    assert!(
        !model_debug.contains("mutation-"),
        "playlist echo fingerprints and host-provided targets must remain absent from Debug"
    );

    let echoed_files_json = serde_json::to_string(&latest_files).expect("files should serialize");
    session
        .apply_message_json(&format!(
            r#"{{"Set":{{"playlistChange":{{"files":{echoed_files_json},"user":"alice"}}}}}}"#
        ))
        .expect("the first update after overflow should apply authoritatively");
    let playlist = session
        .current_room_playlist()
        .expect("authoritative overflow update should remain projected");
    assert_eq!(playlist.files, latest_files);
    assert_eq!(playlist.revision, optimistic_revision.wrapping_add(1));
    assert_eq!(
        session.current_room_playlist_remote_revision(),
        remote_revision.wrapping_add(1)
    );
    assert!(
        session
            .model
            .playlist
            .pending_local_change_echoes
            .is_empty()
    );

    let recovered_files = vec!["recovered.mkv".to_owned()];
    session.apply_local_playlist_runtime_actions(&[ClientRuntimeAction::SetPlaylist {
        files: recovered_files.clone(),
    }]);
    let recovered_revision = session
        .current_room_playlist()
        .expect("new optimistic mutation should be tracked after overflow recovery")
        .revision;
    let recovered_remote_revision = session.current_room_playlist_remote_revision();
    assert_eq!(
        session.model.playlist.pending_local_change_echoes["room1"]
            .pending
            .len(),
        1
    );
    session
        .apply_message_json(
            r#"{"Set":{"playlistChange":{"files":["recovered.mkv"],"user":"alice"}}}"#,
        )
        .expect("post-overflow matching echo should acknowledge normally");
    assert_eq!(
        session
            .current_room_playlist()
            .expect("recovered playlist should remain projected")
            .revision,
        recovered_revision
    );
    assert_eq!(
        session.current_room_playlist_remote_revision(),
        recovered_remote_revision
    );
    assert!(
        session
            .model
            .playlist
            .pending_local_change_echoes
            .is_empty()
    );
}

#[test]
fn local_playlist_index_echo_tracking_is_bounded_and_recovers_after_overflow() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session.apply_local_playlist_runtime_actions(&[ClientRuntimeAction::SetPlaylist {
        files: vec!["first.mkv".to_owned(), "second.mkv".to_owned()],
    }]);
    session
        .apply_message_json(
            r#"{"Set":{"playlistChange":{"files":["first.mkv","second.mkv"],"user":"alice"}}}"#,
        )
        .expect("initial playlist echo should clear file tracking");

    for mutation in 0..=MAX_PENDING_LOCAL_PLAYLIST_ECHOES {
        session.apply_local_playlist_runtime_actions(&[ClientRuntimeAction::SetPlaylistIndex {
            index: i64::try_from(mutation % 2).expect("bounded test index should fit"),
        }]);
    }
    let playlist_before_echo = session
        .current_room_playlist()
        .expect("optimistic index should be projected")
        .clone();
    let remote_revision = session.current_room_playlist_remote_revision();
    let tracker = &session.model.playlist.pending_local_index_echoes["room1"];
    assert!(tracker.invalidated);
    assert!(tracker.pending.is_empty());
    let model_debug = format!("{:?}", session.model.playlist);
    assert!(model_debug.contains("pending_local_index_echo_count: 0"));
    assert!(model_debug.contains("invalidated_local_index_echo_room_count: 1"));
    assert!(!model_debug.contains("files_digest"));

    session
        .apply_message_json(&format!(
            r#"{{"Set":{{"playlistIndex":{{"index":{},"user":"alice"}}}}}}"#,
            playlist_before_echo
                .index
                .expect("latest optimistic index should be set")
        ))
        .expect("first index echo after overflow should apply authoritatively");
    assert_eq!(
        session.current_room_playlist(),
        Some(&playlist_before_echo),
        "an authoritative index echo does not create a playlist content revision"
    );
    assert_eq!(
        session.current_room_playlist_remote_revision(),
        remote_revision
    );
    assert!(session.model.playlist.pending_local_index_echoes.is_empty());

    let recovered_index = if playlist_before_echo.index == Some(0) {
        1
    } else {
        0
    };
    session.apply_local_playlist_runtime_actions(&[ClientRuntimeAction::SetPlaylistIndex {
        index: recovered_index,
    }]);
    assert_eq!(
        session.model.playlist.pending_local_index_echoes["room1"]
            .pending
            .len(),
        1
    );
    session
        .apply_message_json(&format!(
            r#"{{"Set":{{"playlistIndex":{{"index":{recovered_index},"user":"alice"}}}}}}"#
        ))
        .expect("post-overflow matching index echo should acknowledge normally");
    assert_eq!(
        session
            .current_room_playlist()
            .expect("recovered index should remain projected")
            .index,
        Some(recovered_index)
    );
    assert!(session.model.playlist.pending_local_index_echoes.is_empty());
}

#[test]
fn playlist_selection_revision_advances_once_per_selection_event() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session
        .apply_message_json(
            r#"{"Set":{"playlistChange":{"files":["first.mkv","second.mkv"],"user":"bob"}}}"#,
        )
        .expect("remote playlist should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":0,"user":"bob"}}}"#)
        .expect("initial remote selection should apply");

    let content_revision = session
        .current_room_playlist()
        .expect("playlist should be projected")
        .revision;
    let first_selection_revision = session
        .current_room_playlist_selection_revision()
        .expect("initial index event should establish selection identity");

    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":0,"user":"bob"}}}"#)
        .expect("remote same-row replay should apply");
    let replay_selection_revision = session
        .current_room_playlist_selection_revision()
        .expect("same-row replay should retain selection identity");
    assert_ne!(replay_selection_revision, first_selection_revision);
    assert_eq!(
        session
            .current_room_playlist()
            .expect("playlist should remain projected")
            .revision,
        content_revision,
        "index events must not masquerade as playlist-content mutations"
    );

    session.apply_local_playlist_runtime_actions(&[ClientRuntimeAction::SetPlaylistIndex {
        index: 0,
    }]);
    let optimistic_selection_revision = session
        .current_room_playlist_selection_revision()
        .expect("local replay should project a new selection identity");
    assert_ne!(optimistic_selection_revision, replay_selection_revision);

    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":0,"user":"alice"}}}"#)
        .expect("matching local echo should apply");
    assert_eq!(
        session.current_room_playlist_selection_revision(),
        Some(optimistic_selection_revision),
        "the server echo acknowledges the projected selection instead of creating another one"
    );
    assert!(session.model.playlist.pending_local_index_echoes.is_empty());
}

#[test]
fn local_playlist_echo_trackers_clear_across_room_and_reconnect_boundaries() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session.apply_local_playlist_runtime_actions(&[
        ClientRuntimeAction::SetPlaylist {
            files: vec!["room1.mkv".to_owned()],
        },
        ClientRuntimeAction::SetPlaylistIndex { index: 0 },
    ]);
    assert!(
        !session
            .model
            .playlist
            .pending_local_change_echoes
            .is_empty()
    );
    assert!(!session.model.playlist.pending_local_index_echoes.is_empty());

    session.update_local_room("room2".to_owned());
    assert!(
        session
            .model
            .playlist
            .pending_local_change_echoes
            .is_empty()
    );
    assert!(session.model.playlist.pending_local_index_echoes.is_empty());

    session.apply_local_playlist_runtime_actions(&[
        ClientRuntimeAction::SetPlaylist {
            files: vec!["room2.mkv".to_owned()],
        },
        ClientRuntimeAction::SetPlaylistIndex { index: 0 },
    ]);
    assert!(
        !session
            .model
            .playlist
            .pending_local_change_echoes
            .is_empty()
    );
    assert!(!session.model.playlist.pending_local_index_echoes.is_empty());
    session.reset_sync_state_for_reconnect();
    assert!(
        session
            .model
            .playlist
            .pending_local_change_echoes
            .is_empty()
    );
    assert!(session.model.playlist.pending_local_index_echoes.is_empty());
}

#[test]
fn remote_playlist_change_invalidates_an_unacknowledged_local_echo() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistChange":{"files":["initial.mkv"],"user":"bob"}}}"#)
        .expect("initial playlist should apply");
    let mut runtime = ClientRuntime::new(
        session,
        RecordingPlayer::default(),
        QueuedRuntimeControl::default(),
    );
    assert!(
        runtime
            .run_queue_playlist_item("local.mkv", false)
            .expect("local queue should apply optimistically")
    );
    assert!(
        runtime
            .session()
            .model
            .playlist
            .pending_local_change_echoes
            .contains_key("room1")
    );
    assert!(
        runtime
            .session()
            .model
            .playlist
            .pending_local_index_echoes
            .contains_key("room1")
    );

    runtime
        .session_mut()
        .apply_message_json(r#"{"Set":{"playlistChange":{"files":["remote.mkv"]}}}"#)
        .expect("intervening omitted-user remote replacement should apply");
    let remote_revision = runtime.session().current_room_playlist_remote_revision();
    let total_revision = runtime
        .session()
        .current_room_playlist()
        .expect("remote playlist should be projected")
        .revision;
    assert!(
        !runtime
            .session()
            .model
            .playlist
            .pending_local_change_echoes
            .contains_key("room1")
    );
    assert!(
        !runtime
            .session()
            .model
            .playlist
            .pending_local_index_echoes
            .contains_key("room1"),
        "an authoritative playlist replacement should invalidate stale index echoes too"
    );

    runtime
        .session_mut()
        .apply_message_json(
            r#"{"Set":{"playlistChange":{"files":["initial.mkv","local.mkv"],"user":"alice"}}}"#,
        )
        .expect("late stale self-authored update should apply authoritatively");
    assert_eq!(
        runtime.session().current_room_playlist_remote_revision(),
        remote_revision.wrapping_add(1),
        "an intervening remote replacement must invalidate the queued self-echo acknowledgement"
    );
    assert_eq!(
        runtime
            .session()
            .current_room_playlist()
            .expect("late update should remain projected")
            .revision,
        total_revision.wrapping_add(1)
    );
}

#[test]
fn client_runtime_queue_playlist_item_preserves_whitespace_only_file_name() {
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

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        runtime
            .run_queue_playlist_item(" ", false)
            .expect("queue command should not fail"),
        "queue command should preserve whitespace-only file names"
    );

    let (_, _, control) = runtime.into_parts();
    assert_eq!(control.outbound_messages().len(), 2);
    let ProtocolMessage::Set(change_message) = &control.outbound_messages()[0] else {
        panic!("first outbound queue message should be Set.playlistChange");
    };
    let playlist_change = change_message
        .set
        .playlist_change
        .as_ref()
        .expect("first outbound message should include playlistChange");
    assert_eq!(
        playlist_change.files,
        vec!["episode1.mkv", "episode2.mkv", " "]
    );
    assert!(playlist_change.user.is_none());
}

#[test]
fn client_runtime_queue_and_select_playlist_item_sets_new_item_index() {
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

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        runtime
            .run_queue_playlist_item("episode3.mkv", true)
            .expect("queue-and-select command should not fail"),
        "queue-and-select command should emit playlist change/index updates"
    );
    assert_eq!(
        runtime
            .session_mut_for_test()
            .take_pending_playlist_index_reset_intent(),
        Some(true),
        "queue-and-select must finalize the selected media before its echo arrives"
    );
    let projected_playlist = runtime
        .session()
        .current_room_playlist()
        .expect("queue-and-select should project the playlist");
    assert_eq!(projected_playlist.index, Some(2));
    assert_eq!(projected_playlist.files[2], "episode3.mkv");

    runtime
        .session_mut_for_test()
        .apply_message_json(
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv","episode3.mkv"],"user":"alice"}}}"#,
        )
        .expect("queue playlist echo should apply");
    runtime
        .session_mut_for_test()
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":2,"user":"alice"}}}"#)
        .expect("queue index echo should apply");
    assert_eq!(
        runtime
            .session_mut_for_test()
            .take_pending_playlist_index_reset_intent(),
        None,
        "the matching echo must not create a second media reset"
    );

    let (_, _, control) = runtime.into_parts();
    assert_eq!(control.outbound_messages().len(), 3);
    let ProtocolMessage::Set(index_message) = &control.outbound_messages()[1] else {
        panic!("second outbound queue-and-select message should be Set.playlistIndex");
    };
    let playlist_index = index_message
        .set
        .playlist_index
        .as_ref()
        .expect("second outbound message should include playlistIndex");
    assert_eq!(playlist_index.index, 2);
    assert!(playlist_index.user.is_none());
}

#[test]
fn client_runtime_queue_playlist_item_is_omitted_before_server_hello() {
    let session = ClientSession::default();
    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        !runtime
            .run_queue_playlist_item("episode1.mkv", false)
            .expect("queue command should not fail"),
        "queue command should be suppressed before server hello"
    );
    assert!(runtime.control().outbound_messages().is_empty());
}

#[test]
fn client_runtime_queue_playlist_item_omits_duplicate_entries() {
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

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        !runtime
            .run_queue_playlist_item("episode2.mkv", false)
            .expect("duplicate queue command should not fail"),
        "duplicate queue requests should be suppressed"
    );
    let playlist = runtime
        .session()
        .current_room_playlist()
        .expect("duplicate queue should preserve the current room playlist");
    assert_eq!(playlist.files, vec!["episode1.mkv", "episode2.mkv"]);
    assert_eq!(playlist.index, Some(0));
    assert!(runtime.control().outbound_messages().is_empty());
}

#[test]
fn client_runtime_delete_playlist_index_dispatches_playlist_change_and_index() {
    let mut session = ClientSession::default();
    session
        .apply_hello_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should apply");
    session
            .apply_message_json(
                r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv","episode3.mkv"],"user":"alice"}}}"#,
            )
            .expect("playlist change should apply");
    session
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":2,"user":"alice"}}}"#)
        .expect("playlist index should apply");

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        runtime
            .run_delete_playlist_index(2)
            .expect("delete command should not fail"),
        "deleting the current item should emit playlist change/index updates"
    );
    assert_eq!(
        runtime
            .session_mut_for_test()
            .take_pending_playlist_index_reset_intent(),
        Some(true),
        "deleting the current item must finalize its replacement media immediately"
    );
    runtime
        .session_mut_for_test()
        .apply_message_json(
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv"],"user":"alice"}}}"#,
        )
        .expect("delete playlist echo should apply");
    runtime
        .session_mut_for_test()
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":1,"user":"alice"}}}"#)
        .expect("delete index echo should apply");
    assert_eq!(
        runtime
            .session_mut_for_test()
            .take_pending_playlist_index_reset_intent(),
        None,
        "the matching delete echo must not create a second media reset"
    );

    let (_, _, control) = runtime.into_parts();
    assert_eq!(control.outbound_messages().len(), 3);
    let ProtocolMessage::Set(change_message) = &control.outbound_messages()[0] else {
        panic!("first outbound delete message should be Set.playlistChange");
    };
    let playlist_change = change_message
        .set
        .playlist_change
        .as_ref()
        .expect("first outbound message should include playlistChange");
    assert_eq!(playlist_change.files, vec!["episode1.mkv", "episode2.mkv"]);
    assert!(playlist_change.user.is_none());

    let ProtocolMessage::Set(index_message) = &control.outbound_messages()[1] else {
        panic!("second outbound delete message should be Set.playlistIndex");
    };
    let playlist_index = index_message
        .set
        .playlist_index
        .as_ref()
        .expect("second outbound message should include playlistIndex");
    assert_eq!(playlist_index.index, 1);
    assert!(playlist_index.user.is_none());
}

#[test]
fn client_runtime_delete_playlist_index_last_item_emits_only_playlist_change() {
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

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        runtime
            .run_delete_playlist_index(0)
            .expect("delete command should not fail"),
        "delete command should emit playlist change for last item removal"
    );

    let (_, _, control) = runtime.into_parts();
    assert_eq!(control.outbound_messages().len(), 1);
    let ProtocolMessage::Set(change_message) = &control.outbound_messages()[0] else {
        panic!("outbound delete message should be Set.playlistChange");
    };
    let playlist_change = change_message
        .set
        .playlist_change
        .as_ref()
        .expect("outbound message should include playlistChange");
    assert!(playlist_change.files.is_empty());
    assert!(playlist_change.user.is_none());
}

#[test]
fn client_runtime_delete_playlist_index_is_omitted_for_invalid_index() {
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

    let player = RecordingPlayer::default();
    let control = QueuedRuntimeControl::default();
    let mut runtime = ClientRuntime::new(session, player, control);
    assert!(
        !runtime
            .run_delete_playlist_index(3)
            .expect("delete command should not fail"),
        "delete command should be suppressed for invalid index"
    );
    assert!(runtime.control().outbound_messages().is_empty());
}

#[test]
fn native_and_direct_editors_guard_the_observed_row_before_optimistic_projection() {
    for action in ["relocate", "replay", "append", "queue-and-select", "clear"] {
        let mut session = ClientSession::default();
        session.apply_hello_json(r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5","features":{"sharedPlaylists":true,"sorottePlaylistEditBase":true}}}"#).unwrap();
        session.apply_message_json(r#"{"Set":{"playlistChange":{"files":["before","same","same"],"sorottePlaylistEpoch":7}}}"#).unwrap();
        session
            .apply_message_json(r#"{"Set":{"playlistIndex":{"index":1,"sorottePlaylistEpoch":7}}}"#)
            .unwrap();
        let actions = match action {
            "append" | "queue-and-select" => session.runtime_actions_for_local_playlist_queue(
                "next".into(),
                action == "queue-and-select",
            ),
            "clear" => session.runtime_actions_for_local_playlist_replace(vec![], None),
            _ => session.runtime_actions_for_local_playlist_delete(i64::from(action == "replay")),
        };
        let intent = match action {
            "replay" => PlaylistEditIntent::Replay,
            "append" => PlaylistEditIntent::Append,
            _ => PlaylistEditIntent::Replace,
        };
        let direct = session.direct_commands_with_intent(&actions, intent);
        let mut effects = RecordingRuntimeControl::default();
        assert!(
            session
                .send_playlist_edit(&actions, &mut effects, intent)
                .unwrap()
        );
        assert_eq!(
            effects.playlist_index_updates.len(),
            usize::from(matches!(action, "relocate" | "replay" | "queue-and-select"))
        );
        let mut runtime = ClientRuntime::new(
            session,
            RecordingPlayer::default(),
            QueuedRuntimeControl::default(),
        );
        let changed = match action {
            "append" | "queue-and-select" => {
                runtime.run_queue_playlist_item("next", action == "queue-and-select")
            }
            "clear" => runtime.run_replace_playlist(vec![], None),
            _ => runtime.run_delete_playlist_index(i64::from(action == "replay")),
        };
        assert!(changed.unwrap());
        assert_eq!(direct.len(), 1);
        assert_eq!(
            runtime
                .control()
                .outbound_messages()
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            direct
        );
        let msg = serde_json::to_value(&direct[0]).unwrap();
        let base = &msg["Set"]["playlistChange"]["sorottePlaylistEditBase"];
        assert_eq!(base["index"], 1);
        assert_eq!(base["epoch"], 7);
        assert_eq!(base["replay"], action == "replay");
        assert_eq!(
            base["appendFrom"].as_u64(),
            (action == "append").then_some(3)
        );
        // Rejection restores the canonical list even after an optimistic delete.
        let session = runtime.session_mut_for_test();
        session.apply_message_json(r#"{"Set":{"playlistChange":{"files":["before","same","same"],"user":"room1","sorottePlaylistEpoch":8,"sorottePlaylistRejected":"stale"}}}"#).unwrap();
        session
            .apply_message_json(
                r#"{"Set":{"playlistIndex":{"index":2,"user":"room1","sorottePlaylistEpoch":8}}}"#,
            )
            .unwrap();
        assert_eq!(session.current_room_playlist().unwrap().index, Some(2));
        assert_eq!(
            session.current_room_playlist().unwrap().files,
            ["before", "same", "same"]
        );
    }
}

#[test]
fn rejected_plans_and_native_projections_preserve_only_confirmed_undo_history() {
    for (optimistic, guarded) in [(false, false), (false, true), (true, true)] {
        for undo in [false, true] {
            let mut session = ClientSession::default();
            let hello = serde_json::json!({"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5",
                "features":{"sharedPlaylists":true,"sorottePlaylistEditBase":guarded}}});
            session.apply_hello_json(&hello.to_string()).unwrap();
            let snapshot = |session: &mut ClientSession, files: &[&str], index, epoch| {
                let frame = serde_json::json!({"Set":{"playlistChange":{"files":files,"user":"bob","sorottePlaylistEpoch":epoch},
                    "playlistIndex":{"index":index,"sorottePlaylistEpoch":epoch}}});
                session.apply_message_json(&frame.to_string()).unwrap();
            };
            let base = ["One", "Two"];
            let accepted = ["One", "Two", "Spare"];
            snapshot(&mut session, &base, 0, 1);
            snapshot(&mut session, &accepted, 0, 2);
            // A sequence of stale snapshots with only the selection changed.
            for epoch in 3..=18 {
                let actions = if undo {
                    session.runtime_actions_for_local_playlist_undo()
                } else {
                    session.runtime_actions_for_local_playlist_delete(0)
                };
                assert!(!actions.is_empty());
                assert_eq!(session.model.playlist.undo_snapshots["room1"], base);
                if optimistic {
                    session.apply_local_playlist_runtime_actions(&actions);
                }
                snapshot(&mut session, &accepted, epoch % 2, epoch);
                assert!(session.can_undo_playlist_change());
                assert_eq!(session.model.playlist.undo_snapshots["room1"], base);
            }
            let actions = session.runtime_actions_for_local_playlist_undo();
            if optimistic {
                session.apply_local_playlist_runtime_actions(&actions);
            }
            snapshot(&mut session, &["One", "Two", "Spare", "Winner"], 1, 19);
            assert_eq!(session.model.playlist.undo_snapshots["room1"], accepted);
            let actions = session.runtime_actions_for_local_playlist_undo();
            if optimistic {
                session.apply_local_playlist_runtime_actions(&actions);
            }
            snapshot(&mut session, &accepted, 1, 20);
            assert_eq!(
                session.model.playlist.undo_snapshots["room1"],
                ["One", "Two", "Spare", "Winner"]
            );
        }
    }
}
