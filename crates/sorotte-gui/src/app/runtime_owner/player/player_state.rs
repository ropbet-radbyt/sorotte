use super::*;
use crate::app::runtime_state::GuiRuntimeState;

use sorotte_plex::{is_plex_playlist_uri, parse_plex_playlist_uri};

fn player_identifiers_equal(left: &str, right: &str) -> bool {
    left == right || (cfg!(windows) && !left.contains("://") && left.eq_ignore_ascii_case(right))
}

impl GuiPersistedConfigRuntimeOwner {
    /// Playlist identity can name Plex while the matching physical source is
    /// local. Only a loaded Plex identity/URL establishes a Plex source.
    pub(super) fn current_player_source_provider(&self) -> GuiMediaSourceProviderId {
        let path = self
            .player_local_file
            .as_ref()
            .and_then(|file| file.path.as_deref());
        if path.is_some_and(|path| {
            is_plex_playlist_uri(path)
                || self
                    .pending_logical_media_override
                    .as_ref()
                    .is_some_and(|pending| path == pending.loaded_target_secret.as_str())
        }) {
            return GuiMediaSourceProviderId::plex_stream();
        }
        self.playlist_resolution_attempt
            .as_ref()
            .filter(|attempt| attempt.state == PlaylistResolutionAttemptState::Active)
            .and_then(|attempt| attempt.candidate_provider.clone())
            .filter(|provider| *provider != GuiMediaSourceProviderId::plex_stream())
            .unwrap_or_else(GuiMediaSourceProviderId::local)
    }

    pub(in crate::app::runtime_owner) fn normalized_current_player_match_key(path: &str) -> String {
        // URL paths, query values and trailing slashes can identify distinct videos.
        if path.contains("://") {
            return sorotte_client_core::YoutubeVideo::canonical_watch_url(path)
                .unwrap_or_else(|| path.trim().to_owned());
        }
        let mut key = path.trim().replace('\\', "/");
        while key.ends_with('/') && key.len() > 1 {
            key.pop();
        }
        if cfg!(windows) {
            key.to_ascii_lowercase()
        } else {
            key
        }
    }

    fn local_media_target_has_path_context(target: &str) -> bool {
        if browser_is_url(target) {
            return true;
        }
        let target = target.trim();
        target.contains('/')
            || target.contains('\\')
            || Path::new(target).is_absolute()
            || Path::new(target).components().count() > 1
    }

    fn playlist_target_for_index(
        state: &GuiRuntimeState,
        index: usize,
        shared_playlist_enabled: bool,
    ) -> Option<String> {
        if !shared_playlist_enabled {
            return None;
        }

        state
            .playlist
            .main_window
            .playlist
            .get(index)
            .and_then(|target| normalized_editable_text(&target.label))
    }

    pub(in crate::app::runtime_owner) fn current_shared_playlist_target(
        &self,
        state: &GuiRuntimeState,
    ) -> Option<String> {
        self.current_shared_playlist_index_and_target(state)
            .map(|(_, target)| target)
    }

    pub(in crate::app::runtime_owner) fn current_shared_playlist_index_and_target(
        &self,
        state: &GuiRuntimeState,
    ) -> Option<(usize, String)> {
        let shared_playlist_enabled = self.runtime_shared_playlist_enabled(state);
        self.session
            .as_ref()
            .and_then(|session| session.current_room_playlist_index())
            .and_then(|index| {
                Self::playlist_target_for_index(state, index, shared_playlist_enabled)
                    .map(|target| (index, target))
            })
            .or_else(|| {
                state
                    .playlist
                    .main_window
                    .active_playlist_index
                    .and_then(|index| {
                        Self::playlist_target_for_index(state, index, shared_playlist_enabled)
                            .map(|target| (index, target))
                    })
            })
            .or_else(|| {
                self.active_shared_playlist_index.and_then(|index| {
                    Self::playlist_target_for_index(state, index, shared_playlist_enabled)
                        .map(|target| (index, target))
                })
            })
    }

    pub(in crate::app::runtime_owner) fn current_player_matches_media_target(
        &self,
        target: &str,
    ) -> bool {
        if self.player_local_file_placeholder {
            return false;
        }
        self.player_local_file_matches_media_target(target)
    }

