use super::super::*;

enum PlaylistNext {
    CheckPublishedFile,
    Confirmed,
    Direct,
}

impl ClientSession {
    pub fn runtime_actions_for_local_playlist_index_set(
        &self,
        index: i64,
    ) -> Vec<ClientRuntimeAction> {
        if !self.shared_playlist_runtime_commands_allowed() || index < 0 {
            return Vec::new();
        }

        let Some(playlist) = self.current_room_playlist() else {
            return Vec::new();
        };
        let Ok(index_usize) = usize::try_from(index) else {
            return Vec::new();
        };
        if index_usize >= playlist.files.len() {
            return Vec::new();
        }
        if !self.playlist_target_switch_allowed(&playlist.files[index_usize]) {
            return Vec::new();
        }

        vec![ClientRuntimeAction::SetPlaylistIndex { index }]
    }

    pub fn runtime_actions_for_local_playlist_next(&self) -> Vec<ClientRuntimeAction> {
        self.playlist_next_actions(PlaylistNext::CheckPublishedFile)
    }

    /// An explicit Next command selects from the confirmed playlist. Like a
    /// row click, it is independent of the user's file disclosure settings.
    pub fn runtime_actions_for_explicit_playlist_next(&self) -> Vec<ClientRuntimeAction> {
        if self.local_can_control() != Some(true) {
            return Vec::new();
        }
        self.playlist_next_actions(PlaylistNext::Confirmed)
    }

    /// Direct players restart via the server even with readiness disabled.
    pub fn runtime_actions_for_direct_playlist_next(&self) -> Vec<ClientRuntimeAction> {
        if self.local_can_control() != Some(true) {
            return Vec::new();
        }
        self.playlist_next_actions(PlaylistNext::Direct)
    }

    /// Builds the ordinary playlist-next action after the runtime has already
    /// proved that an owned physical completion belongs to the exact current
    /// canonical selection.
    ///
    /// The generic Next surface intentionally compares the published user
    /// filename with the playlist row before acting. That projection can be
    /// lossy (for example, a basename published for an absolute local path),
    /// so it must not override the stronger attempt/generation, selection,
    /// and physical-file proof retained by `ClientRuntime` at natural EOF.
    pub(crate) fn runtime_actions_for_verified_local_playlist_next(
        &self,
    ) -> Vec<ClientRuntimeAction> {
        self.playlist_next_actions(PlaylistNext::Confirmed)
    }

    /// Builds the bounded room pause for an owned natural completion at a
    /// no-loop boundary. The runtime owns the physical-completion proof
    /// required to publish this terminal state.
    pub(crate) fn terminal_state_for_verified_local_playlist_completion(
        &self,
        expected_index: i64,
        terminal_position_seconds: Option<f64>,
    ) -> Option<StatePayload> {
        if !self.verified_natural_completion_is_no_loop_terminal_boundary(expected_index) {
            return None;
        }
        let Some(terminal_position_seconds) =
            terminal_position_seconds.filter(|position| position.is_finite() && *position >= 0.0)
        else {
            // Pausing without a finite terminal position would replace one
            // unbounded authority sample with another ambiguous one. Keep the
            // completion fail-closed until a trustworthy player sample exists.
            return None;
        };
        if self
            .current_room_playstate()
            .and_then(|playstate| playstate.paused)
            == Some(true)
        {
            return None;
        }

        let mut playstate = self.terminal_playstate(terminal_position_seconds);
        if let Some((playback, playlist_epoch)) = self
            .playback_scope()
            .zip(self.current_room_playlist_canonical_epoch())
        {
            let terminal = sorotte_protocol::TerminalCompletion {
                playback,
                index: expected_index,
                playlist_epoch,
            };
            playstate.extra.insert(
                sorotte_protocol::SOROTTE_PLAYLIST_COMPLETION.into(),
                serde_json::json!(terminal),
            );
        }
        Some(StatePayload::new().with_playstate(playstate))
    }

