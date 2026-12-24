use super::*;

fn controller_auth_payloads(
    directed_lines: &[DirectedOutboundLine],
) -> Vec<(String, String, bool)> {
    directed_lines
        .iter()
        .filter_map(|line| {
            let message = decode_message_line(&line.line).ok()?;
            let ProtocolMessage::Set(payload) = message else {
                return None;
            };
            let auth = payload.set.controller_auth?;
            Some((
                line.client_id.clone(),
                auth.room?,
                auth.success.unwrap_or(false),
            ))
        })
        .collect()
}

fn playlist_change_payloads(
    directed_lines: &[DirectedOutboundLine],
) -> Vec<(String, PlaylistChangePayload)> {
    directed_lines
        .iter()
        .filter_map(|line| {
            let message = decode_message_line(&line.line).ok()?;
            let ProtocolMessage::Set(payload) = message else {
                return None;
            };
            Some((line.client_id.clone(), payload.set.playlist_change?))
        })
        .collect()
}

fn playlist_index_payloads(
    directed_lines: &[DirectedOutboundLine],
) -> Vec<(String, PlaylistIndexPayload)> {
    directed_lines
        .iter()
        .filter_map(|line| {
            let message = decode_message_line(&line.line).ok()?;
            let ProtocolMessage::Set(payload) = message else {
                return None;
            };
            Some((line.client_id.clone(), payload.set.playlist_index?))
        })
        .collect()
}

fn playback_lifecycle_hello(username: &str) -> String {
    format!(
        r#"{{"Hello":{{"username":"{username}","room":{{"name":"room1"}},"version":"1.7.5","features":{{"sorottePlaybackBarrierV1":true}}}}}}"#
    )
}

#[test]
fn simultaneous_natural_eof_compare_and_set_commits_one_selection_generation() {
    let mut runtime = ServerRuntime::default();
    for (client_id, username) in [
        ("observer", "observer"),
        ("client-1", "alice"),
        ("client-2", "bob"),
        ("client-3", "carol"),
    ] {
        runtime
            .handle_line(
                client_id,
                &format!(
                    r#"{{"Hello":{{"username":"{username}","room":{{"name":"room1"}},"version":"1.7.5"}}}}"#
                ),
            )
            .expect("participant hello should establish a session");
    }
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv"]}}}"#,
        )
        .expect("playlist should be accepted");
    runtime
        .handle_line_fanout("client-1", r#"{"Set":{"playlistIndex":{"index":0}}}"#)
        .expect("initial selection should be accepted");
    assert_eq!(runtime.room_playlist_state("room1").epoch, 2);

    let guarded_advance = r#"{"Set":{"playlistIndex":{"index":1,"sorotteExpectedPlaylistIndex":0,"sorotteExpectedPlaylistEpoch":2}}}"#;
    let winner = runtime
        .handle_line_fanout("client-1", guarded_advance)
        .expect("first EOF transition should be accepted");
    let loser_one = runtime
        .handle_line_fanout("client-2", guarded_advance)
        .expect("second EOF transition should be consumed");
    let loser_two = runtime
        .handle_line_fanout("client-3", guarded_advance)
        .expect("third EOF transition should be consumed");

    let winner_payloads = playlist_index_payloads(&winner);
    assert_eq!(
        winner_payloads.len(),
        4,
        "one accepted transition must fan out once"
    );
    assert!(winner_payloads.iter().all(|(_, payload)| {
        payload.index_value() == Some(1)
            && payload.playlist_epoch() == Some(3)
            && !payload.has_expected_playlist_state()
    }));
    assert!(
        loser_one.is_empty(),
        "a stale contender must not create a correction echo"
    );
    assert!(
        loser_two.is_empty(),
        "a stale contender must not create a correction echo"
    );
    assert_eq!(runtime.room_playlist_state("room1").index, Some(1));
    assert_eq!(runtime.room_playlist_state("room1").epoch, 3);

    let replay = runtime
        .handle_line_fanout("client-2", r#"{"Set":{"playlistIndex":{"index":1}}}"#)
        .expect("ordinary same-row replay should remain accepted");
    let replay_payloads = playlist_index_payloads(&replay);
    assert_eq!(replay_payloads.len(), 4);
    assert!(replay_payloads.iter().all(|(_, payload)| {
        payload.index_value() == Some(1) && payload.playlist_epoch() == Some(4)
    }));
    assert_eq!(runtime.room_playlist_state("room1").epoch, 4);
}

#[test]
fn direct_selection_atomically_retires_an_already_paused_predecessor_position() {
    let mut runtime = ServerRuntime::default();
    for (client_id, username) in [("client-1", "alice"), ("client-2", "bob")] {
        let hello_line = if client_id == "client-1" {
            playback_lifecycle_hello(username)
        } else {
            format!(
                r#"{{"Hello":{{"username":"{username}","room":{{"name":"room1"}},"version":"1.7.5"}}}}"#
            )
        };
        let hello = runtime
            .handle_line_fanout(client_id, &hello_line)
            .expect("participant hello should establish a session");
        acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&hello));
    }
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv"]}}}"#,
        )
        .expect("playlist should be accepted");
    let positioned = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"playstate":{"position":7.0,"paused":true,"doSeek":true}}}"#,
        )
        .expect("predecessor position should become canonical");
    acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&positioned));
    assert_eq!(runtime.room_playback_state("room1").position, 7.0);
    assert!(runtime.room_playback_state("room1").paused);
    let predecessor_revision = runtime
        .transport_authority_revision_for_room("room1")
        .expect("the predecessor should have transport authority");

    let selection = runtime
        .handle_line_fanout("client-1", r#"{"Set":{"playlistIndex":{"index":0}}}"#)
        .expect("direct selection should be accepted");
    let selection_messages = decode_directed_lines(&selection);
    let successor_revision = runtime
        .transport_authority_revision_for_room("room1")
        .expect("the successor should have transport authority");
    assert!(successor_revision > predecessor_revision);
    assert_eq!(runtime.room_playback_state("room1").position, 0.0);
    assert!(runtime.room_playback_state("room1").paused);

    for client_id in ["client-1", "client-2"] {
        let recipient_messages: Vec<_> = selection_messages
            .iter()
            .filter(|(recipient, _)| recipient == client_id)
            .map(|(_, message)| message)
            .collect();
        let playlist_offset = recipient_messages
            .iter()
            .position(|message| {
                matches!(
                    message,
                    ProtocolMessage::Set(payload)
                        if payload.set.playlist_index.as_ref().is_some_and(|index| {
                            index.index_value() == Some(0)
                        })
                )
            })
            .expect("the successor selection should be fanned out");
        let state_offset = recipient_messages
            .iter()
            .position(|message| {
                matches!(
                    message,
                    ProtocolMessage::State(payload)
                        if payload.state.playstate.as_ref().is_some_and(|playstate| {
                            playstate.position == Some(0.0)
                                && playstate.paused == Some(true)
                        })
                )
            })
            .expect("the successor transport reset should be fanned out");
        assert!(playlist_offset < state_offset);
    }
}

#[test]
fn selected_entry_replacement_at_the_same_index_starts_fresh_transport_authority() {
    let mut runtime = ServerRuntime::default();
    for (client_id, username) in [("client-1", "alice"), ("client-2", "bob")] {
        let hello = runtime
            .handle_line_fanout(client_id, &playback_lifecycle_hello(username))
            .expect("participant hello should establish a session");
        acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&hello));
    }
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv"]}}}"#,
        )
        .expect("playlist should be accepted");
    let initial_selection = runtime
        .handle_line_fanout("client-1", r#"{"Set":{"playlistIndex":{"index":0}}}"#)
        .expect("initial selection should be accepted");
    acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&initial_selection));
    let positioned = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"playstate":{"position":7.0,"paused":true,"doSeek":true}}}"#,
        )
        .expect("predecessor position should become canonical");
    acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&positioned));
    let predecessor_revision = runtime
        .transport_authority_revision_for_room("room1")
        .expect("the predecessor should have transport authority");

    let replacement = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["replacement.mkv","episode2.mkv"]}}}"#,
        )
        .expect("selected entry replacement should be accepted");
    let replacement_messages = decode_directed_lines(&replacement);
    assert_eq!(runtime.room_playlist_state("room1").index, Some(0));
    assert_eq!(runtime.room_playback_state("room1").position, 0.0);
    assert!(runtime.room_playback_state("room1").paused);
    assert!(
        runtime
            .transport_authority_revision_for_room("room1")
            .expect("the replacement should have transport authority")
            > predecessor_revision
    );

    for client_id in ["client-1", "client-2"] {
        let recipient_messages: Vec<_> = replacement_messages
            .iter()
            .filter(|(recipient, _)| recipient == client_id)
            .map(|(_, message)| message)
            .collect();
        let playlist_offset = recipient_messages
            .iter()
            .position(|message| {
                matches!(message, ProtocolMessage::Set(payload) if payload.set.playlist_change.is_some())
            })
            .expect("replacement contents should be fanned out");
        let index_offset = recipient_messages
            .iter()
            .position(|message| {
                matches!(
                    message,
                    ProtocolMessage::Set(payload)
                        if payload.set.playlist_index.as_ref().is_some_and(|index| {
                            index.index_value() == Some(0)
                        })
                )
            })
            .expect("the stable numeric row should be announced as a fresh selection");
        let state_offset = recipient_messages
            .iter()
            .position(|message| {
                matches!(
                    message,
                    ProtocolMessage::State(payload)
                        if payload.state.playstate.as_ref().is_some_and(|playstate| {
                            playstate.position == Some(0.0)
                                && playstate.paused == Some(true)
                                && playstate.set_by.as_deref() == Some("alice")
                        })
                )
            })
            .expect("fresh zero-position transport should follow the replacement selection");
        assert!(playlist_offset < index_offset);
        assert!(index_offset < state_offset);
    }
}

#[test]
fn lifecycle_same_row_replay_starts_fresh_transport_authority() {
    let mut runtime = ServerRuntime::default();
    for (client_id, username) in [("client-1", "alice"), ("client-2", "bob")] {
        let hello = runtime
            .handle_line_fanout(client_id, &playback_lifecycle_hello(username))
            .expect("participant hello should establish a lifecycle session");
        acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&hello));
    }
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv"]}}}"#,
        )
        .expect("playlist should be accepted");
    let initial_selection = runtime
        .handle_line_fanout("client-1", r#"{"Set":{"playlistIndex":{"index":0}}}"#)
        .expect("initial selection should be accepted");
    acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&initial_selection));

    let initial_revision = runtime
        .transport_authority_revision_for_room("room1")
        .expect("initial selection should establish transport authority");
    let positioned = runtime
        .handle_line_fanout(
            "client-1",
            &format!(
                r#"{{"State":{{"playstate":{{"position":7.0,"paused":true,"doSeek":true,"sorotteTransportRevision":{initial_revision}}}}}}}"#
            ),
        )
        .expect("predecessor position should become canonical");
    acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&positioned));
    let predecessor_revision = runtime
        .transport_authority_revision_for_room("room1")
        .expect("the predecessor should have transport authority");

    let replay = runtime
        .handle_line_fanout("client-2", r#"{"Set":{"playlistIndex":{"index":0}}}"#)
        .expect("same-row lifecycle replay should be accepted");
    let replay_messages = decode_directed_lines(&replay);
    let successor_revision = runtime
        .transport_authority_revision_for_room("room1")
        .expect("the replay should establish successor transport authority");
    assert!(successor_revision > predecessor_revision);
    assert_eq!(runtime.room_playback_state("room1").position, 0.0);
    assert!(runtime.room_playback_state("room1").paused);

    for client_id in ["client-1", "client-2"] {
        let recipient_messages: Vec<_> = replay_messages
            .iter()
            .filter(|(recipient, _)| recipient == client_id)
            .map(|(_, message)| message)
            .collect();
        let playlist_offset = recipient_messages
            .iter()
            .position(|message| {
                matches!(
                    message,
                    ProtocolMessage::Set(payload)
                        if payload.set.playlist_index.as_ref().is_some_and(|index| {
                            index.index_value() == Some(0)
                        })
                )
            })
            .expect("the replayed selection should be fanned out");
        let state_offset = recipient_messages
            .iter()
            .position(|message| {
                matches!(
                    message,
                    ProtocolMessage::State(payload)
                        if payload.state.playstate.as_ref().is_some_and(|playstate| {
                            playstate.position == Some(0.0)
                                && playstate.paused == Some(true)
                                && playstate.do_seek == Some(false)
                                && playstate.set_by.as_deref() == Some("bob")
                                && playstate.transport_revision().ok().flatten()
                                    == Some(successor_revision)
                        })
                )
            })
            .expect("successor transport must follow the replayed selection");
        assert!(playlist_offset < state_offset);
        let seeded = &runtime.client_playback_states[client_id];
        assert_eq!(seeded.position, Some(0.0));
        assert_eq!(seeded.transport_revision, Some(successor_revision));
    }
}

