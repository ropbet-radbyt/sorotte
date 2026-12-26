use super::*;

impl ClientSession {
    pub(super) fn merge_room_playstate(
        &mut self,
        room_name: String,
        playstate: ClientPlaystate,
        updated_at_seconds: f64,
    ) {
        let room_key = room_name.clone();
        if playstate.transport_revision == Some(0) {
            return;
        }
        let current_transport_revision = self
            .model
            .room
            .playstate_transport_revisions
            .get(&room_key)
            .copied();
        if current_transport_revision.is_some() && playstate.transport_revision.is_none() {
            // Observing a tagged server playstate establishes transport-revision
            // support for this membership. Do not let a later untagged frame
            // downgrade the causal fence and then be re-emitted with the
            // retained current revision.
            return;
        }
        if playstate
            .transport_revision
            .zip(current_transport_revision)
            .is_some_and(|(candidate, current)| candidate < current)
        {
            return;
        }
        if playstate.paused == Some(false) {
            self.pending_media_wait_notice = false;
        } else if playstate.paused == Some(true) && playstate.waiting_for_media {
            self.pending_media_wait_notice = true;
        }
        // Like the completion receipt this belongs to one playback
        // occurrence. Only an accepted revision can grant or revoke replay.
        self.model.playlist.confirmed_end_revision = playstate.transport_revision.filter(|_| {
            playstate.ended
                && playstate.paused == Some(true)
                && playstate
                    .position
                    .is_some_and(|end| end.is_finite() && end > 0.)
        });
        // Only an accepted clock can reopen a completion. An edit also
        // needs the server's proof that the same occurrence survived.
        if let Some(mut sent) = self.model.playlist.completion
            && let Some(revision) = playstate.transport_revision
            && let (Some(position), Some(paused)) = (playstate.position, playstate.paused)
        {
            let retry = sent.retry_revision.take() == Some(revision) && !paused;
            let playing = !paused && sent.epoch == self.current_room_playlist_canonical_epoch();
            let reopen =
                retry || (revision > sent.revision && (position < sent.position || playing));
            self.model.playlist.completion = (!reopen).then_some(sent);
        }
        let room_playstate = self.model.room.playstates.entry(room_name).or_default();
        let authority_changed = room_playstate.set_by != playstate.set_by
            || playstate.do_seek == Some(true)
            || playstate
                .transport_revision
                .is_some_and(|candidate| Some(candidate) != current_transport_revision);
        if let Some(position) = playstate.position {
            room_playstate.position = Some(position);
        }
        if let Some(paused) = playstate.paused {
            room_playstate.paused = Some(paused);
        }
        room_playstate.do_seek = Some(playstate.do_seek.unwrap_or(false));
        room_playstate.set_by = playstate.set_by;
        if let Some(transport_revision) = playstate.transport_revision {
            self.model
                .room
                .playstate_transport_revisions
                .insert(room_key.clone(), transport_revision);
        }
        if authority_changed {
            self.model
                .room
                .playstate_authority_changed_at_seconds
                .insert(room_key.clone(), updated_at_seconds);
        }
        self.model
            .room
            .playstate_updated_at_seconds
            .insert(room_key.clone(), updated_at_seconds);
        let receipt_sequence = self
            .model
            .room
            .playstate_receipt_sequences
            .entry(room_key)
            .or_default();
        *receipt_sequence = receipt_sequence.wrapping_add(1).max(1);
    }

    pub fn with_current_transport_revision(
        &self,
        mut playstate: PlaystatePayload,
    ) -> PlaystatePayload {
        if let Some(transport_revision) = self.current_room_transport_revision() {
            playstate = playstate.with_transport_revision(transport_revision);
        }
        playstate
    }

    pub(super) fn apply_inbound_ignore_counters(&mut self, state_payload: &ClientStateUpdate) {
        let Some(ignore) = state_payload.ignoring_on_the_fly.as_ref() else {
            return;
        };

        if let Some(server) = ignore.server {
            self.model.playback.server_ignoring_on_the_fly = server;
            if !ignore.interim_clock {
                self.model.playback.client_ignoring_on_the_fly = 0;
            }
        } else if let Some(client) = ignore.client
            && client == self.model.playback.client_ignoring_on_the_fly
        {
            self.model.playback.client_ignoring_on_the_fly = 0;
        }
    }

    pub(super) fn has_global_playstate(&self) -> bool {
        self.current_room_playstate()
            .is_some_and(|playstate| playstate.position.is_some() && playstate.paused.is_some())
    }