    fn verified_natural_completion_is_no_loop_terminal_boundary(
        &self,
        expected_index: i64,
    ) -> bool {
        if !self.shared_playlist_runtime_commands_allowed()
            || self.local_can_control() != Some(true)
        {
            return false;
        }
        let Some(playlist) = self.current_room_playlist() else {
            return false;
        };
        if playlist.index != Some(expected_index) || playlist.files.is_empty() {
            return false;
        }
        let Ok(current_index) = usize::try_from(expected_index) else {
            return false;
        };
        if current_index >= playlist.files.len() {
            return false;
        }
        if playlist.files.len() == 1 {
            return !self.loop_single_files_enabled();
        }
        current_index.checked_add(1).is_some_and(|next_index| {
            next_index >= playlist.files.len() && !self.loop_at_end_of_playlist_enabled()
        })
    }

    fn playlist_next_actions(&self, source: PlaylistNext) -> Vec<ClientRuntimeAction> {
        if !self.shared_playlist_runtime_commands_allowed() {
            return Vec::new();
        }

        let Some(playlist) = self.current_room_playlist() else {
            return Vec::new();
        };
        if playlist.files.is_empty() {
            return Vec::new();
        }
        let Some(current_index) = playlist.index.and_then(|index| usize::try_from(index).ok())
        else {
            return Vec::new();
        };
        if current_index >= playlist.files.len() {
            return Vec::new();
        }
        if matches!(source, PlaylistNext::CheckPublishedFile)
            && self.current_user_file_name() != Some(playlist.files[current_index].as_str())
        {
            return Vec::new();
        }

        if playlist.files.len() == 1 {
            if !self.loop_single_files_enabled() {
                return Vec::new();
            }
            // Reselecting starts a fresh episode through the readiness gate.
            // Without readiness, a direct player still needs a guarded room
            // restart, while native players can use the legacy local rewind.
            if self.server_readiness_v2_supported()
                || (matches!(source, PlaylistNext::Direct)
                    && self.current_room_playlist_canonical_epoch().is_some())
            {
                return vec![ClientRuntimeAction::SetPlaylistIndex {
                    index: current_index as i64,
                }];
            }
            return vec![
                ClientRuntimeAction::SetPosition(0.0),
                ClientRuntimeAction::SetPaused(false),
            ];
        }

        let Some(next_index) = current_index.checked_add(1) else {
            return Vec::new();
        };
        if next_index >= playlist.files.len() {
            if !self.loop_at_end_of_playlist_enabled() {
                return Vec::new();
            }
            if !self.playlist_target_switch_allowed(&playlist.files[0]) {
                return Vec::new();
            }
            return vec![ClientRuntimeAction::SetPlaylistIndex { index: 0 }];
        }
        if !self.playlist_target_switch_allowed(&playlist.files[next_index]) {
            return Vec::new();
        }

        vec![ClientRuntimeAction::SetPlaylistIndex {
            index: next_index as i64,
        }]
    }

    pub fn runtime_actions_for_local_playlist_queue(
        &mut self,
        file_name: String,
        select_after_queue: bool,
    ) -> Vec<ClientRuntimeAction> {
        if !self.shared_playlist_runtime_commands_allowed() {
            return Vec::new();
        }
        let Some(room_name) = self.model.room.name.clone() else {
            return Vec::new();
        };

        if file_name.is_empty() {
            return Vec::new();
        }

        let (current_files, current_index) = self
            .current_room_playlist()
            .map(|playlist| {
                (
                    playlist.files.clone(),
                    playlist.index.and_then(|index| usize::try_from(index).ok()),
                )
            })
            .unwrap_or_default();
        let Some((file_name, _)) = unique_playlist_additions(&current_files, vec![file_name]).pop()
        else {
            return Vec::new();
        };
        let mut files = current_files.clone();
        files.push(file_name);
        if self
            .server_capabilities()
            .is_some_and(|caps| caps.playlist_edit_base)
        {
            // Use the same edit planner as multi-file appends. Repeating an
            // unchanged index would turn a safe append into a selection.
            let target = if select_after_queue {
                Some(files.len() - 1)
            } else {
                current_index
            };
            return self.runtime_actions_for_local_playlist_replace(files, target);
        }
        self.capture_playlist_undo_snapshot(&room_name, &current_files, &files);

        let target_index = if select_after_queue {
            files.len().saturating_sub(1)
        } else {
            current_index
                .filter(|index| *index < current_files.len())
                .unwrap_or(0)
        };

        vec![
            ClientRuntimeAction::SetPlaylist { files },
            ClientRuntimeAction::SetPlaylistIndex {
                index: target_index as i64,
            },
        ]
    }

