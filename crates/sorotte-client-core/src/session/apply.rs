use super::*;
use crate::model::PlaylistFilesDigest;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocalPlaylistEchoDisposition {
    Authoritative,
    AcknowledgedCurrent { revision: u64 },
    AcknowledgedSuperseded,
}

impl ClientSession {
    fn classify_local_playlist_echo(
        &mut self,
        room_name: &str,
        files: &[String],
        set_by: Option<&str>,
    ) -> LocalPlaylistEchoDisposition {
        if set_by.is_some_and(|set_by| self.model.connection.username.as_deref() != Some(set_by)) {
            self.model
                .playlist
                .pending_local_change_echoes
                .remove(room_name);
            return LocalPlaylistEchoDisposition::Authoritative;
        }

        let digest = PlaylistFilesDigest::new(files);
        let (disposition, remove_tracker) = match self
            .model
            .playlist
            .pending_local_change_echoes
            .get_mut(room_name)
        {
            None => (LocalPlaylistEchoDisposition::Authoritative, false),
            Some(tracker) if tracker.invalidated => {
                (LocalPlaylistEchoDisposition::Authoritative, true)
            }
            Some(tracker) => {
                let Some(matched_index) = tracker
                    .pending
                    .iter()
                    .position(|pending| pending.files_digest == digest)
                else {
                    return {
                        self.model
                            .playlist
                            .pending_local_change_echoes
                            .remove(room_name);
                        LocalPlaylistEchoDisposition::Authoritative
                    };
                };
                let acknowledged = tracker.pending[matched_index];
                drop(tracker.pending.drain(..=matched_index));
                if tracker.pending.is_empty() {
                    (
                        LocalPlaylistEchoDisposition::AcknowledgedCurrent {
                            revision: acknowledged.revision,
                        },
                        true,
                    )
                } else {
                    (LocalPlaylistEchoDisposition::AcknowledgedSuperseded, false)
                }
            }
        };
        if remove_tracker {
            self.model
                .playlist
                .pending_local_change_echoes
                .remove(room_name);
        }
        disposition
    }

    fn classify_local_playlist_index_echo(
        &mut self,
        room_name: &str,
        index: Option<i64>,
        set_by: Option<&str>,
    ) -> LocalPlaylistEchoDisposition {
        if set_by.is_some_and(|set_by| self.model.connection.username.as_deref() != Some(set_by)) {
            self.model
                .playlist
                .pending_local_index_echoes
                .remove(room_name);
            return LocalPlaylistEchoDisposition::Authoritative;
        }

        let current_revision = self
            .model
            .playlist
            .rooms
            .get(room_name)
            .map_or(0, |playlist| playlist.revision);
        let (disposition, remove_tracker) = match self
            .model
            .playlist
            .pending_local_index_echoes
            .get_mut(room_name)
        {
            None => (LocalPlaylistEchoDisposition::Authoritative, false),
            Some(tracker) if tracker.invalidated => {
                (LocalPlaylistEchoDisposition::Authoritative, true)
            }
            Some(tracker) => {
                let Some(matched_index) = index.and_then(|index| {
                    tracker
                        .pending
                        .iter()
                        .position(|pending| pending.index == index)
                }) else {
                    return {
                        self.model
                            .playlist
                            .pending_local_index_echoes
                            .remove(room_name);
                        LocalPlaylistEchoDisposition::Authoritative
                    };
                };
                let acknowledged = tracker.pending[matched_index];
                drop(tracker.pending.drain(..=matched_index));
                if tracker.pending.is_empty() && acknowledged.playlist_revision == current_revision
                {
                    (
                        LocalPlaylistEchoDisposition::AcknowledgedCurrent {
                            revision: acknowledged.playlist_revision,
                        },
                        true,
                    )
                } else {
                    (
                        LocalPlaylistEchoDisposition::AcknowledgedSuperseded,
                        tracker.pending.is_empty(),
                    )
                }
            }
        };
        if remove_tracker {
            self.model
                .playlist
                .pending_local_index_echoes
                .remove(room_name);
        }
        disposition
    }

