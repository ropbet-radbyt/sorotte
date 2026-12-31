use crate::app::runtime_state::GuiRuntimeState;
mod media_match;
mod pending_completions;
mod playback;
mod session_controls;
pub(super) mod stream_helper;

use std::path::{Path, PathBuf};

use sorotte_client_app::app_boundary::{
    commands::{
        PlannedLocalRuntimeAction, localized_current_offset_message,
        plan_local_offset_runtime_dispatch,
    },
    persistence::{
        edit_sorotte_ini_stored_client_settings_at_path,
        load_sorotte_ini_stored_client_settings_from_path,
        merge_sorotte_ini_stored_client_settings_at_path,
        relocate_sorotte_ini_stored_client_settings_at_path,
    },
    state::stored_client_settings_runtime_snapshot,
    storage::{
        SorotteClientStoragePaths, SorotteClientStorageSource, current_sorotte_client_install_root,
        default_sorotte_client_config_root, ensure_sorotte_client_storage_root, normalize_path,
        persist_sorotte_client_install_locator,
    },
};

use super::super::media_match_support::{
    MediaMatchCandidateRebuildRequest, MediaMatchIndexRebuildRequest, MediaMatchIndexRebuildResult,
    MediaMatchInventoryExactResolution, MediaMatchRemoteCandidateRebuildRequest, MediaMatchTool,
    MediaMatchToolProgress, import_managed_media_match_tool_with_progress,
    install_or_update_managed_media_match_tools_with_progress, managed_media_match_bin_dir,
    media_match_cached_probable_candidate_for_remote_signature,
    media_match_tool_paths_for_settings,
    rebuild_persisted_media_match_candidates_with_progress_and_cancel,
    rebuild_persisted_media_match_index_with_tool_root_and_cancel,
    rebuild_persisted_media_match_remote_candidates_with_progress_and_cancel,
};
use super::super::runtime_bridge::{GuiPendingCompletionRequest, GuiRuntimeRequest};
use super::super::runtime_queue::GuiQueuedRuntimeBridgeHandle;
use super::super::runtime_stack::{
    GuiClientSession, GuiPlayerLaunchRuntimeState, GuiSessionTransportDriver,
    GuiThreadedTcpSessionTransportDriver,
};
use super::super::shell_state::{
    GuiConfigStorageRuntimeSnapshot, GuiMediaMatchToolHealth, GuiMediaSourceProviderId,
    GuiPersistedSettingsPatch, GuiPluginSelection, GuiShellAction, GuiStreamHelperHealth,
    GuiStreamTargetKind, GuiTransientNotificationLevel, MainWindowRuntimeSnapshot,
    browser_stream_target_kind,
};
use super::super::startup_support::env_trimmed;
use super::super::stream_support::{
    StreamHelperRemediationProgress, import_managed_stream_helper_downloader_with_progress,
    import_managed_stream_helper_js_runtime_with_progress,
    install_or_update_managed_stream_helper_with_progress, managed_stream_helper_bin_dir,
};
use super::super::support::normalized_editable_text;
use super::{
    GuiMediaMatchBackgroundCancelDisposition, GuiPersistedConfigRuntimeOwner,
    GuiUserMediaTargetResolution,
};

impl GuiPersistedConfigRuntimeOwner {
    pub(in crate::app) fn adopt_config_path(&mut self, path: PathBuf) {
        self.update_runtime
            .set_config_root(path.parent().map(Path::to_path_buf));
        self.config_path = Some(path);
    }

    pub(in crate::app) fn persisted_settings_config_path_for_request(
        &self,
        projected_state: &GuiRuntimeState,
    ) -> Option<PathBuf> {
        if let Some(config_path) = self.config_path.clone() {
            return Some(config_path);
        }
        projected_state
            .settings
            .config_storage
            .config_path
            .as_deref()
            .map(PathBuf::from)
    }

    pub(in crate::app::runtime_owner) fn persist_saved_settings_patch(
        &mut self,
        projected_state: &GuiRuntimeState,
        patch: &GuiPersistedSettingsPatch,
    ) -> Result<sorotte_client_app::app_boundary::state::StoredClientSettings, String> {
        let Some(config_path) = self.persisted_settings_config_path_for_request(projected_state)
        else {
            return Err("no writable GUI config path is available".to_owned());
        };
        let settings = edit_sorotte_ini_stored_client_settings_at_path(&config_path, |settings| {
            patch.apply_to(settings);
        })
        .map_err(|error| error.to_string())?;
        self.adopt_config_path(config_path);
        self.apply_patch_to_active_session_settings(patch);
        Ok(settings)
    }