    pub(super) fn effective_local_paused_state(&self, now_seconds: f64) -> bool {
        if self.model.playback.local_paused_for_cache == Some(true) {
            return true;
        }

        self.model
            .playback
            .local_paused
            .or_else(|| {
                self.current_room_playstate_at(now_seconds)
                    .and_then(|playstate| playstate.paused)
            })
            .unwrap_or(true)
    }

    pub(super) fn shared_playlist_runtime_commands_allowed(&self) -> bool {
        self.is_active()
            && self.model.connection.username.is_some()
            && self.model.room.name.is_some()
            && self.server_shared_playlists_supported()
    }

    pub(super) fn apply_local_ready_state_optimistically(&mut self, ready: bool) {
        let Some(username) = self.model.connection.username.clone() else {
            return;
        };
        self.set_user_ready_state(&username, Some(ready));
    }

    pub(crate) fn runtime_actions_for_local_pause_change(
        &mut self,
        paused: bool,
        now_seconds: f64,
        current_gate_holds_play: Option<bool>,
        pending_pause: Option<bool>,
    ) -> Vec<ClientRuntimeAction> {
        let effective_paused = self.effective_local_paused_state(now_seconds);
        // Before either acknowledgement, both the room and the decoder can
        // still show the state the user is returning to. Reversing a pending
        // command needs a causal effect even in that case.
        let room_change = self.current_room_transport_revision().is_some()
            && self.local_can_control() == Some(true)
            && (pending_pause == Some(!paused)
                || self.current_room_playstate().and_then(|state| state.paused) == Some(!paused));
        let player_requires_play_command = effective_paused || (room_change && !paused);

        // Cache starvation can stop playback while mpv's durable `pause`
        // property remains false. Treat that as paused for Toggle and deferred
        // Play decisions, but never as proof that an explicit/system pause has
        // reached the player. Otherwise a stale `paused_for_cache=true`
        // observation can swallow Pause while the player is already advancing
        // again.
        let player_requires_pause_command = !effective_paused
            || (room_change && paused)
            || (self.model.playback.local_paused_for_cache == Some(true)
                && self.model.playback.local_paused != Some(true));
        if self.model.connection.username.is_none() || !self.server_readiness_supported() {
            let player_state_change_required = if paused {
                player_requires_pause_command
            } else {
                player_requires_play_command
            };
            if !player_state_change_required {
                return Vec::new();
            }
            self.model.playback.local_paused = Some(paused);
            return vec![ClientRuntimeAction::SetPaused(paused)];
        }

        // A deliberate player Play/Pause is itself a readiness control. Record
        // that intent independently from whether room authority or the current
        // technical state permits the physical command to take effect.
        let desired_ready = !paused;
        let readiness_v2 = self.server_readiness_v2_supported();
        let mut readiness_action = if readiness_v2 {
            self.runtime_actions_for_indirect_player_intent(
                paused,
                PlayerInteractionSurface::SorottePlaybackControl,
            )
            .into_iter()
            .next()
        } else {
            let current_ready = self
                .model
                .connection
                .username
                .as_deref()
                .and_then(|username| self.model.room.users.get(username))
                .and_then(|user| user.ready);
            (current_ready != Some(desired_ready)).then(|| {
                self.apply_local_ready_state_optimistically(desired_ready);
                ClientRuntimeAction::SetReady {
                    ready: desired_ready,
                    manually_initiated: true,
                }
            })
        };

        let readiness_gate_holds_play = readiness_v2
            && !paused
            && current_gate_holds_play.unwrap_or_else(|| self.readiness_gate_holds_room_pause());
        if readiness_gate_holds_play {
            // A Preparing V2 gate whose readiness owner still owns this
            // generation's room pause holds physical Play until CommitStart.
            // Terminal barriers, user-owned pauses, and ordinary post-start
            // playback deliberately fall through to controller authority.
            self.model.playback.local_paused = Some(true);
            let mut actions = player_requires_pause_command
                .then_some(ClientRuntimeAction::SetPaused(true))
                .into_iter()
                .collect::<Vec<_>>();
            if let Some(action) = readiness_action.take() {
                actions.push(action);
            }
            return actions;
        }

        if self.model.playback.local_paused_for_cache == Some(true) && !paused {
            return readiness_action.into_iter().collect();
        }

        let local_can_control = self.local_can_control().unwrap_or(false);
        let is_playing_music = self.is_playing_music();
        let global_paused = self
            .current_room_playstate_at(now_seconds)
            .and_then(|playstate| playstate.paused)
            .unwrap_or(true);

        if !local_can_control {
            self.model.playback.local_paused = Some(global_paused);
            let mut actions = Vec::new();
            let player_state_change_required = if global_paused {
                player_requires_pause_command
            } else {
                effective_paused
            };
            if player_state_change_required {
                actions.push(ClientRuntimeAction::SetPaused(global_paused));
            }
            if let Some(action) = readiness_action.take() {
                actions.push(action);
            }
            return actions;
        }

        if paused {
            self.model.playback.local_paused = Some(true);
            let mut actions = player_requires_pause_command
                .then_some(ClientRuntimeAction::SetPaused(true))
                .into_iter()
                .collect::<Vec<_>>();
            if let Some(action) = readiness_action.take() {
                actions.push(action);
            }
            return actions;
        }

        if readiness_v2 {
            // Outside the exact Preparing gate hold, an authorized V2
            // controller's Play is an ordinary transport transition. Legacy
            // instaplay readiness predicates do not govern V2 authority.
            self.model.playback.local_paused = Some(false);
            let mut actions = player_requires_play_command
                .then_some(ClientRuntimeAction::SetPaused(false))
                .into_iter()
                .collect::<Vec<_>>();
            if let Some(action) = readiness_action.take() {
                actions.push(action);
            }
            return actions;
        }

        let instaplay = self.instaplay_conditions_met(local_can_control, is_playing_music);
        if !instaplay {
            self.model.playback.local_paused = Some(true);
            let mut actions = player_requires_pause_command
                .then_some(ClientRuntimeAction::SetPaused(true))
                .into_iter()
                .collect::<Vec<_>>();
            if let Some(action) = readiness_action.take() {
                actions.push(action);
            }
            return actions;
        }

        if let Some(last_paused_on_leave_at_seconds) =
            self.model.playback.last_paused_on_leave_at_seconds
            && now_seconds - last_paused_on_leave_at_seconds
                < self
                    .model
                    .readiness
                    .config
                    .last_paused_diff_threshold_seconds
        {
            self.model.playback.last_paused_on_leave_at_seconds = None;
            self.model.playback.local_paused = Some(false);
            let mut actions = player_requires_play_command
                .then_some(ClientRuntimeAction::SetPaused(false))
                .into_iter()
                .collect::<Vec<_>>();
            if let Some(action) = readiness_action.take() {
                actions.push(action);
            }
            return actions;
        }

        self.model.playback.local_paused = Some(false);
        let mut actions = player_requires_play_command
            .then_some(ClientRuntimeAction::SetPaused(false))
            .into_iter()
            .collect::<Vec<_>>();
        if let Some(action) = readiness_action.take() {
            actions.push(action);
        }
        actions
    }