#[test]
fn guarded_natural_advance_retires_completed_media_transport_authority() {
    let mut runtime = ServerRuntime::default();
    for (client_id, username) in [("client-1", "alice"), ("client-2", "bob")] {
        let hello = runtime
            .handle_line_fanout(
                client_id,
                &format!(
                    r#"{{"Hello":{{"username":"{username}","room":{{"name":"room1"}},"version":"1.7.5"}}}}"#
                ),
            )
            .expect("participant hello should establish a session");
        acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&hello));
    }
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv"]}}}"#,
        )
        .expect("playlist should be accepted");
    let initial_selection = runtime
        .handle_line_fanout("client-1", r#"{"Set":{"playlistIndex":{"index":0}}}"#)
        .expect("initial selection should be accepted");
    acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&initial_selection));

    let initial_revision = runtime
        .transport_authority_revision_for_room("room1")
        .expect("the room should have transport authority");
    let playing = runtime
        .handle_line_fanout(
            "client-1",
            &format!(
                r#"{{"State":{{"playstate":{{"position":9.75,"paused":false,"doSeek":true,"sorotteTransportRevision":{initial_revision}}}}}}}"#
            ),
        )
        .expect("the first item should become canonical playing state");
    acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&playing));
    let completed_media_revision = runtime
        .transport_authority_revision_for_room("room1")
        .expect("the playing authority should be revisioned");
    assert!(!runtime.room_playback_state("room1").paused);
    assert_eq!(runtime.room_playback_state("room1").position, 9.75);

    let advance = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistIndex":{"index":1,"sorotteExpectedPlaylistIndex":0,"sorotteExpectedPlaylistEpoch":2}}}"#,
        )
        .expect("the guarded EOF transition should be accepted");
    let advance_messages = decode_directed_lines(&advance);
    let successor_revision = runtime
        .transport_authority_revision_for_room("room1")
        .expect("the successor item should have transport authority");
    assert!(successor_revision > completed_media_revision);
    let successor = runtime.room_playback_state("room1");
    assert_eq!(successor.position, 0.0);
    assert!(successor.paused);

    for client_id in ["client-1", "client-2"] {
        let recipient_messages: Vec<_> = advance_messages
            .iter()
            .filter(|(recipient, _)| recipient == client_id)
            .map(|(_, message)| message)
            .collect();
        let playlist_offset = recipient_messages
            .iter()
            .position(|message| {
                matches!(
                    message,
                    ProtocolMessage::Set(payload)
                        if payload.set.playlist_index.as_ref().is_some_and(|index| {
                            index.index_value() == Some(1)
                        })
                )
            })
            .expect("the successor selection should be fanned out");
        let state_offset = recipient_messages
            .iter()
            .position(|message| {
                matches!(
                    message,
                    ProtocolMessage::State(payload)
                        if payload.state.playstate.as_ref().is_some_and(|playstate| {
                            playstate.position == Some(0.0)
                                && playstate.paused == Some(true)
                                && playstate.do_seek == Some(false)
                                && playstate.transport_revision().ok().flatten()
                                    == Some(successor_revision)
                        })
                )
            })
            .expect("the successor transport reset should be fanned out");
        assert!(
            playlist_offset < state_offset,
            "each client must select the successor before applying its transport reset"
        );
        let seeded = &runtime.client_playback_states[client_id];
        assert_eq!(seeded.position, Some(0.0));
        assert_eq!(seeded.transport_revision, Some(successor_revision));
    }
    acknowledge_directed_state_counters(&mut runtime, &advance_messages);

    let delayed = runtime
        .handle_line_fanout(
            "client-2",
            &format!(
                r#"{{"State":{{"playstate":{{"position":9.9,"paused":false,"doSeek":false,"sorotteTransportRevision":{completed_media_revision}}}}}}}"#
            ),
        )
        .expect("a retired completed-media sample should receive correction");
    assert_eq!(runtime.room_playback_state("room1"), successor);
    assert!(
        decode_directed_lines(&delayed)
            .iter()
            .any(|(recipient, message)| {
                recipient == "client-2"
                    && matches!(
                        message,
                        ProtocolMessage::State(payload)
                            if payload.state.playstate.as_ref().is_some_and(|playstate| {
                                playstate.position == Some(0.0)
                                    && playstate.paused == Some(true)
                                    && playstate.transport_revision().ok().flatten()
                                        == Some(successor_revision)
                            })
                    )
            })
    );
}

#[test]
fn malformed_playlist_precondition_fails_closed_as_a_correction() {
    let mut runtime = ServerRuntime::default();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should establish a session");
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["a.mkv","b.mkv"]}}}"#,
        )
        .expect("playlist should be accepted");
    runtime
        .handle_line_fanout("client-1", r#"{"Set":{"playlistIndex":{"index":0}}}"#)
        .expect("initial selection should be accepted");

    for malformed in [
        r#"{"Set":{"playlistIndex":{"index":1,"sorotteExpectedPlaylistIndex":0}}}"#,
        r#"{"Set":{"playlistIndex":{"index":1,"sorotteExpectedPlaylistIndex":"zero","sorotteExpectedPlaylistEpoch":2}}}"#,
    ] {
        let correction = runtime
            .handle_line_fanout("client-1", malformed)
            .expect("malformed guard should receive canonical correction");
        let payloads = playlist_index_payloads(&correction);
        assert_eq!(payloads.len(), 1);
        assert_eq!(payloads[0].0, "client-1");
        assert_eq!(payloads[0].1.index_value(), Some(0));
        assert_eq!(payloads[0].1.playlist_epoch(), Some(2));
        assert_eq!(runtime.room_playlist_state("room1").index, Some(0));
        assert_eq!(runtime.room_playlist_state("room1").epoch, 2);
    }
}

#[test]
fn guarded_playlist_advance_rejects_aba_and_playlist_replacement() {
    let mut runtime = ServerRuntime::default();
    for (client_id, username) in [("client-1", "alice"), ("client-2", "bob")] {
        runtime
            .handle_line(
                client_id,
                &format!(
                    r#"{{"Hello":{{"username":"{username}","room":{{"name":"room1"}},"version":"1.7.5"}}}}"#
                ),
            )
            .expect("participant hello should establish a session");
    }
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["a.mkv","b.mkv"]}}}"#,
        )
        .expect("playlist should be accepted");
    runtime
        .handle_line_fanout("client-1", r#"{"Set":{"playlistIndex":{"index":0}}}"#)
        .expect("initial selection should be accepted");
    let stale_guard = r#"{"Set":{"playlistIndex":{"index":1,"sorotteExpectedPlaylistIndex":0,"sorotteExpectedPlaylistEpoch":2}}}"#;

    runtime
        .handle_line_fanout("client-2", r#"{"Set":{"playlistIndex":{"index":1}}}"#)
        .expect("peer should advance selection");
    runtime
        .handle_line_fanout("client-2", r#"{"Set":{"playlistIndex":{"index":0}}}"#)
        .expect("peer should return to the original numeric index");
    assert_eq!(runtime.room_playlist_state("room1").index, Some(0));
    assert_eq!(runtime.room_playlist_state("room1").epoch, 4);
    assert!(
        runtime
            .handle_line_fanout("client-1", stale_guard)
            .expect("ABA-stale request should be consumed")
            .is_empty()
    );
    assert_eq!(runtime.room_playlist_state("room1").index, Some(0));
    assert_eq!(runtime.room_playlist_state("room1").epoch, 4);

    runtime
        .handle_line_fanout(
            "client-2",
            r#"{"Set":{"playlistChange":{"files":["replacement-a.mkv","replacement-b.mkv"]}}}"#,
        )
        .expect("replacement playlist should be accepted");
    assert_eq!(runtime.room_playlist_state("room1").epoch, 5);
    assert!(
        runtime
            .handle_line_fanout(
                "client-1",
                r#"{"Set":{"playlistIndex":{"index":1,"sorotteExpectedPlaylistIndex":0,"sorotteExpectedPlaylistEpoch":4}}}"#,
            )
            .expect("playlist-replacement-stale request should be consumed")
            .is_empty()
    );
    assert_eq!(runtime.room_playlist_state("room1").index, Some(0));
    assert_eq!(runtime.room_playlist_state("room1").epoch, 5);
}

#[test]
fn playlist_join_snapshot_carries_one_coherent_canonical_epoch() {
    let mut runtime = ServerRuntime::default();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("alice hello should establish a session");
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["a.mkv","b.mkv"]}}}"#,
        )
        .expect("playlist should be accepted");
    runtime
        .handle_line_fanout("client-1", r#"{"Set":{"playlistIndex":{"index":0}}}"#)
        .expect("initial selection should be accepted");

    let join = runtime
        .handle_line_fanout(
            "client-2",
            r#"{"Hello":{"username":"bob","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("bob hello should receive a snapshot");
    let changes = playlist_change_payloads(&join);
    let indices = playlist_index_payloads(&join);
    assert!(changes.iter().any(|(client_id, payload)| {
        client_id == "client-2" && payload.playlist_epoch() == Some(2)
    }));
    assert!(indices.iter().any(|(client_id, payload)| {
        client_id == "client-2"
            && payload.index_value() == Some(0)
            && payload.playlist_epoch() == Some(2)
    }));
}

#[test]
fn empty_playlist_change_retires_selection_without_autoselecting_restore() {
    let mut runtime = ServerRuntime::default();
    for (client_id, username) in [("client-1", "alice"), ("client-2", "bob")] {
        runtime
            .handle_line(client_id, &playback_lifecycle_hello(username))
            .expect("participant hello should establish a session");
    }
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["a.mkv","b.mkv"]}}}"#,
        )
        .expect("playlist should be accepted");
    runtime
        .handle_line_fanout("client-1", r#"{"Set":{"playlistIndex":{"index":1}}}"#)
        .expect("initial selection should be accepted");

    let cleared = runtime
        .handle_line_fanout("client-1", r#"{"Set":{"playlistChange":{"files":[]}}}"#)
        .expect("empty playlist should be accepted");
    let decoded = decode_directed_lines(&cleared);
    assert_eq!(
        runtime.room_playlist_state("room1").files,
        Vec::<String>::new()
    );
    assert_eq!(runtime.room_playlist_state("room1").index, None);
    assert_eq!(runtime.room_playlist_state("room1").epoch, 3);
    assert_eq!(runtime.room_playback_state("room1").position, 0.0);
    assert!(runtime.room_playback_state("room1").paused);

    let changes = playlist_change_payloads(&cleared);
    let indices = playlist_index_payloads(&cleared);
    assert_eq!(changes.len(), 2);
    assert_eq!(indices.len(), 2);
    assert!(changes.iter().all(|(_, payload)| {
        payload.files.is_empty()
            && payload.user.as_deref() == Some("alice")
            && payload.playlist_epoch() == Some(3)
    }));
    assert!(indices.iter().all(|(_, payload)| {
        payload.index_value().is_none()
            && payload.user.as_deref() == Some("alice")
            && payload.playlist_epoch() == Some(3)
    }));
    for client_id in ["client-1", "client-2"] {
        let recipient: Vec<_> = decoded
            .iter()
            .filter(|(recipient, _)| recipient == client_id)
            .map(|(_, message)| message)
            .collect();
        assert!(matches!(
            recipient.as_slice(),
            [ProtocolMessage::Set(change), ProtocolMessage::Set(index), ProtocolMessage::State(state)]
                if change.set.playlist_change.is_some()
                    && index.set.playlist_index.as_ref().is_some_and(|payload| {
                        payload.index_value().is_none()
                    })
                    && state.state.playstate.as_ref().is_some_and(|playstate| {
                        playstate.position == Some(0.0) && playstate.paused == Some(true)
                    })
        ));
    }

    let restored = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["replacement.mkv"]}}}"#,
        )
        .expect("replacement contents should be accepted");
    assert_eq!(runtime.room_playlist_state("room1").index, None);
    assert_eq!(runtime.room_playlist_state("room1").epoch, 4);
    assert!(
        playlist_index_payloads(&restored).is_empty(),
        "non-empty contents must not silently select a row"
    );
}

#[test]
fn room_change_fanout_emits_global_room_update_and_playlist_snapshot() {
    let mut runtime = ServerRuntime::default();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"bob","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("bob hello should establish session");
    runtime
        .handle_line(
            "client-3",
            r#"{"Hello":{"username":"carol","room":{"name":"room2"},"version":"1.2.255"}}"#,
        )
        .expect("carol hello should establish session");

    let directed_lines = runtime
        .handle_line_fanout("client-1", r#"{"Set":{"room":{"name":"room2"}}}"#)
        .expect("room change should fan out");
    let directed_messages = decode_directed_lines(&directed_lines);

    assert!(
        has_user_room_update(&directed_messages, "client-1", "alice", "room2"),
        "sender should receive global user room update"
    );
    assert!(
        has_user_room_update(&directed_messages, "client-2", "alice", "room2"),
        "old-room peer should receive global user room update"
    );
    assert!(
        has_user_room_update(&directed_messages, "client-3", "alice", "room2"),
        "new-room peer should receive global user room update"
    );
    assert!(
        has_playlist_snapshot(&directed_messages, "client-1", &[]),
        "moved user should receive playlist snapshot after room switch"
    );
    assert!(
        !has_playlist_snapshot(&directed_messages, "client-3", &[]),
        "destination room peers should not receive direct playlist snapshot for mover"
    );
    assert!(
        has_room_sync_state_update(&directed_messages, "client-1", true),
        "moved user should receive seek room sync state update"
    );
}

#[test]
fn controller_auth_grants_requested_room_when_current_room_differs() {
    let controlled_room_name = controlled_room_name_for_test("target", "AB-123-456");
    let mut runtime = server_runtime_with_default_controlled_room_salt_for_test();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"lobby"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            &format!(
                r#"{{"Hello":{{"username":"bob","room":{{"name":"{controlled_room_name}"}},"version":"1.2.255"}}}}"#
            ),
        )
        .expect("bob hello should establish session");

    let directed_lines = runtime
        .handle_line_fanout(
            "client-1",
            &format!(
                r#"{{"Set":{{"controllerAuth":{{"room":"{controlled_room_name}","password":"AB-123-456"}}}}}}"#
            ),
        )
        .expect("alice auth should succeed for requested room");

    assert!(runtime.user_is_room_controller("alice", &controlled_room_name));
    assert!(
        !runtime.user_is_room_controller("alice", "lobby"),
        "auth should not be granted for the sender's current room"
    );
    assert_eq!(
        controller_auth_payloads(&directed_lines),
        vec![("client-2".to_owned(), controlled_room_name, true)]
    );
}