    fn migrate_provisional_local_identity(&mut self, assigned_username: &str) -> bool {
        let Some(provisional_username) = self.model.connection.username.clone() else {
            return false;
        };
        if provisional_username == assigned_username {
            return false;
        }

        let provisional_user = self.model.room.users.remove(&provisional_username);
        let provisional_participant_status_capability = self
            .model
            .room
            .participant_status_capabilities
            .remove(&provisional_username);
        let provisional_list_position = self
            .model
            .room
            .list_position_snapshots
            .remove(&provisional_username);
        let provisional_file = provisional_user.and_then(|user| user.file);
        self.model
            .room
            .media_match_peer_tiers
            .remove(&provisional_username);
        self.model
            .room
            .media_match_peer_tiers
            .remove(assigned_username);
        self.pending_user_change_notifications
            .retain(|notification| {
                let username = match notification {
                    UserChangeNotification::Joined { username, .. }
                    | UserChangeNotification::Playing { username, .. }
                    | UserChangeNotification::Left { username, .. } => username,
                };
                username != &provisional_username && username != assigned_username
            });

        if let Some(provisional_file) = provisional_file {
            let assigned_user = self
                .model
                .room
                .users
                .entry(assigned_username.to_owned())
                .or_default();
            if assigned_user.file.is_none() {
                assigned_user.file = Some(provisional_file);
            }
        }
        if let Some(capability) = provisional_participant_status_capability {
            self.model
                .room
                .participant_status_capabilities
                .entry(assigned_username.to_owned())
                .or_insert(capability);
        }
        if let Some(position) = provisional_list_position {
            self.model
                .room
                .list_position_snapshots
                .entry(assigned_username.to_owned())
                .or_insert(position);
        }

        true
    }

    pub(super) fn apply_hello(&mut self, hello: ClientHello) {
        self.model.reconnect.room_target = None;
        self.model.controller.set_room_switch_target(None);
        self.model.playlist.expect_switch_playlist = false;
        self.reset_playback_barrier();
        self.clear_participant_status_views();
        if self.model.reconnect.in_progress {
            self.model.reconnect.in_progress = false;
            self.model.reconnect.connected_intent = true;
        }

        if self.chat_config.apply_server_max_chat_message_length {
            self.chat_config.max_chat_message_length = hello.max_chat_message_length;
        }

        let username = hello.username;
        let room_name = hello.room;
        let readiness_reconnect_token = hello.readiness_reconnect_token;
        if self
            .model
            .readiness
            .canonical_room
            .as_deref()
            .is_some_and(|canonical_room| canonical_room != room_name)
            || self
                .model
                .readiness
                .pending_intent
                .as_ref()
                .is_some_and(|pending| pending.room != room_name)
        {
            self.reset_readiness_v2_for_new_room();
        }
        let identity_migrated = self.migrate_provisional_local_identity(&username);
        let server_assigned_ready = identity_migrated
            .then(|| {
                self.model
                    .room
                    .users
                    .get(&username)
                    .and_then(|user| user.ready)
            })
            .flatten();

        self.model.connection.username = Some(username.clone());
        self.update_local_room(room_name.clone());
        self.model.readiness.reconnect_token = readiness_reconnect_token;

        self.model.controller.reidentify_intent = self
            .model
            .controller
            .room_passwords
            .get(&room_name)
            .cloned()
            .map(|password| (room_name.clone(), password));

        self.set_user_room(&username, Some(room_name));
        self.set_user_ready(&username, server_assigned_ready.unwrap_or(false));

        if let Some(current_room) = self.model.room.name.clone()
            && let Some(pending_playlist) = self.model.playlist.pending.take()
        {
            self.model.playlist.received_first_list = true;
            self.model.playlist.remote_revisions.insert(
                current_room.clone(),
                std::mem::take(&mut self.model.playlist.pending_remote_revision),
            );
            self.model.playlist.selection_revisions.insert(
                current_room.clone(),
                std::mem::take(&mut self.model.playlist.pending_selection_revision),
            );
            if let Some(epoch) = self.model.playlist.pending_canonical_epoch.take() {
                self.model
                    .playlist
                    .canonical_epochs
                    .insert(current_room.clone(), epoch);
            } else {
                self.model.playlist.canonical_epochs.remove(&current_room);
            }
            self.model
                .playlist
                .rooms
                .insert(current_room, pending_playlist);
        }

        if let Some(restored_ready) = self.model.reconnect.ready_restore_snapshot.take() {
            self.model.reconnect.ready_restore_intent = Some(restored_ready);
            self.set_user_ready(&username, restored_ready);
        }

        if let Some(restored_file) = self.model.reconnect.file_restore_snapshot.take() {
            self.set_user_file(&username, Some(restored_file.clone()));
            self.model.reconnect.file_restore_intent = Some(restored_file);
        }

        if let Some(restored_controller) = self.model.reconnect.controller_restore_snapshot.take() {
            self.set_user_controller(&username, restored_controller);
        }

        let readiness_v2 = hello.capabilities.readiness_v2;
        self.model.connection.participant_status_v1 = hello.participant_status_v1;
        self.model.connection.phase = ConnectionPhase::Active(hello.capabilities);
        if readiness_v2 {
            // V2 start commits are server-owned. Retain the preference for
            // Syncplay-ready rooms, but never run a competing local countdown here.
            self.stop_autoplay_countdown();
        } else {
            self.reset_readiness_v2_for_new_room();
        }
    }