    #[cfg(test)]
    pub(super) fn determine_local_state_change(
        &self,
        local_paused: bool,
        local_position: f64,
    ) -> (bool, bool) {
        self.determine_local_state_change_with_global_playstate_override_at(
            local_paused,
            local_position,
            None,
            unix_wall_clock_time_seconds(),
        )
    }

    pub(super) fn determine_local_state_change_with_global_playstate_override_at(
        &self,
        local_paused: bool,
        local_position: f64,
        global_playstate_override: Option<RoomPlaystateView>,
        now_seconds: f64,
    ) -> (bool, bool) {
        let global_playstate =
            global_playstate_override.or_else(|| self.current_room_playstate_at(now_seconds));
        let global_paused = global_playstate
            .as_ref()
            .and_then(|playstate| playstate.paused)
            .unwrap_or(true);
        let global_position = global_playstate
            .as_ref()
            .and_then(|playstate| playstate.position)
            .unwrap_or(0.0);
        let player_paused = self.model.playback.local_paused.unwrap_or(global_paused);
        let player_position = self
            .model
            .playback
            .local_position
            .unwrap_or(global_position);

        let pause_change = player_paused != local_paused && global_paused != local_paused;
        let seeked = (player_position - local_position).abs() > SEEK_THRESHOLD_SECONDS
            && (global_position - local_position).abs() > SEEK_THRESHOLD_SECONDS;
        (pause_change, seeked)
    }

    pub(super) fn local_username_and_room(&self) -> Option<(&str, &str)> {
        let local_username = self.model.connection.username.as_deref()?;
        let local_room = self.model.room.name.as_deref()?;
        Some((local_username, local_room))
    }

