use super::*;

fn replies(f: &mut SeekFixture, echo: StatePayload) -> Vec<StatePayload> {
    assert!(
        f.runtime
            .run_state_sync_reconcile_with_inbound_state_with_ping_at(echo, false, 1.3)
    );
    f.runtime
        .deliver_queued_protocol_messages()
        .into_iter()
        .filter_map(|msg| match msg {
            ProtocolMessage::State(frame) => Some(frame.state),
            _ => None,
        })
        .collect()
}

fn queued(frames: &[StatePayload]) -> Vec<&StatePayload> {
    frames
        .iter()
        .filter(|state| {
            state.playstate.as_ref().is_some_and(|p| {
                p.extra
                    .contains_key(sorotte_protocol::SOROTTE_QUEUED_TRANSPORT)
            })
        })
        .collect()
}

fn accept(state: &StatePayload) -> StatePayload {
    let sample = state.playstate.as_ref().unwrap();
    let mut echo = pause_mutation_echo(state);
    echo.playstate = Some(
        echo.playstate
            .unwrap()
            .with_position(sample.position.unwrap())
            .with_do_seek(sample.do_seek == Some(true)),
    );
    echo
}

#[test]
fn relative_edits_and_undo_wait_for_the_admitted_seek_and_preserve_history() {
    for undo_count in 0..=2 {
        let mut f = SeekFixture::new();
        f.runtime.session.record_seek_origin(4.);
        f.seek();
        assert!(f.runtime.run_seek_by_offset(5.).unwrap());
        assert!(f.runtime.run_seek_by_offset(7.).unwrap());
        for _ in 0..undo_count {
            assert!(f.runtime.run_undo_seek().unwrap());
        }
        assert!(f.runtime.deliver_queued_protocol_messages().is_empty());
        assert_eq!(
            f.runtime.session.last_seek_position_before_manual_seek(),
            Some(4.)
        );
        let echo = f.echo();
        let frames = replies(&mut f, echo);
        assert_eq!(
            frames[0]
                .ignoring_on_the_fly
                .as_ref()
                .and_then(|i| i.server),
            Some(1)
        );
        assert_eq!(
            f.runtime.session.last_seek_position_before_manual_seek(),
            Some(0.)
        );
        let follow = queued(&frames);
        if undo_count == 2 {
            assert!(follow.is_empty());
            continue;
        }
        assert_eq!(follow.len(), 1);
        let p = follow[0].playstate.as_ref().unwrap();
        assert_eq!(p.position, Some(if undo_count == 0 { 23. } else { 16. }));
        assert_eq!(p.transport_revision().unwrap(), Some(35));
        assert_eq!(
            p.extra[sorotte_protocol::SOROTTE_QUEUED_TRANSPORT]["transportRevision"],
            35
        );
        assert_eq!(p.paused, Some(true));
        assert_eq!(p.do_seek, Some(true));
        let frames = replies(&mut f, accept(follow[0]));
        assert!(queued(&frames).is_empty());
        assert_eq!(
            f.runtime.session.last_seek_position_before_manual_seek(),
            Some(if undo_count == 0 { 16. } else { 11. })
        );
        assert!(
            f.runtime
                .playback_coordination
                .local_seek_correction_is_current(&f.runtime.session)
        );
    }
}

#[test]
fn delayed_periodic_counters_cannot_release_a_seek_or_its_queued_successor() {
    for revision in [33, 34] {
        for queue_next in [false, true] {
            let mut f = SeekFixture::new();
            f.seek();
            f.queue_observation(true, 11.);
            f.runtime.drain_player_transport_coordination(1.2).unwrap();
            f.runtime.player.commands.clear();
            // A delayed heartbeat from the previous command can reuse the
            // same client counter. It can also be followed by a plain clock.
            let mut clock = StatePayload::new()
                .with_playstate(
                    PlaystatePayload::new()
                        .with_position(0.)
                        .with_paused(true)
                        .with_set_by("bob")
                        .with_do_seek(false)
                        .with_transport_revision(revision),
                )
                .with_ignoring_on_the_fly(
                    IgnoringOnTheFlyPayload::new().with_client(f.seek_counter),
                );
            for _ in 0..3 {
                let response = f.reconcile(clock.clone());
                assert!(response.playstate.is_none());
                assert_eq!(
                    f.runtime.session.client_ignoring_on_the_fly(),
                    f.seek_counter
                );
                f.runtime
                    .run_desync_correction_if_needed(1.35, true, false, true)
                    .unwrap();
                clock.ignoring_on_the_fly = None;
            }
            assert!(
                !f.runtime
                    .player
                    .commands
                    .iter()
                    .any(|c| matches!(c, PlayerCommand::SetPosition(_)))
            );
            if queue_next {
                assert!(f.runtime.run_seek_by_offset(4.).unwrap());
                assert!(f.runtime.deliver_queued_protocol_messages().is_empty());
            }
            let echo = f.echo();
            let frames = replies(&mut f, echo);
            let next = queued(&frames);
            assert_eq!(next.len(), usize::from(queue_next));
            if queue_next {
                let p = next[0].playstate.as_ref().unwrap();
                assert_eq!(p.position, Some(15.));
                assert_eq!(p.transport_revision().unwrap(), Some(35));
            }
        }
    }
}

