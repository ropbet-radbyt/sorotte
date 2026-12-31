use super::*;
use crate::app::GuiClientSession;
use crate::app::runtime_owner::GuiUpdateRuntime;
use crate::app::testing::support::runtime_state_for_shell;
use sorotte_client_core::{LogicalMediaId, MediaLoadIntent, MediaTransportKind};
use sorotte_player_api::{
    PlayerMediaGeneration, PlayerObservationTimestamp, PlayerSeekableRange, PlayerTransportPhase,
    PlayerTransportTelemetryUpdate,
};
use sorotte_protocol::{
    PlaybackBarrierPhase, PlaybackBarrierPolicy, PlaybackBarrierSetExtension,
    PlaybackBarrierStatusPayload, PlaystatePayload, PrepareMediaPayload, ProtocolMessage,
    SetPayload, StatePayload, decode_message_line_items, encode_message_line,
};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

#[derive(Debug, Default)]
struct OffsetTimelinePlayerState {
    events: Option<ScriptedPlayerEvents>,
    set_positions: Vec<f64>,
    set_paused: Vec<bool>,
}

struct OffsetTimelinePlayer {
    state: std::sync::Arc<std::sync::Mutex<OffsetTimelinePlayerState>>,
}

impl PlayerAdapter for OffsetTimelinePlayer {
    fn name(&self) -> &'static str {
        "offset-timeline"
    }

    fn set_position(
        &mut self,
        position_seconds: f64,
    ) -> Result<(), sorotte_player_api::PlayerError> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_positions
            .push(position_seconds);
        Ok(())
    }

    fn set_paused(&mut self, paused: bool) -> Result<(), sorotte_player_api::PlayerError> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_paused
            .push(paused);
        Ok(())
    }

    fn take_player_event_batch(&mut self) -> Option<sorotte_player_api::PlayerEventBatch> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .events
            .as_ref()
            .and_then(ScriptedPlayerEvents::peek)
    }
    fn acknowledge_player_event_batch(
        &mut self,
        token: sorotte_player_api::PlayerEventAcknowledgementToken,
    ) -> Result<(), sorotte_player_api::PlayerError> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .events
            .as_mut()
            .expect("scripted ingress")
            .acknowledge(token)
    }
}

fn offset_transport(
    observed_at_seconds: f64,
    phase: PlayerTransportPhase,
    player_position_seconds: f64,
    logical_pause: bool,
    seekable_range: PlayerSeekableRange,
) -> PlayerTransportTelemetryUpdate {
    let mut update = PlayerTransportTelemetryUpdate::new(
        PlayerMediaGeneration::new(1),
        PlayerObservationTimestamp::from_adapter_start(Duration::from_secs_f64(
            observed_at_seconds,
        )),
    )
    .with_phase(phase)
    .with_position_seconds(player_position_seconds)
    .with_logical_pause(logical_pause);
    update.paused_for_cache = Some(phase == PlayerTransportPhase::Rebuffering);
    update.seeking = Some(false);
    update.seekable = Some(true);
    update.seekable_ranges = Some(vec![seekable_range]);
    update.core_idle = Some(phase == PlayerTransportPhase::ReadyPaused);
    update.playback_restart_sequence = Some(1);
    update
}

fn apply_offset_test_protocol(session: &mut GuiClientSession, message: ProtocolMessage) {
    let line = encode_message_line(&message).expect("offset test protocol frame should encode");
    session
        .apply_message_json(&line)
        .expect("offset test protocol frame should apply through the real GUI adapter");
}