    pub(super) fn current_room_has_other_users(&self) -> bool {
        let Some((local_username, local_room)) = self.local_username_and_room() else {
            return false;
        };

        self.model.room.users.iter().any(|(username, user_view)| {
            username != local_username && user_view.room.as_deref() == Some(local_room)
        })
    }

    pub(super) fn room_playstate_has_remote_authority(
        &self,
        playstate: &RoomPlaystateView,
    ) -> bool {
        match playstate.set_by.as_deref() {
            Some(set_by) => self.model.connection.username.as_deref() != Some(set_by),
            None => self.current_room_has_other_users(),
        }
    }

    pub(super) fn should_track_playlist_index_transition_for_room(
        &self,
        room_name: Option<&str>,
    ) -> bool {
        let tracked_room = self
            .model
            .controller
            .pending_local_room_switch_target
            .as_deref()
            .or(self.model.room.name.as_deref());
        matches!((tracked_room, room_name), (Some(tracked_room), Some(room_name)) if tracked_room == room_name)
    }

    pub(super) fn update_local_room(&mut self, room_name: String) {
        let requested = self
            .model
            .controller
            .pending_local_room_switch_target
            .as_ref()
            == Some(&room_name);
        // A rapid A -> B -> A can supersede B before its echo is delivered.
        // The second A is still a new membership, with a fresh clock.
        if requested || self.model.room.name.as_deref() != Some(room_name.as_str()) {
            self.pending_media_wait_notice = false;
            self.model.room.join_generation = self.model.room.join_generation.wrapping_add(1);
            self.model.room.file_hosts.clear();
            self.model.room.file_endpoint_revision = 0;
            // Transport revisions are monotonic only inside one room
            // membership. A room can disappear and later be recreated with a
            // fresh counter, so the first snapshot in a successor membership
            // must not be compared with the retired membership's revision.
            self.model
                .room
                .playstate_transport_revisions
                .remove(&room_name);
            self.model.room.playstates.remove(&room_name);
            self.model
                .room
                .playstate_updated_at_seconds
                .remove(&room_name);
            self.model
                .room
                .playstate_authority_changed_at_seconds
                .remove(&room_name);
            self.pending_playstate_transport_evidence = None;
            // A pending local command cannot be acknowledged by the new
            // room and must not suppress its first authoritative clock.
            self.model.playback.client_ignoring_on_the_fly = 0;
            self.model.playback.server_ignoring_on_the_fly = 0;
            self.clear_participant_status_views();
            self.model.readiness.reconnect_token = None;
            self.reset_playback_barrier();
            self.reset_playlist_index_transition_tracking();
            // Sorotte sends the playlist and an index (also for an empty
            // room) after confirming membership. Legacy peers may send neither.
            self.model.playlist.expect_switch_playlist =
                requested && self.server_sends_switch_playlist();
            self.model.playlist.pending_local_change_echoes.clear();
            self.model.playlist.pending_local_index_echoes.clear();
        }
        // Membership echoes are ordered, but the user can already have sent
        // a newer room request. Only the matching destination acknowledges
        // that intent; an intermediate membership must not replace it on the
        // next connection if the final acknowledgement is lost.
        if requested {
            // The forced State can still be waiting for the new playlist.
            self.model.controller.pending_local_room_switch_target = None;
            self.model.controller.superseded_room_switches.clear();
        }
        self.model.room.name = Some(room_name);
    }

    pub fn is_controlled_room_name(room_name: &str) -> bool {
        if !room_name.starts_with('+') {
            return false;
        }
        let Some((_, hash)) = room_name.rsplit_once(':') else {
            return false;
        };
        hash.len() == 12 && hash.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    }

    /// A controlled room may contain colons in its base. An additional
    /// component after its suffix can carry a private controller password.
    pub fn room_has_inline_password(room: &str) -> bool {
        room.starts_with('+')
            && !Self::is_controlled_room_name(room)
            && room.matches(':').nth(1).is_some()
    }

    pub(super) fn normalize_runtime_controlled_room_input(
        room: String,
    ) -> (String, Option<String>) {
        if !Self::room_has_inline_password(&room) {
            return (room, None);
        }
        let (split, _) = room
            .match_indices(':')
            .find(|&(i, _)| Self::is_controlled_room_name(&room[..i]))
            .or_else(|| room.match_indices(':').nth(1))
            .expect("inline password has a second delimiter");
        let canonical_room = room[..split].to_owned();
        let normalized_password = Self::normalize_control_password(
            room[split + 1..].split(':').next().unwrap_or_default(),
        );
        (
            canonical_room,
            (!normalized_password.is_empty()).then_some(normalized_password),
        )
    }