#[test]
fn controller_auth_omitted_room_uses_current_room() {
    let controlled_room_name = controlled_room_name_for_test("room1", "AB-123-456");
    let mut runtime = server_runtime_with_default_controlled_room_salt_for_test();
    for (client_id, username) in [("client-1", "alice"), ("client-2", "bob")] {
        runtime
            .handle_line(
                client_id,
                &format!(
                    r#"{{"Hello":{{"username":"{username}","room":{{"name":"{controlled_room_name}"}},"version":"1.2.255"}}}}"#
                ),
            )
            .expect("hello should establish session");
    }

    let directed_lines = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"controllerAuth":{"password":"AB-123-456"}}}"#,
        )
        .expect("alice auth should use current room");

    assert!(runtime.user_is_room_controller("alice", &controlled_room_name));
    assert_eq!(
        controller_auth_payloads(&directed_lines),
        vec![
            ("client-1".to_owned(), controlled_room_name.clone(), true),
            ("client-2".to_owned(), controlled_room_name, true),
        ]
    );
}

#[test]
fn controller_auth_status_reports_requested_room() {
    let controlled_room_name = controlled_room_name_for_test("target", "AB-123-456");
    let mut runtime = server_runtime_with_default_controlled_room_salt_for_test();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"lobby"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            &format!(
                r#"{{"Hello":{{"username":"bob","room":{{"name":"{controlled_room_name}"}},"version":"1.2.255"}}}}"#
            ),
        )
        .expect("bob hello should establish session");

    let directed_lines = runtime
        .handle_line_fanout(
            "client-1",
            &format!(
                r#"{{"Set":{{"controllerAuth":{{"room":"{controlled_room_name}","password":"AB-123-456"}}}}}}"#
            ),
        )
        .expect("alice auth should succeed for requested room");

    let auth_payloads = controller_auth_payloads(&directed_lines);
    assert!(
        !auth_payloads.is_empty(),
        "controllerAuth status should fan out to requested room peers"
    );
    assert!(
        auth_payloads
            .iter()
            .all(|(_, room, success)| room == &controlled_room_name && *success),
        "controllerAuth status should report the requested room"
    );
}

#[test]
fn controller_auth_on_uncontrolled_room_returns_new_controlled_room_to_sender() {
    let mut runtime = server_runtime_with_default_controlled_room_salt_for_test();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");

    let directed_lines = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"controllerAuth":{"room":"room1","password":"AB-123-456"}}}"#,
        )
        .expect("controller auth on uncontrolled room should respond");
    assert_eq!(directed_lines.len(), 1);
    assert_eq!(directed_lines[0].client_id, "client-1");

    let message = decode_message_line(&directed_lines[0].line)
        .expect("new controlled room line should decode");
    let expected_room_name = controlled_room_name_for_test("room1", "AB-123-456");
    match message {
        ProtocolMessage::Set(payload) => {
            let new_room = payload
                .set
                .new_controlled_room
                .as_ref()
                .expect("newControlledRoom payload should be present");
            assert_eq!(
                new_room
                    .password
                    .as_ref()
                    .map(|password| password.expose_secret()),
                Some("AB-123-456")
            );
            assert_eq!(
                new_room.room_name.as_deref(),
                Some(expected_room_name.as_str())
            );
        }
        other => panic!("expected set response, got {}", other.kind()),
    }
}

#[test]
fn controller_auth_respects_runtime_configured_room_password_salt() {
    let mut runtime = ServerRuntime::with_room_password_salt("custom-salt");
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");

    let directed_lines = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"controllerAuth":{"room":"room1","password":"AB-123-456"}}}"#,
        )
        .expect("controller auth on uncontrolled room should respond");
    assert_eq!(directed_lines.len(), 1);
    assert_eq!(directed_lines[0].client_id, "client-1");

    let message = decode_message_line(&directed_lines[0].line)
        .expect("new controlled room line should decode");
    let expected_room_name =
        controlled_room_name_for_salt_test("room1", "AB-123-456", "custom-salt");
    let default_room_name = controlled_room_name_for_test("room1", "AB-123-456");
    match message {
        ProtocolMessage::Set(payload) => {
            let new_room = payload
                .set
                .new_controlled_room
                .as_ref()
                .expect("newControlledRoom payload should be present");
            assert_eq!(
                new_room.room_name.as_deref(),
                Some(expected_room_name.as_str())
            );
            assert_ne!(
                new_room.room_name.as_deref(),
                Some(default_room_name.as_str())
            );
        }
        other => panic!("expected set response, got {}", other.kind()),
    }
}

#[test]
fn controlled_room_playlist_updates_require_controller_auth() {
    let controlled_room_name = controlled_room_name_for_test("room1", "AB-123-456");
    let mut runtime = server_runtime_with_default_controlled_room_salt_for_test();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"bob","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("bob hello should establish session");
    runtime
        .handle_line_fanout(
            "client-1",
            &format!(r#"{{"Set":{{"room":{{"name":"{controlled_room_name}"}}}}}}"#),
        )
        .expect("alice room switch should succeed");
    runtime
        .handle_line_fanout(
            "client-2",
            &format!(r#"{{"Set":{{"room":{{"name":"{controlled_room_name}"}}}}}}"#),
        )
        .expect("bob room switch should succeed");

    let bob_change_attempt = runtime
        .handle_line_fanout(
            "client-2",
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv"]}}}"#,
        )
        .expect("bob playlist change attempt should respond");
    assert_eq!(bob_change_attempt.len(), 2);
    assert!(
        bob_change_attempt
            .iter()
            .all(|line| line.client_id == "client-2"),
        "non-controller correction should be directed only to sender"
    );
    let bob_messages: Vec<_> = bob_change_attempt
        .iter()
        .map(|line| decode_message_line(&line.line).expect("line should decode"))
        .collect();
    assert!(
        bob_messages.iter().any(|message| match message {
            ProtocolMessage::Set(payload) =>
                payload
                    .set
                    .playlist_change
                    .as_ref()
                    .is_some_and(|playlist| {
                        playlist.files.is_empty()
                            && playlist.user.as_deref() == Some(controlled_room_name.as_str())
                    },),
            _ => false,
        }),
        "non-controller should receive playlistChange correction for room state"
    );
    assert!(
        bob_messages.iter().any(|message| match message {
            ProtocolMessage::Set(payload) =>
                payload
                    .set
                    .playlist_index
                    .as_ref()
                    .is_some_and(|playlist_index| {
                        playlist_index.index_value().is_none()
                            && playlist_index.user.as_deref() == Some(controlled_room_name.as_str())
                    }),
            _ => false,
        }),
        "non-controller should receive playlistIndex correction for room state"
    );
    let alice_auth = runtime
        .handle_line_fanout(
            "client-1",
            &format!(
                r#"{{"Set":{{"controllerAuth":{{"room":"{controlled_room_name}","password":"AB-123-456"}}}}}}"#
            ),
        )
        .expect("alice auth should succeed");
    assert!(
        alice_auth.iter().any(|line| {
            decode_message_line(&line.line)
                .ok()
                .is_some_and(|message| match message {
                    ProtocolMessage::Set(payload) => payload
                        .set
                        .controller_auth
                        .as_ref()
                        .is_some_and(|auth| auth.success == Some(true)),
                    _ => false,
                })
        }),
        "controller auth success should be broadcast"
    );

    let alice_change = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv"]}}}"#,
        )
        .expect("alice playlist change should succeed as controller");
    assert!(
        alice_change.iter().any(|line| line.client_id == "client-1")
            && alice_change.iter().any(|line| line.client_id == "client-2"),
        "controller playlist change should fan out to room peers"
    );
}

#[test]
fn plex_playlist_sidecar_is_sent_only_to_opted_in_sorotte_clients() {
    let mut runtime = ServerRuntime::default();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5","features":{"sorottePlexPlaylistUris":true}}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"python","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("python hello should establish session");

    let plex_uri =
        "plex://server/metadata/14452?title=Episode%2011&file=Episode%2011%20%5B1080p%5D.mkv";
    let directed_lines = runtime
        .handle_line_fanout(
            "client-1",
            &format!(
                r#"{{"Set":{{"playlistChange":{{"files":["Episode 11 [1080p].mkv"],"sorottePlexPlaylistUris":["{plex_uri}"]}}}}}}"#
            ),
        )
        .expect("playlist sidecar update should fan out");

    let payloads = playlist_change_payloads(&directed_lines);
    let alice_payload = payloads
        .iter()
        .find(|(client_id, _)| client_id == "client-1")
        .map(|(_, payload)| payload)
        .expect("alice should receive playlist update");
    let python_payload = payloads
        .iter()
        .find(|(client_id, _)| client_id == "client-2")
        .map(|(_, payload)| payload)
        .expect("python client should receive playlist update");

    assert_eq!(
        alice_payload.files,
        vec!["Episode 11 [1080p].mkv".to_owned()]
    );
    assert_eq!(
        alice_payload.extra.get("sorottePlexPlaylistUris"),
        Some(&json!([plex_uri]))
    );
    assert_eq!(
        python_payload.files,
        vec!["Episode 11 [1080p].mkv".to_owned()]
    );
    assert!(!python_payload.extra.contains_key("sorottePlexPlaylistUris"));

    let late_join_lines = runtime
        .handle_line_fanout(
            "client-3",
            r#"{"Hello":{"username":"carol","room":{"name":"room1"},"version":"1.7.5","features":{"sorottePlexPlaylistUris":true}}}"#,
        )
        .expect("late Sorotte hello should receive room snapshot");
    let late_payload = playlist_change_payloads(&late_join_lines)
        .into_iter()
        .find(|(client_id, _)| client_id == "client-3")
        .map(|(_, payload)| payload)
        .expect("late Sorotte client should receive playlist snapshot");
    assert_eq!(
        late_payload.files,
        vec!["Episode 11 [1080p].mkv".to_owned()]
    );
    assert_eq!(
        late_payload.extra.get("sorottePlexPlaylistUris"),
        Some(&json!([plex_uri]))
    );
}

#[test]
fn invalid_playlist_change_is_rejected_with_current_room_playlist_correction() {
    let mut runtime = ServerRuntime::default();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");

    let files: Vec<String> = (0..=DEFAULT_PLAYLIST_MAX_ITEMS)
        .map(|index| format!("episode-{index}.mkv"))
        .collect();
    let messages = runtime
        .handle_protocol_message_fanout(
            "client-1",
            ProtocolMessage::set(
                SetPayload::new().with_playlist_change(PlaylistChangePayload::new(files)),
            ),
        )
        .expect("invalid playlist should be rejected with correction");

    assert_eq!(
        runtime.room_playlist_state("room1").files,
        Vec::<String>::new(),
        "invalid playlist should not replace room playlist state"
    );
    assert!(
        messages.iter().any(|message| {
            message.client_id == "client-1"
                && matches!(
                    &message.message,
                    ProtocolMessage::Set(payload)
                        if payload.set.playlist_change.as_ref().is_some_and(|playlist| {
                            playlist.files.is_empty()
                                && playlist.user.as_deref() == Some("room1")
                        })
                )
        }),
        "sender should receive current playlist correction"
    );
}

#[test]
fn non_controller_playlist_index_update_receives_current_index_correction() {
    let controlled_room_name = controlled_room_name_for_test("room1", "AB-123-456");
    let mut runtime = server_runtime_with_default_controlled_room_salt_for_test();
    for (client_id, username) in [("client-1", "alice"), ("client-2", "bob")] {
        let hello = format!(
            r#"{{"Hello":{{"username":"{username}","room":{{"name":"{controlled_room_name}"}},"version":"1.2.255"}}}}"#
        );
        runtime
            .handle_line(client_id, &hello)
            .expect("hello should establish session");
    }
    runtime
        .handle_line_fanout(
            "client-1",
            &format!(
                r#"{{"Set":{{"controllerAuth":{{"room":"{controlled_room_name}","password":"AB-123-456"}}}}}}"#
            ),
        )
        .expect("alice auth should succeed");
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["episode1.mkv","episode2.mkv"]}}}"#,
        )
        .expect("controller playlist change should succeed");
    runtime
        .handle_line_fanout("client-1", r#"{"Set":{"playlistIndex":{"index":1}}}"#)
        .expect("controller playlist index should succeed");

    let bob_index_attempt = runtime
        .handle_line_fanout("client-2", r#"{"Set":{"playlistIndex":{"index":0}}}"#)
        .expect("non-controller playlist index attempt should respond");
    let bob_messages = decode_directed_lines(&bob_index_attempt);

    assert!(
        bob_messages.iter().any(|(client_id, message)| {
            client_id == "client-2"
                && matches!(
                    message,
                    ProtocolMessage::Set(payload)
                        if payload.set.playlist_index.as_ref().is_some_and(|playlist_index| {
                            playlist_index.index == 1
                                && playlist_index.user.as_deref()
                                    == Some(controlled_room_name.as_str())
                        })
                )
        }),
        "non-controller should receive current playlistIndex correction"
    );
}

#[test]
fn playlist_index_rejects_negative_and_out_of_range_values() {
    let mut runtime = ServerRuntime::default();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .expect("hello should establish session");
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["a.mkv","b.mkv"]}}}"#,
        )
        .expect("playlist should be accepted");
    assert_eq!(
        runtime.room_playlist_state("room1").index,
        None,
        "playlistChange must not synthesize the separate playlistIndex operation"
    );
    runtime
        .handle_line_fanout("client-1", r#"{"Set":{"playlistIndex":{"index":1}}}"#)
        .expect("valid index should be accepted");

    for invalid_index in [-1_i64, 2, i64::MAX] {
        let correction = runtime
            .handle_line_fanout(
                "client-1",
                &format!(r#"{{"Set":{{"playlistIndex":{{"index":{invalid_index}}}}}}}"#),
            )
            .expect("invalid index should receive a correction");
        assert_eq!(runtime.room_playlist_state("room1").index, Some(1));
        assert!(has_playlist_index_snapshot(
            &decode_directed_lines(&correction),
            "client-1",
            1
        ));
    }

    let null_correction = runtime
        .handle_line_fanout("client-1", r#"{"Set":{"playlistIndex":{"index":null}}}"#)
        .expect("a null index for a nonempty playlist should receive a correction");
    assert_eq!(runtime.room_playlist_state("room1").index, Some(1));
    assert!(has_playlist_index_snapshot(
        &decode_directed_lines(&null_correction),
        "client-1",
        1
    ));
}

#[test]
fn playlist_replacement_retires_an_explicit_index_that_no_longer_names_an_entry() {
    let mut runtime = ServerRuntime::default();
    runtime
        .handle_line("client-1", &playback_lifecycle_hello("alice"))
        .expect("hello should establish session");
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["a.mkv","b.mkv","c.mkv"]}}}"#,
        )
        .expect("playlist should be accepted");
    runtime
        .handle_line_fanout("client-1", r#"{"Set":{"playlistIndex":{"index":2}}}"#)
        .expect("valid index should be accepted");

    let shortened = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"playlistChange":{"files":["replacement.mkv"]}}}"#,
        )
        .expect("shorter replacement should be accepted");
    assert_eq!(runtime.room_playlist_state("room1").index, None);
    assert!(
        decode_directed_lines(&shortened)
            .iter()
            .any(|(_, message)| matches!(
                message,
                ProtocolMessage::Set(payload)
                    if payload.set.playlist_index.as_ref().is_some_and(|index| {
                        index.index_value().is_none()
                    })
            )),
        "playlist replacement must retire the now-invalid selection"
    );

    let cleared = runtime
        .handle_line_fanout("client-1", r#"{"Set":{"playlistChange":{"files":[]}}}"#)
        .expect("playlist clear should be accepted");
    assert_eq!(runtime.room_playlist_state("room1").index, None);
    assert!(
        decode_directed_lines(&cleared)
            .iter()
            .all(|(_, message)| !matches!(
                message,
                ProtocolMessage::Set(payload) if payload.set.playlist_index.is_some()
            )),
        "an already-retired selection must not synthesize another playlistIndex(null)"
    );
}