    pub(super) fn apply_set(&mut self, commands: Vec<ClientSetCommand>, now_seconds: Option<f64>) {
        for command in commands {
            let mut room = None;
            let mut users = None;
            let mut controller_auth = None;
            let mut new_controlled_room = None;
            let mut ready = None;
            let mut playlist_change = None;
            let mut playlist_index = None;
            let mut features = None;
            let mut playback_barrier = None;
            let mut readiness_v2 = None;
            match command {
                ClientSetCommand::Room(value) => room = Some(value),
                ClientSetCommand::Users(value) => users = Some(value),
                ClientSetCommand::ControllerAuth(value) => controller_auth = Some(value),
                ClientSetCommand::NewControlledRoom(value) => new_controlled_room = Some(value),
                ClientSetCommand::Ready(value) => ready = Some(value),
                ClientSetCommand::PlaylistChange {
                    renewal,
                    files,
                    user,
                    canonical_epoch,
                } => {
                    playlist_change = Some((files, user, canonical_epoch, renewal));
                }
                ClientSetCommand::PlaylistIndex {
                    retry,
                    start,
                    index,
                    user,
                    canonical_epoch,
                } => {
                    playlist_index = Some((index, user, canonical_epoch, start, retry));
                }
                ClientSetCommand::Features {
                    username,
                    capabilities,
                    participant_status_v1,
                } => features = Some((username, capabilities, participant_status_v1)),
                ClientSetCommand::PlaybackBarrier(extension) => {
                    playback_barrier = Some(*extension);
                }
                ClientSetCommand::ReadinessV2(extension) => {
                    readiness_v2 = Some(*extension);
                }
            }

            if let Some(room) = room {
                let local_room_changed = self.model.room.name.as_deref() != Some(room.as_str());
                if local_room_changed {
                    self.reset_readiness_v2_for_new_room();
                }
                if let Some(username) = self.model.connection.username.clone() {
                    let room_changed = self.user_room(&username) != Some(room.as_str());
                    self.set_user_room(&username, Some(room.clone()));
                    if room_changed {
                        self.set_user_controller(&username, false);
                    }
                }
                self.update_local_room(room);
            }

            if let Some(users) = users {
                let previous_endpoint = self.file_endpoint();
                let had_files = self.has_remote_file_host();
                let mut order = self.next_file_order();
                for user_payload in users {
                    let username = user_payload.username;
                    let was_local_user =
                        self.model.connection.username.as_deref() == Some(username.as_str());
                    let previous_user_view = self.model.room.users.get(&username).cloned();

                    if user_payload.left {
                        if !was_local_user {
                            self.queue_user_left_notification_if_relevant(
                                &username,
                                previous_user_view,
                            );
                        }
                        self.remove_user(&username);
                        continue;
                    }

                    if user_payload.joined {
                        // A joined event for an already-known username is a
                        // connection-generation replacement, not a metadata
                        // heartbeat. Retire both the old report and its old
                        // capability epoch before applying the new event.
                        self.model.room.file_hosts.remove(&username);
                        self.set_user_file(&username, None);
                        self.invalidate_user_participant_status(&username);
                        self.model
                            .room
                            .participant_status_capabilities
                            .remove(&username);
                    }

                    if let Some(room) = user_payload.room {
                        let room_changed = previous_user_view
                            .as_ref()
                            .and_then(|view| view.room.as_deref())
                            != Some(room.as_str());
                        if was_local_user && self.model.room.name.as_deref() != Some(room.as_str())
                        {
                            // Readiness snapshots do not carry a room name. A
                            // local room echo is therefore the authoritative
                            // boundary that discards any old-membership state
                            // before the server publishes the new membership.
                            self.reset_readiness_v2_for_new_room();
                        }
                        self.set_user_room(&username, Some(room.clone()));
                        if room_changed {
                            self.set_user_controller(&username, false);
                        }
                        if was_local_user {
                            self.update_local_room(room);
                        }
                    }

                    if user_payload.file.is_some() || user_payload.file_withdrawn {
                        self.set_user_file(&username, user_payload.file);
                        self.observe_file_host(&username, user_payload.file_switch, &mut order);
                    } else if previous_user_view
                        .as_ref()
                        .and_then(|view| view.room.as_deref())
                        != self.user_room(&username)
                    {
                        // A room move carries an existing file without repeating it.
                        self.observe_file_host(&username, None, &mut order);
                    }

                    if let Some(controller) = user_payload.controller {
                        self.set_user_controller(&username, controller);
                    }

                    if user_payload.capabilities.is_some()
                        || user_payload.participant_status_v1.is_some()
                    {
                        self.set_user_capabilities(
                            &username,
                            user_payload.capabilities,
                            user_payload.participant_status_v1,
                        );
                    }

                    if let Some(is_ready) = user_payload.ready {
                        self.set_user_ready(&username, is_ready);
                    }

                    if !was_local_user {
                        self.queue_user_change_notification_if_relevant(
                            &username,
                            previous_user_view,
                        );
                    }
                }
                self.observe_file_endpoint(previous_endpoint);
                if had_files && self.model.room.file_hosts.is_empty() {
                    self.retire_playback_controls();
                }
            }

            if let Some(ready) = ready {
                let target_username = ready
                    .username
                    .or_else(|| self.model.connection.username.clone());
                if let Some(target_username) = target_username {
                    if self.user_room(&target_username).is_none()
                        && let Some(room_name) = self.model.room.name.clone()
                    {
                        self.set_user_room(&target_username, Some(room_name));
                    }
                    self.set_user_ready_state(&target_username, ready.ready);
                }
            }

            if let Some((username, capabilities, participant_status_v1)) = features {
                let target_username = username.or_else(|| self.model.connection.username.clone());
                if let Some(target_username) = target_username {
                    self.set_user_capabilities(
                        &target_username,
                        Some(capabilities),
                        Some(participant_status_v1),
                    );
                }
            }

            if let Some(extension) = playback_barrier {
                self.apply_playback_barrier_extension(extension);
            }

            if let Some(extension) = readiness_v2 {
                self.apply_readiness_v2_extension(extension);
            }

            if let Some(controller_auth) = controller_auth {
                let target_username = controller_auth
                    .user
                    .or_else(|| self.model.connection.username.clone());
                let target_room = controller_auth
                    .room
                    .or_else(|| self.model.room.name.clone());
                let target_is_local_user = target_username
                    .as_deref()
                    .zip(self.model.connection.username.as_deref())
                    .is_some_and(|(target, local)| target == local);
                let target_room_matches_local_room = target_room
                    .as_deref()
                    .zip(self.model.room.name.as_deref())
                    .is_some_and(|(target, local)| target == local);

                match controller_auth.success {
                    Some(true) => {
                        if let Some(target_username) = target_username.as_deref() {
                            self.set_user_controller(target_username, true);
                        }
                        if target_is_local_user
                            && target_room_matches_local_room
                            && let (Some(target_room), Some(password)) = (
                                target_room.as_deref(),
                                self.model.controller.last_auth_password_attempt.clone(),
                            )
                        {
                            self.remember_normalized_control_password_for_room(
                                target_room,
                                password,
                            );
                        }
                        if target_room_matches_local_room
                            && let (Some(target_username), Some(target_room)) =
                                (target_username, target_room)
                        {
                            self.pending_controller_auth_notifications.push(
                                ControllerAuthTransitionNotification::Succeeded {
                                    username: target_username,
                                    room: target_room,
                                    hide_from_osd: !self.behavior_config.show_same_room_osd,
                                },
                            );
                        }
                    }
                    Some(false) => {
                        if target_is_local_user
                            && let (Some(target_username), Some(target_room)) =
                                (target_username, target_room)
                        {
                            let hide_from_osd =
                                self.noncontroller_event_hide_from_osd(&target_username);
                            self.pending_controller_auth_notifications.push(
                                ControllerAuthTransitionNotification::Failed {
                                    username: target_username,
                                    room: target_room,
                                    hide_from_osd,
                                },
                            );
                        }
                    }
                    None => {}
                }
            }

            if let Some(new_controlled_room) = new_controlled_room
                && let (Some(room_name), Some(password)) =
                    (new_controlled_room.room_name, new_controlled_room.password)
                && Self::is_controlled_room_name(&room_name)
                && room_name.chars().count() <= self.room_name_limit()
            {
                let normalized_password =
                    SecretValue::new(Self::normalize_control_password(password.expose_secret()));
                self.model.readiness.autoplay_enabled = false;
                self.stop_autoplay_countdown();
                self.remember_normalized_control_password_for_room(
                    &room_name,
                    normalized_password.clone(),
                );
                self.pending_controlled_room_creation_notifications.push(
                    ControlledRoomCreationNotification::Created {
                        room: room_name.clone(),
                        password: normalized_password.clone(),
                    },
                );

                if let Some(local_username) = self.model.connection.username.clone() {
                    self.update_local_room(room_name.clone());
                    self.set_user_room(&local_username, Some(room_name.clone()));
                    self.set_user_controller(&local_username, false);
                    if Self::is_controlled_room_name(&room_name) && !normalized_password.is_empty()
                    {
                        self.model.controller.controlled_room_switch_intent =
                            Some(room_name.clone());
                        self.model.controller.reidentify_intent =
                            Some((room_name, normalized_password));
                    }
                }
            }

            if let Some((playlist_change_files, playlist_change_user, canonical_epoch, renewal)) =
                playlist_change
            {
                let mut skip_playlist_change_apply = false;
                if playlist_change_user.is_none() && playlist_change_files.is_empty() {
                    if let Some(restore_intent) =
                        self.model.reconnect.playlist_restore_snapshot.take()
                    {
                        self.model.reconnect.playlist_restore_intent = Some(restore_intent);
                        skip_playlist_change_apply = true;
                    }
                } else if !playlist_change_files.is_empty() {
                    self.model.reconnect.playlist_restore_snapshot = None;
                    self.model.reconnect.playlist_restore_intent = None;
                    self.model.reconnect.playlist_restore_pending_ack = None;
                }

                let resolved_room =
                    self.resolve_room_for_playlist_update(playlist_change_user.as_deref());
                if let Some(room_name) = resolved_room.as_deref() {
                    if let Some(epoch) = canonical_epoch {
                        self.model
                            .playlist
                            .canonical_epochs
                            .insert(room_name.to_owned(), epoch);
                    } else {
                        self.model.playlist.canonical_epochs.remove(room_name);
                    }
                } else {
                    self.model.playlist.pending_canonical_epoch = canonical_epoch;
                }

                if !skip_playlist_change_apply {
                    if let Some(room_name) = resolved_room {
                        // Record accepted transitions even if a later native edit is
                        // already projected. A refusal repeats the confirmed files.
                        let confirmed = self
                            .model
                            .playlist
                            .pending_local_change_echoes
                            .get_mut(&room_name)
                            .and_then(|tracker| tracker.confirmed_files.as_mut())
                            .map(|files| std::mem::replace(files, playlist_change_files.clone()));
                        if let Some(before) = &confirmed
                            && self.model.playlist.received_first_list
                        {
                            self.capture_playlist_undo_snapshot(
                                &room_name,
                                before,
                                &playlist_change_files,
                            );
                        }
                        let echo_disposition = self.classify_local_playlist_echo(
                            &room_name,
                            &playlist_change_files,
                            playlist_change_user.as_deref(),
                        );
                        if echo_disposition == LocalPlaylistEchoDisposition::AcknowledgedSuperseded
                        {
                            continue;
                        }
                        if echo_disposition == LocalPlaylistEchoDisposition::Authoritative {
                            self.model
                                .playlist
                                .pending_local_index_echoes
                                .remove(&room_name);
                        }
                        // Only an unused local grant can be renewed. The
                        // server separately accepts prepares still in flight.
                        if let Some(grant) = renewal
                            && Some(grant.playlist_epoch) == canonical_epoch
                            && self.model.playlist.selection_start.is_some_and(|old| {
                                old.membership == grant.membership
                                    && old.transport_revision <= grant.transport_revision
                            })
                        {
                            self.model.playlist.selection_start = Some(grant);
                        }
                        let previous_active_target = self
                            .model
                            .playlist
                            .rooms
                            .get(&room_name)
                            .and_then(|playlist| playlist.index)
                            .and_then(|index| {
                                self.playlist_target_for_room_index(&room_name, index)
                            })
                            .map(str::to_owned);
                        if let Some(previous_active_target) = previous_active_target {
                            self.model
                                .playlist
                                .active_targets_before_index_update
                                .insert(room_name.clone(), previous_active_target);
                        } else {
                            self.model
                                .playlist
                                .active_targets_before_index_update
                                .remove(&room_name);
                        }
                        let current_files = self
                            .model
                            .playlist
                            .rooms
                            .get(&room_name)
                            .map(|playlist| playlist.files.clone())
                            .unwrap_or_default();
                        let current_room_media_changed = current_files != playlist_change_files
                            && self.model.room.name.as_deref() == Some(room_name.as_str());
                        // A snapshot establishes the baseline for this membership.
                        // The cache can still contain an earlier visit to this room.
                        if confirmed.is_none() && self.model.playlist.received_first_list {
                            self.capture_playlist_undo_snapshot(
                                &room_name,
                                &current_files,
                                &playlist_change_files,
                            );
                        }
                        // A clear ends every publication for the old playlist. The
                        // projected files may already be empty for the local editor.
                        let cleared = self.model.playlist.received_first_list
                            && self.room() == Some(room_name.as_str())
                            && !confirmed.as_ref().unwrap_or(&current_files).is_empty()
                            && playlist_change_files.is_empty();
                        self.model.playlist.received_first_list = true;
                        if current_room_media_changed || cleared {
                            self.model.room.file_hosts.clear();
                        }
                        if cleared {
                            for name in self.usernames_in_room(&room_name) {
                                self.set_user_file(&name, None);
                            }
                            self.model.playlist.last_seek_position_before_manual_seek = None;
                        }

                        let acknowledges_local_change = matches!(
                            echo_disposition,
                            LocalPlaylistEchoDisposition::AcknowledgedCurrent { .. }
                        );
                        if !acknowledges_local_change {
                            let remote_revision = self
                                .model
                                .playlist
                                .remote_revisions
                                .entry(room_name.clone())
                                .or_default();
                            *remote_revision = remote_revision.wrapping_add(1);
                        }
                        let playlist = self.model.playlist.rooms.entry(room_name).or_default();
                        if !acknowledges_local_change {
                            playlist.revision = playlist.revision.wrapping_add(1);
                        } else if let LocalPlaylistEchoDisposition::AcknowledgedCurrent {
                            revision,
                        } = echo_disposition
                        {
                            debug_assert_eq!(playlist.revision, revision);
                        }
                        playlist.files = playlist_change_files;
                        playlist.set_by = playlist_change_user;
                        if current_room_media_changed {
                            self.invalidate_participant_status_evidence();
                        }
                    } else {
                        let pending_playlist = self
                            .model
                            .playlist
                            .pending
                            .get_or_insert_with(Default::default);
                        pending_playlist.revision = pending_playlist.revision.wrapping_add(1);
                        self.model.playlist.pending_remote_revision =
                            self.model.playlist.pending_remote_revision.wrapping_add(1);
                        pending_playlist.files = playlist_change_files;
                        pending_playlist.set_by = playlist_change_user;
                    }
                }
            }

            if let Some((
                playlist_index_value,
                playlist_index_user,
                canonical_epoch,
                start,
                retry,
            )) = playlist_index
            {
                let room_name =
                    self.resolve_room_for_playlist_update(playlist_index_user.as_deref());
                if let Some(room_name) = room_name.as_deref() {
                    if let Some(epoch) = canonical_epoch {
                        self.model
                            .playlist
                            .canonical_epochs
                            .insert(room_name.to_owned(), epoch);
                    } else {
                        self.model.playlist.canonical_epochs.remove(room_name);
                    }
                } else {
                    self.model.playlist.pending_canonical_epoch = canonical_epoch;
                }
                let index_echo_disposition = room_name.as_deref().map_or(
                    LocalPlaylistEchoDisposition::Authoritative,
                    |room_name| {
                        self.classify_local_playlist_index_echo(
                            room_name,
                            playlist_index_value,
                            playlist_index_user.as_deref(),
                        )
                    },
                );
                if index_echo_disposition == LocalPlaylistEchoDisposition::AcknowledgedSuperseded {
                    continue;
                }
                if playlist_index_user.is_some() {
                    self.model.reconnect.playlist_restore_snapshot = None;
                }

                let preserved_active_target = room_name.as_deref().and_then(|room_name| {
                    self.model
                        .playlist
                        .active_targets_before_index_update
                        .get(room_name)
                        .cloned()
                });
                let set_by_local = playlist_index_user
                    .as_deref()
                    .zip(self.model.connection.username.as_deref())
                    .is_some_and(|(set_by, local_username)| set_by == local_username);
                let acknowledges_current_local_index = matches!(
                    index_echo_disposition,
                    LocalPlaylistEchoDisposition::AcknowledgedCurrent { .. }
                );
                if set_by_local {
                    self.model.playback.last_advanced_at_seconds = now_seconds;
                }
                let preserves_active_target_after_playlist_change = room_name
                    .as_deref()
                    .and_then(|room_name| {
                        playlist_index_value.and_then(|index| {
                            self.playlist_target_for_room_index(room_name, index)
                                .map(str::to_owned)
                        })
                    })
                    .zip(preserved_active_target.as_deref())
                    .is_some_and(|(next_target, previous_target)| next_target == previous_target);

                let should_queue_playlist_reset = if acknowledges_current_local_index {
                    self.model.playlist.suppress_next_self_index_reset = false;
                    false
                } else if !self
                    .should_track_playlist_index_transition_for_room(room_name.as_deref())
                {
                    false
                } else if !self.model.playlist.received_first_index {
                    self.model.playlist.received_first_index = true;
                    false
                } else if set_by_local && self.model.playlist.suppress_next_self_index_reset {
                    self.model.playlist.suppress_next_self_index_reset = false;
                    false
                } else {
                    !preserves_active_target_after_playlist_change
                };
                if start.is_some() || !preserves_active_target_after_playlist_change {
                    self.model.playlist.selection_start = start.filter(|s| {
                        playlist_index_value.is_some() && canonical_epoch == Some(s.playlist_epoch)
                    });
                }
                if let Some(receipt) = &mut self.model.playlist.completion
                    && let Some(retry) = retry
                    && retry.previous_revision == receipt.revision
                {
                    receipt.retry_revision = Some(retry.transport_revision);
                }
                if should_queue_playlist_reset {
                    self.note_recent_rewind(
                        now_seconds.unwrap_or_else(unix_wall_clock_time_seconds),
                    );
                    self.queue_playlist_index_reset_intent(false);
                }

                if let Some(room_name) = room_name.as_deref() {
                    if !acknowledges_current_local_index {
                        let selection_revision = self
                            .model
                            .playlist
                            .selection_revisions
                            .entry(room_name.to_owned())
                            .or_default();
                        *selection_revision = selection_revision.wrapping_add(1);
                    }
                    let playlist = self
                        .model
                        .playlist
                        .rooms
                        .entry(room_name.to_owned())
                        .or_default();
                    let current_room_media_changed = playlist.index != playlist_index_value
                        && self.model.room.name.as_deref() == Some(room_name);
                    playlist.index = playlist_index_value;
                    if playlist_index_user.is_some() {
                        playlist.set_by = playlist_index_user;
                    }
                    if current_room_media_changed {
                        self.invalidate_participant_status_evidence();
                    }
                } else {
                    self.model.playlist.pending_selection_revision = self
                        .model
                        .playlist
                        .pending_selection_revision
                        .wrapping_add(1);
                    let pending_playlist = self
                        .model
                        .playlist
                        .pending
                        .get_or_insert_with(Default::default);
                    pending_playlist.index = playlist_index_value;
                    if playlist_index_user.is_some() {
                        pending_playlist.set_by = playlist_index_user;
                    }
                }
                if let Some(room_name) = room_name.as_deref() {
                    self.model
                        .playlist
                        .active_targets_before_index_update
                        .remove(room_name);
                }
            }
        }
    }

