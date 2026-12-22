use super::*;

fn rejoined() -> ClientRuntime<CoordinatedTestPlayer, QueuedRuntimeControl> {
    let mut r = natural_completion_eof_race_runtime();
    let crate::ConnectionPhase::Active(caps) = &mut r.session.model.connection.phase else {
        unreachable!()
    };
    caps.playlist_completion = true;
    r.last_local_file_update =
        Some(LocalFileUpdate::new("episode.mkv").with_duration_seconds(240.));
    r.player.retained_frame = Some((
        PlayerAttachmentEpoch::new(1),
        LoadAttemptId::new(1),
        PlayerMediaGeneration::new(1),
    ));
    r.player.scripted_sequence = 1;
    r.begin_protocol_connection_generation();
    r.session_mut().apply_message_json(r#"{"State":{"playstate":{"position":240,"paused":true,"setBy":"alice","sorotteTransportRevision":7}}}"#).unwrap();
    r
}

#[test]
fn rejoin_requires_a_current_clock_selection_and_physical_owner() {
    for mode in [
        "no-epoch",
        "missing-membership",
        "restore",
        "loading",
        "cache",
        "seeking",
        "list",
        "index",
        "clock",
        "wrong-file",
        "revoked",
        "gap",
        "switch",
    ] {
        let mut r = rejoined();
        match mode {
            "no-epoch" => r.session.model.playlist.canonical_epochs.clear(),
            "missing-membership" => {
                let crate::ConnectionPhase::Active(caps) = &mut r.session.model.connection.phase
                else {
                    unreachable!()
                };
                caps.readiness_v2 = true;
            }
            "restore" => {
                r.session.model.reconnect.state_restore_validation_pending = true;
                r.playback_coordination.local_offset_seconds = -7.;
            }
            "loading" => {
                r.ordered_player_events.transport.phase =
                    SnapshotField::Known(PlayerTransportPhase::Loading)
            }
            "seeking" => r.ordered_player_events.transport.seeking = SnapshotField::Known(true),
            "cache" => {
                r.ordered_player_events.transport.paused_for_cache = SnapshotField::Known(true)
            }
            "list" => r.session.model.playlist.received_first_list = false,
            "index" => r.session.model.playlist.received_first_index = false,
            "clock" => r.session.model.room.playstate_transport_revisions.clear(),
            "wrong-file" => {
                r.last_local_file_update =
                    Some(LocalFileUpdate::new("wrong.mkv").with_duration_seconds(240.))
            }
            "revoked" => r
                .ordered_player_events
                .revoke_logical_ownership(LoadAttemptId::new(1), PlayerMediaGeneration::new(1)),
            "gap" => r.playback_coordination.awaiting_ordered_snapshot = true,
            "switch" => {
                r.session.model.controller.pending_local_room_switch_target =
                    Some("away".to_owned())
            }
            _ => unreachable!(),
        }
        assert_eq!(r.take_rejoin_seek_target(1.), None, "{mode}");
    }
}

#[test]
fn rejoin_transfers_completion_only_after_current_seek_evidence() {
    for mode in [
        "advance",
        "paused",
        "early",
        "rewind",
        "different-row",
        "superseded",
        "generation",
        "another-join",
    ] {
        let mut r = rejoined();
        r.playback_coordination.local_offset_seconds = 8.;
        r.session_mut().apply_message_json(r#"{"State":{"playstate":{"position":236,"paused":true,"setBy":"bob","sorotteTransportRevision":8}}}"#).unwrap();
        r.drain_player_transport_coordination(1.1).unwrap();
        let id = PlayerCommandId::new(r.player.next_command_id);
        r.drain_player_transport_coordination(1.2).unwrap();
        assert_eq!(
            r.player
                .commands
                .iter()
                .filter_map(|cmd| match cmd {
                    PlayerCommand::SetPosition(p) => Some(*p),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [240.]
        );
        assert_eq!(r.take_rejoin_seek_target(1.2), None);
        assert!(!r.run_advance_playlist_after_natural_completion().unwrap());
        if mode == "different-row" {
            r.session_mut().apply_message_json(r#"{"Set":{"playlistChange":{"files":["episode.mkv","episode.mkv"],"sorottePlaylistEpoch":5}}}"#).unwrap();
            r.session_mut()
                .apply_message_json(
                    r#"{"Set":{"playlistIndex":{"index":1,"sorottePlaylistEpoch":6}}}"#,
                )
                .unwrap();
        } else if mode == "another-join" {
            r.begin_protocol_connection_generation();
        }
        let position = match mode {
            "rewind" => 200.,
            "early" => 236.,
            _ => 240.,
        };
        let clock = serde_json::json!({"State":{"playstate":{"position":position,"paused":mode=="paused","setBy":"bob","sorotteTransportRevision":9}}});
        r.session_mut()
            .apply_message_json(&clock.to_string())
            .unwrap();
        assert!(
            !r.run_advance_playlist_after_natural_completion().unwrap(),
            "{mode}"
        );
        r.player.queue_command_outcome(
            id,
            Some(PlayerMediaGeneration::new(if mode == "generation" {
                2
            } else {
                1
            })),
            if mode == "superseded" {
                PlayerCommandSemanticResult::Superseded
            } else {
                PlayerCommandSemanticResult::Completed
            },
        );
        r.drain_ordered_player_events(1.3).unwrap();
        assert_eq!(
            r.run_advance_playlist_after_natural_completion().unwrap(),
            mode == "advance",
            "{mode}"
        );
        assert!(!r.run_advance_playlist_after_natural_completion().unwrap());
    }
}

#[test]
fn failed_rejoin_dispatch_does_not_retry_until_a_new_room_decision() {
    let mut r = rejoined();
    assert_eq!(r.take_rejoin_seek_target(1.), Some(240.));
    assert!(r.take_rejoin_seek_target(1.1).is_none());
    r.session_mut().apply_message_json(r#"{"State":{"playstate":{"position":200,"paused":true,"setBy":"bob","sorotteTransportRevision":8}}}"#).unwrap();
    assert_eq!(r.take_rejoin_seek_target(1.2), Some(200.));
    assert!(r.take_rejoin_seek_target(1.3).is_none());
}

#[test]
fn a_seek_sent_before_the_fresh_index_cannot_bind_even_if_it_finishes_later() {
    let mut r = rejoined();
    r.session.model.playlist.received_first_index = false;
    r.player_mut().set_position(240.).unwrap();
    let id = PlayerCommandId::new(r.player.next_command_id);
    r.session.model.playlist.received_first_index = true;
    r.player.queue_command_outcome(
        id,
        Some(PlayerMediaGeneration::new(1)),
        PlayerCommandSemanticResult::Completed,
    );
    r.drain_ordered_player_events(1.3).unwrap();
    assert_eq!(r.take_rejoin_seek_target(1.4), Some(240.));
}

#[test]
fn an_older_success_cannot_steal_the_current_join_from_a_newer_seek() {
    let mut r = rejoined();
    r.player_mut().set_position(240.).unwrap();
    let first = PlayerCommandId::new(r.player.next_command_id);
    r.begin_protocol_connection_generation();
    r.player_mut().set_position(240.).unwrap();
    let second = PlayerCommandId::new(r.player.next_command_id);
    for id in [second, first] {
        r.player.queue_command_outcome(
            id,
            Some(PlayerMediaGeneration::new(1)),
            PlayerCommandSemanticResult::Completed,
        );
        r.drain_ordered_player_events(1.3).unwrap();
    }
    r.session_mut().apply_message_json(r#"{"State":{"playstate":{"position":240,"paused":false,"setBy":"bob","sorotteTransportRevision":8}}}"#).unwrap();
    assert!(r.run_advance_playlist_after_natural_completion().unwrap());
    assert!(!r.run_advance_playlist_after_natural_completion().unwrap());
}

#[test]
fn play_during_reconnect_at_the_last_frame_cannot_wait_for_advancement() {
    let mut r = rejoined();
    r.player.scripted_generation = Some(PlayerMediaGeneration::new(1));
    r.player.queue_from_started_media(paused_transport(
        1,
        1.1,
        PlayerTransportPhase::ReadyPaused,
        239.95,
    ));
    r.drain_ordered_player_events(1.1).unwrap();
    r.session.model.reconnect.state_restore_validation_pending = true;
    r.session_mut().apply_message_json(r#"{"State":{"playstate":{"position":240,"paused":false,"setBy":"bob","sorotteTransportRevision":8}}}"#).unwrap();
    let id = PlayerCommandId::new(r.player.next_command_id + 1);
    r.run_reconnect_state_restore_validation_if_needed_at(unix_wall_clock_time_seconds())
        .unwrap();
    assert_eq!(
        r.player.commands.first(),
        Some(&PlayerCommand::SetPosition(240.))
    );
    assert_eq!(
        r.player
            .commands
            .iter()
            .filter(|cmd| matches!(cmd, PlayerCommand::SetPosition(_)))
            .count(),
        1,
        "{:?}",
        r.player.commands
    );
    assert!(!r.run_advance_playlist_after_natural_completion().unwrap());
    r.player.queue_command_outcome(
        id,
        Some(PlayerMediaGeneration::new(1)),
        PlayerCommandSemanticResult::Completed,
    );
    r.drain_ordered_player_events(unix_wall_clock_time_seconds())
        .unwrap();
    assert!(r.run_advance_playlist_after_natural_completion().unwrap());
    assert!(!r.run_advance_playlist_after_natural_completion().unwrap());
}

#[test]
fn a_terminal_from_before_the_rejoin_cannot_adopt_the_new_clock() {
    let mut r = rejoined();
    r.player.queue_delivery(
        Some(PlayerEvent::LogicalPlaybackTerminal {
            attempt_id: LoadAttemptId::new(1),
            media_generation: PlayerMediaGeneration::new(1),
            outcome: sorotte_player_api::PlayerPhysicalLoadOutcome::Ended,
        }),
        None,
    );
    r.drain_ordered_player_events(1.1).unwrap();
    assert!(!r.has_pending_natural_playback_completion());
}