    fn player_local_file_matches_media_target(&self, target: &str) -> bool {
        let Some(local_file) = self.player_local_file.as_ref() else {
            return false;
        };

        if is_plex_playlist_uri(target) {
            if let Some(path) = local_file.path.as_deref()
                && Self::plex_playlist_target_identity_matches(path, target)
            {
                return true;
            }
            if self
                .pending_logical_media_override
                .as_ref()
                .is_some_and(|pending| {
                    let current_source_matches = local_file.path.as_deref().is_some_and(|path| {
                        path == pending.loaded_target_secret.as_str()
                            || pending.logical_file.path.as_deref() == Some(path)
                    });
                    current_source_matches
                        && (Self::plex_playlist_target_identity_matches(
                            &pending.requested_target,
                            target,
                        ) || pending.logical_file.path.as_deref().is_some_and(|path| {
                            Self::plex_playlist_target_identity_matches(path, target)
                        }))
                })
            {
                return true;
            }
            if Self::plex_playlist_target_matches_local_file_hints(local_file, target) {
                return true;
            }
        }

        if let Some(path) = local_file.path.as_deref()
            && Self::normalized_current_player_match_key(path)
                == Self::normalized_current_player_match_key(target)
        {
            return true;
        }

        if browser_is_url(target) {
            return local_file.name == target;
        }
        if Self::local_media_target_has_path_context(target) {
            return false;
        }

        Path::new(target)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| player_identifiers_equal(&local_file.name, name))
    }

    pub(in crate::app::runtime_owner) fn current_player_is_loading_media_target(
        &self,
        target: &str,
    ) -> bool {
        self.player_local_file_placeholder
            && (self.player_local_file_matches_media_target(target)
                || self
                    .playlist_resolution_attempt
                    .as_ref()
                    .is_some_and(|attempt| {
                        attempt.state == PlaylistResolutionAttemptState::Loading
                            && attempt
                                .candidate
                                .as_ref()
                                .is_some_and(|candidate| candidate.matches_loaded_target(target))
                    }))
    }

    fn plex_playlist_target_identity_matches(left: &str, right: &str) -> bool {
        if !is_plex_playlist_uri(left) || !is_plex_playlist_uri(right) {
            return false;
        }
        let Ok(left) = parse_plex_playlist_uri(left) else {
            return false;
        };
        let Ok(right) = parse_plex_playlist_uri(right) else {
            return false;
        };
        left.machine_identifier
            .eq_ignore_ascii_case(&right.machine_identifier)
            && left.rating_key == right.rating_key
    }

    fn plex_playlist_target_matches_local_file_hints(
        local_file: &LocalFileUpdate,
        target: &str,
    ) -> bool {
        let Ok(target) = parse_plex_playlist_uri(target) else {
            return false;
        };
        let Some(target_size_bytes) = target.size_bytes else {
            return false;
        };
        let Some(target_file_name) = target
            .file_name
            .as_deref()
            .and_then(|file_name| Path::new(file_name).file_name())
            .and_then(|name| name.to_str())
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            return false;
        };
        let local_file_name = local_file
            .path
            .as_deref()
            .filter(|path| !browser_is_url(path) && !is_plex_playlist_uri(path))
            .and_then(|path| Path::new(path).file_name())
            .and_then(|name| name.to_str())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| local_file.name.trim());
        if local_file_name.is_empty() {
            return false;
        }
        // The Plex filename is a remote alias rather than a local filesystem identity.
        let name_matches = local_file_name.eq_ignore_ascii_case(target_file_name);
        if !name_matches {
            return false;
        }
        let local_size_bytes = local_file.size_bytes.or_else(|| {
            local_file
                .path
                .as_deref()
                .filter(|path| !browser_is_url(path) && !is_plex_playlist_uri(path))
                .and_then(|path| std::fs::metadata(path).ok())
                .filter(|metadata| metadata.is_file())
                .map(|metadata| metadata.len())
        });
        local_size_bytes == Some(target_size_bytes)
    }

    pub(super) fn local_file_identity_matches(
        current: &LocalFileUpdate,
        next: &LocalFileUpdate,
    ) -> bool {
        let current_path = current
            .path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty());
        let next_path = next
            .path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty());
        if let (Some(current_path), Some(next_path)) = (current_path, next_path) {
            return player_identifiers_equal(current_path, next_path);
        }

        let current_name = current.name.trim();
        let next_name = next.name.trim();
        if current_name.is_empty() || next_name.is_empty() {
            return false;
        }

        player_identifiers_equal(current_name, next_name)
    }

    pub(super) fn local_file_update_replaces_current_file(
        current: Option<&LocalFileUpdate>,
        next: &LocalFileUpdate,
    ) -> bool {
        match current {
            Some(current) => !Self::local_file_identity_matches(current, next),
            None => true,
        }
    }

    pub(in crate::app::runtime_owner) fn player_target_position_seconds_for_global_position_impl(
        &self,
        global_position_seconds: f64,
    ) -> f64 {
        (global_position_seconds + self.user_offset_seconds).max(0.0)
    }

    pub(super) fn current_player_file_duration_seconds(&self) -> Option<f64> {
        self.player_local_file
            .as_ref()
            .and_then(|local_file| local_file.duration_seconds)
            .filter(|duration_seconds| duration_seconds.is_finite() && *duration_seconds >= 0.0)
    }

    pub(super) fn clamp_player_position_to_file_duration(&mut self) {
        let Some(duration_seconds) = self.current_player_file_duration_seconds() else {
            return;
        };
        let Some(position_seconds) = self
            .player_position_seconds
            .filter(|position_seconds| position_seconds.is_finite())
        else {
            return;
        };
        self.player_position_seconds = Some(position_seconds.clamp(0.0, duration_seconds));
    }
}

#[cfg(test)]
mod url_identity_tests {
    use super::*;

    #[test]
    fn playlist_url_switch_changes_identity_even_without_a_path() {
        let first = "https://media.example.test/watch?v=AbC";
        let second = "https://media.example.test/watch?v=aBc";
        for paths in [false, true] {
            let file = |url: &str| {
                let update = LocalFileUpdate::new(url);
                if paths { update.with_path(url) } else { update }
            };
            let mut owner = GuiPersistedConfigRuntimeOwner::with_config_path(None);
            owner.player_local_file = Some(file(first));
            assert!(owner.current_player_matches_media_target(first));
            assert_eq!(
                (
                    owner.current_player_matches_media_target(second),
                    GuiPersistedConfigRuntimeOwner::local_file_update_replaces_current_file(
                        owner.player_local_file.as_ref(),
                        &file(second)
                    )
                ),
                (false, true)
            );
        }
    }
}