fn completion_room() -> ServerRuntime {
    let mut runtime = ServerRuntime::default();
    for name in ["alice", "bob"] {
        let hello = serde_json::json!({"Hello":{"username":name, "room":{"name":"room1"},
            "version":"1.7.5","features":{"sharedPlaylists":true,"sorotteReadinessV2":true,"sorottePlaybackBarrierV1":true}}});
        let lines = runtime
            .handle_line_fanout(name, &hello.to_string())
            .unwrap();
        acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&lines));
    }
    let initial = runtime.handle_line_fanout("alice",
        r#"{"Set":{"playlistChange":{"files":["one","one","three"]},"playlistIndex":{"index":0}}}"#).unwrap();
    acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&initial));
    runtime.room_playback_state_mut("room1").paused = false;
    runtime
}

fn completion_request(runtime: &ServerRuntime, name: &str) -> serde_json::Value {
    let playlist = runtime.room_playlist_state("room1");
    serde_json::json!({"Set":{"playlistIndex":{"index":1,"sorotteExpectedPlaylistIndex":playlist.index,
        "sorotteExpectedPlaylistEpoch":playlist.epoch,"sorottePlaylistCompletion":{
            "room":"room1","membershipEpoch":runtime.readiness_record("room1",name).unwrap().membership_epoch,
            "transportRevision":runtime.transport_authority_revision_for_room("room1").unwrap()}}}})
}

#[test]
fn completion_requires_membership_and_playing_revision_and_commits_once() {
    let mut runtime = completion_room();
    let alice = completion_request(&runtime, "alice");
    let bob = completion_request(&runtime, "bob");
    let epoch = runtime.room_playlist_state("room1").epoch;
    for (key, value) in [
        ("room", serde_json::json!("other")),
        ("membershipEpoch", serde_json::json!(null)),
        ("transportRevision", serde_json::json!(0)),
        ("transportRevision", serde_json::json!(99)),
    ] {
        let mut stale = alice.clone();
        stale["Set"]["playlistIndex"]["sorottePlaylistCompletion"][key] = value;
        let correction = runtime
            .handle_line_fanout("alice", &stale.to_string())
            .unwrap();
        assert_eq!(
            playlist_index_payloads(&correction)[0].1.index_value(),
            Some(0)
        );
        assert_eq!(
            playlist_change_payloads(&correction)[0].1.playlist_epoch(),
            Some(epoch)
        );
        assert!(correction.iter().all(|line| line.client_id == "alice"));
        assert!(
            correction
                .iter()
                .any(|line| line.line.contains("sorotteTransportRevision"))
        );
        assert!(
            correction
                .iter()
                .all(|line| !line.line.contains("sorotteCompletionRetry"))
        );
    }
    for invalid in [
        serde_json::json!(false),
        serde_json::json!({"room":"room1"}),
    ] {
        let mut malformed = alice.clone();
        malformed["Set"]["playlistIndex"]["sorottePlaylistCompletion"] = invalid;
        runtime
            .handle_line_fanout("alice", &malformed.to_string())
            .unwrap();
        assert_eq!(runtime.room_playlist_state("room1").epoch, epoch);
    }
    runtime.room_playback_state_mut("room1").paused = true;
    runtime
        .handle_line_fanout("alice", &alice.to_string())
        .unwrap();
    runtime.room_playback_state_mut("room1").paused = false;
    runtime
        .handle_line_fanout("alice", &bob.to_string())
        .unwrap();
    assert_eq!(runtime.room_playlist_state("room1").epoch, epoch);
    let winner = runtime
        .handle_line_fanout("alice", &alice.to_string())
        .unwrap();
    assert_eq!(playlist_index_payloads(&winner).len(), 2);
    let loser = runtime.handle_line_fanout("bob", &bob.to_string()).unwrap();
    assert_eq!(playlist_index_payloads(&loser).len(), 1);
    assert_eq!(runtime.room_playlist_state("room1").index, Some(1));
    assert_eq!(runtime.room_playlist_state("room1").epoch, epoch + 1);
    assert!(
        loser
            .iter()
            .all(|line| !line.line.contains("sorotteCompletionRetry"))
    );
}