fn offset_test_owner(
    offset_seconds: f64,
    media_kind: MediaTransportKind,
) -> (
    GuiPersistedConfigRuntimeOwner,
    std::sync::Arc<std::sync::Mutex<OffsetTimelinePlayerState>>,
    SorotteGuiShellAppState,
) {
    let player_state = std::sync::Arc::new(std::sync::Mutex::new(OffsetTimelinePlayerState {
        events: Some(active_player_events(1)),
        ..Default::default()
    }));
    let (mut owner, _session_transport) = GuiPersistedConfigRuntimeOwner::with_config_path(None)
        .with_recording_chat_session_runtime("alice", "room1")
        .expect("real client-core GUI session should bootstrap");
    owner.player = Some(GuiOwnedPlayer::Custom(Box::new(OffsetTimelinePlayer {
        state: player_state.clone(),
    })));
    owner.report_external_player_availability(
        sorotte_client_core::ExternalPlayerAvailability::Connecting,
    );
    owner.player_local_file = Some(
        sorotte_player_api::LocalFileUpdate::new("offset-episode.mkv")
            .with_path("C:/Media/offset-episode.mkv".to_owned()),
    );
    owner.player_position_seconds = None;
    owner.player_paused = None;
    owner.user_offset_seconds = offset_seconds;
    let state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        username: Some("alice".to_owned()),
        room: Some("room1".to_owned()),
        ..StoredClientSettings::default()
    });
    let session = owner.session.as_mut().expect("GUI session should exist");
    session
        .apply_message_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5","features":{"chat":true,"sorottePlaybackBarrierV1":true}}}"#,
        )
        .expect("barrier-aware server Hello should apply");
    session
        .prepare_attached_playback_media(
            LogicalMediaId::new("sha256:gui-offset-integration")
                .expect("logical media ID should be valid"),
            media_kind,
            MediaLoadIntent::NewPlayback,
            100.0,
        )
        .expect("GUI media preparation should succeed");
    (owner, player_state, state)
}

#[test]
fn attached_controls_follow_room_time_at_either_limit_of_a_copy() {
    for (room, offset, duration, observed) in [
        (1., -9., 50., 9.),
        (47., 8., 50., 41.95),
        (47., 0., 44., 43.95),
        (47., -2., 44., 45.95),
    ] {
        let (mut owner, _, _) = offset_test_owner(offset, MediaTransportKind::LocalFile);
        owner.player_local_file.as_mut().unwrap().duration_seconds = Some(duration);
        owner.player_position_seconds = Some(observed);
        owner.player_paused = Some(true);
        let set_clock = |owner: &mut GuiPersistedConfigRuntimeOwner, paused| {
            let state = serde_json::json!({"State":{"playstate":{
                "position":room, "paused":paused, "setBy":"bob"
            }}});
            owner
                .session
                .as_mut()
                .unwrap()
                .apply_message_json(&state.to_string())
                .unwrap();
        };
        set_clock(&mut owner, true);
        assert_eq!(owner.position_for_player_control(), Some(room));
        set_clock(&mut owner, false);
        assert_eq!(owner.pause_for_player_control(), Some(false));
        owner.pending_local_attached_pause_override = Some(true);
        assert_eq!(owner.pause_for_player_control(), Some(true));
        assert_eq!(owner.player_position_seconds, Some(observed));
    }
}

#[test]
fn real_gui_positive_offset_normalizes_barrier_readiness_on_the_room_timeline() {
    let (mut owner, player_state, state) = offset_test_owner(5.0, MediaTransportKind::NetworkVod);
    let session = owner.session.as_mut().expect("GUI session should exist");
    apply_offset_test_protocol(
        session.as_mut(),
        ProtocolMessage::state(
            StatePayload::new().with_playstate(
                PlaystatePayload::new()
                    .with_position(10.0)
                    .with_paused(true)
                    .with_do_seek(true)
                    .with_set_by("alice"),
            ),
        ),
    );
    apply_offset_test_protocol(
        session.as_mut(),
        ProtocolMessage::set(
            SetPayload::new().with_playback_barrier_v1(
                PlaybackBarrierSetExtension::new()
                    .with_prepare(
                        PrepareMediaPayload::new(
                            51,
                            "sha256:gui-offset-integration",
                            10.0,
                            PlaybackBarrierPolicy::Controller,
                        )
                        .with_request_nonce(1),
                    )
                    .with_status(PlaybackBarrierStatusPayload {
                        media_generation: 51,
                        state_revision: None,
                        phase: PlaybackBarrierPhase::Preparing,
                        policy: PlaybackBarrierPolicy::Controller,
                        quorum: None,
                        deadline: 120.0,
                        participants: BTreeMap::new(),
                        excluded_unsupported_clients: BTreeSet::new(),
                    }),
            ),
        ),
    );
    player_state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .events
        .as_mut()
        .expect("scripted physical observations")
        .push_event(transport_event(offset_transport(
            1.0,
            PlayerTransportPhase::ReadyPaused,
            15.0,
            true,
            PlayerSeekableRange::new(15.0, 25.0),
        )));

    owner.refresh_player_state_impl();
    assert_eq!(
        owner.player_position_seconds,
        Some(10.0),
        "positive-offset player telemetry must be stored on the room timeline"
    );
    owner.sync_session_playstate_to_attached_player_impl(&runtime_state_for_shell(&state), false);

    let outbound = owner
        .session
        .as_mut()
        .expect("GUI session should exist")
        .deliver_outbound_protocol_lines()
        .expect("GUI outbox should encode");
    let ready = outbound
        .into_iter()
        .flat_map(|line| {
            decode_message_line_items(&line)
                .expect("GUI outbox line should decode")
                .into_iter()
        })
        .filter_map(|item| item.message.ok())
        .find_map(|message| match message {
            ProtocolMessage::State(state) => state
                .state
                .playback_barrier_v1()
                .expect("barrier State extension should decode")
                .and_then(|extension| extension.ready),
            _ => None,
        })
        .expect("room-timeline ReadyPaused observation should emit MediaReady");
    assert_eq!(ready.media_generation, 51);
    assert!(ready.loaded);
    assert!(ready.buffer_ready);
    assert_eq!(ready.seekable, Some(true));
    assert!(
        player_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_positions
            .is_empty(),
        "an offset-normalized observation already at the barrier target must not be re-sought"
    );
}