#[test]
fn a_periodic_counter_cannot_release_a_seek_waiting_for_play_or_pause() {
    for paused in [false, true] {
        let mut f = SeekFixture::with_paused(!paused);
        let change = emit_pause_mutation(&mut f, paused);
        let mut clock = change.clone();
        let p = clock.playstate.as_mut().unwrap();
        p.paused = Some(!paused);
        p.set_by = Some("bob".into());
        f.reconcile(clock);
        assert!(f.runtime.run_seek_to_position(8.).unwrap());
        assert!(f.runtime.deliver_queued_protocol_messages().is_empty());
        let frames = replies(&mut f, accept(&change));
        let next = queued(&frames);
        assert_eq!(next.len(), 1);
        let seek = next[0].playstate.as_ref().unwrap();
        assert_eq!(seek.position, Some(8.));
        assert_eq!(seek.transport_revision().unwrap(), Some(35));
        assert_eq!(seek.paused, Some(paused));
    }
}

#[test]
fn pending_seek_never_survives_a_rejection_or_lifecycle_boundary() {
    for change in [
        "counter",
        "rejected",
        "author",
        "newer",
        "switch",
        "connection",
        "media",
        "selection",
        "undo",
    ] {
        let mut f = SeekFixture::new();
        f.runtime.session.record_seek_origin(4.);
        f.seek();
        assert!(f.runtime.run_seek_to_position(17.).unwrap());
        let mut echo = f.echo();
        match change {
            "counter" => {
                echo.ignoring_on_the_fly.as_mut().unwrap().client = Some(f.seek_counter + 1)
            }
            "rejected" => {
                let p = echo.playstate.as_mut().unwrap();
                p.extra.insert(
                    sorotte_protocol::SOROTTE_ACCEPTED_SEEK.into(),
                    serde_json::Value::Null,
                );
                p.extra.insert(
                    sorotte_protocol::SOROTTE_TRANSPORT_REJECTED.into(),
                    true.into(),
                );
            }
            "author" => echo.playstate.as_mut().unwrap().set_by = Some("bob".into()),
            "newer" => {
                echo.playstate = Some(echo.playstate.take().unwrap().with_transport_revision(38))
            }
            "switch" => assert!(f.runtime.run_set_room("other").unwrap()),
            "connection" => f
                .runtime
                .playback_coordination
                .begin_protocol_connection_generation(&f.runtime.session),
            "media" => {
                f.runtime.prepare_playback_media(
                    LogicalMediaId::new("other").unwrap(),
                    MediaTransportKind::LocalFile,
                    1.2,
                );
            }
            "selection" => {
                f.runtime
                    .session_mut()
                    .apply_message_json_at(
                        r#"{"Set":{"playlistChange":{"files":["new.webm"]}}}"#,
                        1.25,
                    )
                    .unwrap();
            }
            "undo" => assert!(f.runtime.run_undo_seek().unwrap()),
            _ => unreachable!(),
        }
        let frames = replies(&mut f, echo);
        assert!(queued(&frames).is_empty(), "{change}");
        if matches!(change, "counter" | "rejected" | "author" | "newer") {
            assert_eq!(
                f.runtime.session.last_seek_position_before_manual_seek(),
                Some(4.),
                "{change}"
            );
        }
    }
}