#[test]
fn only_continuous_list_edits_can_rearm_a_superseded_completion() {
    for intervening in ["none", "rewind", "replay", "replace", "duplicate"] {
        let mut runtime = completion_room();
        let request = completion_request(&runtime, "bob").to_string();
        match intervening {
            "none" => (),
            "rewind" => runtime.advance_transport_authority_revision("room1"),
            "replay" | "duplicate" => {
                let row = i64::from(intervening == "duplicate");
                runtime
                    .handle_line_fanout(
                        "alice",
                        &serde_json::json!({"Set":{"playlistIndex":{"index":row}}}).to_string(),
                    )
                    .unwrap();
            }
            _ => {
                runtime.handle_line_fanout("alice", r#"{"Set":{"playlistChange":{"files":["other","one","three"]},"playlistIndex":{"index":0}}}"#).unwrap();
            }
        }
        runtime.room_playback_state_mut("room1").paused = false;
        for tail in ["four", "five"] {
            let mut playlist = runtime.room_playlist_state("room1");
            playlist.files[2] = tail.into();
            runtime
                .handle_line_fanout(
                    "alice",
                    &serde_json::json!({"Set":{"playlistChange":{"files":playlist.files},
                "playlistIndex":{"index":playlist.index}}})
                    .to_string(),
                )
                .unwrap();
        }
        let epoch = runtime.room_playlist_state("room1").epoch;
        let correction = runtime.handle_line_fanout("bob", &request).unwrap();
        assert_eq!(runtime.room_playlist_state("room1").epoch, epoch);
        assert_eq!(
            correction
                .iter()
                .any(|line| line.line.contains("sorotteCompletionRetry")),
            intervening == "none",
            "{intervening}"
        );
    }
}

#[test]
fn a_remote_start_is_delegated_once_without_changing_the_selector() {
    let mut runtime = completion_room();
    runtime.handle_line("clicker", r#"{"Hello":{"username":"clicker","room":{"name":"room1"},"version":"1.7.5","features":{"sharedPlaylists":true,"sorotteReadinessV2":true,"sorotteRemoteOnly":true}}}"#).unwrap();
    for (actor, input, expected) in [
        ("clicker", r#"{"Set":{"playlistIndex":{"index":1}}}"#, 1),
        (
            "clicker",
            r#"{"Set":{"playlistChange":{"files":["three"]},"playlistIndex":{"index":0}}}"#,
            1,
        ),
        ("alice", r#"{"Set":{"playlistIndex":{"index":0}}}"#, 0),
    ] {
        let fanout = runtime.handle_line_fanout(actor, input).unwrap();
        let indices = playlist_index_payloads(&fanout);
        assert_eq!(indices.len(), 3);
        assert!(
            indices
                .iter()
                .all(|(_, p)| p.user.as_deref() == Some(actor))
        );
        let delegates: Vec<_> = indices
            .iter()
            .filter(|(_, p)| p.extra.contains_key("sorotteDelegatedStart"))
            .collect();
        assert_eq!(delegates.len(), expected);
        assert!(delegates.iter().all(|(id, _)| id == "alice"));
    }
}

#[test]
fn a_scoped_start_cannot_overtake_play_or_be_reused_by_another_membership() {
    for intervening in [
        "none",
        "peer",
        "play",
        "seek",
        "replay",
        "rejoin",
        "edit",
        "renewed",
        "in_flight",
    ] {
        let mut runtime = completion_room();
        let selected = runtime
            .handle_line_fanout("alice", r#"{"Set":{"playlistIndex":{"index":2}}}"#)
            .unwrap();
        let indices = playlist_index_payloads(&selected);
        let grants: Vec<_> = indices
            .iter()
            .filter_map(|(id, p)| p.extra.get("sorottePlaylistStart").map(|start| (id, start)))
            .collect();
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0].0, "alice");
        let mut request = serde_json::json!({"Set":{"sorottePlaybackBarrierV1":{
            "playlistStart":grants[0].1,
            "prepare":{"mediaGeneration":0,"requestNonce":1,"loadIntent":"newPlayback",
                "logicalMediaId":"youtube:video","targetPosition":0.,"policy":"allEligible","timeoutMs":5000},
            "bufferingPolicy":{"mediaGeneration":0,"requestNonce":1,"policy":"pauseAnyEligible"}
        }}});
        let mut sender = "alice";
        match intervening {
            "peer" => sender = "bob",
            "play" => runtime.room_playback_state_mut("room1").paused = false,
            "seek" => runtime.room_playback_state_mut("room1").position = 16.,
            "replay" => runtime.advance_transport_authority_revision("room1"),
            "rejoin" => runtime.assign_room_join_order("alice"),
            "renewed" | "in_flight" => {
                let edit = runtime.handle_line_fanout("bob",
                    r#"{"Set":{"playlistChange":{"files":["one","one","three","four"]},"playlistIndex":{"index":2}}}"#).unwrap();
                let updates = playlist_change_payloads(&edit);
                let grants: Vec<_> = updates
                    .iter()
                    .filter_map(|(id, p)| {
                        p.extra.get("sorottePlaylistStart").map(|grant| (id, grant))
                    })
                    .collect();
                assert_eq!(grants.len(), 1);
                assert_eq!(grants[0].0, "alice");
                let old = &mut request["Set"]["sorottePlaybackBarrierV1"]["playlistStart"];
                assert_eq!(grants[0].1["membership"], old["membership"]);
                assert_ne!(grants[0].1["transportRevision"], old["transportRevision"]);
                if intervening == "renewed" {
                    *old = grants[0].1.clone();
                }
            }
            "edit" => {
                runtime.room_playlist_state_mut("room1").advance_epoch();
            }
            _ => {}
        }
        let before = runtime.room_playback_state_at("room1", runtime.current_time_seconds());
        runtime
            .handle_line_fanout(sender, &request.to_string())
            .unwrap();
        let valid = matches!(intervening, "none" | "in_flight" | "renewed");
        assert_eq!(
            runtime.room_playback_barriers.contains_key("room1"),
            valid,
            "{intervening}"
        );
        if valid {
            assert!(
                runtime.room_participant_status_scopes["room1"]
                    .pending_start
                    .is_none()
            );
        } else {
            assert!(!runtime.room_buffering_controls.contains_key("room1"));
            let after = runtime.room_playback_state_at("room1", runtime.current_time_seconds());
            assert_eq!(before.paused, after.paused);
            assert!(after.position >= before.position);
        }
    }
}

#[test]
fn terminal_state_requires_the_playing_occurrence_and_retries_only_list_edits() {
    for change in [
        "delete",
        "rewind",
        "pause",
        "malformed",
        "membership",
        "scope",
    ] {
        let mut runtime = completion_room();
        let mut scope = completion_request(&runtime, "bob")["Set"]["playlistIndex"]["sorottePlaylistCompletion"].clone();
        scope["index"] = 0.into();
        scope["playlistEpoch"] = runtime.room_playlist_state("room1").epoch.into();
        let mut request = serde_json::json!({"State":{"playstate":{
            "paused":true,"doSeek":false,"position":50.,"sorotteTransportRevision":scope["transportRevision"],
            "sorottePlaylistCompletion":scope
        }}});
        let end = &mut request["State"]["playstate"]["sorottePlaylistCompletion"];
        match change {
            "rewind" => runtime.advance_transport_authority_revision("room1"),
            "pause" => runtime.room_playback_state_mut("room1").paused = true,
            "malformed" => *end = true.into(),
            "membership" => end["membershipEpoch"] = serde_json::Value::Null,
            "scope" => end["transportRevision"] = 0.into(),
            _ => {}
        }
        runtime
            .handle_line_fanout(
                "alice",
                r#"{"Set":{"playlistChange":{"files":["one","one"]},"playlistIndex":{"index":0}}}"#,
            )
            .unwrap();
        let correction = runtime
            .handle_line_fanout("bob", &request.to_string())
            .unwrap();
        assert_eq!(
            correction
                .iter()
                .any(|line| line.line.contains("sorotteCompletionRetry")),
            change == "delete",
            "{change}"
        );
        assert_eq!(
            runtime
                .room_playback_state_at("room1", runtime.current_time_seconds())
                .paused,
            change == "pause"
        );
        assert!(!runtime.room_participant_status_scopes["room1"].terminal);
    }
}

#[test]
fn only_verified_terminal_pauses_are_replayed_to_a_late_remote() {
    use sorotte_protocol::{
        RecoveryStage, RoomPauseOwner, TechnicalBlockCause, TechnicalPlayability,
    };
    let mut runtime = completion_room();
    let last = runtime
        .handle_line_fanout("alice", r#"{"Set":{"playlistIndex":{"index":2}}}"#)
        .unwrap();
    acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&last));
    runtime.room_playback_state_mut("room1").paused = false;
    let playlist = runtime.room_playlist_state("room1");
    // The last technical sample still describes the preceding seek.
    // No user pause or separate EOF report has arrived.
    let room = runtime.room_readiness.get_mut("room1").unwrap();
    room.pause_owner = RoomPauseOwner::None;
    let alice = room.participants.get_mut("alice").unwrap();
    alice.pending_automatic_pause_owner = None;
    alice.record.technical_state = TechnicalPlayability::TemporarilyBlocked {
        media_generation: room.media_generation.unwrap_or_default(),
        cause: TechnicalBlockCause::Seeking,
        recovery: RecoveryStage::Waiting,
    };
    let proof = completion_request(&runtime, "alice");
    let mut scope = proof["Set"]["playlistIndex"]["sorottePlaylistCompletion"].clone();
    scope["index"] = serde_json::json!(playlist.index);
    scope["playlistEpoch"] = playlist.epoch.into();
    let state = serde_json::json!({"State":{"playstate":{
        "position":50., "paused":true, "doSeek":false, "sorotteTransportRevision":scope["transportRevision"],
        "sorottePlaylistCompletion":scope
    }}});
    let committed = runtime
        .handle_line_fanout("alice", &state.to_string())
        .unwrap();
    assert!(
        committed
            .iter()
            .any(|m| m.line.contains("sorottePlaylistEnded"))
    );
    assert!(runtime.room_participant_status_scopes["room1"].terminal);
    assert_eq!(
        runtime.room_readiness["room1"].pause_owner,
        RoomPauseOwner::EndOfPlaylist
    );
    acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&committed));
    // Claiming Pause at the same endpoint changes authority, not the
    // occurrence. A different viewer can do this again before replay.
    let end = runtime.room_participant_status_scopes["room1"].end_revision;
    for actor in ["bob", "alice"] {
        let before = runtime.room_participant_status_scopes["room1"];
        runtime.claim_user_pause_ownership("room1", actor);
        let after = runtime.room_participant_status_scopes["room1"];
        assert_eq!(after.transport_revision, before.transport_revision);
        assert_eq!(after.end_revision, end);
        assert!(after.terminal);
        assert_eq!(
            runtime.room_readiness["room1"].pause_owner,
            RoomPauseOwner::User {
                actor: actor.into()
            }
        );
    }
    let frozen = runtime.room_participant_status_scopes["room1"];
    runtime.set_readiness_pause_owner("room1", RoomPauseOwner::Recovery, false);
    let recovered = runtime.room_participant_status_scopes["room1"];
    assert!(recovered.transport_revision > frozen.transport_revision);
    assert_eq!(recovered.end_revision, end);
    assert!(recovered.terminal);
    runtime.claim_user_pause_ownership("room1", "alice");
    // Even a client that sends the redundant seek gets a receipt. Other
    // viewers, including a later join, retain the same replay opportunity.
    let revision = runtime
        .transport_authority_revision_for_room("room1")
        .unwrap();
    let same = serde_json::json!({"State":{"playstate":{"position":50.,"paused":true,
        "doSeek":true,"sorotteTransportRevision":revision}}});
    let reply = runtime
        .handle_line_fanout("bob", &same.to_string())
        .unwrap();
    for name in ["alice", "bob"] {
        assert!(
            reply
                .iter()
                .any(|line| line.client_id == name && line.line.contains("sorottePlaylistEnded"))
        );
    }
    assert!(
        reply
            .iter()
            .any(|line| line.client_id == "bob" && line.line.contains("sorotteAcceptedSeek"))
    );
    assert!(
        runtime
            .transport_authority_revision_for_room("room1")
            .unwrap()
            > revision
    );
    acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&reply));
    let late = runtime.handle_line_fanout("phone", r#"{"Hello":{"username":"phone","version":"1.7.5","room":{"name":"room1"},"features":{"sharedPlaylists":true,"sorotteReadinessV2":true,"sorotteRemoteOnly":true}}}"#).unwrap();
    // A join's playlist predates Hello. Its clock is the first periodic State.
    let snapshots = playlist_index_payloads(&late);
    assert_eq!(snapshots.len(), 1);
    assert!(!snapshots[0].1.extra.contains_key("sorottePlaylistStart"));
    acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&late));
    let now = runtime.current_time_seconds();
    let clock = runtime.room_playback_state_at("room1", now);
    assert_eq!((clock.position, clock.paused), (50., true));
    let tick = runtime
        .periodic_state_sync_message_for_client_at(
            "phone",
            clock.position,
            clock.paused,
            clock.set_by.as_deref(),
            now,
        )
        .unwrap();
    assert!(
        serde_json::to_string(&tick)
            .unwrap()
            .contains("sorottePlaylistEnded")
    );
    let seek = serde_json::json!({"State":{"playstate":{"position":23.,"paused":true,"doSeek":true,
        "sorotteTransportRevision":runtime.transport_authority_revision_for_room("room1")}}});
    let moved = runtime
        .handle_line_fanout("alice", &seek.to_string())
        .unwrap();
    assert!(
        !moved
            .iter()
            .any(|m| m.line.contains("sorottePlaylistEnded"))
    );
    assert!(!runtime.room_participant_status_scopes["room1"].terminal);
}

#[test]
fn queued_controls_can_only_cross_edits_preserving_the_same_playback() {
    for change in [
        "none",
        "append",
        "membership",
        "selection",
        "transport",
        "mismatch",
    ] {
        let mut runtime = completion_room();
        let scope = completion_request(&runtime, "alice")["Set"]["playlistIndex"]["sorottePlaylistCompletion"].clone();
        let mut control = serde_json::json!({"State":{"playstate":{
            "sorotteTransportRevision":scope["transportRevision"], "sorotteQueuedTransport":scope,
            "position":32., "doSeek":true, "paused":false}, "ignoringOnTheFly":{"client":1}}});
        match change {
            "membership" => {
                control["State"]["playstate"]["sorotteQueuedTransport"]["membershipEpoch"] =
                    99.into()
            }
            "mismatch" => {
                control["State"]["playstate"]["sorotteQueuedTransport"]["transportRevision"] =
                    99.into()
            }
            "transport" => runtime.advance_transport_authority_revision("room1"),
            "selection" => {
                runtime
                    .handle_line_fanout("bob", r#"{"Set":{"playlistIndex":{"index":1}}}"#)
                    .unwrap();
            }
            "append" => {
                runtime.handle_line_fanout("bob",
                    r#"{"Set":{"playlistChange":{"files":["one","one","three","four"]},"playlistIndex":{"index":0}}}"#).unwrap();
            }
            _ => {}
        }
        let expected = matches!(change, "append" | "none");
        let before = runtime
            .transport_authority_revision_for_room("room1")
            .unwrap();
        let reply = runtime
            .handle_line_fanout("alice", &control.to_string())
            .unwrap();
        let after = runtime
            .transport_authority_revision_for_room("room1")
            .unwrap();
        assert_eq!(after > before, expected, "{change}");
        assert_eq!(
            reply
                .iter()
                .any(|r| r.client_id == "alice" && r.line.contains("sorotteTransportRejected")),
            !expected,
            "{change}"
        );
        if expected {
            assert_eq!(runtime.room_playback_state_mut("room1").position, 32.);
        }
    }
}

#[test]
fn malformed_followup_cannot_become_an_unconditional_seek() {
    let mut runtime = completion_room();
    let before = runtime.transport_authority_revision_for_room("room1");
    runtime.handle_line_fanout("alice",
        r#"{"State":{"playstate":{"position":32,"doSeek":true,"sorotteQueuedTransport":false}}}"#).unwrap();
    assert_eq!(
        runtime.transport_authority_revision_for_room("room1"),
        before
    );
}

#[test]
fn playlist_edits_receive_private_replies_and_ordered_clocks_without_readiness() {
    let mut runtime = ServerRuntime::default();
    runtime.set_readiness_enabled(false);
    for name in ["alice", "bob"] {
        let hello = serde_json::json!({"Hello":{"username":name, "room":{"name":"room1"},
            "version":"1.7.5","features":{"sharedPlaylists":true,"sorottePlaybackBarrierV1":true}}});
        let lines = runtime
            .handle_line_fanout(name, &hello.to_string())
            .unwrap();
        acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&lines));
    }
    for (id, files) in [(1, vec!["One"]), (2, vec!["One"]), (3, vec!["x"; 251])] {
        let change = serde_json::json!({"Set":{"playlistChange":{"files":files,"sorottePlaylistEditId":id}}});
        let lines = runtime
            .handle_line_fanout("alice", &change.to_string())
            .unwrap();
        let changes = playlist_change_payloads(&lines);
        let own = &changes.iter().find(|(name, _)| name == "alice").unwrap().1;
        assert_eq!(own.extra["sorottePlaylistEditId"], id);
        assert_eq!(own.files, ["One"]);
        if id == 3 {
            assert_eq!(own.extra["sorottePlaylistRejected"], "invalid");
            assert_eq!(changes.len(), 1);
        } else {
            let peer = &changes.iter().find(|(name, _)| name == "bob").unwrap().1;
            assert!(!peer.extra.contains_key("sorottePlaylistEditId"));
            let mut replies = lines.iter().filter(|line| line.client_id == "alice");
            assert!(replies.any(|line| line.line.contains("sorottePlaylistEditId")));
            assert!(replies.any(|line| line.line.contains("playstate")));
        }
        acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&lines));
    }
}