#[test]
fn real_gui_negative_offset_normalizes_recovery_and_shifts_coordinator_seek_once() {
    let (mut owner, player_state, state) = offset_test_owner(-5.0, MediaTransportKind::LiveSliding);
    apply_offset_test_protocol(
        owner
            .session
            .as_mut()
            .expect("GUI session should exist")
            .as_mut(),
        ProtocolMessage::state(
            StatePayload::new().with_playstate(
                PlaystatePayload::new()
                    .with_position(10.0)
                    .with_paused(false)
                    .with_do_seek(false)
                    .with_set_by("bob"),
            ),
        ),
    );
    player_state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .events
        .as_mut()
        .expect("scripted physical observations")
        .push_event(transport_event(offset_transport(
            1.0,
            PlayerTransportPhase::Playing,
            5.0,
            false,
            PlayerSeekableRange::new(0.0, 16.0),
        )));
    owner.refresh_player_state_impl();
    owner.sync_session_playstate_to_attached_player_impl(&runtime_state_for_shell(&state), false);
    assert_eq!(
        owner.player_position_seconds,
        Some(10.0),
        "negative-offset normal playback telemetry must be stored globally"
    );
    player_state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .set_positions
        .clear();

    player_state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .events
        .as_mut()
        .expect("scripted physical observations")
        .push_event(transport_event(offset_transport(
            2.0,
            PlayerTransportPhase::Rebuffering,
            5.0,
            false,
            PlayerSeekableRange::new(0.0, 16.0),
        )));
    owner.refresh_player_state_impl();
    assert_eq!(owner.player_position_seconds, Some(10.0));
    assert!(
        owner
            .session
            .as_ref()
            .and_then(|session| session.playback_coordination_snapshot())
            .and_then(|snapshot| snapshot.recovery_episode)
            .is_some(),
        "the normalized rebuffer observation should enter coordinator-owned recovery"
    );

    apply_offset_test_protocol(
        owner
            .session
            .as_mut()
            .expect("GUI session should exist")
            .as_mut(),
        ProtocolMessage::state(
            StatePayload::new().with_playstate(
                PlaystatePayload::new()
                    .with_position(20.0)
                    .with_paused(true)
                    .with_do_seek(true)
                    .with_set_by("bob"),
            ),
        ),
    );
    owner.sync_session_playstate_to_attached_player_impl(&runtime_state_for_shell(&state), false);
    assert!(
        player_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_positions
            .is_empty(),
        "Rebuffering must block the forced correction until transport becomes safe"
    );
    assert_eq!(
        player_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_paused,
        vec![true],
        "the authoritative pause must latch immediately while the forced seek remains deferred"
    );

    player_state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .events
        .as_mut()
        .expect("scripted physical observations")
        .push_event(transport_event(offset_transport(
            3.0,
            PlayerTransportPhase::ReadyPaused,
            5.0,
            true,
            // On the room timeline this player-local [0, 16] window is
            // [5, 21]. The live-edge safety clamp therefore permits the
            // requested global 20s target only when the range is shifted.
            PlayerSeekableRange::new(0.0, 16.0),
        )));
    owner.refresh_player_state_impl();

    assert_eq!(
        player_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_positions,
        vec![15.0],
        "the coordinator's global 20s seek must cross the GUI boundary as player-local 15s exactly once"
    );
}