    fn stop_disabled_plugin_runtime_work(
        &mut self,
        handle: &GuiQueuedRuntimeBridgeHandle,
        projected_state: &mut GuiRuntimeState,
        plugin: GuiPluginSelection,
    ) {
        match plugin {
            GuiPluginSelection::Casting =>
            {
                #[cfg(windows)]
                if let Some(session) = self.session.as_mut() {
                    session.set_casting_enabled(false);
                }
            }
            GuiPluginSelection::StreamSupport => {
                self.stream_helper_worker = None;
                self.stream_helper_probe_scope = None;
                self.startup_stream_helper_probe_completed = true;
                self.startup_stream_helper_probe_rx = None;
                self.pending_stream_retry_target = None;
                self.managed_stream_helper_refresh_required = false;
                self.clear_stream_helper_remediation_progress(handle, projected_state);
            }
            GuiPluginSelection::MediaMatching => {
                self.media_match_tool_worker_rx = None;
                self.clear_media_match_remediation_progress(handle, projected_state);
                self.request_media_match_background_worker_cancel(
                    handle,
                    projected_state,
                    GuiMediaMatchBackgroundCancelDisposition::KeepCheckpoint,
                    "canceling background work: Media Matching plugin disabled",
                );
                self.last_published_local_file = None;
                self.last_published_media_match_signature = None;
                self.local_shared_playlist_media_match_signature_path = None;
                self.media_match_remote_lookup_rx = None;
                self.media_match_remote_lookup_trigger_key = None;
                self.media_match_remote_lookup_result = None;
                self.media_match_wire_sync_token = None;
                self.clear_pending_playlist_source_resolution_for_provider(
                    &GuiMediaSourceProviderId::media_matching(),
                );
                self.clear_media_match_remediation_progress(handle, projected_state);
                let _ = self.maybe_sync_media_match_wire_decisions(handle, projected_state);
            }
            GuiPluginSelection::Plex => {
                self.plex_auth_session = None;
                self.plex_auth_start_rx = None;
                self.plex_auth_poll_rx = None;
                self.plex_auth_poll_due_at = None;
                self.invalidate_plex_operation_context(handle, projected_state);
                self.clear_pending_playlist_source_resolution_for_provider(
                    &GuiMediaSourceProviderId::plex_stream(),
                );
            }
        }
    }