    pub fn runtime_actions_for_local_playlist_delete(
        &mut self,
        index: i64,
    ) -> Vec<ClientRuntimeAction> {
        if !self.shared_playlist_runtime_commands_allowed() || index < 0 {
            return Vec::new();
        }
        let Some(room_name) = self.model.room.name.clone() else {
            return Vec::new();
        };

        let Some(playlist) = self.current_room_playlist() else {
            return Vec::new();
        };
        let current_files = playlist.files.clone();
        let current_index = playlist
            .index
            .and_then(|current| usize::try_from(current).ok());
        let Ok(delete_index) = usize::try_from(index) else {
            return Vec::new();
        };
        if delete_index >= current_files.len() {
            return Vec::new();
        }

        let mut files = current_files.clone();
        files.remove(delete_index);
        self.capture_playlist_undo_snapshot(&room_name, &current_files, &files);

        if files.is_empty() {
            return vec![ClientRuntimeAction::SetPlaylist { files }];
        }

        let target_index = current_index
            .map(|current| {
                if current < delete_index {
                    current
                } else if current > delete_index {
                    current.saturating_sub(1)
                } else {
                    delete_index.min(files.len().saturating_sub(1))
                }
            })
            .unwrap_or(0)
            .min(files.len().saturating_sub(1));

        vec![
            ClientRuntimeAction::SetPlaylist { files },
            ClientRuntimeAction::SetPlaylistIndex {
                index: target_index as i64,
            },
        ]
    }

    pub fn runtime_actions_for_local_playlist_replace(
        &mut self,
        files: Vec<String>,
        selected_index: Option<usize>,
    ) -> Vec<ClientRuntimeAction> {
        if !self.shared_playlist_runtime_commands_allowed() {
            return Vec::new();
        }
        let Some(room_name) = self.model.room.name.clone() else {
            return Vec::new();
        };
        if files.iter().any(|file| file.is_empty()) {
            return Vec::new();
        }

        let (current_files, current_index) = self
            .current_room_playlist()
            .map(|playlist| {
                (
                    playlist.files.clone(),
                    playlist.index.and_then(|index| usize::try_from(index).ok()),
                )
            })
            .unwrap_or_default();
        let playlist_changed = files != current_files;
        if playlist_changed {
            self.capture_playlist_undo_snapshot(&room_name, &current_files, &files);
        }
        if files.is_empty() {
            return playlist_changed
                .then_some(ClientRuntimeAction::SetPlaylist { files })
                .into_iter()
                .collect();
        }

        let target_index = selected_index
            .filter(|index| *index < files.len())
            .or_else(|| {
                Some(
                    Self::local_playlist_target_index_from_changed_playlist(
                        &current_files,
                        current_index,
                        &files,
                    )
                    .min(files.len().saturating_sub(1)),
                )
            })
            .unwrap_or(0);

        let playlist_index_changed = current_index != Some(target_index);
        if !playlist_changed && !playlist_index_changed {
            return Vec::new();
        }

        let mut actions = Vec::new();
        if playlist_changed {
            actions.push(ClientRuntimeAction::SetPlaylist { files });
        }
        if playlist_index_changed {
            actions.push(ClientRuntimeAction::SetPlaylistIndex {
                index: target_index as i64,
            });
        }
        actions
    }

    fn playlist_undo_snapshot(&self) -> Option<&Vec<String>> {
        let current = self.current_room_playlist()?;
        let previous = self.model.playlist.undo_snapshots.get(self.room()?)?;
        (previous != &current.files).then_some(previous)
    }

    pub fn can_undo_playlist_change(&self) -> bool {
        self.shared_playlist_runtime_commands_allowed() && self.playlist_undo_snapshot().is_some()
    }