#[test]
fn gui_persisted_config_runtime_owner_keeps_offset_commands_on_global_timeline() {
    #[derive(Debug, Default)]
    struct RecordingPlayerState {
        set_positions: Vec<f64>,
    }

    struct RecordingPlayerAdapter {
        state: std::sync::Arc<std::sync::Mutex<RecordingPlayerState>>,
    }

    impl PlayerAdapter for RecordingPlayerAdapter {
        fn name(&self) -> &'static str {
            "recording"
        }

        fn set_position(
            &mut self,
            position_seconds: f64,
        ) -> Result<(), sorotte_player_api::PlayerError> {
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .set_positions
                .push(position_seconds);
            Ok(())
        }
    }

    let player_state = std::sync::Arc::new(std::sync::Mutex::new(RecordingPlayerState::default()));
    let mut owner = GuiPersistedConfigRuntimeOwner {
        config_path: None,
        runtime_state: None,
        session: None,
        active_session_settings: None,
        active_session_configured_settings: None,
        session_generation: 0,
        session_projects_to_shell: false,
        session_transport: None,
        session_transport_driver: None,
        session_transport_reconnect_due_at: None,
        session_transport_reconnect_failures: 0,
        session_transport_disconnect_pending_cleanup: false,
        pending_shared_playlist_open: None,
        runtime_pump_generation: 0,
        session_default_room: None,
        pending_room_change_request: None,
        startup_saved_connect_attempted: false,
        startup_remote_actions_attempted: false,
        startup_remote_actions_rx: None,
        startup_public_server_hydration:
            crate::app::runtime_owner::StartupPublicServerHydrationState::default(),
        update_runtime: GuiUpdateRuntime::new(None),
        startup_stream_helper_probe_completed: false,
        startup_stream_helper_probe_rx: None,
        player: Some(GuiOwnedPlayer::Custom(Box::new(RecordingPlayerAdapter {
            state: player_state.clone(),
        }))),
        player_attachment_epoch: 0,
        ordered_player_events: Default::default(),
        player_launch_state: GuiPlayerLaunchRuntimeState::None,
        player_apply_state: Default::default(),
        managed_mpv_process: None,
        player_unavailability_reason: None,
        core_player_configuration_health: Default::default(),
        network_options_hook_failure_reason: None,
        network_options_runtime_health_revision: None,
        test_queue_network_options_hook_recovery_before_player_commands: false,
        pending_apply_requirements_refresh_required: false,
        player_integration_health: crate::app::runtime_owner::GuiPlayerIntegrationHealth::Ready,
        player_local_file: None,
        player_local_file_placeholder: false,
        last_published_local_file: None,
        last_published_media_match_signature: None,
        local_shared_playlist_media_match_signature_path: None,
        playlist_resolution: GuiPlaylistResolutionCoordinator::default(),
        playlist_resolution_attempt: None,
        plex_miss_state: None,
        plex_context_media_resolution_pending: false,
        attached_media_search_index: None,
        attached_media_search_next_retry_at: None,
        pending_attached_media_resolution: None,
        attached_media_search_progress: None,
        attached_media_search_progress_updated_at: None,
        attached_media_search_build_state: GuiAttachedMediaSearchBuildState::Idle,
        attached_media_search_build_roots: Vec::new(),
        attached_media_search_index_revision: 0,
        attached_media_search_completion_pending: false,
        unresolved_attached_media_target: None,
        last_attached_media_resolution_trigger: None,
        last_applied_attached_room_playstate: None,
        suppressed_attached_room_playstate_after_playlist_reset: None,
        pending_local_attached_pause_override: None,
        pending_attached_room_unpause_observation: None,
        pending_attached_player_pause_confirmation_pump: None,
        pending_attached_player_pause_command: None,
        attached_media_observation_cursor: Default::default(),
        attached_native_seek_tracker: Default::default(),
        attached_system_seek_ownership: std::collections::VecDeque::new(),
        attached_system_seek_fail_closed: None,
        player_position_seconds: Some(100.0),
        player_paused: Some(false),
        player_paused_for_cache: None,
        player_cache_buffering_percent: None,
        active_shared_playlist_index: None,
        playlist_auto_advance_eof_latched: false,
        user_offset_seconds: 0.0,
        stream_helper_runtime_snapshot: Default::default(),
        stream_helper_remediation_runtime_snapshot: Default::default(),
        media_match_runtime_snapshot: Default::default(),
        media_match_remediation_runtime_snapshot: Default::default(),
        media_match_tool_retry: None,
        media_match_tool_worker_rx: None,
        stream_helper_worker: None,
        stream_helper_probe_scope: None,
        media_match_background_worker_rx: None,
        media_match_background_worker_cancel: None,
        media_match_background_trigger_key: None,
        media_match_background_finish_tx: None,
        media_match_background_scope: None,
        media_match_record_lookup: Default::default(),
        pending_gui_data_clear: false,
        media_match_background_cancel_disposition: None,
        media_match_remote_lookup_rx: None,
        media_match_remote_lookup_trigger_key: None,
        media_match_remote_lookup_result: None,
        media_match_wire_sync_token: None,
        plex_client: None,
        plex_auth_session: None,
        plex_auth_start_rx: None,
        plex_auth_poll_rx: None,
        plex_auth_poll_due_at: None,
        plex_servers: Vec::new(),
        plex_server_reachability: std::collections::HashMap::new(),
        startup_plex_server_refresh_attempted: false,
        plex_server_discovery:
            crate::app::runtime_owner::GuiPlexServerDiscoveryCoordinator::default(),
        plex_sync_engine: None,
        plex_sync_rx: None,
        plex_sync_next_tick_due_at: None,
        plex_runtime_snapshot: Default::default(),
        plex_playlist_job_generation: 0,
        plex_playlist_search_job: None,
        plex_playlist_resolve_job: None,
        plex_stream_resolve_rx: None,
        plex_stream_resolve_trigger_key: None,
        plex_stream_resolve_context: None,
        plex_stream_resolve_result: None,
        pending_playlist_source_resolution: None,
        pending_stream_retry_target: None,
        managed_stream_helper_refresh_required: false,
        pending_stream_feedback: std::collections::VecDeque::new(),
        pending_stream_load_context: None,
        pending_logical_media_override: None,
    };
    let handle = GuiQueuedRuntimeBridgeHandle::default();
    let state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings::default());

    handle.push_request(GuiRuntimeRequest::SetOffset(
        sorotte_client_app::app_boundary::commands::LocalOffsetCommand::Absolute(5.0),
    ));
    GuiQueuedRuntimeOwner::pump(&mut owner, &handle, &state);
    let _ = handle.drain_actions();
    assert_eq!(owner.user_offset_seconds, 5.0);
    assert_eq!(
        owner.player_position_seconds,
        Some(100.0),
        "changing offset should not rewrite the stored global position"
    );
    assert_eq!(
        owner
            .session
            .as_ref()
            .and_then(|session| session.local_position_seconds()),
        Some(100.0),
        "offset changes should keep detached-session telemetry on the global timeline"
    );

    handle.push_request(GuiRuntimeRequest::SetOffset(
        sorotte_client_app::app_boundary::commands::LocalOffsetCommand::Absolute(7.0),
    ));
    GuiQueuedRuntimeOwner::pump(&mut owner, &handle, &state);
    let _ = handle.drain_actions();
    assert_eq!(owner.user_offset_seconds, 7.0);
    assert_eq!(owner.player_position_seconds, Some(100.0));

    handle.push_request(GuiRuntimeRequest::SeekToPosition(42.0));
    GuiQueuedRuntimeOwner::pump(&mut owner, &handle, &state);
    let _ = handle.drain_actions();

    assert_eq!(
        player_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_positions,
        vec![105.0, 107.0, 49.0],
        "offset commands should target player-local time, while global seeks add the active offset only once"
    );
    assert_eq!(
        owner
            .attached_system_seek_ownership
            .iter()
            .map(|ownership| ownership.target_position_seconds)
            .collect::<Vec<_>>(),
        vec![100.0, 100.0, 42.0],
        "offset rebases and GUI seeks should share physical-effect ownership on the global timeline"
    );
    assert_eq!(
        owner.player_position_seconds,
        Some(42.0),
        "global seek state should remain offset-free after attached-player requests"
    );
    assert_eq!(
        owner
            .session
            .as_ref()
            .and_then(|session| session.local_position_seconds()),
        Some(42.0),
        "detached-session seek history should record the global seek target rather than the shifted player position"
    );
}

