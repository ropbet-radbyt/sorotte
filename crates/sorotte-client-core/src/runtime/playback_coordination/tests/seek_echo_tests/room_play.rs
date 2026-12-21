use super::*;

fn room_clock(fixture: &mut SeekFixture, position: f64, paused: bool, revision: u64, ended: bool) {
    fixture.runtime.session_mut().apply_message_json_at(&serde_json::json!({
        "State":{"playstate":{"position":position,"paused":paused,"doSeek":false,"setBy":"bob",
            "sorotteTransportRevision":revision, "sorottePlaylistEnded":ended}}
    }).to_string(),1.1).unwrap();
}

#[test]
fn explicit_transport_survives_an_already_matching_local_observation() {
    for ready in [true, false] {
        for paused in [false, true] {
            let mut fixture = SeekFixture::with_paused(!paused);
            if ready {
                fixture.runtime.session =
                    readiness_v2_session_with_intent(1, 41, 0, UserReadinessIntent::Ready);
            }
            room_clock(&mut fixture, 0., !paused, 34, false);
            fixture.runtime.session.model.playback.local_paused = Some(paused);
            assert!(fixture.runtime.run_set_paused(paused).unwrap());
            assert!(fixture.runtime.run_state_sync_heartbeat_with_ping(false));
            let messages = fixture.runtime.deliver_queued_protocol_messages();
            let intents = messages
                .iter()
                .filter(|m| {
                    matches!(m,ProtocolMessage::Set(set)
                if set.set.readiness_v2().unwrap().is_some_and(|e| e.intent.is_some()))
                })
                .count();
            assert_eq!(intents, usize::from(ready));
            let change = messages
                .iter()
                .find_map(|m| match m {
                    ProtocolMessage::State(s) => s.state.playstate.as_ref(),
                    _ => None,
                })
                .unwrap();
            assert_eq!(change.paused, Some(paused));
            assert_eq!(change.transport_revision().unwrap(), Some(34));
            assert_ne!(change.do_seek, Some(true));
        }
    }
}

#[test]
fn only_the_current_confirmed_end_turns_play_into_one_seek() {
    for toggle in [false, true] {
        for mode in ["confirmed", "manual", "stale", "withdrawn", "rewound"] {
            let mut fixture = SeekFixture::new();
            room_clock(
                &mut fixture,
                20.,
                true,
                35,
                mode != "manual" && mode != "stale",
            );
            match mode {
                "confirmed" => room_clock(&mut fixture, 15., true, 34, false),
                "stale" => room_clock(&mut fixture, 20., true, 34, true),
                "withdrawn" => room_clock(&mut fixture, 20., true, 35, false),
                "rewound" => room_clock(&mut fixture, 15., true, 36, false),
                _ => {}
            }
            let revision = if mode == "rewound" { 36 } else { 35 };
            let position = if mode == "rewound" { 15. } else { 20. };
            fixture.queue_observation(true, position);
            if toggle {
                assert!(fixture.runtime.run_toggle_pause().unwrap());
            } else {
                assert!(fixture.runtime.run_set_paused(false).unwrap());
            }
            assert!(fixture.runtime.run_state_sync_heartbeat_with_ping(false));
            let state = fixture.take_response();
            let play = state.playstate.as_ref().unwrap();
            assert_eq!(play.paused, Some(false), "{mode}");
            assert_eq!(play.transport_revision().unwrap(), Some(revision));
            assert_eq!(play.do_seek == Some(true), mode == "confirmed", "{mode}");
            assert_eq!(
                play.position,
                Some(if mode == "confirmed" { 0. } else { position })
            );
            assert!(fixture.runtime.run_state_sync_heartbeat_with_ping(false));
            assert!(fixture.take_response().playstate.is_none());

            if mode == "confirmed" {
                let mut reply = pause_mutation_echo(&state);
                reply.playstate = Some(
                    reply
                        .playstate
                        .unwrap()
                        .with_position(0.)
                        .with_do_seek(true),
                );
                fixture.reconcile(reply);
                assert!(
                    fixture
                        .runtime
                        .playback_coordination
                        .local_seek_to_apply
                        .is_some(),
                    "an admitted Play seek still needs to move the physical player"
                );
                assert!(
                    fixture
                        .runtime
                        .playback_coordination
                        .local_seek_correction_is_current(&fixture.runtime.session)
                );
            }
        }
    }
}

#[test]
fn native_play_without_readiness_beats_the_same_revision_pause_once() {
    let mut session = participant_status_session();
    session.apply_message_json_at(r#"{"State":{"playstate":{"position":1.0,"paused":true,"doSeek":false,"setBy":"bob","sorotteTransportRevision":34}}}"#,0.).unwrap();
    let crate::ConnectionPhase::Active(caps) = &mut session.model.connection.phase else {
        unreachable!()
    };
    caps.readiness = false;
    caps.readiness_v2 = false;
    let mut runtime = ClientRuntime::new(
        session,
        CoordinatedTestPlayer {
            advertises_telemetry: true,
            ..CoordinatedTestPlayer::default()
        },
        QueuedRuntimeControl::default(),
    );
    runtime.prepare_playback_media(
        LogicalMediaId::new("ordinary-play").unwrap(),
        MediaTransportKind::NetworkVod,
        0.,
    );
    runtime.player.queue_from_started_media(paused_transport(
        1,
        0.,
        PlayerTransportPhase::ReadyPaused,
        1.,
    ));
    runtime.drain_player_transport_coordination(0.).unwrap();
    runtime.deliver_queued_protocol_messages();
    runtime.player.commands.clear();
    runtime
        .player
        .queue_from_started_media(transport(1, 0.1, PlayerTransportPhase::Playing, 1.));
    runtime.drain_player_transport_coordination(0.1).unwrap();
    assert!(
        !runtime
            .player
            .commands
            .contains(&PlayerCommand::SetPaused(true))
    );
    assert!(runtime.publish_native_transport_if_needed(false));
    assert!(!runtime.publish_native_transport_if_needed(false));
    let messages = runtime.deliver_queued_protocol_messages();
    let play = messages
        .iter()
        .find_map(|m| match m {
            ProtocolMessage::State(s) => s.state.playstate.as_ref(),
            _ => None,
        })
        .unwrap();
    assert_eq!(play.paused, Some(false));
    assert_eq!(play.transport_revision().unwrap(), Some(34));
}

#[test]
fn a_rewind_from_the_held_end_only_moves_mpv_on_the_accepted_clock() {
    for ended in [true, false] {
        let mut fixture = SeekFixture::new();
        room_clock(&mut fixture, 20., true, 34, ended);
        fixture.runtime.player.commands.clear();
        fixture.seek();
        assert_eq!(
            fixture
                .runtime
                .player
                .commands
                .contains(&PlayerCommand::SetPosition(11.)),
            !ended
        );
        fixture.reconcile(fixture.echo());
        assert_eq!(
            fixture
                .runtime
                .playback_coordination
                .local_seek_to_apply
                .is_some(),
            ended
        );
        assert!(fixture.runtime.run_set_paused(false).unwrap());
        assert!(fixture.runtime.run_state_sync_heartbeat_with_ping(false));
        let play = fixture.take_response().playstate.unwrap();
        assert_eq!(play.position, Some(11.));
        assert_ne!(play.do_seek, Some(true));
        assert_eq!(play.paused, Some(false));
    }
}