fn at_end() -> SeekFixture {
    let mut f = SeekFixture::new();
    f.runtime.session_mut().apply_message_json_at(r#"{"State":{"playstate":{"position":20,"paused":true,"doSeek":false,"setBy":"bob","sorotteTransportRevision":35,"sorottePlaylistEnded":true}}}"#,1.1).unwrap();
    f.queue_observation(true, 19.95);
    f
}

#[test]
fn undo_of_a_seek_from_either_clipped_frame_uses_the_room_origin_only_after_admission() {
    for (room, offset, frame) in [
        (1., -9., 0.),
        (17., 8., 19.95),
        (17., -9., 8.),
        (23., 0., 19.95),
        (23., -2., 19.95),
    ] {
        for outcome in ["accept", "reject", "early"] {
            let mut f = SeekFixture::new();
            f.runtime.pending_ordered_local_file_updates.push_back(
                LocalFileUpdate::new("episode.mkv")
                    .with_path("episode.mkv")
                    .with_duration_seconds(20.),
            );
            let state = serde_json::json!({"State": {"playstate": {
                "position": room, "paused": true, "setBy": "bob", "sorotteTransportRevision": 35
            }}});
            f.runtime
                .session_mut()
                .apply_message_json_at(&state.to_string(), 1.1)
                .unwrap();
            f.runtime.session.record_seek_origin(3.);
            f.runtime
                .set_local_playback_offset_seconds(offset, 1.1)
                .unwrap();
            f.queue_observation(true, frame);
            let first = f.emit_seek();
            assert_eq!(
                f.runtime.session.last_seek_position_before_manual_seek(),
                Some(3.)
            );
            let mut echo = accept(&first);
            if outcome == "reject" {
                echo.playstate.as_mut().unwrap().set_by = Some("bob".into());
            } else if outcome == "early" {
                assert!(f.runtime.run_undo_seek().unwrap());
            }
            let frames = replies(&mut f, echo);
            let follow = queued(&frames);
            if outcome == "early" {
                assert_eq!(follow.len(), 1);
                assert_eq!(follow[0].playstate.as_ref().unwrap().position, Some(room));
            } else {
                assert!(follow.is_empty());
            }
            assert_eq!(
                f.runtime.session.last_seek_position_before_manual_seek(),
                Some(if outcome == "reject" { 3. } else { room })
            );
        }
    }
}

#[test]
fn moving_an_offset_at_the_last_frame_does_not_require_a_second_eof_event() {
    for paused in [true, false] {
        let mut f = SeekFixture::new();
        let r = &mut f.runtime;
        let state = serde_json::json!({"State":{"playstate":{
            "position": 16., "paused": paused, "setBy": "bob", "sorotteTransportRevision": 35
        }}});
        r.session_mut()
            .apply_message_json_at(&state.to_string(), 1.)
            .unwrap();
        r.last_local_file_update =
            Some(LocalFileUpdate::new("episode.mkv").with_duration_seconds(20.));
        r.set_local_playback_offset_seconds(8., 1.).unwrap();
        r.player.commands.clear();
        // Even before EOF is delivered, both offsets select the same frame.
        r.set_local_playback_offset_seconds(11., 1.).unwrap();
        assert!(r.player.commands.is_empty());
        assert!(!r.playback_coordination.releasing_end_frame);
        r.set_local_playback_offset_seconds(0., 1.).unwrap();
        assert_eq!(r.player.commands, [PlayerCommand::SetPosition(16.)]);
        assert!(r.playback_coordination.releasing_end_frame);
        r.playback_coordination
            .update_desired_from_session(&r.session, 1.);
        assert!(!r.playback_coordination.releasing_end_frame);
        assert_eq!(
            r.playback_coordination
                .desired_fingerprint
                .as_ref()
                .unwrap()
                .paused,
            paused
        );
        assert!(r.deliver_queued_protocol_messages().is_empty());
    }
}

#[test]
fn toggle_and_relative_seek_follow_the_room_when_a_shorter_player_has_ended() {
    let mut f = SeekFixture::with_paused(false);
    let now = unix_wall_clock_time_seconds();
    let state = serde_json::json!({"State": {"playstate": {
        "position": 14., "paused": false, "setBy": "bob", "sorotteTransportRevision": 35
    }}});
    f.runtime
        .session_mut()
        .apply_message_json_at(&state.to_string(), now - 1.)
        .unwrap();
    // Reacquiring a snapshot invalidates any earlier terminal event.
    f.queue_observation(true, 13.95);
    f.runtime.drain_ordered_player_events(now).unwrap();
    f.runtime
        .observe_external_player_end_of_file(
            LocalFileUpdate::new("episode.mkv").with_duration_seconds(14.),
            Some(14.),
            now,
        )
        .unwrap();
    assert_eq!(f.runtime.held_room_position_at(now), Some(15.));
    assert_eq!(f.runtime.pending_command_pause(), Some(false));
    assert!(f.runtime.run_toggle_pause().unwrap());
    assert_eq!(f.runtime.pending_command_pause(), Some(true));
    assert!(f.runtime.run_toggle_pause().unwrap());
    assert_eq!(f.runtime.pending_command_pause(), Some(false));
    assert!(f.runtime.run_seek_by_offset(-10.).unwrap());
    f.seek_base_revision = 35;
    let seek = f.take_issued_seek().playstate.unwrap();
    assert!((5.0..6.0).contains(&seek.position.unwrap()));
}

#[test]
fn terminal_skips_preserve_undo_until_a_rewind_is_pending() {
    let mut f = at_end();
    f.runtime.session.record_seek_origin(7.);
    for value in [20., 21., 100.] {
        assert!(!f.runtime.run_seek_to_position(value).unwrap());
        assert!(!f.runtime.run_seek_by_offset(value - 20.).unwrap());
        assert_eq!(
            f.runtime.session.last_seek_position_before_manual_seek(),
            Some(7.)
        );
    }
    assert!(f.runtime.deliver_queued_protocol_messages().is_empty());
}

#[test]
fn the_active_file_can_still_bind_its_first_matching_playlist_selection_once() {
    let mut f = SeekFixture::new();
    let r = &mut f.runtime;
    r.last_local_file_update = Some(LocalFileUpdate::new("episode.mkv").with_duration_seconds(20.));
    assert!(!r.confirm_initial_playlist_selection_for_current_player());
    r.session_mut()
        .apply_message_json(
            r#"{"Set":{"playlistChange":{"files":["episode.mkv"],"sorottePlaylistEpoch":1}}}"#,
        )
        .unwrap();
    r.session_mut()
        .apply_message_json(r#"{"Set":{"playlistIndex":{"index":0,"sorottePlaylistEpoch":2}}}"#)
        .unwrap();
    assert!(r.confirm_initial_playlist_selection_for_current_player());
    assert!(!r.confirm_initial_playlist_selection_for_current_player());
}

#[test]
fn a_pending_rewind_can_return_to_the_endpoint_only_after_admission() {
    for mode in [
        "relative",
        "absolute",
        "overshoot",
        "undo",
        "replace",
        "reject",
        "switch",
    ] {
        let mut f = at_end();
        assert!(f.runtime.run_seek_by_offset(-6.).unwrap());
        f.seek_base_revision = 35;
        let rewind = f.take_issued_seek();
        assert_eq!(rewind.playstate.as_ref().unwrap().position, Some(14.));
        match mode {
            "absolute" => assert!(f.runtime.run_seek_to_position(20.).unwrap()),
            "overshoot" => assert!(f.runtime.run_seek_to_position(35.).unwrap()),
            _ => assert!(f.runtime.run_seek_by_offset(6.).unwrap()),
        }
        assert!(!f.runtime.run_seek_by_offset(6.).unwrap());
        match mode {
            "undo" => assert!(f.runtime.run_undo_seek().unwrap()),
            "replace" => assert!(f.runtime.run_seek_by_offset(-4.).unwrap()),
            _ => (),
        }
        assert!(f.runtime.deliver_queued_protocol_messages().is_empty());
        if mode == "switch" {
            assert!(f.runtime.run_set_room("other").unwrap());
        }
        let mut echo = accept(&rewind);
        if mode == "reject" {
            echo.playstate.as_mut().unwrap().set_by = Some("bob".into());
        }
        let frames = replies(&mut f, echo);
        let follow = queued(&frames);
        if matches!(mode, "undo" | "reject" | "switch") {
            assert!(follow.is_empty(), "{mode}");
            continue;
        }
        assert_eq!(follow.len(), 1, "{mode}");
        let p = follow[0].playstate.as_ref().unwrap();
        assert_eq!(p.position, Some(if mode == "replace" { 16. } else { 20. }));
        assert_eq!(p.transport_revision().unwrap(), Some(36));
        assert!(queued(&replies(&mut f, accept(follow[0]))).is_empty());
        assert_eq!(
            f.runtime.session.last_seek_position_before_manual_seek(),
            Some(if mode == "replace" { 20. } else { 14. })
        );
    }
}

#[test]
fn replay_followup_changes_position_and_pause_independently_and_waits_for_the_right_ack() {
    for mode in [
        "toggle", "pause", "twice", "play", "switch", "counter", "conflict",
    ] {
        let mut f = at_end();
        assert!(f.runtime.run_set_paused(false).unwrap());
        assert!(f.runtime.run_state_sync_heartbeat_with_ping(false));
        let replay = f.take_response();
        assert_eq!(replay.playstate.as_ref().unwrap().position, Some(0.));
        // The decoder still reports the old paused last frame.
        f.queue_observation(true, 19.95);
        assert!(f.runtime.run_seek_by_offset(8.).unwrap());
        match mode {
            "pause" => assert!(f.runtime.run_set_paused(true).unwrap()),
            "play" => assert!(f.runtime.run_set_paused(false).unwrap()),
            _ => assert!(f.runtime.run_toggle_pause().unwrap()),
        }
        if mode == "twice" {
            assert!(f.runtime.run_toggle_pause().unwrap())
        }
        assert!(
            f.runtime.deliver_queued_protocol_messages().is_empty(),
            "{mode}"
        );
        let mut echo = accept(&replay);
        match mode {
            "switch" => assert!(f.runtime.run_set_room("other").unwrap()),
            "counter" => echo.ignoring_on_the_fly.as_mut().unwrap().client = None,
            "conflict" => echo.playstate.as_mut().unwrap().set_by = Some("bob".into()),
            _ => (),
        }
        let frames = replies(&mut f, echo);
        let follow = queued(&frames);
        if matches!(mode, "switch" | "counter" | "conflict") {
            assert!(follow.is_empty(), "{mode}");
            continue;
        }
        assert_eq!(follow.len(), 1, "{mode}");
        let p = follow[0].playstate.as_ref().unwrap();
        assert_eq!(p.transport_revision().unwrap(), Some(36));
        assert_eq!(p.position, Some(8.));
        assert_eq!(p.paused, Some(matches!(mode, "toggle" | "pause")), "{mode}");
    }
}

#[test]
fn reversing_an_ordinary_command_before_either_ack_is_not_a_noop() {
    for paused in [true, false] {
        for toggle in [true, false] {
            let mut f = SeekFixture::with_paused(paused);
            let crate::ConnectionPhase::Active(caps) =
                &mut f.runtime.session.model.connection.phase
            else {
                panic!("expected active session")
            };
            caps.readiness = false;
            assert!(!f.runtime.session.server_readiness_supported());
            assert!(f.runtime.run_set_paused(!paused).unwrap());
            assert!(f.runtime.run_state_sync_heartbeat_with_ping(false));
            let first = f.take_response();
            assert_eq!(first.playstate.as_ref().unwrap().paused, Some(!paused));

            // mpv and the room still agree on the original state. Only the
            // outstanding command says that the user's reversal is a change.
            f.queue_observation(paused, 0.);
            let sent = if toggle {
                f.runtime.run_toggle_pause()
            } else {
                f.runtime.run_set_paused(paused)
            };
            assert!(sent.unwrap(), "initial pause={paused}, toggle={toggle}");
            assert!(f.runtime.deliver_queued_protocol_messages().is_empty());
            assert!(f.runtime.run_state_sync_heartbeat_with_ping(false));
            assert!(f.take_response().playstate.is_none());
            assert!(f.reconcile(accept(&first)).playstate.is_none());
            f.queue_observation(paused, 0.1);
            assert!(f.runtime.run_state_sync_heartbeat_with_ping(false));
            let p = f.take_response().playstate.unwrap();
            assert_eq!(p.transport_revision().unwrap(), Some(35));
            assert_eq!(p.paused, Some(paused));
            assert_ne!(p.do_seek, Some(true));
        }
    }
}

#[test]
fn a_forced_readiness_clock_cannot_repeat_replay_or_lose_the_next_seek() {
    let mut f = at_end();
    assert!(f.runtime.run_set_paused(false).unwrap());
    assert!(f.runtime.run_state_sync_heartbeat_with_ping(false));
    let first = f.take_response();
    let counter = first.ignoring_on_the_fly.as_ref().unwrap().client.unwrap();
    let interim = StatePayload::new()
        .with_ignoring_on_the_fly(
            IgnoringOnTheFlyPayload::new()
                .with_client(counter)
                .with_server(1),
        )
        .with_playstate(
            PlaystatePayload::new()
                .with_position(20.)
                .with_paused(true)
                .with_do_seek(false)
                .with_transport_revision(35),
        );
    let frames = replies(&mut f, interim);
    assert!(frames.iter().all(|frame| frame.playstate.is_none()));
    assert!(frames.iter().any(|frame| {
        frame
            .ignoring_on_the_fly
            .as_ref()
            .is_some_and(|i| i.server == Some(1))
    }));
    assert!(f.runtime.run_state_sync_heartbeat_with_ping(false));
    assert!(
        f.take_response().playstate.is_none(),
        "a second replay races the follow-up"
    );
    assert!(f.runtime.run_seek_to_position(14.).unwrap());
    assert!(f.runtime.deliver_queued_protocol_messages().is_empty());
    let frames = replies(&mut f, accept(&first));
    let follow = queued(&frames);
    assert_eq!(follow.len(), 1);
    assert_eq!(follow[0].playstate.as_ref().unwrap().position, Some(14.));
    replies(&mut f, accept(follow[0]));
    assert!(
        f.runtime
            .playback_coordination
            .local_seek_correction_is_current(&f.runtime.session)
    );
}

#[test]
fn an_interim_clock_cannot_repeat_replay_or_erase_a_queued_pause() {
    let mut f = at_end();
    assert!(f.runtime.run_set_paused(false).unwrap());
    assert!(f.runtime.run_state_sync_heartbeat_with_ping(false));
    let replay = f.take_response();
    assert!(f.runtime.run_toggle_pause().unwrap());
    let interim = StatePayload::new().with_playstate(
        PlaystatePayload::new()
            .with_position(20.)
            .with_paused(true)
            .with_transport_revision(35),
    );
    for reply in replies(&mut f, interim) {
        assert!(reply.playstate.is_none());
    }
    let frames = replies(&mut f, accept(&replay));
    let pause = queued(&frames)[0];
    assert_eq!(pause.playstate.as_ref().unwrap().paused, Some(true));
    assert_eq!(pause.playstate.as_ref().unwrap().do_seek, Some(false));
    replies(&mut f, accept(pause));
    assert!(
        f.runtime
            .playback_coordination
            .local_seek_correction_is_current(&f.runtime.session)
    );
}

#[test]
fn replay_of_a_retained_frame_survives_offset_changes_without_another_player_sample() {
    for offsets in [&[3.][..], &[5., 3.], &[25., 3.]] {
        let mut f = at_end();
        let batch = f.runtime.player.ordered_batches.back_mut().unwrap();
        batch
            .authoritative_snapshot
            .as_mut()
            .unwrap()
            .transport
            .phase = SnapshotField::Known(PlayerTransportPhase::Ended);
        f.runtime.drain_player_transport_coordination(1.1).unwrap();
        f.runtime.player.commands.clear();
        f.runtime.last_local_file_update =
            Some(LocalFileUpdate::new("episode.mkv").with_duration_seconds(20.));
        for offset in offsets {
            f.runtime
                .set_local_playback_offset_seconds(*offset, 1.2)
                .unwrap();
        }
        assert!(
            f.runtime
                .playback_coordination
                .latest_position_observation
                .is_none()
        );
        assert!(f.runtime.run_set_paused(false).unwrap());
        assert!(f.runtime.run_state_sync_heartbeat_with_ping(false));
        let replay = f.take_response();
        assert_eq!(replay.playstate.as_ref().unwrap().position, Some(0.));
        assert!(
            !f.runtime
                .player
                .commands
                .iter()
                .any(|c| matches!(c, PlayerCommand::SetPosition(_)))
        );
        replies(&mut f, accept(&replay));
        for now in [1.3, 1.31, 1.32] {
            f.runtime.drain_player_transport_coordination(now).unwrap();
        }
        let positions: Vec<_> = f
            .runtime
            .player
            .commands
            .iter()
            .filter_map(|c| match c {
                PlayerCommand::SetPosition(position) => Some(*position),
                _ => None,
            })
            .collect();
        assert_eq!(positions, [3.], "{offsets:?}");
    }
}

#[test]
fn toggle_after_admission_uses_play_while_the_player_still_reports_its_last_frame() {
    let mut f = at_end();
    assert!(f.runtime.run_set_paused(false).unwrap());
    assert!(f.runtime.run_state_sync_heartbeat_with_ping(false));
    let replay = f.take_response();
    replies(&mut f, accept(&replay));
    assert!(
        f.runtime
            .playback_coordination
            .local_seek_correction_is_current(&f.runtime.session)
    );
    f.queue_observation(true, 19.95);
    assert!(f.runtime.run_toggle_pause().unwrap());
    assert_eq!(
        f.runtime
            .playback_coordination
            .active_local_pause_intent(&f.runtime.session),
        Some(true)
    );
}

#[test]
fn a_pause_already_applied_at_the_player_needs_no_seek_on_admission() {
    let mut f = SeekFixture::with_paused(false);
    let pause = emit_pause_mutation(&mut f, true);
    replies(&mut f, accept(&pause));
    assert!(
        !f.runtime
            .playback_coordination
            .local_seek_correction_is_current(&f.runtime.session)
    );
}

// Explore permutations independently of mpv timing. An outstanding replay
// starts at zero, playing, even though every input sees the final frame.
#[test]
fn replay_bursts_coalesce_to_one_transport_without_losing_either_axis() {
    for mut sequence in 0..125 {
        let mut f = at_end();
        assert!(f.runtime.run_set_paused(false).unwrap());
        assert!(f.runtime.run_state_sync_heartbeat_with_ping(false));
        let first = f.take_response();
        let mut position = None;
        let mut paused = false;
        let id = sequence;
        for _ in 0..3 {
            f.queue_observation(true, 19.95);
            match sequence % 5 {
                0 => {
                    paused = !paused;
                    assert!(f.runtime.run_toggle_pause().unwrap());
                }
                1 | 2 => {
                    paused = sequence % 5 == 1;
                    assert!(f.runtime.run_set_paused(paused).unwrap());
                }
                3 => {
                    position = Some(7.);
                    assert!(f.runtime.run_seek_to_position(7.).unwrap());
                }
                _ => {
                    position = Some(position.unwrap_or(0.) + 2.);
                    assert!(f.runtime.run_seek_by_offset(2.).unwrap());
                }
            }
            sequence /= 5;
        }
        assert!(
            f.runtime.deliver_queued_protocol_messages().is_empty(),
            "sequence {id}"
        );
        let frames = replies(&mut f, accept(&first));
        let follow = queued(&frames);
        assert_eq!(
            follow.len(),
            usize::from(paused || position.is_some()),
            "sequence {id}"
        );
        if let Some(follow) = follow.first() {
            let p = follow.playstate.as_ref().unwrap();
            assert_eq!(p.paused, Some(paused), "sequence {id}");
            assert_eq!(p.do_seek, Some(position.is_some()), "sequence {id}");
            assert_eq!(p.position, Some(position.unwrap_or(0.)), "sequence {id}");
            assert!(
                queued(&replies(&mut f, accept(&first))).is_empty(),
                "duplicate echo {id}"
            );
        }
    }
}

#[test]
fn an_offset_hold_tracks_room_time_without_creating_room_pause_or_seek() {
    let mut f = SeekFixture::new();
    let r = &mut f.runtime;
    r.set_local_playback_offset_seconds(-6., 1.).unwrap();
    r.session.apply_message_json_at(r#"{"State":{"playstate":{"position":1,"paused":false,"doSeek":true,"setBy":"bob","sorotteTransportRevision":35}}}"#,1.).unwrap();
    for (now, held) in [(1., true), (5.9, true), (6.1, false)] {
        assert_eq!(r.holding_first_frame(now), held);
        r.playback_coordination
            .update_desired_from_session(&r.session, now);
        let target = r
            .playback_coordination
            .desired_fingerprint
            .as_ref()
            .unwrap();
        assert_eq!(target.paused, held);
        assert_eq!(target.offset_held, held);
        assert_eq!(
            r.session.current_room_playstate().unwrap().paused,
            Some(false)
        );
        assert!(r.playback_coordination.pending_local_pause_intent.is_none());
        if held {
            assert_eq!(r.player_position_for_room(target.position_seconds), 0.);
        }
    }
    r.session.apply_message_json_at(r#"{"State":{"playstate":{"position":2,"paused":true,"doSeek":true,"setBy":"bob","sorotteTransportRevision":36}}}"#,6.2).unwrap();
    assert!(r.holding_first_frame(30.));
    r.set_local_playback_offset_seconds(0., 30.).unwrap();
    assert!(!r.holding_first_frame(30.));
}