#[test]
fn gui_persisted_config_runtime_owner_allows_offset_changes_without_a_player() {
    let mut owner = GuiPersistedConfigRuntimeOwner::with_config_path(None);
    owner.player_position_seconds = Some(100.0);
    owner.player_paused = Some(false);

    let handle = GuiQueuedRuntimeBridgeHandle::default();
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        username: Some("alice".to_owned()),
        room: Some("room1".to_owned()),
        ..StoredClientSettings::default()
    });

    let _ = pump_and_apply_runtime_owner_actions(&mut owner, &handle, &mut state);
    assert!(
        state.main_window.playback.can_set_offset,
        "offset controls should stay available even without an attached player"
    );

    handle.push_request(GuiRuntimeRequest::SetOffset(
        sorotte_client_app::app_boundary::commands::LocalOffsetCommand::Absolute(5.0),
    ));
    let actions = pump_and_apply_runtime_owner_actions(&mut owner, &handle, &mut state);

    assert_eq!(owner.user_offset_seconds, 5.0);
    assert_eq!(
        owner.player_position_seconds,
        Some(100.0),
        "offset changes without a player should preserve the stored global position"
    );
    assert_eq!(
        owner
            .session
            .as_ref()
            .and_then(|session| session.local_position_seconds()),
        Some(100.0),
        "offset changes without a player should still keep detached-session telemetry on the global timeline"
    );
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GuiShellAction::PushTransientNotification { level, message }
                if *level == GuiTransientNotificationLevel::Success
                    && message.contains("offset")
        )),
        "offset changes without a player should still report success"
    );
    assert!(
        !actions.iter().any(|action| matches!(
            action,
            GuiShellAction::PushTransientNotification { level, message }
                if *level == GuiTransientNotificationLevel::Error
                    && message.contains("offset")
        )),
        "offset changes without a player should not surface a runtime-unavailable error"
    );
}