#[test]
fn file_end_requires_a_playing_member_at_the_longest_boundary_and_expires_with_the_file() {
    for case in [
        "ok",
        "wrong-room",
        "wrong-member",
        "stale",
        "malformed",
        "mixed",
        "paused",
        "short",
        "playlist",
        "no-file",
        "last-left",
        "same-file",
        "longer",
    ] {
        let mut runtime = completion_room();
        if case != "playlist" {
            runtime.room_playlist_state_mut("room1").files.clear();
            runtime.room_playlist_state_mut("room1").index = None;
        }
        for (id, name, duration) in [("alice", "One", 50), ("bob", "Alt", 38)] {
            if id == "bob" && case == "no-file" {
                continue;
            }
            let request = serde_json::json!({"Set":{"file":{"name":name,"duration":duration}}});
            runtime
                .handle_line_fanout(id, &request.to_string())
                .unwrap();
        }
        runtime.room_playback_state_mut("room1").paused = case == "paused";
        let mut scope = completion_request(&runtime,"bob")["Set"]["playlistIndex"]["sorottePlaylistCompletion"].clone();
        match case {
            "wrong-room" => scope["room"] = "elsewhere".into(),
            "wrong-member" => scope["membershipEpoch"] = 999.into(),
            "stale" => runtime.advance_transport_authority_revision("room1"),
            _ => (),
        }
        let mut request = serde_json::json!({"State":{"playstate":{
            "position":if case=="short" {38.} else {50.}, "paused":true,"doSeek":false,
            "sorotteTransportRevision":scope["transportRevision"],"sorotteFileCompletion":scope
        }}});
        if case == "malformed" {
            request["State"]["playstate"]["sorotteFileCompletion"] = false.into();
        } else if case == "mixed" {
            request["State"]["playstate"]["sorottePlaylistCompletion"] = scope;
        }
        let replies = runtime
            .handle_line_fanout("bob", &request.to_string())
            .unwrap();
        let admitted = matches!(case, "ok" | "last-left" | "same-file" | "longer");
        assert_eq!(
            runtime.room_participant_status_scopes["room1"].terminal, admitted,
            "{case}"
        );
        assert_eq!(
            runtime.room_playback_state("room1").paused,
            admitted || case == "paused",
            "{case}"
        );
        if !admitted {
            continue;
        }
        assert!(
            replies
                .iter()
                .any(|r| r.client_id == "alice" && r.line.contains("sorottePlaylistEnded"))
        );
        runtime.claim_user_pause_ownership("room1", "alice");
        assert!(runtime.room_participant_status_scopes["room1"].terminal);
        let revision = runtime
            .transport_authority_revision_for_room("room1")
            .unwrap();
        let late = runtime.handle_line_fanout("late",
            r#"{"Hello":{"username":"late","room":{"name":"room1"},"version":"1.7.5","features":{"sharedPlaylists":true,"sorotteReadinessV2":true}}}"#).unwrap();
        acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&late));
        let now = runtime.current_time_seconds();
        let tick = runtime
            .periodic_state_sync_message_for_client_at("late", 50., true, Some("bob"), now)
            .unwrap();
        assert!(
            serde_json::to_string(&tick)
                .unwrap()
                .contains("sorottePlaylistEnded")
        );
        match case {
            "last-left" => {
                runtime.handle_transport_disconnect_fanout("alice").unwrap();
                runtime.handle_transport_disconnect_fanout("bob").unwrap();
            }
            "longer" => {
                runtime
                    .handle_line_fanout("late", r#"{"Set":{"file":{"name":"Long","duration":60}}}"#)
                    .unwrap();
            }
            _ => {
                let name = if case == "same-file" { "One" } else { "Two" };
                let file = serde_json::json!({"Set":{"file":{"name":name,"duration":50}}});
                runtime
                    .handle_line_fanout("alice", &file.to_string())
                    .unwrap();
            }
        }
        assert_eq!(
            runtime.room_participant_status_scopes["room1"].terminal,
            case == "same-file",
            "{case}"
        );
        assert_eq!(
            runtime.transport_authority_revision_for_room("room1"),
            Some(revision + u64::from(case != "same-file"))
        );
    }
}

#[test]
fn paused_file_replacement_expires_queued_controls_and_publishes_the_new_revision() {
    for case in [
        "switch",
        "masked-switch",
        "privacy",
        "extra-copy",
        "withdraw-after-clear",
    ] {
        let mut runtime = completion_room();
        let file = r#"{"Set":{"file":{"name":"One.webm","size":100,"duration":50}}}"#;
        if case == "withdraw-after-clear" {
            runtime.handle_line_fanout("alice", file).unwrap();
        }
        let cleared = runtime
            .handle_line_fanout("alice", r#"{"Set":{"playlistChange":{"files":[]}}}"#)
            .unwrap();
        acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&cleared));
        runtime.room_playback_state_mut("room1").paused = true;
        runtime.room_playback_state_mut("room1").position = 17.;
        if case != "withdraw-after-clear" {
            runtime.handle_line_fanout("alice", file).unwrap();
        }
        let scope = completion_request(&runtime,"bob")["Set"]["playlistIndex"]["sorottePlaylistCompletion"].clone();
        let revision = scope["transportRevision"].as_u64().unwrap();
        let queued = serde_json::json!({"State":{"playstate":{
            "sorotteTransportRevision":revision,"sorotteQueuedTransport":scope,
            "position":37.,"doSeek":true,"paused":true},"ignoringOnTheFly":{"client":1}}});
        let mask = r#"{"Set":{"file":{"name":"**Hidden filename**","size":0,"duration":50}}}"#;
        if case == "masked-switch" {
            runtime.handle_line_fanout("alice", mask).unwrap();
            assert_eq!(
                runtime.transport_authority_revision_for_room("room1"),
                Some(revision)
            );
        }
        let (id, update) = match case {
            "privacy" => ("alice", mask),
            "extra-copy" => ("bob", file),
            "withdraw-after-clear" => ("alice", r#"{"Set":{"file":{}}}"#),
            _ => (
                "alice",
                r#"{"Set":{"file":{"name":"Two.webm","size":100,"duration":50}}}"#,
            ),
        };
        let changed = case.ends_with("switch");
        let replies = runtime.handle_line_fanout(id, update).unwrap();
        assert_eq!(
            runtime.transport_authority_revision_for_room("room1"),
            Some(revision + u64::from(changed)),
            "{case}"
        );
        if changed {
            for peer in ["alice", "bob"] {
                assert!(replies.iter().any(|r| r.client_id==peer && serde_json::from_str::<serde_json::Value>(&r.line).unwrap()["State"]["playstate"]["sorotteTransportRevision"] == revision+1), "{case} {peer}");
            }
        }
        let result = runtime
            .handle_line_fanout("bob", &queued.to_string())
            .unwrap();
        assert_eq!(
            result
                .iter()
                .any(|r| r.line.contains("sorotteTransportRejected")),
            changed,
            "{case}"
        );
        assert_eq!(
            runtime.room_playback_state("room1").position,
            if changed { 17. } else { 37. },
            "{case}"
        );
    }
}

#[test]
fn delayed_completion_after_the_endpoint_survives_privacy_or_an_equivalent_copy_leaving() {
    for case in [
        "mask",
        "withdraw",
        "withdraw-longest",
        "switch",
        "pause",
        "seek",
    ] {
        let mut runtime = completion_room();
        runtime.room_playlist_state_mut("room1").files.clear();
        runtime.room_playlist_state_mut("room1").index = None;
        for name in ["alice", "bob"] {
            let duration = if name == "bob" && case == "withdraw-longest" {
                45
            } else {
                50
            };
            let file = serde_json::json!({"Set":{"file":{"name":"One.webm","size":100,"duration":duration}}});
            runtime.handle_line_fanout(name, &file.to_string()).unwrap();
        }
        runtime.room_playback_state_mut("room1").position = 54.;
        let scope=completion_request(&runtime,"bob")["Set"]["playlistIndex"]["sorottePlaylistCompletion"].clone();
        let update = match case {
            "mask" => r#"{"Set":{"file":{"name":"One.webm","duration":50,"size":0}}}"#,
            "switch" => r#"{"Set":{"file":{"name":"Two.webm","duration":50,"size":100}}}"#,
            "pause" => r#"{"State":{"playstate":{"paused":true,"position":54}}}"#,
            "seek" => r#"{"State":{"playstate":{"paused":false,"position":14,"doSeek":true}}}"#,
            _ => r#"{"Set":{"file":{}}}"#,
        };
        let replies = runtime.handle_line_fanout("alice", update).unwrap();
        acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&replies));
        let end = serde_json::json!({"State":{"playstate":{
            "sorotteTransportRevision":scope["transportRevision"],"sorotteFileCompletion":scope,
            "position":50.,"doSeek":false,"paused":true}}});
        runtime.handle_line_fanout("bob", &end.to_string()).unwrap();
        let admitted = matches!(case, "mask" | "withdraw");
        assert_eq!(
            runtime.room_participant_status_scopes["room1"].terminal, admitted,
            "{case}"
        );
        if admitted {
            let clock = runtime.room_playback_state("room1");
            assert!(clock.paused);
            assert_eq!(clock.position, 50.);
        }
    }
}

#[test]
fn observers_receive_the_retained_revision_before_the_edit_but_the_editor_gets_its_reply_first() {
    let mut runtime = completion_room();
    for (id, files) in [(1, vec!["one", "one"]), (2, vec!["one", "one", "four"])] {
        let change = serde_json::json!({"Set":{"playlistChange":{"files":files,"sorottePlaylistEditId":id}}});
        let lines = runtime
            .handle_line_fanout("alice", &change.to_string())
            .unwrap();
        let revision = runtime
            .transport_authority_revision_for_room("room1")
            .unwrap();
        for peer in ["alice", "bob"] {
            let messages: Vec<_> = lines
                .iter()
                .filter(|line| line.client_id == peer)
                .map(|line| serde_json::from_str::<serde_json::Value>(&line.line).unwrap())
                .collect();
            let edit = messages
                .iter()
                .position(|m| m["Set"]["playlistChange"].is_object())
                .unwrap();
            let clock = messages
                .iter()
                .position(|m| m["State"]["playstate"]["sorotteTransportRevision"] == revision)
                .unwrap();
            assert_eq!(edit < clock, peer == "alice", "{peer} edit {id}");
        }
    }
}