    pub(super) fn normalize_control_password(password: &str) -> String {
        password
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect::<String>()
            .to_ascii_uppercase()
    }

    pub(super) fn local_user_ready(&self) -> bool {
        self.model
            .connection
            .username
            .as_deref()
            .and_then(|username| self.model.room.users.get(username))
            .is_some_and(|user_view| user_view.ready == Some(true))
    }

    pub(super) fn user_ready_with_file(user_view: &ClientUserView) -> Option<bool> {
        user_view.file.as_ref()?;
        user_view.ready
    }

    pub(super) fn all_users_in_current_room_ready(&self) -> bool {
        if !self.local_user_ready() {
            return false;
        }
        let require_same_filenames = self.model.readiness.config.autoplay_require_same_filenames;
        self.all_other_users_in_current_room_ready()
            && (!require_same_filenames
                || self.all_users_in_current_room_match_filename_or_strong_media())
    }

    pub(super) fn all_other_users_in_current_room_ready(&self) -> bool {
        let Some((local_username, local_room)) = self.local_username_and_room() else {
            return false;
        };

        self.model.room.users.iter().all(|(username, user_view)| {
            if username == local_username {
                return true;
            }
            if user_view.room.as_deref() != Some(local_room) {
                return true;
            }
            Self::user_ready_with_file(user_view) != Some(false)
        })
    }

    pub(super) fn users_in_current_room_count_for_threshold(&self) -> usize {
        let Some((local_username, local_room)) = self.local_username_and_room() else {
            return 0;
        };

        // Legacy usersInRoomCount adds the current user and only counts other room users
        // where isReadyWithFile() is truthy.
        let ready_others = self
            .model
            .room
            .users
            .iter()
            .filter(|(username, user_view)| {
                *username != local_username
                    && user_view.room.as_deref() == Some(local_room)
                    && Self::user_ready_with_file(user_view) == Some(true)
            })
            .count();
        1 + ready_others
    }

    pub(super) fn all_users_in_current_room_match_filename_or_strong_media(&self) -> bool {
        let Some((local_username, local_room)) = self.local_username_and_room() else {
            return false;
        };
        let Some(local_file_name) = self.current_user_file_name() else {
            return false;
        };

        self.model.room.users.iter().all(|(username, user_view)| {
            if username == local_username || user_view.room.as_deref() != Some(local_room) {
                return true;
            }
            if user_view
                .file
                .as_ref()
                .and_then(|file| file.name.as_deref())
                .is_some_and(|other_file_name| {
                    Self::filenames_match(local_file_name, other_file_name)
                })
            {
                return true;
            }
            self.model.room.media_match_peer_tiers.get(username) == Some(&MediaMatchTier::Strong)
        })
    }

    pub(super) fn ready_user_count_in_current_room(&self) -> usize {
        let Some((local_username, local_room)) = self.local_username_and_room() else {
            return 0;
        };

        let mut ready_count = usize::from(self.local_user_ready());
        ready_count += self
            .model
            .room
            .users
            .iter()
            .filter(|(username, user_view)| {
                *username != local_username
                    && user_view.room.as_deref() == Some(local_room)
                    && Self::user_ready_with_file(user_view) == Some(true)
            })
            .count();
        ready_count
    }

    pub(super) fn playlist_restore_intent_from_room_playlist(
        playlist: &RoomPlaylistView,
    ) -> Option<ReconnectPlaylistRestoreIntent> {
        if playlist.files.is_empty() {
            return None;
        }

        let index = playlist.index.filter(|index| {
            usize::try_from(*index).is_ok_and(|index| index < playlist.files.len())
        });

        Some(ReconnectPlaylistRestoreIntent {
            files: playlist.files.clone(),
            index,
        })
    }

    pub(super) fn start_autoplay_countdown(&mut self) {
        if !self.model.readiness.autoplay_timer_running {
            self.model.readiness.autoplay_time_left_seconds =
                self.model.readiness.config.autoplay_delay_seconds;
            self.model.readiness.autoplay_timer_running = true;
        }
    }

    pub(crate) fn stop_autoplay_countdown(&mut self) {
        self.model.readiness.autoplay_timer_running = false;
        self.model.readiness.autoplay_time_left_seconds =
            self.model.readiness.config.autoplay_delay_seconds;
    }