#[test]
fn gui_persisted_config_runtime_owner_preserves_deliberate_seek_after_recent_rewind() {
    #[derive(Debug, Default)]
    struct RecordingPlayerState {
        set_positions: Vec<f64>,
    }

    struct RecordingPlayerAdapter {
        state: std::sync::Arc<std::sync::Mutex<RecordingPlayerState>>,
    }

    impl PlayerAdapter for RecordingPlayerAdapter {
        fn name(&self) -> &'static str {
            "recording"
        }

        fn set_position(
            &mut self,
            position_seconds: f64,
        ) -> Result<(), sorotte_player_api::PlayerError> {
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .set_positions
                .push(position_seconds);
            Ok(())
        }
    }

    let player_state = std::sync::Arc::new(std::sync::Mutex::new(RecordingPlayerState::default()));
    let (mut owner, _session_transport) = GuiPersistedConfigRuntimeOwner::with_config_path(None)
        .with_recording_chat_session_runtime("alice", "room1")
        .expect("client-core chat runtime owner should bootstrap");
    owner.player = Some(GuiOwnedPlayer::Custom(Box::new(RecordingPlayerAdapter {
        state: player_state.clone(),
    })));
    owner.player_local_file = Some(
        sorotte_player_api::LocalFileUpdate::new("episode1.mkv")
            .with_path("C:/Media/episode1.mkv".to_owned()),
    );
    owner.player_position_seconds = Some(2.0);
    owner.player_paused = Some(false);

    let handle = GuiQueuedRuntimeBridgeHandle::default();
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        username: Some("alice".to_owned()),
        room: Some("room1".to_owned()),
        ..StoredClientSettings::default()
    });

    let _ = pump_and_apply_runtime_owner_actions(&mut owner, &handle, &mut state);
    {
        let session = owner.session.as_mut().expect("session should exist");
        session
            .sync_local_playback_telemetry(Some(false), Some(2.0))
            .expect("initial local telemetry should sync");
        session.seed_playlist_reset_intent_for_test(true);
    }

    handle.push_request(GuiRuntimeRequest::SeekToPosition(10.0));
    let actions = pump_and_apply_runtime_owner_actions(&mut owner, &handle, &mut state);

    assert!(
        actions.iter().any(|action| matches!(
            action,
            GuiShellAction::PushTransientNotification { level, message }
                if *level == GuiTransientNotificationLevel::Success
                    && message.contains("seek")
        )),
        "a deliberate post-rewind seek should report its successful dispatch"
    );
    assert_eq!(
        player_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_positions,
        vec![10.0],
        "technical rewind bookkeeping must not swallow deliberate attached-player seek intent"
    );
    assert_eq!(
        owner.player_position_seconds,
        Some(10.0),
        "the accepted attached seek should update the stored global position"
    );
    assert_eq!(
        owner
            .session
            .as_ref()
            .and_then(|session| session.local_position_seconds()),
        Some(10.0),
        "the accepted attached seek should publish the detached-session position"
    );
}