#[test]
fn playlist_edit_guards_reject_the_whole_batch_even_for_an_identical_occurrence() {
    for case in [
        "stale",
        "wrong-index",
        "replay",
        "reversed",
        "clear",
        "invalid",
        "bad-index",
        "ok",
        "duplicate",
    ] {
        let mut runtime = completion_room();
        let current = runtime.room_playlist_state("room1");
        runtime.room_playback_state_mut("room1").paused = true;
        runtime.room_playback_state_mut("room1").position = 19.;
        let revision = runtime.transport_authority_revision_for_room("room1");
        let valid = matches!(case, "ok" | "duplicate");
        let epoch = if valid || case == "wrong-index" || case == "bad-index" {
            current.epoch
        } else {
            current.epoch - 1
        };
        let index = i64::from(case == "wrong-index");
        let mut base = serde_json::json!({"index":index,"epoch":epoch,"replay":matches!(case,"replay"|"duplicate")});
        if case == "invalid" {
            base = false.into();
        }
        let files = match case {
            "clear" => vec![],
            "duplicate" | "replay" => vec!["one", "three"],
            _ => vec!["one", "one"],
        };
        let change = serde_json::json!({"files":files,"sorottePlaylistEditId":92,"sorottePlaylistEditBase":base});
        let target = if case == "bad-index" { 8 } else { 0 };
        let line = match case {
            "reversed" => format!(r#"{{"Set":{{"playlistIndex":{{"index":0}},"playlistChange":{change}}}}}"#),
            "clear" => serde_json::json!({"Set":{"playlistChange":change}}).to_string(),
            _ => serde_json::json!({"Set":{"playlistChange":change,"playlistIndex":{"index":target}}}).to_string(),
        };
        let replies = runtime.handle_line_fanout("bob", &line).unwrap();
        let snapshot = replies
            .iter()
            .filter(|r| r.client_id == "bob")
            .map(|r| serde_json::from_str::<serde_json::Value>(&r.line).unwrap())
            .find(|msg| msg["Set"]["playlistChange"].is_object())
            .unwrap();
        let reply = &snapshot["Set"]["playlistChange"];
        assert_eq!(reply["sorottePlaylistEditId"], 92);
        let after = runtime.room_playlist_state("room1");
        assert_eq!(after.epoch, current.epoch + u64::from(valid), "{case}");
        assert_eq!(after.index, current.index);
        if valid {
            assert_eq!(after.files, files);
            assert!(reply["sorottePlaylistRejected"].is_null());
        } else {
            assert_eq!(after.files, current.files);
            assert_eq!(
                reply["sorottePlaylistRejected"],
                if matches!(case, "invalid" | "bad-index") {
                    "invalid"
                } else {
                    "stale"
                }
            );
            assert!(replies.iter().all(|r| r.client_id == "bob"));
            assert_eq!(
                runtime.transport_authority_revision_for_room("room1"),
                revision
            );
        }
        assert_eq!(
            runtime.room_playback_state("room1").position,
            if case == "duplicate" { 0. } else { 19. },
            "{case}"
        );
    }
}

#[test]
fn a_delayed_append_only_extends_a_surviving_prefix() {
    for case in ["selection", "addition", "reordered", "shorter"] {
        let mut runtime = completion_room();
        let epoch = runtime.room_playlist_state("room1").epoch;
        let list = runtime.room_playlist_state_mut("room1");
        list.index = Some(1);
        list.advance_epoch();
        match case {
            "addition" => list.files.push("four".into()),
            "reordered" => list.files.swap(0, 2),
            "shorter" => list.files.truncate(2),
            _ => {}
        }
        let mut expected = list.files.clone();
        if matches!(case, "addition" | "selection") {
            expected.push("five".into());
        }
        let change = serde_json::json!({"Set":{"playlistChange":{"files":["one","one","three","five"],
            "sorottePlaylistEditBase":{"epoch":epoch,"index":0,"replay":false,"appendFrom":3}}}});
        runtime
            .handle_line_fanout("bob", &change.to_string())
            .unwrap();
        let result = runtime.room_playlist_state("room1");
        assert_eq!(result.files, expected, "{case}");
        assert_eq!(result.index, Some(1));
    }
}

#[test]
fn every_last_file_departure_expires_the_clock_after_the_roster_notification() {
    for case in ["left", "move", "replacement", "withdraw"] {
        for retained in [false, true] {
            let mut runtime = completion_room();
            runtime.room_playlist_state_mut("room1").files.clear();
            runtime.room_playlist_state_mut("room1").index = None;
            runtime.room_playback_state_mut("room1").paused = true;
            runtime.room_playback_state_mut("room1").position = 17.;
            let file = r#"{"Set":{"file":{"name":"One.webm","size":100,"duration":50}}}"#;
            runtime.handle_line_fanout("alice", file).unwrap();
            if retained {
                runtime.handle_line_fanout("bob", file).unwrap();
            }
            let scope=completion_request(&runtime,"bob")["Set"]["playlistIndex"]["sorottePlaylistCompletion"].clone();
            let revision = scope["transportRevision"].as_u64().unwrap();
            let replies=match case {
                "left"=>runtime.handle_transport_disconnect_fanout("alice"),
                "move"=>runtime.handle_line_fanout("alice",r#"{"Set":{"room":{"name":"other"}}}"#),
                "replacement"=>runtime.handle_line_fanout("alice",r#"{"Hello":{"username":"Replacement","room":{"name":"other"},"version":"1.7.5"}}"#),
                _=>runtime.handle_line_fanout("alice",r#"{"Set":{"file":{}}}"#)
            }.unwrap();
            let expected = revision + u64::from(!retained);
            assert_eq!(
                runtime.transport_authority_revision_for_room("room1"),
                Some(expected),
                "{case}"
            );
            let frames = replies
                .iter()
                .filter(|r| r.client_id == "bob")
                .map(|r| serde_json::from_str::<serde_json::Value>(&r.line).unwrap())
                .collect::<Vec<_>>();
            let at = frames
                .iter()
                .position(|m| m["Set"]["user"]["alice"].is_object())
                .unwrap();
            if case == "withdraw" || case == "replacement" {
                assert_eq!(
                    frames[at]["Set"]["user"]["alice"]["event"]["sorotteFileWithdrawn"],
                    true
                );
            }
            assert!(
                frames[at + 1..]
                    .iter()
                    .any(|m| m["State"]["playstate"]["sorotteTransportRevision"] == expected),
                "{case}"
            );
            acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&replies));
            runtime.handle_line_fanout("bob",&serde_json::json!({"State":{"playstate":{
                "sorotteTransportRevision":revision,"sorotteQueuedTransport":scope,"position":37.,"doSeek":true,"paused":true},
                "ignoringOnTheFly":{"client":1}}}).to_string()).unwrap();
            assert_eq!(
                runtime.room_playback_state("room1").position,
                if retained { 37. } else { 17. },
                "{case}"
            );
        }
    }
}

#[test]
fn a_remote_without_a_playback_barrier_gets_the_revision_with_each_file_boundary() {
    for ready in [false, true] {
        let mut runtime = ServerRuntime::default();
        runtime.set_readiness_enabled(ready);
        for (id, features) in [
            ("host", serde_json::json!({})),
            (
                "phone",
                serde_json::json!({"sorotteRemoteOnly":true,"sorotteReadinessV2":true}),
            ),
        ] {
            let hello = serde_json::json!({"Hello":{"username":id,"room":{"name":"room1"},"version":"1.7.5","features":features}});
            let reply = runtime.handle_line_fanout(id, &hello.to_string()).unwrap();
            acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&reply));
        }
        runtime
            .handle_line_fanout("host", r#"{"Set":{"file":{"name":"One"}}}"#)
            .unwrap();
        for file in [serde_json::json!({"name":"Two"}), serde_json::json!({})] {
            let messages = runtime
                .handle_line_fanout(
                    "host",
                    &serde_json::json!({"Set":{"file":file}}).to_string(),
                )
                .unwrap();
            let revision = runtime
                .transport_authority_revision_for_room("room1")
                .unwrap();
            let frames = messages
                .iter()
                .filter(|m| m.client_id == "phone")
                .map(|m| serde_json::from_str::<serde_json::Value>(&m.line).unwrap())
                .collect::<Vec<_>>();
            assert!(frames[0]["Set"]["user"]["host"].is_object());
            if file.get("name").is_none() {
                assert_eq!(
                    frames[0]["Set"]["user"]["host"]["event"]["sorotteFileWithdrawn"],
                    true
                );
            }
            assert!(
                frames[1..]
                    .iter()
                    .any(|m| m["State"]["playstate"]["sorotteTransportRevision"] == revision)
            );
        }
    }
}

#[test]
fn a_playlist_takes_authority_from_the_file_roster_until_an_explicit_null_clear() {
    let mut runtime = completion_room();
    runtime.room_playlist_state_mut("room1").files.clear();
    runtime.room_playlist_state_mut("room1").index = None;
    runtime
        .handle_line_fanout("alice", r#"{"Set":{"file":{"name":"Old"}}}"#)
        .unwrap();
    let edited = runtime
        .handle_line_fanout(
            "bob",
            r#"{"Set":{"playlistChange":{"files":["New"]},"playlistIndex":{"index":0}}}"#,
        )
        .unwrap();
    acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&edited));
    let revision = runtime.transport_authority_revision_for_room("room1");
    runtime.handle_transport_disconnect_fanout("alice").unwrap();
    assert_eq!(
        runtime.transport_authority_revision_for_room("room1"),
        revision
    );
    let epoch = runtime.room_playlist_state("room1").epoch;
    let clear = serde_json::json!({"Set":{"playlistChange":{"files":[],"sorottePlaylistEditBase":{"epoch":epoch,"index":0,"replay":false}},"playlistIndex":{"index":null}}});
    runtime
        .handle_line_fanout("bob", &clear.to_string())
        .unwrap();
    let playlist = runtime.room_playlist_state("room1");
    assert!(playlist.files.is_empty());
    assert_eq!(playlist.index, None);
    assert_eq!(playlist.epoch, epoch + 1);
}

#[test]
fn guarded_appends_converge_in_every_order_without_replaying_or_staling_a_peer() {
    // Three editors start from the same duplicated list. Exercise every
    // nonempty subset of the three entries per editor, in delivery order.
    let short = "https://youtu.be/abcDEF12_3-?t=12";
    let watch = "https://www.youtube.com/watch?v=abcDEF12_3-";
    for masks in (1..8).flat_map(|a| (1..8).flat_map(move |b| (1..8).map(move |c| [a, b, c]))) {
        let initial = vec!["one".to_string(), "one".into(), "three".into()];
        let mut room = RoomPlaylistState {
            files: initial.clone(),
            index: Some(1),
            epoch: 1,
        };
        let mut expected = initial.clone();
        let mut seen = 0;
        for (editor, mask) in masks.into_iter().enumerate() {
            let mut proposal = initial.clone();
            let keys = ["four", if editor == 1 { short } else { watch }, "five"];
            for (i, key) in keys.into_iter().enumerate() {
                if mask & (1 << i) != 0 {
                    proposal.push(key.into());
                    if seen & (1 << i) == 0 {
                        expected.push(key.into());
                    }
                }
            }
            seen |= mask;
            let mut base = sorotte_protocol::PlaylistEditBase {
                epoch: 1,
                index: Some(1),
                replay: false,
                append_from: Some(3),
            };
            room.rebase_append(&mut proposal, &mut base);
            assert_eq!(proposal, expected, "{masks:?} editor {editor}");
            assert_eq!((base.epoch, base.index), (room.epoch, Some(1)));
            if room.files != proposal {
                room.files = proposal;
                room.advance_epoch();
            }
        }
    }

    let mut runtime = completion_room();
    let epoch = runtime.room_playlist_state("room1").epoch;
    let change = |suffix: &str, id| {
        serde_json::json!({"Set":{"playlistChange":{
        "files":["one","one","three",suffix], "sorottePlaylistEditId":id,
        "sorottePlaylistEditBase":{"epoch":epoch,"index":0,"replay":false,"appendFrom":3}}}})
        .to_string()
    };
    runtime
        .handle_line_fanout("alice", &change(short, 1))
        .unwrap();
    let before = runtime.room_playlist_state("room1");
    let revision = runtime.transport_authority_revision_for_room("room1");
    let replies = runtime
        .handle_line_fanout("bob", &change(watch, 2))
        .unwrap();
    assert!(replies.iter().all(|msg| msg.client_id == "bob"));
    let replies = replies
        .iter()
        .map(|msg| serde_json::from_str::<serde_json::Value>(&msg.line).unwrap())
        .collect::<Vec<_>>();
    let receipt = replies
        .iter()
        .position(|m| m["Set"]["playlistChange"]["sorottePlaylistEditId"] == 2)
        .unwrap();
    assert!(replies[receipt]["Set"]["playlistChange"]["sorottePlaylistRejected"].is_null());
    assert!(
        replies[receipt + 1..]
            .iter()
            .any(|m| m["State"]["playstate"].is_object())
    );
    let after = runtime.room_playlist_state("room1");
    assert_eq!(after.files, before.files);
    assert_eq!(after.epoch, before.epoch);
    assert_eq!(after.index, before.index);
    assert_eq!(
        runtime.transport_authority_revision_for_room("room1"),
        revision
    );
}

