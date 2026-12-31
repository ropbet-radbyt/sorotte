use super::*;

impl GuiRuntimeRequest {
    fn preview_persisted_settings_actions(&self) -> Option<Vec<GuiShellAction>> {
        let patch = match self {
            Self::SetCastDefault(value) => GuiPersistedSettingsPatch::CastDefault(*value),
            Self::SetPluginEnabled { plugin, enabled } => {
                GuiPersistedSettingsPatch::PluginEnabled {
                    plugin: *plugin,
                    enabled: *enabled,
                }
            }
            Self::SetMediaMatchFingerprintingEnabled(enabled) => {
                GuiPersistedSettingsPatch::MediaMatchFingerprintingEnabled(*enabled)
            }
            Self::SetMediaMatchBackgroundWarmupEnabled(enabled) => {
                GuiPersistedSettingsPatch::MediaMatchBackgroundWarmupEnabled(*enabled)
            }
            Self::SetMediaMatchWireSharingEnabled(enabled) => {
                GuiPersistedSettingsPatch::MediaMatchWireSharingEnabled(*enabled)
            }
            Self::SetMediaMatchRuntimeToleranceEnabled(enabled) => {
                GuiPersistedSettingsPatch::MediaMatchRuntimeToleranceEnabled(*enabled)
            }
            Self::SetMediaMatchAutoplayPolicy(policy) => {
                GuiPersistedSettingsPatch::MediaMatchAutoplayPolicy(*policy)
            }
            Self::TogglePlexSync(enabled) => GuiPersistedSettingsPatch::PlexSyncEnabled(*enabled),
            Self::TogglePlexStreaming(enabled) => {
                GuiPersistedSettingsPatch::PlexStreamingEnabled(*enabled)
            }
            Self::DisconnectPlex => GuiPersistedSettingsPatch::PlexDisconnected,
            _ => return None,
        };
        let mut actions = vec![GuiShellAction::ApplyGuiPersistedSettingsPatch(patch)];
        if let Self::SetPluginEnabled { plugin, enabled } = self {
            actions.push(GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: format!(
                    "{} plugin {}.",
                    plugin.label(),
                    if *enabled { "enabled" } else { "disabled" }
                ),
            });
        }
        Some(actions)
    }

    pub(in crate::app) fn preview_actions_for_state(
        &self,
        state: &crate::app::runtime_state::GuiRuntimeState,
    ) -> Vec<GuiShellAction> {
        if let Some(actions) = self.preview_persisted_settings_actions() {
            return actions;
        }
        match self {
            Self::CheckForUpdates { user_initiated, .. } => {
                vec![GuiShellAction::BeginUpdateCheck {
                    user_initiated: *user_initiated,
                }]
            }
            Self::DownloadUpdate(_) => vec![GuiShellAction::BeginUpdateDownload],
            Self::DownloadAndInstallUpdate(_) => vec![GuiShellAction::BeginUpdateInstall],
            Self::ApplyStagedUpdate(_) => vec![GuiShellAction::BeginStagedUpdateApply],
            Self::OpenMediaFiles {
                paths,
                playlist_insert_slot,
                ..
            } => GuiPreviewRuntimeBridge::preview_open_media_file_actions(
                Some(state),
                paths.clone(),
                true,
                *playlist_insert_slot,
            ),
            Self::ImportSharedPlaylistFile { path, shuffled } => {
                GuiPreviewRuntimeBridge::preview_import_shared_playlist_file_actions(
                    Some(state),
                    path.clone(),
                    *shuffled,
                )
            }
            Self::OpenMainWindowUserMedia(target) => {
                GuiPreviewRuntimeBridge::preview_open_media_file_actions(
                    Some(state),
                    vec![target.clone()],
                    true,
                    None,
                )
            }
            Self::RetryPlayerLaunch => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Retrying mpv launch with the current player settings.".to_owned(),
            }],
            Self::RetryPlayerSettings => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Retrying mpv streaming settings in place.".to_owned(),
            }],
            Self::RetryChatOsdIntegration => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Retrying mpv Chat/OSD integration in place.".to_owned(),
            }],
            Self::SetPluginEnabled { plugin, enabled } => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: format!(
                        "{} plugin {}.",
                        plugin.label(),
                        if *enabled { "enabled" } else { "disabled" }
                    ),
                }]
            }
            Self::InstallStreamHelper => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Installing stream helper support for extractor-backed URLs.".to_owned(),
            }],
            Self::IntegrateStreamHelperDownloader(_) => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Importing yt-dlp into Sorotte's managed stream helper.".to_owned(),
                }]
            }
            Self::IntegrateStreamHelperJsRuntime(_) => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Importing Deno into Sorotte's managed stream helper.".to_owned(),
                }]
            }
            Self::OpenStreamHelperInstallLocation => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Opening Sorotte's managed stream-helper install location.".to_owned(),
                }]
            }
            Self::RecheckStreamHelper => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Rechecking stream helper support for the current URL.".to_owned(),
            }],
            Self::InstallMediaMatchTools => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Installing media matching helper tools.".to_owned(),
            }],
            Self::ImportMediaMatchFfmpeg(_) => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Importing ffmpeg into Sorotte's managed media matching tools."
                        .to_owned(),
                }]
            }
            Self::ImportMediaMatchFfprobe(_) => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Importing ffprobe into Sorotte's managed media matching tools."
                        .to_owned(),
                }]
            }
            Self::OpenMediaMatchInstallLocation => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Opening Sorotte's managed media matching install location."
                        .to_owned(),
                }]
            }
            Self::RecheckMediaMatchTools => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Rechecking media matching helper tools.".to_owned(),
            }],
            Self::RebuildMediaMatchIndex => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Rebuilding the media matching index.".to_owned(),
            }],
            Self::CancelMediaMatchRebuild => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Canceling the media matching index rebuild.".to_owned(),
            }],
            Self::ClearMediaMatchCache => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Clearing media matching cache data.".to_owned(),
            }],
            Self::RetryPendingStreamMediaOpen => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Retrying the pending media URL open request.".to_owned(),
            }],
            Self::StartPlexAuth => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Starting Plex authentication.".to_owned(),
            }],
            Self::PollPlexAuth => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Checking Plex authentication status.".to_owned(),
            }],
            Self::RefreshPlexServers => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Refreshing Plex servers.".to_owned(),
            }],
            Self::SelectPlexServer { .. } => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Selecting Plex server.".to_owned(),
            }],
            Self::TogglePlexSync(enabled) => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: if *enabled {
                    "Enabling Plex watch sync.".to_owned()
                } else {
                    "Disabling Plex watch sync.".to_owned()
                },
            }],
            Self::TogglePlexStreaming(enabled) => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: if *enabled {
                        "Enabling Plex streaming.".to_owned()
                    } else {
                        "Disabling Plex streaming.".to_owned()
                    },
                }]
            }
            Self::DisconnectPlex => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Disconnecting Plex.".to_owned(),
            }],
            Self::SearchSelectedPlexServerMedia { query } => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: if query.trim().is_empty() {
                        "Loading recent Plex media.".to_owned()
                    } else {
                        "Searching selected Plex server.".to_owned()
                    },
                }]
            }
            Self::ResolvePlexPlaylistItem { .. } => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Adding Plex media to the shared playlist.".to_owned(),
                }]
            }
            Self::ResolvePlaylistSource { .. } => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Resolving playlist source for this client.".to_owned(),
                }]
            }
            #[cfg(windows)]
            Self::OpenCasting | Self::CloseCasting => Vec::new(),
            Self::SendChatMessage(_message) => Vec::new(),
            Self::SeekToPosition(target_position_seconds) => {
                let message = format!("Seek requested: target {target_position_seconds} seconds.");
                vec![
                    GuiShellAction::PushTransientNotification {
                        level: GuiTransientNotificationLevel::Info,
                        message: message.clone(),
                    },
                    GuiShellAction::AnnounceSystemChatEvent(message),
                ]
            }
            Self::AdvancePlaylistIndex => Vec::new(),
            Self::SetPlaybackPaused(paused) => {
                if state.playlist.main_window.playback_paused == *paused {
                    Vec::new()
                } else {
                    vec![if *paused {
                        GuiShellAction::AnnouncePlaybackPaused
                    } else {
                        GuiShellAction::AnnouncePlaybackResumed
                    }]
                }
            }
            Self::TogglePlaybackPause => vec![GuiShellAction::CompletePlaybackPauseToggle],
            Self::CompletePendingOperation(GuiPendingCompletionRequest::ConnectSavedServer {
                intent: GuiSavedServerConnectIntent::SaveAndConnect,
                submitted_settings,
                ..
            }) => {
                vec![
                    GuiShellAction::ApplyGuiSavedConfigurationRuntimeSnapshot(
                        GuiSavedConfigurationRuntimeSnapshot {
                            settings: submitted_settings.clone(),
                        },
                    ),
                    GuiShellAction::CompleteSavedServerConnect,
                ]
            }
            _ => self.preview_actions(),
        }
    }

    pub(in crate::app) fn preview_actions(&self) -> Vec<GuiShellAction> {
        if let Some(actions) = self.preview_persisted_settings_actions() {
            return actions;
        }
        match self {
            Self::CheckForUpdates { user_initiated, .. } => {
                vec![GuiShellAction::BeginUpdateCheck {
                    user_initiated: *user_initiated,
                }]
            }
            Self::DownloadUpdate(_) => vec![GuiShellAction::BeginUpdateDownload],
            Self::DownloadAndInstallUpdate(_) => vec![GuiShellAction::BeginUpdateInstall],
            Self::ApplyStagedUpdate(_) => vec![GuiShellAction::BeginStagedUpdateApply],
            Self::OpenMediaFiles {
                paths,
                load_into_shared_playlist,
                playlist_insert_slot,
            } => GuiPreviewRuntimeBridge::preview_open_media_file_actions(
                None,
                paths.clone(),
                *load_into_shared_playlist,
                *playlist_insert_slot,
            ),
            Self::ImportSharedPlaylistFile { path, shuffled } => {
                GuiPreviewRuntimeBridge::preview_import_shared_playlist_file_actions(
                    None,
                    path.clone(),
                    *shuffled,
                )
            }
            Self::OpenMainWindowUserMedia(target) => {
                GuiPreviewRuntimeBridge::preview_open_media_file_actions(
                    None,
                    vec![target.clone()],
                    false,
                    None,
                )
            }
            Self::OpenMainWindowUserContainingFolder(target) => {
                let message = format!("Open containing folder requested: {target}.");
                vec![
                    GuiShellAction::PushTransientNotification {
                        level: GuiTransientNotificationLevel::Info,
                        message: message.clone(),
                    },
                    GuiShellAction::AnnounceSystemChatEvent(message),
                ]
            }
            Self::RetryPlayerLaunch => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Retrying mpv launch with the current player settings.".to_owned(),
            }],
            Self::RetryPlayerSettings => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Retrying mpv streaming settings in place.".to_owned(),
            }],
            Self::RetryChatOsdIntegration => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Retrying mpv Chat/OSD integration in place.".to_owned(),
            }],
            Self::SetPluginEnabled { plugin, enabled } => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: format!(
                        "{} plugin {}.",
                        plugin.label(),
                        if *enabled { "enabled" } else { "disabled" }
                    ),
                }]
            }
            Self::InstallStreamHelper => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Installing stream helper support for extractor-backed URLs.".to_owned(),
            }],
            Self::IntegrateStreamHelperDownloader(_) => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Importing yt-dlp into Sorotte's managed stream helper.".to_owned(),
                }]
            }
            Self::IntegrateStreamHelperJsRuntime(_) => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Importing Deno into Sorotte's managed stream helper.".to_owned(),
                }]
            }
            Self::OpenStreamHelperInstallLocation => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Opening Sorotte's managed stream-helper install location.".to_owned(),
                }]
            }
            Self::RecheckStreamHelper => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Rechecking stream helper support for the current URL.".to_owned(),
            }],
            Self::InstallMediaMatchTools => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Installing media matching helper tools.".to_owned(),
            }],
            Self::ImportMediaMatchFfmpeg(_) => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Importing ffmpeg into Sorotte's managed media matching tools."
                        .to_owned(),
                }]
            }
            Self::ImportMediaMatchFfprobe(_) => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Importing ffprobe into Sorotte's managed media matching tools."
                        .to_owned(),
                }]
            }
            Self::OpenMediaMatchInstallLocation => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Opening Sorotte's managed media matching install location."
                        .to_owned(),
                }]
            }
            Self::RecheckMediaMatchTools => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Rechecking media matching helper tools.".to_owned(),
            }],
            Self::RebuildMediaMatchIndex => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Rebuilding the media matching index.".to_owned(),
            }],
            Self::CancelMediaMatchRebuild => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Canceling the media matching index rebuild.".to_owned(),
            }],
            Self::ClearMediaMatchCache => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Clearing media matching cache data.".to_owned(),
            }],
            Self::RetryPendingStreamMediaOpen => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Retrying the pending media URL open request.".to_owned(),
            }],
            Self::StartPlexAuth => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Starting Plex authentication.".to_owned(),
            }],
            Self::PollPlexAuth => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Checking Plex authentication status.".to_owned(),
            }],
            Self::RefreshPlexServers => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Refreshing Plex servers.".to_owned(),
            }],
            Self::SelectPlexServer { .. } => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Selecting Plex server.".to_owned(),
            }],
            Self::TogglePlexSync(enabled) => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: if *enabled {
                    "Enabling Plex watch sync.".to_owned()
                } else {
                    "Disabling Plex watch sync.".to_owned()
                },
            }],
            Self::TogglePlexStreaming(enabled) => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: if *enabled {
                        "Enabling Plex streaming.".to_owned()
                    } else {
                        "Disabling Plex streaming.".to_owned()
                    },
                }]
            }
            Self::DisconnectPlex => vec![GuiShellAction::PushTransientNotification {
                level: GuiTransientNotificationLevel::Info,
                message: "Disconnecting Plex.".to_owned(),
            }],
            Self::SearchSelectedPlexServerMedia { query } => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: if query.trim().is_empty() {
                        "Loading recent Plex media.".to_owned()
                    } else {
                        "Searching selected Plex server.".to_owned()
                    },
                }]
            }
            Self::ResolvePlexPlaylistItem { .. } => {
                vec![GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Adding Plex media to the shared playlist.".to_owned(),
                }]
            }
            Self::UndoSeek => vec![
                GuiShellAction::PushTransientNotification {
                    level: GuiTransientNotificationLevel::Info,
                    message: "Undo seek requested.".to_owned(),
                },
                GuiShellAction::AnnounceSystemChatEvent("Undo seek requested.".to_owned()),
            ],
            Self::SetOffset(command) => {
                let message = format!("Offset requested: {}.", format_offset_command(command));
                vec![
                    GuiShellAction::PushTransientNotification {
                        level: GuiTransientNotificationLevel::Info,
                        message: message.clone(),
                    },
                    GuiShellAction::AnnounceSystemChatEvent(message),
                ]
            }
            Self::SetAutoplayEnabled(_)
            | Self::SetAutoplayThreshold(_)
            | Self::SetCastDefault(_)
            | Self::SetMediaMatchFingerprintingEnabled(_)
            | Self::SetMediaMatchBackgroundWarmupEnabled(_)
            | Self::SetMediaMatchWireSharingEnabled(_)
            | Self::SetMediaMatchRuntimeToleranceEnabled(_)
            | Self::SetMediaMatchAutoplayPolicy(_)
            | Self::SetReadyForUser { .. }
            | Self::RequestControllerAuth { .. }
            | Self::QueuePlaylistEntry { .. }
            | Self::SetPlaylistIndex(_)
            | Self::AdvancePlaylistIndex
            | Self::DeletePlaylistIndex(_)
            | Self::UndoPlaylistChange
            | Self::ShuffleRemainingPlaylist
            | Self::ShuffleEntirePlaylist
            | Self::ReplacePlaylist { .. }
            | Self::ResolvePlaylistSource { .. }
            | Self::SetRoom(_)
            | Self::ReturnToDefaultRoom
            | Self::CancelPlexPlaylistJobs { .. }
            | Self::SendChatMessage(_)
            | Self::SetPlaybackPaused(_)
            | Self::TogglePlaybackPause
            | Self::KeepWaitingForSeekPreparation
            | Self::CancelSeekPreparation
            | Self::JoinNearestBufferedSeekPreparation => Vec::new(),
            #[cfg(windows)]
            Self::OpenCasting | Self::CloseCasting => Vec::new(),
            Self::SeekOffset(offset_seconds) => {
                let message = format!("Seek requested: {offset_seconds} seconds.");
                vec![
                    GuiShellAction::PushTransientNotification {
                        level: GuiTransientNotificationLevel::Info,
                        message: message.clone(),
                    },
                    GuiShellAction::AnnounceSystemChatEvent(message),
                ]
            }
            Self::SeekToPosition(target_position_seconds) => {
                let message = format!("Seek requested: target {target_position_seconds} seconds.");
                vec![
                    GuiShellAction::PushTransientNotification {
                        level: GuiTransientNotificationLevel::Info,
                        message: message.clone(),
                    },
                    GuiShellAction::AnnounceSystemChatEvent(message),
                ]
            }
            Self::SetLocalReady(_) => Vec::new(),
            Self::CompletePendingOperation(request) => vec![request.clone().into_action()],
            Self::CancelPendingOperation(_) => vec![GuiShellAction::CancelPendingOperation],
        }
    }
}