    pub fn runtime_actions_for_local_playlist_undo(&mut self) -> Vec<ClientRuntimeAction> {
        if !self.shared_playlist_runtime_commands_allowed() {
            return Vec::new();
        }
        let Some(previous_files) = self.playlist_undo_snapshot().cloned() else {
            return Vec::new();
        };
        let Some(room_name) = self.model.room.name.clone() else {
            return Vec::new();
        };
        let Some(playlist) = self.current_room_playlist() else {
            return Vec::new();
        };
        let current_files = playlist.files.clone();
        let current_index = playlist.index.and_then(|index| usize::try_from(index).ok());

        self.capture_playlist_undo_snapshot(&room_name, &current_files, &previous_files);

        if previous_files.is_empty() {
            return vec![ClientRuntimeAction::SetPlaylist {
                files: previous_files,
            }];
        }

        let target_index = Self::local_playlist_target_index_from_changed_playlist(
            &current_files,
            current_index,
            &previous_files,
        )
        .min(previous_files.len().saturating_sub(1));

        vec![
            ClientRuntimeAction::SetPlaylist {
                files: previous_files,
            },
            ClientRuntimeAction::SetPlaylistIndex {
                index: target_index as i64,
            },
        ]
    }

    pub fn runtime_actions_for_local_playlist_shuffle_remaining(
        &mut self,
    ) -> Vec<ClientRuntimeAction> {
        if !self.shared_playlist_runtime_commands_allowed() {
            return Vec::new();
        }
        let Some(room_name) = self.model.room.name.clone() else {
            return Vec::new();
        };
        let Some(playlist) = self.current_room_playlist() else {
            return Vec::new();
        };
        let Some(current_index) = playlist.index.and_then(|index| usize::try_from(index).ok())
        else {
            return Vec::new();
        };

        let current_files = playlist.files.clone();
        if current_index >= current_files.len() {
            return Vec::new();
        }
        let shuffle_start = current_index.saturating_add(1);
        if shuffle_start >= current_files.len() {
            return Vec::new();
        }

        let mut shuffled_files = current_files.clone();
        let seed = self.next_playlist_shuffle_seed(&current_files, current_index, true);
        Self::shuffle_playlist_slice_in_place(&mut shuffled_files[shuffle_start..], seed);
        if shuffled_files == current_files {
            return Vec::new();
        }

        self.capture_playlist_undo_snapshot(&room_name, &current_files, &shuffled_files);
        vec![
            ClientRuntimeAction::SetPlaylist {
                files: shuffled_files,
            },
            ClientRuntimeAction::SetPlaylistIndex {
                index: current_index as i64,
            },
        ]
    }

    pub fn runtime_actions_for_local_playlist_shuffle_entire(
        &mut self,
    ) -> Vec<ClientRuntimeAction> {
        if !self.shared_playlist_runtime_commands_allowed() {
            return Vec::new();
        }
        let Some(room_name) = self.model.room.name.clone() else {
            return Vec::new();
        };
        let Some(playlist) = self.current_room_playlist() else {
            return Vec::new();
        };

        let current_files = playlist.files.clone();
        if current_files.is_empty() {
            return Vec::new();
        }
        let current_index = playlist.index.and_then(|index| usize::try_from(index).ok());
        let mut shuffled_files = current_files.clone();
        let seed =
            self.next_playlist_shuffle_seed(&current_files, current_index.unwrap_or(0), false);
        Self::shuffle_playlist_slice_in_place(&mut shuffled_files, seed);

        let playlist_changed = shuffled_files != current_files;
        if playlist_changed {
            self.capture_playlist_undo_snapshot(&room_name, &current_files, &shuffled_files);
        }

        let mut actions = Vec::new();
        if playlist_changed {
            actions.push(ClientRuntimeAction::SetPlaylist {
                files: shuffled_files,
            });
        }
        if current_index != Some(0) || playlist_changed {
            actions.push(ClientRuntimeAction::SetPlaylistIndex { index: 0 });
        }
        actions
    }
}
