use super::*;
use sorotte_player_api::PlayerSeekableRange;

#[test]
fn reaching_a_clipped_end_is_not_a_native_seek_but_leaving_it_is() {
    use PlayerTransportPhase::{ReadyPaused, Seeking};
    for (offset, target, boundary) in [(8., 20., 23.95), (0., 28., 23.95)] {
        let mut fixture = SeekFixture::new();
        fixture.runtime.last_local_file_update =
            Some(LocalFileUpdate::new("episode.mkv").with_duration_seconds(24.));
        fixture.runtime.playback_coordination.local_offset_seconds = offset;
        fixture.runtime.session_mut().apply_message_json_at(
            &format!(r#"{{"State":{{"playstate":{{"position":{target},"paused":true,"doSeek":false,"setBy":"alice","sorotteTransportRevision":35}}}}}}"#),
            1.1
        ).unwrap();
        for (phase, pos) in [
            (ReadyPaused, 10.),
            (Seeking, 10.),
            (ReadyPaused, boundary),
            (ReadyPaused, boundary),
        ] {
            native_delta(&mut fixture, phase, pos);
        }
        assert!(
            fixture
                .runtime
                .playback_coordination
                .unacknowledged_local_seek
                .is_none()
        );
        native_delta(&mut fixture, Seeking, boundary);
        assert!(fixture.runtime.awaiting_native_seek_sample(1.7));
        native_delta(&mut fixture, ReadyPaused, 20.);
        native_delta(&mut fixture, ReadyPaused, 20.);
        let seeks: Vec<_> = fixture
            .runtime
            .deliver_queued_protocol_messages()
            .into_iter()
            .filter_map(|m| match m {
                ProtocolMessage::State(s) => s.state.playstate,
                _ => None,
            })
            .filter(|p| p.do_seek == Some(true))
            .map(|p| p.position)
            .collect();
        assert_eq!(seeks, [Some(20. - offset)], "offset {offset}");
    }
}

#[test]
fn sparse_player_deltas_keep_offset_positions_ranges_and_real_observation_clocks() {
    let mut fixture = SeekFixture::new();
    fixture
        .runtime
        .set_local_playback_offset_seconds(5.0, 1.1)
        .unwrap();
    let epoch = PlayerAttachmentEpoch::new(1);
    let mut delta = PlayerTransportDelta::from(transport(
        fixture.generation.get(),
        1.2,
        PlayerTransportPhase::ReadyPaused,
        8.0,
    ));
    delta.load_attempt_id = Some(LoadAttemptId::new(1));
    delta.seekable_ranges = Some(vec![PlayerSeekableRange::new(10.0, 20.0)]);
    delta.known_live_seekable_window = Some(PlayerSeekableRange::new(10.0, 20.0));
    fixture
        .runtime
        .player
        .ordered_batches
        .push_back(ordered_batch(
            epoch,
            2,
            2,
            None,
            vec![SequencedPlayerEvent {
                order: PlayerEventOrder::new(epoch, 2),
                event: PlayerEvent::TransportDelta(delta),
            }],
            Vec::new(),
        ));
    fixture
        .runtime
        .drain_player_transport_coordination(1.2)
        .unwrap();
    assert_eq!(
        fixture.runtime.session().local_position_seconds(),
        Some(3.0)
    );
    let before = fixture
        .runtime
        .playback_coordination
        .latest_observation
        .clone()
        .unwrap();
    assert_eq!(
        before.seekable_ranges,
        Some(vec![PlayerSeekableRange::new(5.0, 15.0)])
    );
    assert_eq!(
        before.known_live_seekable_window,
        Some(PlayerSeekableRange::new(5.0, 15.0))
    );

    fixture
        .runtime
        .set_local_playback_offset_seconds(-2.0, 1.3)
        .unwrap();
    let after = fixture
        .runtime
        .playback_coordination
        .latest_observation
        .as_ref()
        .unwrap();
    assert_eq!(after.position_seconds, None);
    assert_eq!(
        after.seekable_ranges,
        Some(vec![PlayerSeekableRange::new(12.0, 22.0)])
    );
    assert_eq!(
        after.known_live_seekable_window,
        Some(PlayerSeekableRange::new(12.0, 22.0))
    );
    assert_eq!(
        after.observed_at_seconds, before.observed_at_seconds,
        "changing coordinates must not refresh old physical evidence"
    );

    let mut positionless = PlayerTransportDelta::from(PlayerTransportTelemetryUpdate::new(
        fixture.generation,
        PlayerObservationTimestamp::from_adapter_start(Duration::from_secs_f64(1.4)),
    ));
    positionless.load_attempt_id = Some(LoadAttemptId::new(1));
    positionless.playback_rate = Some(1.0);
    fixture
        .runtime
        .player
        .ordered_batches
        .push_back(ordered_batch(
            epoch,
            3,
            3,
            None,
            vec![SequencedPlayerEvent {
                order: PlayerEventOrder::new(epoch, 3),
                event: PlayerEvent::TransportDelta(positionless),
            }],
            Vec::new(),
        ));
    fixture
        .runtime
        .drain_player_transport_coordination(1.4)
        .unwrap();
    assert_eq!(
        fixture.runtime.session().local_position_seconds(),
        None,
        "a positionless update cannot restore the previous offset coordinates"
    );
    assert_eq!(
        fixture
            .runtime
            .playback_coordination
            .latest_observation
            .as_ref()
            .unwrap()
            .seekable_ranges,
        Some(vec![PlayerSeekableRange::new(12.0, 22.0)])
    );
}

fn pending_seek_from_prior_echo() -> SeekFixture {
    let mut f = SeekFixture::new();
    f.runtime.session_mut().apply_message_json_at(
        r#"{"State":{"playstate":{"position":6,"paused":true,"doSeek":true,"setBy":"alice","sorotteTransportRevision":35}}}"#,1.0
    ).unwrap();
    f.queue_observation(true, 6.);
    f.runtime.drain_player_transport_coordination(1.1).unwrap();
    f.seek();
    f.queue_observation(true, 10.95);
    f.runtime.drain_player_transport_coordination(1.2).unwrap();
    f.runtime.last_local_file_update =
        Some(LocalFileUpdate::new("episode.mkv").with_duration_seconds(11.));
    f.runtime.player.commands.clear();
    f.runtime
        .set_local_playback_offset_seconds(-2., 1.2)
        .unwrap();
    f
}

#[test]
fn releasing_the_end_frame_cannot_apply_a_previous_seek_with_the_new_offset() {
    for delayed_sample in [false, true] {
        let mut f = pending_seek_from_prior_echo();
        if !delayed_sample {
            f.queue_observation(true, 9.);
        }
        f.runtime.drain_player_transport_coordination(1.25).unwrap();
        f.queue_observation(true, 9.);
        f.runtime.drain_player_transport_coordination(1.28).unwrap();
        let response = f.reconcile(f.echo());
        assert!(!response.playstate.is_some_and(|p| p.do_seek == Some(true)));
        f.runtime.drain_player_transport_coordination(1.4).unwrap();
        assert_eq!(f.runtime.player.commands, [PlayerCommand::SetPosition(9.)]);
    }
}

#[test]
fn an_offset_move_does_not_hide_a_settled_rollback_on_acceptance() {
    let mut f = pending_seek_from_prior_echo();
    for p in [9., 4.] {
        f.queue_observation(true, p);
        f.runtime.drain_player_transport_coordination(1.3).unwrap();
    }
    f.runtime.player.commands.clear();
    let response = f.reconcile(f.echo());
    assert!(!response.playstate.is_some_and(|p| p.do_seek == Some(true)));
    f.runtime.drain_player_transport_coordination(1.4).unwrap();
    assert_eq!(f.runtime.player.commands, [PlayerCommand::SetPosition(9.)]);
}

#[test]
fn matching_the_counter_alone_cannot_restore_a_different_seek() {
    let f = pending_seek_from_prior_echo();
    let runtime = &f.runtime;
    let playback = &runtime.playback_coordination;
    let mut previous = playback.unacknowledged_local_seek.clone().unwrap();
    previous.receipt.target_position = 6.;
    assert!(!playback.seek_is_pending(&runtime.session, &previous));
}

#[test]
fn an_offset_change_cannot_carry_a_seek_across_its_scope() {
    for boundary in ["member", "selection", "revision", "room", "reconnect"] {
        let mut f = pending_seek_from_prior_echo();
        let r = &mut f.runtime;
        let seek = r
            .playback_coordination
            .unacknowledged_local_seek
            .clone()
            .unwrap();
        assert!(r.playback_coordination.seek_is_pending(&r.session, &seek));
        assert_eq!(r.local_offset_room_position_at(1.25), 11.);
        match boundary {
            "member" => {
                r.session.model.readiness.canonical_snapshot = readiness_v2_session(1, 73, 0)
                    .model
                    .readiness
                    .canonical_snapshot
            }
            "selection" => r.session.model.playlist.playback_reset_generation += 1,
            "revision" => {
                r.session_mut().apply_message_json_at(r#"{"State":{"playstate":{"position":8,"paused":true,"setBy":"bob","sorotteTransportRevision":36}}}"#, 1.25).unwrap();
            }
            "room" => {
                r.session_mut()
                    .apply_message_json_at(r#"{"Set":{"room":{"name":"away"}}}"#, 1.25)
                    .unwrap();
            }
            "reconnect" => r.begin_protocol_connection_generation(),
            _ => unreachable!(),
        }
        assert!(
            !r.playback_coordination.seek_is_pending(&r.session, &seek),
            "{boundary}"
        );
        assert_ne!(r.local_offset_room_position_at(1.3), 11., "{boundary}");
    }
}

#[test]
fn offset_after_local_seek_preserves_the_target_until_server_acknowledgement() {
    let mut fixture = SeekFixture::new();
    fixture.emit_seek();
    fixture.runtime.player.commands.clear();
    fixture
        .runtime
        .set_local_playback_offset_seconds(5.0, 1.1)
        .unwrap();
    assert_eq!(
        fixture.runtime.player.commands.last(),
        Some(&PlayerCommand::SetPosition(16.0))
    );
    assert!(
        fixture
            .runtime
            .deliver_queued_protocol_messages()
            .is_empty()
    );
}

#[test]
fn offset_after_newer_room_authority_does_not_resurrect_an_unacknowledged_seek() {
    let mut fixture = SeekFixture::new();
    fixture.emit_seek();
    fixture.reconcile(
        StatePayload::new()
            .with_playstate(
                PlaystatePayload::new()
                    .with_position(20.0)
                    .with_paused(true)
                    .with_do_seek(true)
                    .with_set_by("bob")
                    .with_transport_revision(35),
            )
            .with_ignoring_on_the_fly(
                IgnoringOnTheFlyPayload::new()
                    .with_server(1)
                    .with_client(fixture.seek_counter),
            ),
    );
    assert_eq!(
        fixture
            .runtime
            .session()
            .current_room_playstate()
            .unwrap()
            .position,
        Some(20.0)
    );
    fixture.runtime.player.commands.clear();
    fixture
        .runtime
        .set_local_playback_offset_seconds(5.0, 1.4)
        .unwrap();
    assert_eq!(
        fixture.runtime.player.commands.last(),
        Some(&PlayerCommand::SetPosition(25.0))
    );
    assert!(
        fixture
            .runtime
            .deliver_queued_protocol_messages()
            .is_empty()
    );
}

#[test]
fn local_offset_keeps_heartbeat_and_later_seek_in_room_coordinates() {
    let mut fixture = SeekFixture::new();
    fixture.runtime.player.commands.clear();
    assert!(
        fixture
            .runtime
            .set_local_playback_offset_seconds(5.0, 1.1)
            .unwrap()
    );
    assert!(
        fixture
            .runtime
            .player
            .commands
            .contains(&PlayerCommand::SetPosition(5.0))
    );
    assert!(
        fixture
            .runtime
            .deliver_queued_protocol_messages()
            .is_empty()
    );

    assert!(fixture.runtime.run_state_sync_heartbeat_with_ping(false));
    assert!(fixture.take_response().playstate.is_none());
    fixture.queue_observation(true, 5.0);
    fixture
        .runtime
        .drain_player_transport_coordination(1.2)
        .unwrap();
    assert!(fixture.runtime.run_state_sync_heartbeat_with_ping(false));
    let heartbeat = fixture.take_response();
    let playstate = heartbeat
        .playstate
        .expect("ordinary heartbeat remains publishable");
    assert_eq!(playstate.position, Some(0.0));
    assert_ne!(playstate.do_seek, Some(true));

    fixture.runtime.player.commands.clear();
    fixture.emit_seek();
    assert!(
        fixture
            .runtime
            .player
            .commands
            .contains(&PlayerCommand::SetPosition(16.0))
    );
    fixture.queue_observation(true, 16.0);
    fixture
        .runtime
        .drain_player_transport_coordination(1.3)
        .unwrap();
    assert_eq!(
        fixture.runtime.session().local_position_seconds(),
        Some(11.0)
    );
}

#[test]
fn canonical_remote_seek_is_applied_with_the_local_offset() {
    let mut fixture = SeekFixture::new();
    fixture
        .runtime
        .set_local_playback_offset_seconds(5.0, 1.1)
        .unwrap();
    fixture.queue_observation(true, 5.0);
    fixture
        .runtime
        .drain_player_transport_coordination(1.2)
        .unwrap();
    fixture.runtime.player.commands.clear();
    fixture.reconcile(
        StatePayload::new().with_playstate(
            PlaystatePayload::new()
                .with_position(20.0)
                .with_paused(true)
                .with_do_seek(true)
                .with_set_by("bob")
                .with_transport_revision(35),
        ),
    );
    fixture.queue_observation(true, 5.0);
    fixture
        .runtime
        .drain_player_transport_coordination(1.4)
        .unwrap();
    assert!(
        fixture
            .runtime
            .player
            .commands
            .contains(&PlayerCommand::SetPosition(25.0)),
        "a remote room seek must enter the offset physical timeline"
    );
}

#[test]
fn rejected_offset_retains_previous_coordinates_and_emits_no_room_seek() {
    let mut fixture = SeekFixture::new();
    fixture
        .runtime
        .set_local_playback_offset_seconds(5.0, 1.1)
        .unwrap();
    fixture.queue_observation(true, 5.0);
    fixture.runtime.player.reject_seek_commands = true;
    assert!(
        fixture
            .runtime
            .set_local_playback_offset_seconds(8.0, 1.2)
            .is_err()
    );
    assert_eq!(fixture.runtime.local_playback_offset_seconds(), 5.0);
    assert!(
        fixture
            .runtime
            .deliver_queued_protocol_messages()
            .is_empty()
    );
    fixture.queue_observation(true, 5.0);
    fixture
        .runtime
        .drain_player_transport_coordination(1.3)
        .unwrap();
    assert_eq!(
        fixture.runtime.session().local_position_seconds(),
        Some(0.0)
    );
}

#[test]
fn transport_reconnect_preserves_local_offset() {
    let mut fixture = SeekFixture::new();
    fixture
        .runtime
        .set_local_playback_offset_seconds(5.0, 1.1)
        .unwrap();
    fixture
        .runtime
        .session_mut()
        .reset_sync_state_for_reconnect();
    assert_eq!(fixture.runtime.local_playback_offset_seconds(), 5.0);
    fixture
        .runtime
        .session_mut()
        .apply_message_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5"}}"#,
        )
        .unwrap();
    fixture.queue_observation(true, 7.0);
    fixture
        .runtime
        .drain_player_transport_coordination(1.3)
        .unwrap();
    assert_eq!(
        fixture.runtime.session().local_position_seconds(),
        Some(2.0)
    );
}

#[test]
fn offset_waits_for_new_coordinates_on_both_outbound_paths() {
    for offset in [-8., 8.] {
        for dont_slow in [false, true] {
            let mut fixture = SeekFixture::new();
            let frame = || {
                StatePayload::new().with_playstate(
                    PlaystatePayload::new()
                        .with_position(18.)
                        .with_paused(true)
                        .with_do_seek(false)
                        .with_transport_revision(34),
                )
            };
            fixture.reconcile(frame());
            fixture.queue_observation(true, 18.);
            let runtime = &mut fixture.runtime;
            assert!(
                runtime
                    .set_local_playback_offset_seconds(offset, 1.4)
                    .unwrap()
            );
            assert!(runtime.run_state_sync_heartbeat_with_ping(dont_slow));
            assert!(fixture.take_response().playstate.is_none());

            // An in-flight position observed on the old side of the seek
            // can arrive after command acceptance.
            fixture.queue_observation(true, 18.);
            assert!(fixture.reconcile(frame()).playstate.is_none());
            fixture.queue_observation(true, 18. + offset);
            let settled = fixture.reconcile(frame()).playstate.unwrap();
            assert_eq!(settled.position, Some(18.));
            assert_ne!(settled.do_seek, Some(true));
        }
    }
}

#[test]
fn offset_in_flight_preserves_explicit_transport_and_newer_authority() {
    for paused in [false, true] {
        let mut fixture = SeekFixture::with_paused(paused);
        let runtime = &mut fixture.runtime;
        assert!(runtime.set_local_playback_offset_seconds(5., 1.1).unwrap());
        assert!(runtime.run_set_paused(!paused).unwrap());
        assert!(runtime.run_state_sync_heartbeat_with_ping(false));
        let change = fixture.take_response().playstate.unwrap();
        assert_eq!(change.paused, Some(!paused));
        assert_eq!(change.transport_revision().unwrap(), Some(34));
        assert_ne!(change.do_seek, Some(true));
    }
    let mut fixture = SeekFixture::new();
    fixture
        .runtime
        .set_local_playback_offset_seconds(5., 1.1)
        .unwrap();
    let command = fixture.emit_seek();
    assert_eq!(command.playstate.unwrap().position, Some(11.));
    fixture.queue_observation(true, 16.);
    fixture.reconcile(fixture.echo());
    assert!(fixture.runtime.run_state_sync_heartbeat_with_ping(false));
    assert_eq!(
        fixture.take_response().playstate.unwrap().position,
        Some(11.)
    );
}
