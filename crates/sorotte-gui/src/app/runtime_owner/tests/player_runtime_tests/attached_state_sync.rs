use super::*;
use crate::app::GuiMediaSourceProviderId;
use crate::app::runtime_owner::GuiPendingAttachedRoomUnpauseObservation;
use crate::app::runtime_owner::GuiUpdateRuntime;
use crate::app::runtime_owner::player::PlaylistResolutionAttemptState;
use crate::app::testing::support::runtime_state_for_shell;

use sorotte_plex::{
    PlexMatchedItem, PlexMediaType, PlexPlaylistUri, PlexStreamTarget, SecretPlexPlaybackUrl,
};

fn disabled_shared_playlist_state_with_two_rows() -> SorotteGuiShellAppState {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        shared_playlist_enabled: Some(false),
        ..StoredClientSettings::default()
    });
    state.apply_shared_playlist_entries(
        vec!["old-a.mkv".to_owned(), "old-b.mkv".to_owned()],
        Some(1),
        false,
    );
    state.main_window.active_playlist_index = Some(1);
    state
}

fn owner_with_attached_local_file() -> GuiPersistedConfigRuntimeOwner {
    let mut owner = GuiPersistedConfigRuntimeOwner::with_config_path(None);
    owner.player = Some(GuiOwnedPlayer::Test(GuiTestPlayerAdapter::default()));
    owner.player_local_file = Some(sorotte_player_api::LocalFileUpdate::new("attached.mkv"));
    owner
}

fn assert_disabled_playlist_replacement_snapshot(
    mut state: SorotteGuiShellAppState,
    snapshot: MainWindowRuntimeSnapshot,
) {
    assert_eq!(snapshot.playlist, vec!["attached.mkv".to_owned()]);
    assert!(snapshot.playlist_entry_ids.is_empty());
    assert!(snapshot.playlist_source_states.is_empty());
    assert_eq!(snapshot.active_playlist_index, None);
    assert!(
        state.apply(GuiShellAction::ApplyMainWindowRuntimeSnapshot(snapshot)),
        "different-length player projection should apply: {:?}",
        state.validation.last_action_error
    );
    assert_eq!(
        state.current_shared_playlist_entries(),
        vec!["attached.mkv".to_owned()]
    );
}

#[test]
fn sessionless_snapshot_clears_metadata_for_different_length_disabled_playlist() {
    let state = disabled_shared_playlist_state_with_two_rows();
    let owner = owner_with_attached_local_file();

    let snapshot = owner.sessionless_main_window_snapshot(&runtime_state_for_shell(&state));

    assert_disabled_playlist_replacement_snapshot(state, snapshot);
}

#[test]
fn player_sync_clears_metadata_for_different_length_disabled_playlist() {
    let state = disabled_shared_playlist_state_with_two_rows();
    let mut owner = owner_with_attached_local_file();
    let handle = GuiQueuedRuntimeBridgeHandle::default();

    owner.sync_player_runtime_state(&handle, &runtime_state_for_shell(&state));
    let snapshot = handle
        .drain_actions()
        .into_iter()
        .find_map(|action| match action {
            GuiShellAction::ApplyMainWindowRuntimeSnapshot(snapshot) => Some(snapshot),
            _ => None,
        })
        .expect("player sync should replace the disabled shared playlist");

    assert_disabled_playlist_replacement_snapshot(state, snapshot);
}