    pub(super) fn resolve_room_for_playlist_update(&self, set_by: Option<&str>) -> Option<String> {
        // Playlist messages are delivered to members of the canonical room.
        // Their author is historical attribution and may since have moved.
        self.model
            .room
            .name
            .clone()
            .or_else(|| set_by.and_then(|username| self.user_room(username).map(str::to_owned)))
    }

    pub(super) fn set_user_room(&mut self, username: &str, room_name: Option<String>) {
        let previous_room = {
            let user_view = self
                .model
                .room
                .users
                .entry(username.to_owned())
                .or_default();
            let previous_room = user_view.room.clone();
            user_view.room = room_name.clone();
            previous_room
        };

        if previous_room != room_name {
            if previous_room.is_some() {
                self.model.room.file_hosts.remove(username);
            }
            self.model.room.participant_statuses.remove(username);
            self.model.room.participant_status_receipts.remove(username);
            if self.model.connection.username.as_deref() == Some(username) {
                self.model.room.media_match_peer_tiers.clear();
            } else {
                self.model.room.media_match_peer_tiers.remove(username);
            }
        }

        if let Some(new_room_name) = room_name.as_deref() {
            self.model.room.known_rooms.insert(new_room_name.to_owned());
        }
    }

    pub(super) fn set_user_ready(&mut self, username: &str, ready: bool) {
        self.set_user_ready_state(username, Some(ready));
    }

    pub(super) fn set_user_ready_state(&mut self, username: &str, ready: Option<bool>) {
        self.model
            .room
            .users
            .entry(username.to_owned())
            .or_default()
            .ready = ready;
    }

    pub(super) fn set_user_file(&mut self, username: &str, file: Option<SharedFile>) {
        let user_view = self
            .model
            .room
            .users
            .entry(username.to_owned())
            .or_default();
        let file_changed = user_view.file != file;
        user_view.file = file;
        if file_changed {
            self.model.room.participant_statuses.remove(username);
            self.model.room.participant_status_receipts.remove(username);
            if self.model.connection.username.as_deref() == Some(username) {
                self.model.room.media_match_peer_tiers.clear();
            } else {
                self.model.room.media_match_peer_tiers.remove(username);
            }
        }
    }

    pub(super) fn set_user_controller(&mut self, username: &str, controller: bool) {
        let user_view = self
            .model
            .room
            .users
            .entry(username.to_owned())
            .or_default();
        user_view.controller = controller;
    }

    pub(super) fn invalidate_user_participant_status(&mut self, username: &str) {
        self.model.room.participant_statuses.remove(username);
        self.model.room.participant_status_receipts.remove(username);
    }

    pub(super) fn set_user_capabilities(
        &mut self,
        username: &str,
        capabilities: Option<PeerCapabilities>,
        participant_status_v1: Option<bool>,
    ) {
        let user_view = self
            .model
            .room
            .users
            .entry(username.to_owned())
            .or_default();
        user_view.capabilities = capabilities;
        let previous_participant_status_v1 = self
            .model
            .room
            .participant_status_capabilities
            .get(username)
            .copied();
        if let Some(participant_status_v1) = participant_status_v1 {
            self.model
                .room
                .participant_status_capabilities
                .insert(username.to_owned(), participant_status_v1);
            if previous_participant_status_v1 != Some(participant_status_v1) {
                self.invalidate_user_participant_status(username);
            }
        }
        if self
            .model
            .room
            .participant_status_capabilities
            .get(username)
            != Some(&true)
        {
            self.invalidate_user_participant_status(username);
        }
    }

    pub(super) fn set_user_list_position_snapshot(
        &mut self,
        username: &str,
        position_seconds: Option<f64>,
    ) {
        match position_seconds {
            Some(position_seconds) => {
                self.model
                    .room
                    .list_position_snapshots
                    .insert(username.to_owned(), position_seconds);
            }
            None => {
                self.model.room.list_position_snapshots.remove(username);
            }
        }
    }

    pub(super) fn remove_user(&mut self, username: &str) {
        self.model.room.users.remove(username);
        self.model.room.file_hosts.remove(username);
        self.model.room.media_match_peer_tiers.remove(username);
        self.model
            .room
            .participant_status_capabilities
            .remove(username);
        self.model.room.list_position_snapshots.remove(username);
        self.model.room.participant_statuses.remove(username);
        self.model.room.participant_status_receipts.remove(username);
    }
}