#[test]
fn file_switch_authority_follows_continuous_publication_not_join_or_name_order() {
    let mut runtime = completion_room();
    runtime
        .handle_line_fanout("alice", r#"{"Set":{"playlistChange":{"files":[]}}}"#)
        .unwrap();
    let file = |name: &str| {
        serde_json::json!({"Set":{"file":{"name":name,"size":100,"duration":50}}}).to_string()
    };
    // Bob joined second but was first to share. A guest changing their own
    // file repeatedly must not interrupt queued seeks on Bob's playback.
    for id in ["bob", "alice"] {
        runtime.handle_line_fanout(id, &file("One")).unwrap();
    }
    for round in 0..8 {
        let (host, guest) = if round % 2 == 0 {
            ("bob", "alice")
        } else {
            ("alice", "bob")
        };
        let snapshot = runtime.list_rooms_snapshot_for_client(guest);
        let users = &snapshot["room1"];
        let rank = |name: &str| {
            users[name].extra[sorotte_protocol::SOROTTE_FILE_ORDER]
                .as_u64()
                .unwrap()
        };
        assert!(rank(host) < rank(guest));
        for id in [guest, guest, host] {
            let before = runtime
                .transport_authority_revision_for_room("room1")
                .unwrap();
            let lines = runtime
                .handle_line_fanout(id, &file(if round % 2 == 0 { "A" } else { "B" }))
                .unwrap();
            let switched = lines
                .iter()
                .filter(|msg| msg.client_id == guest)
                .map(|msg| serde_json::from_str::<serde_json::Value>(&msg.line).unwrap())
                .find_map(|m| m["Set"]["user"][id]["event"]["sorotteFileSwitch"].as_bool())
                .unwrap();
            assert_eq!(switched, id == host);
            assert_eq!(
                runtime.transport_authority_revision_for_room("room1"),
                Some(before + u64::from(switched))
            );
        }
        runtime
            .handle_line_fanout(host, r#"{"Set":{"file":{}}}"#)
            .unwrap();
        runtime.handle_line_fanout(host, &file("Rejoined")).unwrap();
    }
}

#[test]
fn temporary_file_extensions_preserve_only_uninterrupted_paused_finishes() {
    let send = send_and_acknowledge;
    let file = |name: &str, duration| serde_json::json!({"Set":{"file":{"name":name,"duration":duration}}});
    let move_to = |name: &str| serde_json::json!({"Set":{"room":{"name":name}}});
    let revision = |runtime: &ServerRuntime| {
        runtime
            .transport_authority_revision_for_room("room1")
            .unwrap()
    };
    let finished =
        |runtime: &ServerRuntime| runtime.room_participant_status_scopes["room1"].terminal;
    for case in [
        "move",
        "disconnect",
        "withdraw",
        "shorten",
        "two-long",
        "replace",
        "lost",
        "rejoin",
        "seek-away",
        "seek-same",
        "resume",
        "privacy",
        "handoff",
    ] {
        let mut runtime = completion_room();
        runtime.room_playlist_state_mut("room1").files.clear();
        runtime.room_playlist_state_mut("room1").index = None;
        send(&mut runtime, "alice", file("One", 50));
        if case == "handoff" {
            send(&mut runtime, "bob", file("Alt", 50));
        }
        let scope = completion_request(&runtime, "alice")["Set"]["playlistIndex"]["sorottePlaylistCompletion"].clone();
        send(
            &mut runtime,
            "alice",
            serde_json::json!({"State":{"playstate":{"position":50.,"paused":true,
            "doSeek":false,"sorotteTransportRevision":scope["transportRevision"],"sorotteFileCompletion":scope}}}),
        );
        assert!(finished(&runtime));
        let end = revision(&runtime);
        let room = if case == "move" { "elsewhere" } else { "room1" };
        send(
            &mut runtime,
            "late",
            serde_json::json!({"Hello":{"username":"late","room":{"name":room},
            "version":"1.7.5","features":{"sharedPlaylists":true,"sorotteReadinessV2":case != "resume"}}}),
        );
        let mut changed = send(&mut runtime, "late", file("Long", 54));
        if case == "move" {
            assert!(finished(&runtime));
            changed = send(&mut runtime, "late", move_to("room1"));
        }
        assert!(!finished(&runtime));
        assert_eq!(revision(&runtime), end + 1, "{case}");
        assert!(
            changed.iter().any(|m| m.client_id == "alice"
                && m.line.contains("sorotteTransportRevision")
                && !m.line.contains("sorottePlaylistEnded")),
            "{case}"
        );
        send(&mut runtime, "late", file("Long", 54));
        assert_eq!(revision(&runtime), end + 1);
        let stale = send(
            &mut runtime,
            "bob",
            serde_json::json!({"State":{"playstate":{
            "position":0.,"paused":false,"doSeek":true,"sorotteTransportRevision":end},
            "ignoringOnTheFly":{"client":1}}}),
        );
        let rejected: Vec<_> = stale
            .iter()
            .filter(|line| line.line.contains("sorotteTransportRejected"))
            .collect();
        assert_eq!(rejected.len(), 1);
        assert_eq!(rejected[0].client_id, "bob");
        assert!(rejected[0].line.contains("sorotteAcceptedSeek"));
        assert_eq!(runtime.room_playback_state("room1").position, 50.);
        match case {
            "seek-away" | "seek-same" | "resume" => {
                let positions: &[f64] = if case == "seek-away" {
                    &[7., 50.]
                } else {
                    &[50.]
                };
                for &position in positions {
                    let base = revision(&runtime);
                    send(
                        &mut runtime,
                        if case == "resume" { "late" } else { "alice" },
                        serde_json::json!({"State":{"playstate":{
                        "position":position,"paused":case!="resume","doSeek":true,
                        "sorotteTransportRevision":base}}}),
                    );
                    assert!(revision(&runtime) > base, "{case}");
                }
            }
            "replace" => {
                send(&mut runtime, "alice", file("Other", 50));
            }
            "two-long" => {
                send(&mut runtime, "bob", file("Longer", 56));
            }
            "privacy" => {
                send(&mut runtime, "alice", file("**Hidden filename**", 50));
            }
            "lost" | "rejoin" | "handoff" => {
                if case == "lost" {
                    send(&mut runtime, "bob", file("One", 50));
                }
                send(
                    &mut runtime,
                    "alice",
                    serde_json::json!({"Set":{"file":{}}}),
                );
                if case == "rejoin" {
                    send(&mut runtime, "alice", file("One", 50));
                }
            }
            _ => {}
        }
        match case {
            "move" => {
                send(&mut runtime, "late", move_to("elsewhere"));
            }
            "shorten" => {
                send(&mut runtime, "late", file("Short", 47));
            }
            "disconnect" => {
                runtime.handle_transport_disconnect_fanout("late").unwrap();
            }
            _ => {
                send(&mut runtime, "late", serde_json::json!({"Set":{"file":{}}}));
            }
        }
        if case == "two-long" {
            assert!(!finished(&runtime));
            assert_eq!(revision(&runtime), end + 1);
            send(&mut runtime, "bob", move_to("elsewhere"));
        }
        let restored = !matches!(case, "replace" | "lost" | "rejoin" | "seek-away" | "resume");
        assert_eq!(finished(&runtime), restored, "{case}");
        if restored {
            assert!(revision(&runtime) >= end + 2);
            assert_eq!(runtime.room_playback_state("room1").position, 50.);
        }
    }
}

fn send_and_acknowledge(
    runtime: &mut ServerRuntime,
    id: &str,
    message: serde_json::Value,
) -> Vec<DirectedOutboundLine> {
    let lines = runtime
        .handle_line_fanout(id, &message.to_string())
        .unwrap();
    acknowledge_directed_state_counters(runtime, &decode_directed_lines(&lines));
    lines
}

fn playlist_boundary(runtime: &ServerRuntime, last: bool, position: f64) -> serde_json::Value {
    let mut request = completion_request(runtime, "alice");
    let scope = &mut request["Set"]["playlistIndex"]["sorottePlaylistCompletion"];
    if last {
        let playlist = runtime.room_playlist_state("room1");
        scope["index"] = playlist.index.into();
        scope["playlistEpoch"] = playlist.epoch.into();
        serde_json::json!({"State":{"playstate":{"position":position, "paused":true, "doSeek":false,
            "sorotteTransportRevision":scope["transportRevision"], "sorottePlaylistCompletion":scope}}})
    } else {
        scope["endPosition"] = position.into();
        request
    }
}

#[test]
fn a_local_path_selects_the_published_basename_for_next_and_final_pause() {
    for last in [false, true] {
        let mut runtime = completion_room();
        let mut files = vec![r"C:\Series\One.mkv"];
        if !last {
            files.push("Two.mkv");
        }
        let send = send_and_acknowledge;
        send(
            &mut runtime,
            "alice",
            serde_json::json!({"Set":{"playlistChange":{"files":files},"playlistIndex":{"index":0}}}),
        );
        runtime.room_playback_state_mut("room1").paused = false;
        for (id, name, length) in [("alice", "One.mkv", 44), ("bob", "Alternate.mkv", 55)] {
            send(
                &mut runtime,
                id,
                serde_json::json!({"Set":{"file":{"name":name,"duration":length}}}),
            );
        }
        let finish = playlist_boundary(&runtime, last, 44.);
        send(&mut runtime, "alice", finish);
        assert_eq!(
            runtime.room_playlist_state("room1").index,
            Some(i64::from(!last))
        );
        assert_eq!(
            runtime.room_participant_status_scopes["room1"].terminal,
            last
        );
    }
}

#[test]
fn automatic_next_and_final_pause_recheck_the_selected_duration_and_refresh_the_sender() {
    use sorotte_protocol::file_privacy::{PRIVACY_HIDDEN_FILENAME as hidden, privacy_hash};
    let hash = privacy_hash("one");
    for last in [false, true] {
        for (short, late, extends) in [
            ("one", "one", true),
            ("one", &hash, true),
            ("one", hidden, false),
            (hidden, hidden, true),
            ("one", "other", false),
            ("other", "one", true),
        ] {
            let mut runtime = completion_room();
            if last {
                runtime.room_playlist_state_mut("room1").files.truncate(1);
            }
            let send = send_and_acknowledge;
            let file = |name: &str, duration| serde_json::json!({"Set":{"file":{"name":name,"duration":duration}}});
            send(&mut runtime, "alice", file(short, 44));
            let stale = playlist_boundary(&runtime, last, 44.);
            let old = completion_request(&runtime, "alice");
            let before = runtime.transport_authority_revision_for_room("room1");
            send(&mut runtime, "bob", file(late, 50));
            if extends {
                for request in [stale.clone(), if last { stale.clone() } else { old }] {
                    let correction = send(&mut runtime, "alice", request);
                    assert!(correction.iter().all(|m| m.client_id == "alice"));
                    for tag in [
                        "\"List\"",
                        "sorotteCompletionRetry",
                        "sorotteTransportRevision",
                    ] {
                        assert!(
                            correction.iter().any(|m| m.line.contains(tag)),
                            "{short} {late} {last} {tag}"
                        );
                    }
                    assert_eq!(
                        runtime.transport_authority_revision_for_room("room1"),
                        before
                    );
                    assert_eq!(runtime.room_playlist_state("room1").index, Some(0));
                    assert!(!runtime.room_playback_state("room1").paused);
                }
            }
            let request = if extends {
                playlist_boundary(&runtime, last, 50.)
            } else {
                stale
            };
            send(&mut runtime, "alice", request);
            assert_eq!(
                runtime.room_participant_status_scopes["room1"].terminal, last,
                "{short} {late}"
            );
            assert_eq!(
                runtime.room_playlist_state("room1").index,
                Some(i64::from(!last))
            );
        }
    }
    let mut runtime = completion_room();
    send_and_acknowledge(
        &mut runtime,
        "bob",
        serde_json::json!({"Set":{"file":{"name":"one","duration":99}}}),
    );
    send_and_acknowledge(
        &mut runtime,
        "alice",
        serde_json::json!({"Set":{"playlistIndex":{"index":1}}}),
    );
    assert_eq!(runtime.room_playlist_state("room1").index, Some(1));
}

#[test]
fn temporary_playlist_extensions_restore_replay_only_for_the_same_paused_occurrence() {
    let file = |name: &str, duration| serde_json::json!({"Set":{"file":{"name":name,"duration":duration}}});
    let move_to = |name: &str| serde_json::json!({"Set":{"room":{"name":name}}});
    let send = send_and_acknowledge;
    let scope = |runtime: &ServerRuntime| runtime.room_participant_status_scopes["room1"];
    for case in [
        "withdraw",
        "disconnect",
        "move",
        "replace",
        "shorten",
        "append",
        "resume",
        "seek",
        "reselect",
        "same",
        "publisher-left",
    ] {
        let mut runtime = completion_room();
        runtime.room_playlist_state_mut("room1").files.truncate(1);
        send(&mut runtime, "alice", file("one", 44));
        let end = playlist_boundary(&runtime, true, 44.);
        send(&mut runtime, "alice", end);
        let confirmed = scope(&runtime);
        assert!(confirmed.terminal);
        send(&mut runtime, "bob", file("alternate", 55));
        assert_eq!(scope(&runtime), confirmed);
        if case == "move" {
            send(&mut runtime, "bob", move_to("other"));
        }
        let mut changed = send(&mut runtime, "bob", file("one", 50));
        if case == "move" {
            assert!(scope(&runtime).terminal);
            changed = send(&mut runtime, "bob", move_to("room1"));
        }
        assert!(
            changed.iter().any(|m| m.client_id == "alice"
                && m.line.contains("sorotteTransportRevision")
                && !m.line.contains("sorottePlaylistEnded")),
            "{case}"
        );
        let suspended = scope(&runtime);
        assert!(!suspended.terminal);
        assert_eq!(
            suspended.transport_revision,
            confirmed.transport_revision + 1
        );
        assert_eq!(runtime.room_playback_state("room1").position, 44.);
        send(&mut runtime, "bob", file("one", 51));
        assert_eq!(scope(&runtime), suspended);
        match case {
            "resume" | "seek" | "same" => {
                // A Syncplay peer can resume directly, without first
                // submitting a separate readiness intent.
                if case == "resume" {
                    send(
                        &mut runtime,
                        "legacy",
                        serde_json::json!({"Hello":{"username":"legacy","room":{"name":"room1"},"version":"1.7.5"}}),
                    );
                }
                send(
                    &mut runtime,
                    if case == "resume" { "legacy" } else { "alice" },
                    serde_json::json!({"State":{"playstate":{
                    "position":if case=="seek" {13.} else {44.},"paused":case!="resume","doSeek":true,
                    "sorotteTransportRevision":suspended.transport_revision}}}),
                );
                assert!(
                    scope(&runtime).transport_revision > suspended.transport_revision,
                    "{case}"
                );
            }
            "append" => {
                send(
                    &mut runtime,
                    "alice",
                    serde_json::json!({"Set":{"playlistChange":{"files":["one","next"]}}}),
                );
            }
            "reselect" => {
                send(
                    &mut runtime,
                    "alice",
                    serde_json::json!({"Set":{"playlistIndex":{"index":0}}}),
                );
            }
            "publisher-left" => {
                runtime.handle_transport_disconnect_fanout("alice").unwrap();
            }
            _ => {}
        }
        match case {
            "disconnect" => {
                runtime.handle_transport_disconnect_fanout("bob").unwrap();
            }
            "move" => {
                send(&mut runtime, "bob", move_to("other"));
            }
            "replace" => {
                send(&mut runtime, "bob", file("other", 51));
            }
            "shorten" => {
                send(&mut runtime, "bob", file("one", 44));
            }
            _ => {
                send(&mut runtime, "bob", serde_json::json!({"Set":{"file":{}}}));
            }
        }
        assert_eq!(
            scope(&runtime).terminal,
            !matches!(case, "resume" | "seek" | "reselect"),
            "{case}"
        );
    }
}

#[test]
fn clear_retires_every_publication_before_the_next_snapshot_or_end_check() {
    for isolated in [false, true] {
        let mut runtime = completion_room();
        runtime.isolate_rooms = isolated;
        let old = r#"{"Set":{"file":{"name":"Past.webm","duration":50}}}"#;
        for id in ["alice", "bob"] {
            runtime.handle_line_fanout(id, old).unwrap();
        }
        let cleared = runtime
            .handle_line_fanout("alice", r#"{"Set":{"playlistChange":{"files":[]}}}"#)
            .unwrap();
        for id in ["alice", "bob"] {
            assert!(runtime.sessions[id].file.is_none());
            assert!(runtime.sessions[id].file_evidence.is_none());
            let snapshot = cleared
                .iter()
                .find(|frame| frame.client_id == id && frame.line.contains("\"List\""))
                .unwrap();
            assert!(!snapshot.line.contains("Past.webm"));
        }
        let fresh = runtime
            .handle_line_fanout(
                "bob",
                r#"{"Set":{"file":{"name":"Current.webm","duration":44}}}"#,
            )
            .unwrap();
        assert!(fresh.iter().any(|msg| msg.line.contains("Current.webm")));
        let before = runtime.transport_authority_revision_for_room("room1");
        let late = runtime
            .handle_line_fanout("alice", r#"{"Set":{"file":{}}}"#)
            .unwrap();
        assert!(!late.iter().any(|msg| msg.line.contains("playstate")));
        assert_eq!(
            runtime.transport_authority_revision_for_room("room1"),
            before
        );
        assert!(
            runtime.list_rooms_snapshot()["room1"]["alice"]
                .file
                .as_ref()
                .unwrap()
                .as_object()
                .unwrap()
                .is_empty()
        );
        assert!(runtime.sessions["bob"].file_evidence.is_some());
        runtime.handle_line_fanout("alice", old).unwrap();
        assert!(runtime.sessions["alice"].file_evidence.is_some());
    }
}