    // Local withdrawals take effect at publication. Even a delayed List
    // followed by our own withdrawal echo cannot retire a new attachment.
    pub fn has_remote_file_host(&self) -> bool {
        self.model
            .room
            .file_hosts
            .keys()
            .any(|name| Some(name.as_str()) != self.username())
    }

    // Set.user can arrive well before the next complete List. Process both
    // in wire order so that a quick One -> Two -> One still retires controls.
    fn next_file_order(&self) -> u64 {
        sorotte_protocol::file_privacy::FilePublication::next_order(
            self.model.room.file_hosts.values(),
        )
    }

    fn observe_file_host(&mut self, username: &str, server_switch: Option<bool>, order: &mut u64) {
        if self.room().is_none()
            || self.user_room(username) != self.room()
            || self
                .current_room_playlist()
                .is_some_and(|list| !list.files.is_empty())
        {
            return;
        }
        let Some(file) = self.model.room.users[username].file.as_ref() else {
            self.model.room.file_hosts.remove(username);
            return;
        };
        let next = sorotte_protocol::file_privacy::FileEvidence::new(
            file.name.as_deref(),
            file.size.as_ref().map(FileSize::to_json_value),
            file.duration.map(FileDuration::as_seconds),
        );
        let hosts = &mut self.model.room.file_hosts;
        let changed = if let Some(publication) = hosts.get_mut(username) {
            publication.evidence.observe(next)
        } else {
            hosts.insert(
                username.to_owned(),
                sorotte_protocol::file_privacy::FilePublication::new(next, *order),
            );
            *order = order.saturating_add(1);
            false
        };
        // A late observer can have incomplete disclosure or see the roster
        // in a different order. Prefer the server's decision when available.
        let switched =
            server_switch.unwrap_or_else(|| changed && hosts[username].is_host(hosts.values()));
        if switched && self.username() != Some(username) {
            self.retire_playback_controls();
        }
    }