    pub(in crate::app::runtime_owner) fn push_plugin_disabled_notification(
        handle: &GuiQueuedRuntimeBridgeHandle,
        projected_state: &mut GuiRuntimeState,
        plugin: GuiPluginSelection,
    ) {
        Self::push_actions_and_project(
            handle,
            projected_state,
            vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: format!("{} plugin is disabled.", plugin.label()),
            }],
        );
    }

    fn handle_set_plugin_enabled_request(
        &mut self,
        handle: &GuiQueuedRuntimeBridgeHandle,
        projected_state: &mut GuiRuntimeState,
        plugin: GuiPluginSelection,
        enabled: bool,
    ) -> bool {
        let patch = GuiPersistedSettingsPatch::PluginEnabled { plugin, enabled };
        if let Err(error) = self.persist_saved_settings_patch(projected_state, &patch) {
            Self::push_runtime_error_notification(
                handle,
                projected_state,
                format!(
                    "Could not persist {} plugin setting: {error}",
                    plugin.label()
                ),
            );
            return false;
        }

        Self::push_actions_and_project(
            handle,
            projected_state,
            vec![GuiShellAction::ApplyGuiPersistedSettingsPatch(patch)],
        );
        if !enabled {
            self.stop_disabled_plugin_runtime_work(handle, projected_state, plugin);
        }
        let mut actions = Vec::new();
        #[cfg(windows)]
        if enabled
            && plugin == GuiPluginSelection::Casting
            && let Some(session) = self.session.as_mut()
        {
            session.set_casting_enabled(true);
        }
        if enabled && plugin == GuiPluginSelection::MediaMatching {
            actions.push(GuiShellAction::ApplyGuiMediaMatchRuntimeSnapshot(
                self.refresh_media_match_runtime_snapshot(
                    &projected_state.media_match.model.settings,
                ),
            ));
        }
        if !actions.is_empty() {
            Self::push_actions_and_project(handle, projected_state, actions);
        }
        true
    }

    pub(super) fn handle_runtime_request(
        &mut self,
        handle: &GuiQueuedRuntimeBridgeHandle,
        projected_state: &mut GuiRuntimeState,
        request: GuiRuntimeRequest,
    ) -> bool {
        match request {
            GuiRuntimeRequest::CheckForUpdates { .. }
            | GuiRuntimeRequest::DownloadUpdate(_)
            | GuiRuntimeRequest::DownloadAndInstallUpdate(_)
            | GuiRuntimeRequest::ApplyStagedUpdate(_) => {
                unreachable!("update requests are routed through GuiClientCommand::Updates")
            }
            GuiRuntimeRequest::UndoSeek
            | GuiRuntimeRequest::SetOffset(_)
            | GuiRuntimeRequest::SetAutoplayEnabled(_)
            | GuiRuntimeRequest::SetAutoplayThreshold(_)
            | GuiRuntimeRequest::RetryPlayerLaunch
            | GuiRuntimeRequest::RetryPlayerSettings
            | GuiRuntimeRequest::RetryChatOsdIntegration
            | GuiRuntimeRequest::SeekOffset(_)
            | GuiRuntimeRequest::SeekToPosition(_)
            | GuiRuntimeRequest::KeepWaitingForSeekPreparation
            | GuiRuntimeRequest::CancelSeekPreparation
            | GuiRuntimeRequest::JoinNearestBufferedSeekPreparation
            | GuiRuntimeRequest::SetPlaybackPaused(_)
            | GuiRuntimeRequest::TogglePlaybackPause => {
                unreachable!("player requests are routed through GuiClientCommand::Player")
            }
            GuiRuntimeRequest::OpenMediaFiles {
                paths,
                load_into_shared_playlist: true,
                playlist_insert_slot,
            } => {
                self.open_media_files_through_shared_playlist_runtime(
                    handle,
                    projected_state,
                    paths,
                    playlist_insert_slot,
                );
            }
            GuiRuntimeRequest::OpenMediaFiles {
                paths,
                load_into_shared_playlist: false,
                playlist_insert_slot: _,
            } => {
                if paths.is_empty() {
                    return false;
                }
                self.open_media_files_through_shared_playlist_runtime(
                    handle,
                    projected_state,
                    paths,
                    None,
                );
            }
            GuiRuntimeRequest::ImportSharedPlaylistFile { path, shuffled } => {
                self.import_shared_playlist_file_runtime(handle, projected_state, path, shuffled);
            }
            GuiRuntimeRequest::OpenMainWindowUserMedia(target) => {
                self.open_main_window_user_media_runtime(handle, projected_state, target);
            }
            GuiRuntimeRequest::OpenMainWindowUserContainingFolder(target) => {
                self.open_main_window_user_containing_folder_runtime(
                    handle,
                    projected_state,
                    target,
                );
            }
            GuiRuntimeRequest::SetCastDefault(value) => {
                let patch = GuiPersistedSettingsPatch::CastDefault(value);
                if let Err(error) = self.persist_saved_settings_patch(projected_state, &patch) {
                    Self::push_runtime_error_notification(
                        handle,
                        projected_state,
                        format!("Could not save the casting preference. {error}"),
                    );
                    return false;
                }
                Self::push_actions_and_project(
                    handle,
                    projected_state,
                    vec![GuiShellAction::ApplyGuiPersistedSettingsPatch(patch)],
                );
                return true;
            }
            GuiRuntimeRequest::SetPluginEnabled { plugin, enabled } => {
                return self.handle_set_plugin_enabled_request(
                    handle,
                    projected_state,
                    plugin,
                    enabled,
                );
            }
            GuiRuntimeRequest::InstallStreamHelper => {
                return self.handle_install_stream_helper_request(handle, projected_state);
            }
            GuiRuntimeRequest::OpenStreamHelperInstallLocation => {
                return self
                    .handle_open_stream_helper_install_location_request(handle, projected_state);
            }
            GuiRuntimeRequest::IntegrateStreamHelperDownloader(source_path) => {
                return self.handle_integrate_stream_helper_downloader_request(
                    handle,
                    projected_state,
                    source_path,
                );
            }
            GuiRuntimeRequest::IntegrateStreamHelperJsRuntime(source_path) => {
                return self.handle_integrate_stream_helper_js_runtime_request(
                    handle,
                    projected_state,
                    source_path,
                );
            }
            GuiRuntimeRequest::RecheckStreamHelper => {
                return self.handle_recheck_stream_helper_request(handle, projected_state);
            }
            GuiRuntimeRequest::RetryPendingStreamMediaOpen => {
                return self
                    .handle_retry_pending_stream_media_open_request(handle, projected_state);
            }
            GuiRuntimeRequest::InstallMediaMatchTools => {
                return self.handle_install_media_match_tools_request(handle, projected_state);
            }
            GuiRuntimeRequest::ImportMediaMatchFfmpeg(source_path) => {
                return self.handle_import_media_match_tool_request(
                    handle,
                    projected_state,
                    MediaMatchTool::Ffmpeg,
                    source_path,
                );
            }
            GuiRuntimeRequest::ImportMediaMatchFfprobe(source_path) => {
                return self.handle_import_media_match_tool_request(
                    handle,
                    projected_state,
                    MediaMatchTool::Ffprobe,
                    source_path,
                );
            }
            GuiRuntimeRequest::OpenMediaMatchInstallLocation => {
                return self
                    .handle_open_media_match_install_location_request(handle, projected_state);
            }
            GuiRuntimeRequest::RecheckMediaMatchTools => {
                return self.handle_recheck_media_match_tools_request(handle, projected_state);
            }
            GuiRuntimeRequest::RebuildMediaMatchIndex => {
                return self.handle_rebuild_media_match_index_request(handle, projected_state);
            }
            GuiRuntimeRequest::CancelMediaMatchRebuild => {
                return self.handle_cancel_media_match_rebuild_request(handle, projected_state);
            }
            GuiRuntimeRequest::ClearMediaMatchCache => {
                return self.handle_clear_media_match_cache_request(handle, projected_state);
            }
            GuiRuntimeRequest::SetMediaMatchFingerprintingEnabled(enabled) => {
                return self.handle_set_media_match_fingerprinting_request(
                    handle,
                    projected_state,
                    enabled,
                );
            }
            GuiRuntimeRequest::SetMediaMatchBackgroundWarmupEnabled(enabled) => {
                return self.handle_set_media_match_background_warmup_request(
                    handle,
                    projected_state,
                    enabled,
                );
            }
            GuiRuntimeRequest::SetMediaMatchWireSharingEnabled(enabled) => {
                return self.handle_set_media_match_wire_sharing_request(
                    handle,
                    projected_state,
                    enabled,
                );
            }
            GuiRuntimeRequest::SetMediaMatchRuntimeToleranceEnabled(enabled) => {
                return self.handle_set_media_match_runtime_tolerance_request(
                    handle,
                    projected_state,
                    enabled,
                );
            }
            GuiRuntimeRequest::SetMediaMatchAutoplayPolicy(policy) => {
                return self.handle_set_media_match_autoplay_policy_request(
                    handle,
                    projected_state,
                    policy,
                );
            }
            GuiRuntimeRequest::StartPlexAuth => {
                return self.handle_start_plex_auth_request(handle, projected_state);
            }
            GuiRuntimeRequest::PollPlexAuth => {
                return self.handle_poll_plex_auth_request(handle, projected_state);
            }
            GuiRuntimeRequest::RefreshPlexServers => {
                return self.handle_refresh_plex_servers_request(handle, projected_state);
            }
            GuiRuntimeRequest::SelectPlexServer {
                machine_identifier,
                uri,
            } => {
                return self.handle_select_plex_server_request(
                    handle,
                    projected_state,
                    machine_identifier,
                    uri,
                );
            }
            GuiRuntimeRequest::TogglePlexSync(enabled) => {
                return self.handle_toggle_plex_sync_request(handle, projected_state, enabled);
            }
            GuiRuntimeRequest::TogglePlexStreaming(enabled) => {
                return self.handle_toggle_plex_streaming_request(handle, projected_state, enabled);
            }
            GuiRuntimeRequest::DisconnectPlex => {
                return self.handle_disconnect_plex_request(handle, projected_state);
            }
            GuiRuntimeRequest::CancelPlexPlaylistJobs { reason } => {
                self.cancel_plex_playlist_jobs(handle, projected_state, reason);
                return true;
            }
            GuiRuntimeRequest::SearchSelectedPlexServerMedia { query } => {
                return self.handle_search_selected_plex_server_media_request(
                    handle,
                    projected_state,
                    query,
                );
            }
            GuiRuntimeRequest::ResolvePlexPlaylistItem { rating_key } => {
                return self.handle_resolve_plex_playlist_item_request(
                    handle,
                    projected_state,
                    rating_key,
                );
            }
            GuiRuntimeRequest::SetRoom(room) => {
                self.request_room_join_runtime(handle, projected_state, room);
            }
            GuiRuntimeRequest::ReturnToDefaultRoom => {
                self.request_room_leave_runtime(handle, projected_state);
            }
            GuiRuntimeRequest::SetLocalReady(ready) => {
                return self.handle_set_local_ready_request(handle, projected_state, ready);
            }
            GuiRuntimeRequest::SetReadyForUser { username, ready } => {
                return self.handle_set_ready_for_user_request(
                    handle,
                    projected_state,
                    username,
                    ready,
                );
            }
            GuiRuntimeRequest::RequestControllerAuth { room, password } => {
                return self.handle_request_controller_auth_request(
                    handle,
                    projected_state,
                    room,
                    password.into_exposed_secret(),
                );
            }
            GuiRuntimeRequest::QueuePlaylistEntry {
                entry,
                select_after_queue,
            } => {
                return self.handle_queue_playlist_entry_request(
                    handle,
                    projected_state,
                    entry,
                    select_after_queue,
                );
            }
            GuiRuntimeRequest::SetPlaylistIndex(index) => {
                return self.handle_set_playlist_index_request(handle, projected_state, index);
            }
            GuiRuntimeRequest::DeletePlaylistIndex(index) => {
                return self.handle_delete_playlist_index_request(handle, projected_state, index);
            }
            GuiRuntimeRequest::UndoPlaylistChange => {
                return self.handle_undo_playlist_change_request(handle, projected_state);
            }
            GuiRuntimeRequest::ShuffleRemainingPlaylist => {
                return self.handle_shuffle_remaining_playlist_request(handle, projected_state);
            }
            GuiRuntimeRequest::ShuffleEntirePlaylist => {
                return self.handle_shuffle_entire_playlist_request(handle, projected_state);
            }
            GuiRuntimeRequest::AdvancePlaylistIndex => {
                return self.handle_advance_playlist_index_request(handle, projected_state);
            }
            GuiRuntimeRequest::ReplacePlaylist {
                files,
                selected_index,
            } => {
                return self.handle_replace_playlist_request(
                    handle,
                    projected_state,
                    files,
                    selected_index,
                );
            }
            GuiRuntimeRequest::ResolvePlaylistSource { index, provider_id } => {
                return self.handle_resolve_playlist_source_request(
                    handle,
                    projected_state,
                    index,
                    provider_id,
                );
            }
            #[cfg(windows)]
            GuiRuntimeRequest::CloseCasting => {
                if let Some(session) = self.session.as_mut() {
                    session.stop_casting();
                }
                return true;
            }
            #[cfg(windows)]
            GuiRuntimeRequest::OpenCasting => {
                if !projected_state.settings.plugin_enablement.casting_enabled {
                    Self::push_plugin_disabled_notification(
                        handle,
                        projected_state,
                        GuiPluginSelection::Casting,
                    );
                    return true;
                }
                if self
                    .session
                    .as_ref()
                    .is_some_and(|s| s.cast_status().supported)
                {
                    self.ensure_configured_player_attached_for_active_session();
                }
                let pipe = self
                    .managed_mpv_process
                    .as_ref()
                    .map(|guard| guard.ipc_path.as_str())
                    .or(match &self.player_launch_state {
                        GuiPlayerLaunchRuntimeState::ExplicitMpvIpc { ipc_path, .. } => {
                            Some(ipc_path.as_str())
                        }
                        _ => None,
                    });
                let result = self
                    .session
                    .as_mut()
                    .ok_or_else(|| "Join a room first.".to_owned())
                    .and_then(|session| {
                        if !session.cast_status().supported {
                            return Err(
                                "Join a room on a casting-enabled server over TLS or loopback."
                                    .to_owned(),
                            );
                        }
                        let pipe = pipe.filter(|p| !p.is_empty()).ok_or_else(|| {
                            "Connect mpv in Player Settings before casting.".to_owned()
                        })?;
                        session.open_casting(
                            pipe,
                            &crate::app::casting_defaults::CastDefaults::from_settings(
                                &projected_state.settings.saved,
                            ),
                        )
                    });
                if let Err(message) = result {
                    handle.push_action(GuiShellAction::PushTransientNotification {
                        level: GuiTransientNotificationLevel::Error,
                        message,
                    });
                }
                return true;
            }
            GuiRuntimeRequest::SendChatMessage(message) => {
                return self.handle_send_chat_message_request(handle, projected_state, message);
            }
            GuiRuntimeRequest::CompletePendingOperation(
                GuiPendingCompletionRequest::SetPlaybackPause(paused),
            ) => {
                return self.handle_complete_set_playback_pause_request(
                    handle,
                    projected_state,
                    paused,
                );
            }
            GuiRuntimeRequest::CompletePendingOperation(
                GuiPendingCompletionRequest::TogglePlaybackPause,
            ) => {
                return self.handle_complete_toggle_playback_pause_request(handle, projected_state);
            }
            GuiRuntimeRequest::CompletePendingOperation(
                GuiPendingCompletionRequest::ConnectSavedServer {
                    intent,
                    baseline,
                    submitted_settings,
                },
            ) => {
                self.complete_submitted_saved_server_connect_runtime(
                    handle,
                    projected_state,
                    true,
                    intent,
                    *baseline,
                    submitted_settings,
                );
            }
            GuiRuntimeRequest::CompletePendingOperation(
                GuiPendingCompletionRequest::DisconnectSession,
            ) => {
                self.complete_session_disconnect_runtime(handle, projected_state);
            }
            GuiRuntimeRequest::CompletePendingOperation(
                GuiPendingCompletionRequest::ConnectPublicServer {
                    selected_server,
                    active_settings,
                },
            ) => {
                return self.handle_complete_public_server_connect_request(
                    handle,
                    projected_state,
                    selected_server,
                    active_settings,
                );
            }
            GuiRuntimeRequest::CompletePendingOperation(
                GuiPendingCompletionRequest::RefreshPublicServers(requested_servers),
            ) => {
                return self.handle_complete_public_server_refresh_request(
                    handle,
                    projected_state,
                    requested_servers,
                );
            }
            GuiRuntimeRequest::CompletePendingOperation(
                GuiPendingCompletionRequest::SearchMissingMedia,
            ) => {
                return self.handle_complete_missing_media_search_request(handle, projected_state);
            }
            GuiRuntimeRequest::CompletePendingOperation(
                GuiPendingCompletionRequest::SendChatMessage(message),
            ) => {
                return self.handle_complete_send_chat_message_request(
                    handle,
                    projected_state,
                    message,
                );
            }
            GuiRuntimeRequest::CompletePendingOperation(
                GuiPendingCompletionRequest::SaveConfiguration { baseline, settings },
            ) => {
                return self.handle_complete_configuration_save_request(
                    handle,
                    projected_state,
                    *baseline,
                    settings,
                );
            }
            GuiRuntimeRequest::CompletePendingOperation(
                GuiPendingCompletionRequest::DiscardConfigurationChanges(settings),
            ) => {
                return self.handle_complete_configuration_reset_request(
                    handle,
                    projected_state,
                    settings,
                );
            }
            GuiRuntimeRequest::CompletePendingOperation(
                GuiPendingCompletionRequest::ReloadConfiguration(fallback_settings),
            ) => {
                return self.handle_complete_configuration_reload_request(
                    handle,
                    projected_state,
                    fallback_settings,
                );
            }
            GuiRuntimeRequest::CompletePendingOperation(
                GuiPendingCompletionRequest::ClearGuiData,
            ) => {
                return self.handle_complete_clear_gui_data_request(handle, projected_state);
            }
            GuiRuntimeRequest::CompletePendingOperation(
                GuiPendingCompletionRequest::ChangeConfigStorageRoot {
                    target,
                    baseline,
                    settings,
                },
            ) => {
                return self.handle_complete_config_storage_root_change_request(
                    handle,
                    projected_state,
                    target,
                    *baseline,
                    settings,
                );
            }
            GuiRuntimeRequest::CancelPendingOperation(_kind) => {
                Self::push_actions_and_project(
                    handle,
                    projected_state,
                    vec![GuiShellAction::CancelPendingOperation],
                );
            }
        }

        true
    }
}