#[test]
fn gui_persisted_config_runtime_owner_syncs_attached_player_runtime_state() {
    #[derive(Debug, Default)]
    struct TelemetryPlayerState {
        events: Option<ScriptedPlayerEvents>,
    }

    struct TelemetryPlayerAdapter {
        state: std::sync::Arc<std::sync::Mutex<TelemetryPlayerState>>,
    }

    impl PlayerAdapter for TelemetryPlayerAdapter {
        fn name(&self) -> &'static str {
            "telemetry"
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

    let player_state = std::sync::Arc::new(std::sync::Mutex::new(TelemetryPlayerState {
        events: Some(active_player_events(1)),
    }));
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
        player: Some(GuiOwnedPlayer::Custom(Box::new(TelemetryPlayerAdapter {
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
        player_position_seconds: None,
        player_paused: None,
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
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        shared_playlist_enabled: Some(false),
        // This test asserts exact player-projection actions. Keep unrelated
        // asynchronous public-server hydration out of that action stream.
        public_servers: Some(Vec::new()),
        ..StoredClientSettings::default()
    });

    GuiQueuedRuntimeOwner::pump(&mut owner, &handle, &state);
    let bootstrap_actions = without_media_match_runtime_snapshots(handle.drain_actions());
    assert_eq!(
        bootstrap_actions,
        vec![
            GuiShellAction::ApplyMainWindowRuntimeSnapshot(MainWindowRuntimeSnapshot {
                room_name: "(no room joined)".to_owned(),
                room_control_status: "Unavailable: no active server session.".to_owned(),
                shared_playlist_enabled: false,
                controlled_room_active: false,
                users: vec![browser_runtime_user(
                    "You",
                    "(no room joined)",
                    true,
                    false,
                    false,
                )],
                playlist: Vec::new(),
                chat: runtime_chat_pane_ready_rows(),
                can_toggle_pause: true,
                can_seek: true,
                can_set_offset: true,
                can_set_ready: true,
                can_manage_playlist: false,
                playback_paused: false,
                autoplay_active: false,
                hide_empty_rooms: false,
                rooms: browser_runtime_rooms("(no room joined)", false, true),
                ..Default::default()
            }),
            GuiShellAction::ApplyGuiCommandRuntimeSnapshot(GuiCommandRuntimeSnapshot {
                command_availability: GuiCommandAvailabilityState {
                    can_save_configuration: false,
                    can_reset_configuration: false,
                    can_reload_configuration: true,
                    can_connect_public_server: false,
                    can_connect_saved_server: false,
                    can_refresh_public_servers: true,
                    can_disconnect_session: false,
                    can_search_missing_media: false,
                    can_toggle_pause: true,
                    can_send_chat_message: false,
                    chat_unavailable_reason: Some(
                        "Chat input is unavailable because no session runtime is connected."
                            .to_owned(),
                    ),
                },
                pending_operation: None,
            }),
        ]
    );
    for action in bootstrap_actions {
        assert!(state.apply(action));
    }
    assert!(state.main_window.playback.can_toggle_pause);
    assert!(state.main_window.playback.can_seek);
    assert!(state.commands.can_toggle_pause);

    assert!(state.apply(GuiShellAction::EditConfigurationBool {
        id: SettingId::ChatOutputEnabled,
        value: false,
    }));
    assert!(
        !state.commands.can_send_chat_message,
        "chat send should stay disabled while no session runtime is connected"
    );
    assert_eq!(
        state.commands.chat_unavailable_reason.as_deref(),
        Some("Chat input is unavailable because no session runtime is connected.")
    );
    GuiQueuedRuntimeOwner::pump(&mut owner, &handle, &state);
    let refreshed_command_actions = without_media_match_runtime_snapshots(handle.drain_actions());
    assert!(refreshed_command_actions.is_empty());
    for action in refreshed_command_actions {
        assert!(state.apply(action));
    }
    assert!(!state.commands.can_send_chat_message);
    assert!(state.commands.can_reset_configuration);

    player_state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .events
        .as_mut()
        .expect("scripted physical observations")
        .push_event(file_event(
            1,
            sorotte_player_api::LocalFileUpdate::new("episode1.mkv")
                .with_duration_seconds(93.5)
                .with_size_bytes(734003200),
        ));
    GuiQueuedRuntimeOwner::pump(&mut owner, &handle, &state);
    let local_file_actions = without_media_match_runtime_snapshots(handle.drain_actions());
    assert_eq!(
        local_file_actions,
        vec![GuiShellAction::ApplyMainWindowRuntimeSnapshot(
            MainWindowRuntimeSnapshot {
                room_name: "(no room joined)".to_owned(),
                room_control_status: "Unavailable: no active server session.".to_owned(),
                shared_playlist_enabled: false,
                controlled_room_active: false,
                users: vec![browser_runtime_user(
                    "You",
                    "(no room joined)",
                    true,
                    false,
                    false,
                )],
                playlist: vec!["episode1.mkv [93.500s, 734003200 bytes]".to_owned()],
                chat: Vec::new(),
                can_toggle_pause: true,
                can_seek: true,
                can_set_offset: true,
                can_set_ready: true,
                can_manage_playlist: false,
                playback_paused: false,
                autoplay_active: false,
                hide_empty_rooms: false,
                rooms: browser_runtime_rooms("(no room joined)", false, true),
                ..Default::default()
            },
        )]
    );
    for action in local_file_actions {
        assert!(state.apply(action));
    }
    assert_eq!(
        state
            .main_window
            .playlist
            .iter()
            .map(|row| row.label.as_str())
            .collect::<Vec<_>>(),
        vec!["episode1.mkv [93.500s, 734003200 bytes]"]
    );

    player_state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .events
        .as_mut()
        .expect("scripted physical observations")
        .push_event(playback_event(
            1,
            sorotte_player_api::PlayerPlaybackTelemetryUpdate::default().with_paused(true),
        ));
    GuiQueuedRuntimeOwner::pump(&mut owner, &handle, &state);
    let paused_actions = without_media_match_runtime_snapshots(handle.drain_actions());
    assert_eq!(
        paused_actions,
        vec![GuiShellAction::ApplyMainWindowRuntimeSnapshot(
            MainWindowRuntimeSnapshot {
                room_name: "(no room joined)".to_owned(),
                room_control_status: "Unavailable: no active server session.".to_owned(),
                shared_playlist_enabled: false,
                controlled_room_active: false,
                users: vec![browser_runtime_user(
                    "You",
                    "(no room joined)",
                    true,
                    false,
                    false,
                )],
                playlist: vec!["episode1.mkv [93.500s, 734003200 bytes]".to_owned()],
                playlist_entry_ids: state
                    .main_window
                    .playlist
                    .iter()
                    .map(|row| row.entry_id)
                    .collect(),
                playlist_source_states: expected_playlist_source_states_for_entries(
                    &state,
                    &["episode1.mkv [93.500s, 734003200 bytes]"],
                    None,
                ),
                chat: Vec::new(),
                can_toggle_pause: true,
                can_seek: true,
                can_set_offset: true,
                can_set_ready: true,
                can_manage_playlist: false,
                playback_paused: true,
                autoplay_active: false,
                hide_empty_rooms: false,
                rooms: browser_runtime_rooms("(no room joined)", false, true),
                ..Default::default()
            },
        )]
    );
    for action in paused_actions {
        assert!(state.apply(action));
    }

    GuiQueuedRuntimeOwner::pump(&mut owner, &handle, &state);
    assert!(
        without_media_match_runtime_snapshots(handle.drain_actions()).is_empty(),
        "idle runtime pumps should not emit redundant player projection actions"
    );
}

#[test]
fn gui_persisted_config_runtime_owner_clears_placeholder_after_media_load_failure() {
    struct FailingLoadPlayerAdapter {
        events: ScriptedPlayerEvents,
    }

    impl PlayerAdapter for FailingLoadPlayerAdapter {
        fn name(&self) -> &'static str {
            "failing-load"
        }

        fn take_player_event_batch(&mut self) -> Option<sorotte_player_api::PlayerEventBatch> {
            self.events.peek()
        }
        fn acknowledge_player_event_batch(
            &mut self,
            token: sorotte_player_api::PlayerEventAcknowledgementToken,
        ) -> Result<(), sorotte_player_api::PlayerError> {
            self.events.acknowledge(token)
        }
    }

    let requested_target = "https://cdn.example.com/broken.m3u8".to_owned();
    let mut owner = GuiPersistedConfigRuntimeOwner::with_config_path(None);
    let mut events = ScriptedPlayerEvents::new(sorotte_player_api::PlayerAttachmentEpoch::new(1));
    events.push_outcome(load_failed(
        1,
        None,
        requested_target.clone(),
        None,
        sorotte_player_api::PlayerMediaLoadFailureKind::Unknown,
    ));
    owner.player = Some(GuiOwnedPlayer::Custom(Box::new(FailingLoadPlayerAdapter {
        events,
    })));
    owner.player_local_file =
        Some(GuiPersistedConfigRuntimeOwner::placeholder_local_file_for_path(&requested_target));
    owner.player_local_file_placeholder = true;
    owner.pending_stream_retry_target = Some(requested_target.clone());
    owner.pending_stream_load_context = Some(GuiPendingStreamLoadContext {
        requested_target: requested_target.clone(),
        user_initiated: true,
    });

    owner.refresh_player_state_impl();

    assert_eq!(owner.player_local_file, None);
    assert!(!owner.player_local_file_placeholder);
    assert_eq!(owner.player_position_seconds, None);
    assert_eq!(
        owner.pending_stream_retry_target.as_deref(),
        Some(requested_target.as_str())
    );
    assert_eq!(owner.pending_stream_load_context, None);
    assert_eq!(owner.pending_stream_feedback.len(), 1);
    let actions = owner
        .pending_stream_feedback
        .front()
        .expect("media-load failure should queue GUI feedback");
    assert!(actions.iter().any(|action| matches!(
        action,
        GuiShellAction::PushTransientNotification {
            level: GuiTransientNotificationLevel::Error,
            message,
        } if message.contains("load attempt failed")
    )));
}

#[test]
fn authoritative_rebase_delivers_early_load_failure_and_resolves_pending_context() {
    struct ReacquiredFailurePlayer {
        events: ScriptedPlayerEvents,
    }

    impl PlayerAdapter for ReacquiredFailurePlayer {
        fn name(&self) -> &'static str {
            "reacquired-failure"
        }

        fn take_player_event_batch(&mut self) -> Option<sorotte_player_api::PlayerEventBatch> {
            self.events.peek()
        }
        fn acknowledge_player_event_batch(
            &mut self,
            token: sorotte_player_api::PlayerEventAcknowledgementToken,
        ) -> Result<(), sorotte_player_api::PlayerError> {
            self.events.acknowledge(token)
        }
    }

    let requested_target = "https://cdn.example.com/early-failure.m3u8".to_owned();
    let epoch = sorotte_player_api::PlayerAttachmentEpoch::new(1);
    let mut events = ScriptedPlayerEvents::new(epoch);
    let snapshot = sorotte_player_api::PlayerAuthoritativeSnapshot {
        attachment_epoch: epoch,
        sequence_boundary: sorotte_player_api::PlayerSequenceBoundary::new(epoch, 10),
        active_load: sorotte_player_api::SnapshotField::KnownAbsent,
        file_duration_seconds: Default::default(),
        file_size_bytes: Default::default(),
        current_path: sorotte_player_api::SnapshotField::KnownAbsent,
        transport: sorotte_player_api::PlayerTransportSnapshot::default(),
        current_playlist_entry_id: sorotte_player_api::SnapshotField::KnownAbsent,
    };
    events.push_snapshot(snapshot);
    events.push_outcome(load_failed(
        1,
        None,
        requested_target.clone(),
        None,
        sorotte_player_api::PlayerMediaLoadFailureKind::Network,
    ));
    let mut owner = GuiPersistedConfigRuntimeOwner::with_config_path(None);
    owner.player = Some(GuiOwnedPlayer::Custom(Box::new(ReacquiredFailurePlayer {
        events,
    })));
    owner.player_local_file =
        Some(GuiPersistedConfigRuntimeOwner::placeholder_local_file_for_path(&requested_target));
    owner.player_local_file_placeholder = true;
    owner.pending_stream_retry_target = Some(requested_target.clone());
    owner.pending_stream_load_context = Some(GuiPendingStreamLoadContext {
        requested_target: requested_target.clone(),
        user_initiated: true,
    });

    owner.refresh_player_state_impl();

    assert_eq!(owner.player_local_file, None);
    assert!(!owner.player_local_file_placeholder);
    assert_eq!(owner.player_position_seconds, None);
    assert_eq!(
        owner.pending_stream_retry_target.as_deref(),
        Some(requested_target.as_str())
    );
    assert_eq!(owner.pending_stream_load_context, None);
    assert_eq!(owner.pending_stream_feedback.len(), 1);
    let actions = owner
        .pending_stream_feedback
        .front()
        .expect("reacquired failure should queue GUI feedback");
    assert!(actions.iter().any(|action| matches!(
        action,
        GuiShellAction::PushTransientNotification {
            level: GuiTransientNotificationLevel::Error,
            message,
        } if message.contains("load attempt failed")
    )));
}

#[test]
fn gui_persisted_config_runtime_owner_opens_plex_stream_as_logical_playlist_uri() {
    let playlist_uri = PlexPlaylistUri {
        machine_identifier: "machine-1".to_owned(),
        rating_key: "123".to_owned(),
        title: Some("Episode 1".to_owned()),
        file_name: Some("Episode 1.mkv".to_owned()),
        duration_millis: Some(90_000),
        size_bytes: Some(123_456),
        media_type: Some(PlexMediaType::Episode),
    };
    let logical_uri = playlist_uri.to_string();
    let logical_file = sorotte_player_api::LocalFileUpdate::new("Episode 1.mkv")
        .with_path(logical_uri.clone())
        .with_duration_seconds(90.0)
        .with_size_bytes(123_456);
    let stream_target = PlexStreamTarget {
        playlist_uri,
        matched_item: PlexMatchedItem {
            rating_key: "123".to_owned(),
            title: "Episode 1".to_owned(),
            media_type: PlexMediaType::Episode,
            duration_millis: Some(90_000),
        },
        logical_file: logical_file.clone(),
        playback_url: SecretPlexPlaybackUrl::new(
            "http://127.0.0.1:32400/library/parts/1/file.mkv?X-Plex-Token=secret-token",
        ),
    };
    let mut owner = GuiPersistedConfigRuntimeOwner::with_config_path(None);
    owner.player = Some(GuiOwnedPlayer::Test(GuiTestPlayerAdapter::default()));

    let started = owner
        .open_plex_stream_target_through_attached_player_result_impl(
            &logical_uri,
            stream_target,
            true,
        )
        .expect("Plex stream open should have a player")
        .expect("Plex stream open should succeed");

    assert!(started.feedback_message.contains("Episode 1.mkv"));
    assert!(!started.feedback_message.contains("secret-token"));
    assert_eq!(owner.player_local_file, Some(logical_file));
    assert!(
        owner.player_local_file_placeholder,
        "Plex command acceptance must keep the logical identity private until correlated completion"
    );
    assert!(owner.pending_logical_media_override.is_some());
    assert_eq!(owner.pending_stream_retry_target, None);
}

#[test]
fn gui_persisted_config_runtime_owner_sets_player_media_titles_for_plex_and_local_opens() {
    #[derive(Debug, Default)]
    struct TitlePlayerState {
        calls: Vec<String>,
    }

    struct TitlePlayerAdapter {
        state: std::sync::Arc<std::sync::Mutex<TitlePlayerState>>,
    }

    impl PlayerAdapter for TitlePlayerAdapter {
        fn name(&self) -> &'static str {
            "title-recorder"
        }

        fn open_file(&mut self, path: &str) -> Result<(), sorotte_player_api::PlayerError> {
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .calls
                .push(format!("open:{path}"));
            Ok(())
        }

        fn set_option_string(
            &mut self,
            name: &str,
            value: &str,
        ) -> Result<(), sorotte_player_api::PlayerError> {
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .calls
                .push(format!("set:{name}={value}"));
            Ok(())
        }
    }

    let playlist_uri = PlexPlaylistUri {
        machine_identifier: "machine-1".to_owned(),
        rating_key: "123".to_owned(),
        title: Some("Metadata Episode Title".to_owned()),
        file_name: Some("Episode 1.mkv".to_owned()),
        duration_millis: Some(90_000),
        size_bytes: Some(123_456),
        media_type: Some(PlexMediaType::Episode),
    };
    let logical_uri = playlist_uri.to_string();
    let logical_file = sorotte_player_api::LocalFileUpdate::new("Episode 1.mkv")
        .with_path(logical_uri.clone())
        .with_duration_seconds(90.0)
        .with_size_bytes(123_456);
    let playback_url = "http://127.0.0.1:32400/library/parts/1/file.mkv?X-Plex-Token=secret-token";
    let stream_target = PlexStreamTarget {
        playlist_uri,
        matched_item: PlexMatchedItem {
            rating_key: "123".to_owned(),
            title: "Matched Episode Title".to_owned(),
            media_type: PlexMediaType::Episode,
            duration_millis: Some(90_000),
        },
        logical_file,
        playback_url: SecretPlexPlaybackUrl::new(playback_url),
    };
    let player_state = std::sync::Arc::new(std::sync::Mutex::new(TitlePlayerState::default()));
    let mut owner = GuiPersistedConfigRuntimeOwner::with_config_path(None);
    owner.player = Some(GuiOwnedPlayer::Custom(Box::new(TitlePlayerAdapter {
        state: player_state.clone(),
    })));

    owner
        .open_plex_stream_target_through_attached_player_result_impl(
            &logical_uri,
            stream_target,
            true,
        )
        .expect("Plex stream open should have a player")
        .expect("Plex stream open should succeed");
    owner.supersede_playlist_resolution_attempt();
    owner
        .open_media_files_through_attached_player_result_impl(
            &["C:/media/Local Episode.mkv".to_owned()],
            true,
        )
        .expect("the player should remain attached")
        .expect("local media should load after Plex");

    let calls = player_state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .calls
        .clone();
    assert_eq!(
        calls,
        vec![
            format!("open:{playback_url}"),
            "set:force-media-title=Metadata Episode Title".to_owned(),
            "open:C:/media/Local Episode.mkv".to_owned(),
            "set:force-media-title=".to_owned(),
        ]
    );
    assert!(
        calls
            .iter()
            .filter(|call| call.starts_with("set:force-media-title="))
            .all(|call| !call.contains("secret-token")),
        "mpv media title updates must not expose Plex stream tokens: {calls:?}"
    );
}