    pub(super) fn apply_list(&mut self, rooms: BTreeMap<String, BTreeMap<String, ClientListUser>>) {
        let previous_endpoint = self.file_endpoint();
        // A List is one snapshot. Compare membership before rebuilding it.
        // Our own announced copy also bridges a handoff between other hosts.
        let hosts = &self.model.room.file_hosts;
        if self.has_remote_file_host()
            && !self
                .room()
                .and_then(|name| rooms.get(name))
                .is_some_and(|users| {
                    hosts
                        .keys()
                        .any(|name| users.get(name).is_some_and(|entry| entry.file.is_some()))
                })
        {
            self.retire_playback_controls();
        }
        // Remove departed publishers before resolving a simultaneous handoff.
        let present = self.room().and_then(|name| rooms.get(name));
        self.model.room.file_hosts.retain(|name, _| {
            present
                .and_then(|users| users.get(name))
                .is_some_and(|user| user.file.is_some())
        });
        let mut order = self.next_file_order();
        // A List refresh preserves the status clock and revision.
        // Keep the existing rows so the setters below can detect file,
        // room and capability changes without renewing a status receipt.
        let room = &mut self.model.room;
        let still_here = |name: &str| present.is_some_and(|users| users.contains_key(name));
        room.users.retain(|name, _| still_here(name));
        room.participant_statuses.retain(|name, _| still_here(name));
        room.participant_status_receipts
            .retain(|name, _| still_here(name));
        room.participant_status_capabilities.retain(|name, _| {
            present
                .and_then(|users| users.get(name))
                .is_some_and(|user| user.participant_status_v1.is_some())
        });
        room.list_position_snapshots.clear();
        room.media_match_peer_tiers.clear();
        room.known_rooms.clear();

        let mut resolved_self_room = None;
        let current_username = self.model.connection.username.clone();

        for (room_name, room_users) in rooms {
            self.model.room.known_rooms.insert(room_name.clone());
            for (username, user_entry) in room_users {
                if username.trim().is_empty() {
                    continue;
                }
                self.set_user_room(&username, Some(room_name.clone()));
                self.set_user_file(&username, user_entry.file);
                self.observe_file_host(&username, None, &mut order);
                if let Some(rank) = user_entry.file_order
                    && let Some(peer) = self.model.room.file_hosts.get_mut(&username)
                {
                    peer.order = rank;
                }
                self.set_user_controller(&username, user_entry.controller);
                self.set_user_ready_state(&username, user_entry.ready);
                self.set_user_capabilities(
                    &username,
                    user_entry.capabilities,
                    user_entry.participant_status_v1,
                );
                self.set_user_list_position_snapshot(&username, user_entry.position);
                if current_username.as_deref() == Some(username.as_str()) {
                    resolved_self_room = Some(room_name.clone());
                }
            }
        }

        let room = &mut self.model.room;
        room.file_hosts
            .retain(|name, _| room.users.get(name).is_some_and(|u| u.room == room.name));
        self.observe_file_endpoint(previous_endpoint);
        if let Some(resolved_self_room) = resolved_self_room {
            self.update_local_room(resolved_self_room);
        }
    }

    pub(super) fn apply_state_at(
        &mut self,
        mut state_payload: ClientStateUpdate,
        now_seconds: Option<f64>,
    ) {
        self.apply_participant_status_update(
            state_payload.participant_status_scope.take(),
            state_payload.participant_status_snapshot.take(),
            std::mem::take(&mut state_payload.participant_status_scope_invalid),
            now_seconds.unwrap_or_else(unix_wall_clock_time_seconds),
        );
        let Some(playstate) = state_payload.playstate else {
            return;
        };

        // State is scoped to the receiving connection's current membership.
        // setBy records the historical author, who may since have changed rooms.
        if let Some(room_name) = self.model.room.name.clone() {
            self.merge_room_playstate(
                room_name,
                playstate,
                now_seconds.unwrap_or_else(unix_wall_clock_time_seconds),
            );
        }
    }

    pub(super) fn apply_chat(&mut self, notification: ChatNotification) {
        self.pending_chat_notifications.push(notification);
    }

    pub(super) fn sanitize_chat_message(message: &str) -> String {
        message
            .chars()
            .filter(|character| *character != '\n' && *character != '\r')
            .collect()
    }

    pub(super) fn truncate_chat_message(message: &str, max_length: usize) -> String {
        message.chars().take(max_length).collect()
    }

    pub(super) fn parse_numeric_version_components(version: &str) -> Option<Vec<u32>> {
        let trimmed = version.trim();
        if trimmed.is_empty() {
            return None;
        }

        let mut components = Vec::new();
        for part in trimmed.split('.') {
            if part.is_empty() {
                return None;
            }
            components.push(part.parse::<u32>().ok()?);
        }
        Some(components)
    }

    pub(crate) fn meets_min_version(version: &str, min_version: &str) -> bool {
        let Some(mut version_components) = Self::parse_numeric_version_components(version) else {
            return false;
        };
        let Some(mut min_version_components) = Self::parse_numeric_version_components(min_version)
        else {
            return false;
        };

        let width = version_components.len().max(min_version_components.len());
        version_components.resize(width, 0);
        min_version_components.resize(width, 0);
        version_components >= min_version_components
    }
}