#[test]
fn gui_persisted_config_runtime_owner_does_not_publish_plex_logical_file_before_player_completion()
{
    #[derive(Debug, Default)]
    struct DeferredMetadataPlayerState {
        opened_paths: Vec<String>,
    }

    struct DeferredMetadataPlayerAdapter {
        state: std::sync::Arc<std::sync::Mutex<DeferredMetadataPlayerState>>,
    }

    impl PlayerAdapter for DeferredMetadataPlayerAdapter {
        fn name(&self) -> &'static str {
            "deferred-metadata"
        }

        fn open_file(&mut self, path: &str) -> Result<(), sorotte_player_api::PlayerError> {
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .opened_paths
                .push(path.to_owned());
            Ok(())
        }
    }

    let playlist_uri = PlexPlaylistUri {
        machine_identifier: "machine-1".to_owned(),
        rating_key: "123".to_owned(),
        title: Some("Episode 1".to_owned()),
        file_name: Some("Episode 1.mkv".to_owned()),
        duration_millis: Some(90_000),
        size_bytes: Some(123_456),
        media_type: Some(PlexMediaType::Episode),
    };
    let sparse_logical_uri = "plex://machine-1/metadata/123?title=Episode%201";
    let logical_uri = playlist_uri.to_string();
    let logical_file = sorotte_player_api::LocalFileUpdate::new("Episode 1.mkv")
        .with_path(logical_uri.clone())
        .with_duration_seconds(90.0)
        .with_size_bytes(123_456);
    let playback_url = "http://127.0.0.1:32400/library/parts/1/file.mkv?X-Plex-Token=secret-token";
    let stream_target = PlexStreamTarget {
        playlist_uri,
        matched_item: PlexMatchedItem {
            rating_key: "123".to_owned(),
            title: "Episode 1".to_owned(),
            media_type: PlexMediaType::Episode,
            duration_millis: Some(90_000),
        },
        logical_file: logical_file.clone(),
        playback_url: SecretPlexPlaybackUrl::new(playback_url),
    };
    let stored_settings = StoredClientSettings {
        username: Some("alice".to_owned()),
        room: Some("room1".to_owned()),
        shared_playlist_enabled: Some(true),
        ..StoredClientSettings::default()
    };
    let mut state = SorotteGuiShellAppState::from_stored_settings(&stored_settings);
    state.apply_shared_playlist_entries(vec![sparse_logical_uri.to_owned()], Some(0), false);
    let player_state =
        std::sync::Arc::new(std::sync::Mutex::new(DeferredMetadataPlayerState::default()));
    let (mut owner, _session_transport) = GuiPersistedConfigRuntimeOwner::with_config_path(None)
        .with_recording_chat_session_runtime("alice", "room1")
        .expect("client-core chat runtime owner should bootstrap");
    owner.player = Some(GuiOwnedPlayer::Custom(Box::new(
        DeferredMetadataPlayerAdapter {
            state: player_state.clone(),
        },
    )));
    owner.active_shared_playlist_index = Some(0);
    owner.player_paused_for_cache = Some(true);
    owner.player_cache_buffering_percent = Some(99.0);
    owner.pending_attached_room_unpause_observation =
        Some(GuiPendingAttachedRoomUnpauseObservation::CachePaused);
    owner
        .session
        .as_mut()
        .expect("session should exist")
        .apply_message_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5","features":{"chat":true}}}"#,
        )
        .expect("hello should apply");
    let _ = owner
        .session
        .as_mut()
        .expect("session should exist")
        .deliver_outbound_protocol_lines()
        .expect("initial outbound lines should flush");

    owner
        .open_plex_stream_target_through_attached_player_result_impl(
            sparse_logical_uri,
            stream_target,
            false,
        )
        .expect("Plex stream open should have a player")
        .expect("Plex stream open should succeed");

    assert_eq!(
        player_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .opened_paths,
        vec![playback_url.to_owned()]
    );
    assert_eq!(owner.player_local_file, Some(logical_file.clone()));
    assert!(
        owner.player_local_file_placeholder,
        "Plex logical metadata must remain an optimistic placeholder until player completion"
    );
    assert_eq!(owner.player_paused_for_cache, None);
    assert_eq!(owner.player_cache_buffering_percent, None);
    assert!(owner.pending_attached_room_unpause_observation.is_none());
    assert!(
        !owner.current_player_matches_media_target(sparse_logical_uri),
        "an unconfirmed Plex command must not be mistaken for the active player generation"
    );

    owner
        .sync_detached_session_preferences_and_player_state(&runtime_state_for_shell(&state))
        .expect("detached session sync should withhold the optimistic Plex logical file");
    let outbound_lines = owner
        .session
        .as_mut()
        .expect("session should exist")
        .deliver_outbound_protocol_lines()
        .expect("outbound lines should flush");
    assert!(
        outbound_lines
            .iter()
            .all(|line| !line.contains(r#""file""#) && !line.contains("Episode 1.mkv")),
        "Plex logical file must not publish before correlated completion; outbound_lines={outbound_lines:?}"
    );
    assert!(owner.last_published_local_file.is_none());
    assert!(
        outbound_lines
            .iter()
            .all(|line| !line.contains("secret-token")),
        "Plex stream publication must not expose the playback token"
    );
}

#[test]
fn gui_persisted_config_runtime_owner_retains_plex_identity_for_metadata_updates_and_accepts_external_url_change()
 {
    #[derive(Debug, Default)]
    struct PlexStreamTelemetryState {
        events: Option<ScriptedPlayerEvents>,
        generation: u64,
    }

    struct PlexStreamTelemetryAdapter {
        state: std::sync::Arc<std::sync::Mutex<PlexStreamTelemetryState>>,
    }

    impl PlayerAdapter for PlexStreamTelemetryAdapter {
        fn name(&self) -> &'static str {
            "plex-telemetry"
        }

        fn open_file(&mut self, path: &str) -> Result<(), sorotte_player_api::PlayerError> {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.generation += 1;
            let generation = state.generation;
            let events = state.events.as_mut().unwrap();
            events.push_event(active_player_event(generation));
            events.push_event(file_event(
                generation,
                sorotte_player_api::LocalFileUpdate::new(path).with_path(path),
            ));
            events.push_outcome(load_succeeded(
                generation,
                None,
                path,
                Some(path.to_owned()),
            ));
            events.push_event(playback_event(
                generation,
                sorotte_player_api::PlayerPlaybackTelemetryUpdate::default()
                    .with_position_seconds(0.0),
            ));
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

    let playlist_uri = PlexPlaylistUri {
        machine_identifier: "machine-1".to_owned(),
        rating_key: "123".to_owned(),
        title: Some("Episode 1".to_owned()),
        file_name: Some("Episode 1.mkv".to_owned()),
        duration_millis: Some(90_000),
        size_bytes: Some(123_456),
        media_type: Some(PlexMediaType::Episode),
    };
    let logical_uri = playlist_uri.to_string();
    let logical_file = sorotte_player_api::LocalFileUpdate::new("Episode 1.mkv")
        .with_path(logical_uri.clone())
        .with_duration_seconds(90.0)
        .with_size_bytes(123_456);
    let loaded_url = "http://plex.local:32400/library/parts/1/file.mkv?X-Plex-Token=secret-token";
    let redirected_url = "https://87-121-73-171.example.plex.direct/library/parts/1/file.mkv?X-Plex-Token=secret-token";
    let stream_target = PlexStreamTarget {
        playlist_uri,
        matched_item: PlexMatchedItem {
            rating_key: "123".to_owned(),
            title: "Episode 1".to_owned(),
            media_type: PlexMediaType::Episode,
            duration_millis: Some(90_000),
        },
        logical_file: logical_file.clone(),
        playback_url: SecretPlexPlaybackUrl::new(loaded_url),
    };
    let player_state = std::sync::Arc::new(std::sync::Mutex::new(PlexStreamTelemetryState {
        events: Some(ScriptedPlayerEvents::new(
            sorotte_player_api::PlayerAttachmentEpoch::new(1),
        )),
        ..Default::default()
    }));
    let stored_settings = StoredClientSettings {
        username: Some("alice".to_owned()),
        room: Some("room1".to_owned()),
        shared_playlist_enabled: Some(true),
        ..StoredClientSettings::default()
    };
    let state = SorotteGuiShellAppState::from_stored_settings(&stored_settings);
    let (mut owner, _session_transport) = GuiPersistedConfigRuntimeOwner::with_config_path(None)
        .with_recording_chat_session_runtime("alice", "room1")
        .expect("client-core chat runtime owner should bootstrap");
    owner.player = Some(GuiOwnedPlayer::Custom(Box::new(
        PlexStreamTelemetryAdapter {
            state: player_state.clone(),
        },
    )));
    owner
        .session
        .as_mut()
        .expect("session should exist")
        .apply_message_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5","features":{"chat":true}}}"#,
        )
        .expect("hello should apply");
    let _ = owner
        .session
        .as_mut()
        .expect("session should exist")
        .deliver_outbound_protocol_lines()
        .expect("initial outbound lines should flush");

    owner
        .open_plex_stream_target_through_attached_player_result_impl(
            &logical_uri,
            stream_target,
            false,
        )
        .expect("Plex stream open should have a player")
        .expect("Plex stream open should succeed");
    assert_eq!(owner.player_local_file, Some(logical_file.clone()));
    assert_eq!(owner.player_position_seconds, Some(0.0));
    assert!(
        owner.pending_logical_media_override.is_some(),
        "command acceptance alone must retain the scoped logical override"
    );
    owner.refresh_player_state_impl();
    assert_eq!(owner.player_local_file, Some(logical_file.clone()));
    assert!(
        owner.pending_logical_media_override.is_some(),
        "the active Plex generation must retain its logical identity after initial confirmation"
    );
    assert!(!owner.player_local_file_placeholder);

    owner
        .sync_detached_session_preferences_and_player_state(&runtime_state_for_shell(&state))
        .expect("confirmed Plex identity should publish to the room");
    let outbound_lines = owner
        .session
        .as_mut()
        .expect("session should exist")
        .deliver_outbound_protocol_lines()
        .expect("outbound lines should flush");
    assert!(
        outbound_lines
            .iter()
            .any(|line| line.contains("Episode 1.mkv")),
        "the room should receive the stable logical Plex identity: {outbound_lines:?}"
    );
    assert!(
        outbound_lines.iter().all(|line| {
            !line.contains("secret-token")
                && !line.contains("plex.local")
                && !line.contains("/library/parts/1/")
        }),
        "Plex transport details must not escape into room state: {outbound_lines:?}"
    );

    owner.player_position_seconds = Some(42.0);
    player_state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .events
        .as_mut()
        .expect("scripted ingress")
        .push_event(file_event(
            1,
            sorotte_player_api::LocalFileUpdate::new(loaded_url)
                .with_path(loaded_url)
                .with_duration_seconds(90.0)
                .with_size_bytes(123_456),
        ));
    owner.refresh_player_state_impl();

    assert_eq!(owner.player_local_file, Some(logical_file.clone()));
    assert_eq!(
        owner.player_position_seconds,
        Some(42.0),
        "same-stream metadata enrichment must not reset playback"
    );
    assert!(owner.pending_logical_media_override.is_some());

    {
        let mut script = player_state.lock().unwrap();
        let events = script.events.as_mut().unwrap();
        events.push_event(active_player_event(2));
        events.push_event(file_event(
            2,
            sorotte_player_api::LocalFileUpdate::new(redirected_url).with_path(redirected_url),
        ));
    }
    owner.refresh_player_state_impl();

    assert_eq!(
        owner.player_local_file,
        Some(sorotte_player_api::LocalFileUpdate::new(redirected_url).with_path(redirected_url))
    );
    assert!(!owner.player_local_file_placeholder);
    assert_eq!(
        owner.player_position_seconds,
        Some(0.0),
        "an unscoped external URL media change starts a new player generation"
    );
    assert!(owner.pending_logical_media_override.is_none());
}

#[test]
fn tracked_plex_load_publishes_logical_identity_and_remains_room_controllable() {
    #[derive(Debug, Default)]
    struct TrackedPlexPlayerState {
        events: Option<ScriptedPlayerEvents>,

        opened_paths: Vec<String>,
        set_paused_values: Vec<bool>,
    }

    struct TrackedPlexPlayer {
        state: std::sync::Arc<std::sync::Mutex<TrackedPlexPlayerState>>,
    }

    impl PlayerAdapter for TrackedPlexPlayer {
        fn name(&self) -> &'static str {
            "tracked-plex"
        }

        fn execute_tracked(
            &mut self,
            command: sorotte_player_api::PlayerCommand,
        ) -> Result<sorotte_player_api::PlayerCommandId, sorotte_player_api::PlayerError> {
            let sorotte_player_api::PlayerCommand::OpenFile(path) = command else {
                return Err(sorotte_player_api::PlayerError::Unsupported(
                    "execute_tracked",
                ));
            };
            let command_id = sorotte_player_api::PlayerCommandId::new(41);
            let media_generation = sorotte_player_api::PlayerMediaGeneration::new(9);
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.opened_paths.push(path.clone());
            // Physical file metadata arrives before the tracked command terminal.
            let events = state.events.as_mut().unwrap();
            events.push_event(starting_player_event(
                media_generation.get(),
                Some(command_id),
            ));
            events.push_outcome(load_succeeded(
                media_generation.get(),
                Some(command_id),
                path.clone(),
                Some(path.clone()),
            ));
            events.push_event(file_event(
                media_generation.get(),
                sorotte_player_api::LocalFileUpdate::new(&path).with_path(path),
            ));
            events.push_outcome(command_outcome(
                command_id,
                Some(media_generation),
                sorotte_player_api::PlayerCommandSemanticResult::Completed,
            ));
            Ok(command_id)
        }

        fn set_paused(&mut self, paused: bool) -> Result<(), sorotte_player_api::PlayerError> {
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .set_paused_values
                .push(paused);
            Ok(())
        }

        fn set_position(
            &mut self,
            _position_seconds: f64,
        ) -> Result<(), sorotte_player_api::PlayerError> {
            Ok(())
        }

        fn set_playback_rate(&mut self, _rate: f64) -> Result<(), sorotte_player_api::PlayerError> {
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

    let playlist_uri = PlexPlaylistUri {
        machine_identifier: "machine-1".to_owned(),
        rating_key: "123".to_owned(),
        title: Some("Episode 1".to_owned()),
        file_name: Some("Episode 1.mkv".to_owned()),
        duration_millis: Some(90_000),
        size_bytes: Some(123_456),
        media_type: Some(PlexMediaType::Episode),
    };
    let logical_uri = playlist_uri.to_string();
    let logical_file = sorotte_player_api::LocalFileUpdate::new("Episode 1.mkv")
        .with_path(logical_uri.clone())
        .with_duration_seconds(90.0)
        .with_size_bytes(123_456);
    let playback_url =
        "https://87-121-73-171.example.plex.direct/library/parts/1/file.mkv?X-Plex-Token=secret";
    let stream_target = PlexStreamTarget {
        playlist_uri,
        matched_item: PlexMatchedItem {
            rating_key: "123".to_owned(),
            title: "Episode 1".to_owned(),
            media_type: PlexMediaType::Episode,
            duration_millis: Some(90_000),
        },
        logical_file: logical_file.clone(),
        playback_url: SecretPlexPlaybackUrl::new(playback_url),
    };
    let stored_settings = StoredClientSettings {
        username: Some("alice".to_owned()),
        room: Some("room1".to_owned()),
        shared_playlist_enabled: Some(true),
        ..StoredClientSettings::default()
    };
    let mut state = SorotteGuiShellAppState::from_stored_settings(&stored_settings);
    state.apply_shared_playlist_entries(vec![logical_uri.clone()], Some(0), false);
    let row = state
        .main_window
        .playlist
        .first()
        .expect("shared Plex playlist row")
        .clone();
    let player_state = std::sync::Arc::new(std::sync::Mutex::new(TrackedPlexPlayerState {
        events: Some(ScriptedPlayerEvents::new(
            sorotte_player_api::PlayerAttachmentEpoch::new(1),
        )),
        ..Default::default()
    }));
    let (mut owner, _session_transport) = GuiPersistedConfigRuntimeOwner::with_config_path(None)
        .with_recording_chat_session_runtime("alice", "room1")
        .expect("client-core chat runtime owner should bootstrap");
    owner.player = Some(GuiOwnedPlayer::Custom(Box::new(TrackedPlexPlayer {
        state: player_state.clone(),
    })));
    owner.active_shared_playlist_index = Some(0);
    owner
        .session
        .as_mut()
        .expect("session should exist")
        .apply_message_json(
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.7.5","features":{"chat":true}}}"#,
        )
        .expect("hello should apply");
    let _ = owner
        .session
        .as_mut()
        .expect("session should exist")
        .deliver_outbound_protocol_lines()
        .expect("initial outbound lines should flush");

    owner.playlist_resolution.generation = 1;
    owner
        .open_plex_resolution_candidate_for_test(
            row.entry_id,
            owner.playlist_resolution.generation,
            &logical_uri,
            row.source_state.policy,
            stream_target,
        )
        .expect("Plex stream open should have a player")
        .expect("Plex stream open should succeed");
    assert!(owner.player_local_file_placeholder);

    owner.refresh_player_state_impl();

    assert_eq!(
        owner
            .playlist_resolution_attempt
            .as_ref()
            .expect("tracked Plex attempt")
            .state,
        PlaylistResolutionAttemptState::Active,
        "positive physical evidence must retire the private loading fence"
    );
    assert_eq!(owner.player_local_file, Some(logical_file.clone()));
    assert!(!owner.player_local_file_placeholder);
    assert!(owner.player_local_file_ready_for_attached_sync());

    owner
        .sync_detached_session_preferences_and_player_state(&runtime_state_for_shell(&state))
        .expect("confirmed Plex identity should publish");
    let published = owner
        .session
        .as_mut()
        .expect("session should exist")
        .deliver_outbound_protocol_lines()
        .expect("Plex publication should encode");
    assert!(
        published.iter().any(|line| line.contains("Episode 1.mkv")),
        "the peer must publish its stable logical file: {published:?}"
    );
    assert!(
        published.iter().all(|line| {
            !line.contains("X-Plex-Token")
                && !line.contains("plex.direct")
                && !line.contains("/library/parts/1/")
        }),
        "the physical Plex transport must remain private: {published:?}"
    );

    owner
        .session
        .as_mut()
        .expect("session should exist")
        .apply_message_json(
            r#"{"State":{"playstate":{"position":12.0,"paused":false,"doSeek":true,"setBy":"bob"}}}"#,
        )
        .expect("room play should apply");
    owner.sync_session_playstate_to_attached_player_impl(&runtime_state_for_shell(&state), false);
    owner
        .session
        .as_mut()
        .expect("session should exist")
        .apply_message_json(
            r#"{"State":{"playstate":{"position":12.5,"paused":true,"doSeek":false,"setBy":"bob"}}}"#,
        )
        .expect("room pause should apply");
    owner.sync_session_playstate_to_attached_player_impl(&runtime_state_for_shell(&state), false);
    assert!(
        player_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_paused_values
            .ends_with(&[false, true]),
        "the loaded Plex peer must remain coupled to later room play/pause state"
    );

    let local_path = "C:/Media/Episode 1.mkv";
    let local_file = sorotte_player_api::LocalFileUpdate::new("Episode 1.mkv")
        .with_path(local_path)
        .with_duration_seconds(90.0)
        .with_size_bytes(123_456);
    {
        let mut state = player_state.lock().unwrap();
        let events = state.events.as_mut().unwrap();
        events.push_event(active_player_event(10));
        events.push_event(file_event(10, local_file.clone()));
    }
    owner.refresh_player_state_impl();
    assert_eq!(owner.player_local_file, Some(local_file));
    assert!(
        owner.playlist_resolution_attempt.is_none(),
        "a new physical owner must retire the preceding Plex source attempt"
    );
    assert!(owner.pending_logical_media_override.is_none());

    assert_eq!(
        owner.sync_selected_shared_playlist_media_to_attached_player_impl(
            &runtime_state_for_shell(&state)
        ),
        SelectedPlaylistMediaSyncOutcome::MatchedCurrentTarget,
        "the resolver should adopt the matching local file without reopening Plex"
    );
    let local_attempt = owner
        .playlist_resolution_attempt
        .as_ref()
        .expect("current local player should own the replacement resolution");
    assert_eq!(local_attempt.state, PlaylistResolutionAttemptState::Active);
    assert_eq!(
        local_attempt.candidate_provider.as_ref(),
        Some(&GuiMediaSourceProviderId::local()),
        "a later local file must not inherit the retired Plex source attribution"
    );
    assert_eq!(
        player_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .opened_paths,
        vec![playback_url.to_owned()],
        "adopting the local file must not reopen the retired Plex transport"
    );

    owner
        .session
        .as_mut()
        .expect("session should exist")
        .apply_message_json(
            r#"{"State":{"playstate":{"position":20.0,"paused":false,"doSeek":true,"setBy":"bob"}}}"#,
        )
        .expect("room play after local takeover should apply");
    owner.sync_session_playstate_to_attached_player_impl(&runtime_state_for_shell(&state), false);
    assert_eq!(
        player_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_paused_values
            .last(),
        Some(&false),
        "the local owner must remain coupled to room transport after retiring Plex"
    );
}

#[test]
fn gui_persisted_config_runtime_owner_resets_stale_position_when_the_player_reports_a_new_file() {
    #[derive(Debug, Default)]
    struct TelemetryPlayerState {
        events: Option<ScriptedPlayerEvents>,
    }

    struct TelemetryPlayerAdapter {
        state: std::sync::Arc<std::sync::Mutex<TelemetryPlayerState>>,
    }

    impl PlayerAdapter for TelemetryPlayerAdapter {
        fn name(&self) -> &'static str {
            "telemetry"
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

    let mut events = active_player_events(2);
    events.push_event(file_event(
        2,
        sorotte_player_api::LocalFileUpdate::new("episode2.mkv").with_path("C:/Media/episode2.mkv"),
    ));
    let player_state = std::sync::Arc::new(std::sync::Mutex::new(TelemetryPlayerState {
        events: Some(events),
    }));
    let mut owner = GuiPersistedConfigRuntimeOwner::with_config_path(None);
    owner.player = Some(GuiOwnedPlayer::Custom(Box::new(TelemetryPlayerAdapter {
        state: player_state,
    })));
    owner.player_local_file = Some(
        sorotte_player_api::LocalFileUpdate::new("episode1.mkv").with_path("C:/Media/episode1.mkv"),
    );
    owner.player_position_seconds = Some(42.0);
    owner.player_paused = Some(false);

    let handle = GuiQueuedRuntimeBridgeHandle::default();
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        username: Some("alice".to_owned()),
        room: Some("room1".to_owned()),
        ..StoredClientSettings::default()
    });
    owner
        .ensure_detached_client_core_chat_session(&runtime_state_for_shell(&state))
        .expect("detached client-core session should bootstrap");

    pump_and_apply_runtime_owner_actions(&mut owner, &handle, &mut state);

    assert_eq!(
        owner.player_position_seconds,
        Some(0.0),
        "a newly reported file should reset the stored global playback position"
    );
    assert_eq!(
        owner
            .session
            .as_ref()
            .and_then(|session| session.local_position_seconds()),
        Some(0.0),
        "detached-session telemetry should publish the new file from the start instead of reusing the old timestamp"
    );
}
