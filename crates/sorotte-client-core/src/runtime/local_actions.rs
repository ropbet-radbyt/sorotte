use super::*;

use crate::control::client_effect_player_error;

impl<P, C> ClientRuntime<P, C>
where
    P: PlayerAdapter,
    C: ClientEffectSink,
{
    pub(crate) fn dispatch_runtime_actions_with_room_switch_coordination(
        &mut self,
        actions: &[ClientRuntimeAction],
        preserve_uninitiated_media: bool,
    ) -> Result<(), PlayerError> {
        for action in actions {
            self.dispatch_runtime_actions_with_causal_tracking(std::slice::from_ref(action))?;
            if matches!(action, ClientRuntimeAction::SetRoom { .. }) {
                if preserve_uninitiated_media {
                    self.playback_coordination
                        .handle_authoritative_playback_barrier_room_change();
                } else {
                    self.playback_coordination
                        .discard_room_scoped_playback_barrier_intent();
                }
            }
        }
        Ok(())
    }

    pub fn run_send_chat_message(
        &mut self,
        message: impl Into<String>,
    ) -> Result<bool, PlayerError> {
        if !self.session.is_active() {
            return Ok(false);
        }
        let actions = self
            .session
            .runtime_actions_for_outbound_chat_message(message.into());
        let sent = !actions.is_empty();
        ClientSession::dispatch_runtime_actions(&actions, &mut self.player, &mut self.control)
            .map(|_| sent)
    }

    pub fn run_player_chat_input_if_needed(&mut self) -> Result<usize, PlayerError> {
        let mut sent = 0usize;
        while let Some(message) = self.player.take_pending_chat_request() {
            if self.run_send_chat_message(message)? {
                sent += 1;
            }
        }
        Ok(sent)
    }

    pub fn run_toggle_ready(&mut self, manually_initiated: bool) -> Result<bool, PlayerError> {
        self.run_toggle_ready_from(
            manually_initiated,
            sorotte_protocol::DirectReadinessSurface::RemoteControlSurface,
        )
    }

    pub fn run_toggle_ready_from(
        &mut self,
        manually_initiated: bool,
        surface: sorotte_protocol::DirectReadinessSurface,
    ) -> Result<bool, PlayerError> {
        let actions = self
            .session
            .runtime_actions_for_local_ready_toggle_from(manually_initiated, surface);
        let sent = !actions.is_empty() || self.session.pending_readiness_intent().is_some();
        match ClientSession::dispatch_runtime_actions(&actions, &mut self.player, &mut self.control)
        {
            Ok(()) => Ok(sent),
            Err(error) => {
                self.session.mark_pending_readiness_delivery_failed();
                Err(error)
            }
        }
    }

    pub fn run_set_ready_for_user(
        &mut self,
        username: impl Into<String>,
        ready: bool,
        manually_initiated: bool,
    ) -> Result<bool, PlayerError> {
        self.run_set_ready_for_user_from(
            username,
            ready,
            manually_initiated,
            sorotte_protocol::DirectReadinessSurface::RemoteControlSurface,
        )
    }

    pub fn run_set_ready_for_user_from(
        &mut self,
        username: impl Into<String>,
        ready: bool,
        manually_initiated: bool,
        surface: sorotte_protocol::DirectReadinessSurface,
    ) -> Result<bool, PlayerError> {
        let actions = self.session.runtime_actions_for_local_user_ready_set_from(
            username.into(),
            ready,
            manually_initiated,
            surface,
        );
        let sent = !actions.is_empty() || self.session.pending_readiness_intent().is_some();
        match ClientSession::dispatch_runtime_actions(&actions, &mut self.player, &mut self.control)
        {
            Ok(()) => Ok(sent),
            Err(error) => {
                self.session.mark_pending_readiness_delivery_failed();
                Err(error)
            }
        }
    }

    pub fn run_initial_readiness_intent(&mut self, ready: bool) -> Result<bool, PlayerError> {
        let desired = if ready {
            sorotte_protocol::UserReadinessIntent::Ready
        } else {
            sorotte_protocol::UserReadinessIntent::NotReady
        };
        let actions = self
            .session
            .runtime_actions_for_initial_readiness_intent(desired);
        let sent = !actions.is_empty() || self.session.pending_readiness_intent().is_some();
        match ClientSession::dispatch_runtime_actions(&actions, &mut self.player, &mut self.control)
        {
            Ok(()) => Ok(sent),
            Err(error) => {
                self.session.mark_pending_readiness_delivery_failed();
                Err(error)
            }
        }
    }

    pub fn run_request_controller_auth(
        &mut self,
        room: impl Into<String>,
        password: impl Into<SecretValue>,
    ) -> Result<bool, PlayerError> {
        let actions = self
            .session
            .runtime_actions_for_local_controller_auth_request(room.into(), password.into());
        let sent = !actions.is_empty();
        ClientSession::dispatch_runtime_actions(&actions, &mut self.player, &mut self.control)
            .map(|_| sent)
    }

    /// Records an intentional Sorotte/player Play or Pause independently from
    /// whether the physical player command can be carried out. This is used by
    /// attached-player surfaces that perform their own player I/O.
    pub fn run_direct_player_readiness_intent(
        &mut self,
        paused: bool,
        surface: sorotte_protocol::PlayerInteractionSurface,
    ) -> Result<bool, PlayerError> {
        let actions = self
            .session
            .runtime_actions_for_indirect_player_intent(paused, surface);
        let sent = !actions.is_empty() || self.session.pending_readiness_intent().is_some();
        match ClientSession::dispatch_runtime_actions(&actions, &mut self.player, &mut self.control)
        {
            Ok(()) => Ok(sent),
            Err(error) => {
                self.session.mark_pending_readiness_delivery_failed();
                Err(error)
            }
        }
    }

    pub fn run_set_room(&mut self, room: impl Into<String>) -> Result<bool, PlayerError> {
        let actions = self
            .session
            .runtime_actions_for_local_room_switch(room.into());
        let sent = !actions.is_empty();
        self.dispatch_runtime_actions_with_room_switch_coordination(&actions, false)
            .map(|_| sent)
    }

    pub fn run_set_room_with_default_fallback(
        &mut self,
        default_room: impl Into<String>,
    ) -> Result<bool, PlayerError> {
        let default_room = default_room.into();
        let room = self
            .session
            .local_room_command_target_with_default_fallback(&default_room);
        self.run_set_room(room)
    }

    pub fn run_toggle_pause(&mut self) -> Result<bool, PlayerError> {
        if self.session.model.local_pause_change_in_flight() {
            return Err(PlayerError::OperationFailed(
                "a local pause change is already in progress".to_owned(),
            ));
        }
        self.refresh_player_projection_before_local_transport_intent()?;
        if let Some(paused) = self.pending_command_pause() {
            return self.run_set_paused(!paused);
        }
        let original_paused = self.session.model.playback.local_paused;
        let original_ready = self
            .session
            .username()
            .and_then(|username| self.session.user_ready(username));
        let original_last_paused_on_leave_at_seconds =
            self.session.model.playback.last_paused_on_leave_at_seconds;
        let current_gate_holds_play = self.readiness_gate_holds_current_playback();
        let actions = self
            .session
            .runtime_actions_for_local_pause_toggle_with_gate_hold(Some(current_gate_holds_play));
        let planned_paused = self.session.model.playback.local_paused;
        let planned_ready = self
            .session
            .username()
            .and_then(|username| self.session.user_ready(username));
        let planned_last_paused_on_leave_at_seconds =
            self.session.model.playback.last_paused_on_leave_at_seconds;
        self.session.model.apply_local_pause_state(
            original_paused,
            original_ready,
            original_last_paused_on_leave_at_seconds,
        );
        let sent = !actions.is_empty();
        if !sent {
            return Ok(false);
        }
        if planned_paused == Some(true) {
            // A user pause owns the transport immediately; do not wait for
            // the reflected room state before restoring a catch-up rate.
            let _ = self.interrupt_playback_recovery(unix_wall_clock_time_seconds());
        }
        let effects = Self::local_pause_effects(&actions)?;
        let result = self.run_model_event(ClientEvent::LocalPauseChangeRequested {
            original_paused,
            original_ready,
            original_last_paused_on_leave_at_seconds,
            planned_paused,
            planned_ready,
            planned_last_paused_on_leave_at_seconds,
            effects,
        });
        if let Err(error) = result {
            self.session.mark_pending_readiness_delivery_failed();
            return Err(error);
        }
        Ok(true)
    }

    pub fn run_set_paused(&mut self, paused: bool) -> Result<bool, PlayerError> {
        if self.session.model.local_pause_change_in_flight() {
            return Err(PlayerError::OperationFailed(
                "a local pause change is already in progress".to_owned(),
            ));
        }
        self.refresh_player_projection_before_local_transport_intent()?;
        if self.defer_pause_command(paused) {
            return Ok(true);
        }
        if paused {
            let _ = self.interrupt_playback_recovery(unix_wall_clock_time_seconds());
        }
        let original_paused = self.session.model.playback.local_paused;
        let original_ready = self
            .session
            .username()
            .and_then(|username| self.session.user_ready(username));
        let original_last_paused_on_leave_at_seconds =
            self.session.model.playback.last_paused_on_leave_at_seconds;
        let current_gate_holds_play = self.readiness_gate_holds_current_playback();
        let pending_pause = self.pending_command_pause();
        let actions = self.session.runtime_actions_for_local_pause_change(
            paused,
            unix_wall_clock_time_seconds(),
            Some(current_gate_holds_play),
            pending_pause,
        );
        let planned_paused = self.session.model.playback.local_paused;
        let planned_ready = self
            .session
            .username()
            .and_then(|username| self.session.user_ready(username));
        let planned_last_paused_on_leave_at_seconds =
            self.session.model.playback.last_paused_on_leave_at_seconds;
        self.session.model.apply_local_pause_state(
            original_paused,
            original_ready,
            original_last_paused_on_leave_at_seconds,
        );
        let sent = !actions.is_empty();
        if !sent {
            return Ok(false);
        }
        let effects = Self::local_pause_effects(&actions)?;
        let result = self.run_model_event(ClientEvent::LocalPauseChangeRequested {
            original_paused,
            original_ready,
            original_last_paused_on_leave_at_seconds,
            planned_paused,
            planned_ready,
            planned_last_paused_on_leave_at_seconds,
            effects,
        });
        if let Err(error) = result {
            self.session.mark_pending_readiness_delivery_failed();
            return Err(error);
        }
        Ok(true)
    }

    fn local_pause_effects(
        actions: &[ClientRuntimeAction],
    ) -> Result<Vec<ClientEffect>, PlayerError> {
        actions
            .iter()
            .map(|action| match action {
                ClientRuntimeAction::SetPaused(paused) => {
                    Ok(ClientEffect::SetPlayerPaused(*paused))
                }
                ClientRuntimeAction::SetReady {
                    ready,
                    manually_initiated,
                } => Ok(ClientEffect::SetReady {
                    ready: *ready,
                    manually_initiated: *manually_initiated,
                }),
                ClientRuntimeAction::SetReadinessIntent { request, scope } => {
                    Ok(ClientEffect::SendReadinessIntent {
                        request: request.clone(),
                        scope: scope.clone(),
                    })
                }
                other => Err(PlayerError::OperationFailed(format!(
                    "invalid local pause effect sequence: {other:?}"
                ))),
            })
            .collect()
    }

    pub fn run_request_user_list(&mut self) -> Result<bool, PlayerError> {
        let actions = self.session.runtime_actions_for_local_user_list_request();
        let sent = !actions.is_empty();
        ClientSession::dispatch_runtime_actions(&actions, &mut self.player, &mut self.control)
            .map(|_| sent)
    }

    pub fn run_set_playlist_index(&mut self, index: i64) -> Result<bool, PlayerError> {
        let actions = self
            .session
            .runtime_actions_for_local_playlist_index_set(index);
        self.run_local_playlist_action_batch(actions)
    }

    pub fn run_advance_playlist_index(&mut self) -> Result<bool, PlayerError> {
        let actions = self.session.runtime_actions_for_explicit_playlist_next();
        self.run_local_playlist_action_batch(actions)
    }

    /// Advances the canonical shared playlist exactly once for an owned,
    /// natural player completion.
    ///
    /// The completed physical file must still be the canonical selection. If
    /// another participant already advanced the room, the late terminal edge
    /// is consumed without acting so it cannot skip the newly selected item.
    /// A completion observed before the playlist snapshot arrives remains
    /// pending while authority is absent, but it cannot acquire a selection
    /// identity retroactively and is consumed once that mismatch is knowable.
    pub fn run_advance_playlist_after_natural_completion(&mut self) -> Result<bool, PlayerError> {
        self.advance_after_completion(false)
    }

    /// Direct players render the confirmed selection. They must not consume
    /// an optimistic row change when another edit wins the epoch guard.
    pub fn request_direct_advance_after_completion(&mut self) -> Result<bool, PlayerError> {
        self.advance_after_completion(true)
    }

    fn advance_after_completion(&mut self, await_confirmation: bool) -> Result<bool, PlayerError> {
        let parked = if !await_confirmation && self.pending_natural_playback_completion.is_none() {
            self.retained_frame_completion()
        } else {
            None
        };
        let Some(completion) = self
            .pending_natural_playback_completion
            .as_ref()
            .or(parked.as_ref())
        else {
            return Ok(false);
        };
        let Some(playlist) = self.session.current_room_playlist() else {
            return Ok(false);
        };
        let Some(index) = playlist.index.and_then(|index| usize::try_from(index).ok()) else {
            return Ok(false);
        };
        // A held EOF is physical evidence, not permission to send the old
        // Next. Reuse the attempt's occurrence check even after a row moves.
        // Older servers and one-shot direct requests keep the exact guard.
        let current_scope = self.session.playback_scope();
        let current_epoch = self.session.current_room_playlist_canonical_epoch();
        let local_end = completion
            .completed_file
            .as_ref()
            .and_then(|file| file.duration_seconds);
        let scoped = self
            .session
            .server_capabilities()
            .is_some_and(|caps| caps.playlist_completion)
            && completion
                .scope
                .as_ref()
                .zip(current_scope.as_ref())
                .is_some_and(|(before, now)| {
                    before.room == now.room && before.membership_epoch == now.membership_epoch
                });
        let held = !await_confirmation && scoped && local_end.is_some();
        let same_occurrence = if held {
            completion.selection.matches_current(&self.session)
        } else {
            completion.selection
                == super::playback_coordination::OrderedCompletionSelection::capture(&self.session)
                && completion.canonical_playlist_epoch == current_epoch
                && completion.scope == current_scope
        };
        if held && !same_occurrence && completion.selection.awaiting_moved_index(&self.session) {
            return Ok(false);
        }
        if !same_occurrence
            || self
                .session
                .current_room_playlist_selection_revision()
                .is_none()
        {
            self.pending_natural_playback_completion = None;
            return Ok(false);
        }
        let Some(target) = playlist.files.get(index) else {
            self.pending_natural_playback_completion = None;
            return Ok(false);
        };
        let completion_matches_selection = completion
            .completed_file
            .as_ref()
            .is_some_and(|file| local_file_matches_playlist_target(file, target));
        if !completion_matches_selection {
            self.pending_natural_playback_completion = None;
            return Ok(false);
        }

        if self.session.submitted_playback_end().is_some() {
            return Ok(false);
        }
        let mut terminal = completion.terminal_position_seconds;
        let end = if held && let Some(duration) = local_end {
            let clock = self.current_room_playstate_with_ping_at(unix_wall_clock_time_seconds());
            let Some(position) = clock
                .filter(|p| p.paused == Some(false))
                .and_then(|p| p.position)
            else {
                return Ok(false);
            };
            if self.session.local_can_control() != Some(true) {
                self.pending_natural_playback_completion = None;
                return Ok(false);
            }
            let Some(boundary) = self.session.reached_selection_end(duration, position) else {
                return Ok(false);
            };
            terminal = Some(boundary);
            terminal
        } else {
            let observed = if await_confirmation {
                terminal.or(local_end)
            } else {
                local_end
            };
            if observed.is_some_and(|end| !self.session.duration_can_complete_selection(end)) {
                self.pending_natural_playback_completion = None;
                return Ok(false);
            }
            observed
        };

        let expected_index = playlist
            .index
            .expect("validated playlist selection must have an index");
        let terminal_position_seconds = terminal
            .or_else(|| {
                local_end.map(|duration| (duration - self.local_playback_offset_seconds()).max(0.0))
            })
            .filter(|position| position.is_finite() && *position >= 0.0)
            .or_else(|| {
                self.session
                    .model
                    .playback
                    .local_position
                    .filter(|position| position.is_finite() && *position >= 0.0)
            });
        let expected_epoch = current_epoch;
        // A conditional Next may be rejected. Keep the current decoder
        // attached until the server broadcasts the accepted selection.
        let wait_for_server = await_confirmation || held;
        let actions = if wait_for_server {
            self.session.runtime_actions_for_direct_playlist_next()
        } else {
            self.session
                .runtime_actions_for_verified_local_playlist_next()
        };
        let result = if actions.is_empty() {
            match self
                .session
                .terminal_state_for_verified_local_playlist_completion(
                    expected_index,
                    terminal_position_seconds,
                ) {
                Some(state) => {
                    self.control.activate_protocol_connection_generation();
                    self.control
                        .emit_causal_state(state)
                        .map(|_| {
                            let mut identities = vec![(
                                "playlist-index",
                                u64::try_from(expected_index)
                                    .unwrap_or(u64::MAX)
                                    .saturating_add(1),
                            )];
                            if let Some(epoch) = expected_epoch {
                                identities.push(("playlist-epoch", epoch));
                            }
                            emit_client_lifecycle_transition(
                                "PLAYLIST-EXHAUST-001",
                                "playlist-selection",
                                TargetKind::ProtocolMessage,
                                Trigger::PlayerEvent,
                                Disposition::Committed,
                                &identities,
                            );
                            true
                        })
                        .map_err(client_effect_player_error)
                }
                None => Ok(false),
            }
        } else if wait_for_server {
            self.dispatch_runtime_actions_with_pause_cause_and_playlist_guard(
                &actions,
                PlayerCommandCause::PlaylistTransition,
                expected_epoch.map(|epoch| (expected_index, epoch, end)),
            )?;
            Ok(true)
        } else {
            self.run_local_playlist_action_batch_with_guard(
                actions,
                expected_epoch.map(|epoch| (expected_index, epoch, end)),
                PlaylistEditIntent::Replace,
            )
        };
        if matches!(result, Ok(true))
            && scoped
            && let Some(position) = end
        {
            self.session.record_submitted_end(position);
        }
        if result.is_ok() && !(held && self.session.submitted_playback_end().is_some()) {
            self.pending_natural_playback_completion = None;
        }
        result
    }

    pub fn has_pending_natural_playback_completion(&self) -> bool {
        self.pending_natural_playback_completion.is_some()
            && self.session.submitted_playback_end().is_none()
    }

    /// Contradictory current-owner evidence invalidates an unconsumed EOF.
    pub fn invalidate_pending_natural_playback_completion(&mut self) {
        self.pending_natural_playback_completion = None;
    }

    fn current_local_playlist_target(&self) -> Option<String> {
        let playlist = self.session.current_room_playlist()?;
        let index = playlist
            .index
            .and_then(|index| usize::try_from(index).ok())?;
        playlist.files.get(index).cloned()
    }

    fn run_local_playlist_action_batch(
        &mut self,
        actions: Vec<ClientRuntimeAction>,
    ) -> Result<bool, PlayerError> {
        self.run_local_playlist_action_batch_with_guard(actions, None, PlaylistEditIntent::Replace)
    }

    fn run_local_playlist_action_batch_with_guard(
        &mut self,
        mut actions: Vec<ClientRuntimeAction>,
        expected_playlist_state: Option<(i64, u64, Option<f64>)>,
        intent: PlaylistEditIntent,
    ) -> Result<bool, PlayerError> {
        let force_selection_reset = intent == PlaylistEditIntent::Replay;
        if actions.is_empty() {
            return Ok(false);
        }

        let selected_target_before = self
            .current_local_playlist_target()
            // Before a shared playlist has an index, the attached player can
            // already be playing the target that a compound batch selects.
            // Treat that announced local file as the effective prior target so
            // importing/reordering a playlist around it does not rewind it.
            .or_else(|| self.session.current_user_file_name().map(str::to_owned));
        let dedicated_index_request = actions.len() == 1
            && matches!(actions[0], ClientRuntimeAction::SetPlaylistIndex { .. });
        let replay_media = (dedicated_index_request || force_selection_reset)
            .then(|| self.v2_replay_media_for_playlist_actions(&actions))
            .flatten();

        if expected_playlist_state.is_none()
            && self
                .session
                .send_playlist_edit(&actions, &mut self.control, intent)?
        {
            if force_selection_reset
                && let Some(ClientRuntimeAction::SetPlaylistIndex { index }) = actions.last()
            {
                // Track both echoes so the intermediate snapshot cannot retire preparation.
                actions.push(ClientRuntimeAction::SetPlaylistIndex { index: *index });
            }
        } else {
            self.dispatch_runtime_actions_with_pause_cause_and_playlist_guard(
                &actions,
                PlayerCommandCause::PlaylistTransition,
                expected_playlist_state,
            )?;
        }
        self.session.apply_local_playlist_runtime_actions(&actions);

        // Do not use the attached-file fallback after applying the batch: an
        // empty or index-less playlist has no selectable target and therefore
        // cannot consume a reset intent.
        let selected_target_after = self.current_local_playlist_target();
        let selected_target_changed =
            selected_target_after.is_some() && selected_target_before != selected_target_after;
        // An explicit index request is also a replay request when it selects the
        // already-active row. Compound batches reset only when their optimistic
        // projection changes the selected media target. An operation that retires
        // the active row must reset even when its successor has the same label;
        // keep that selection's index request separate on the wire. A reorder
        // can move the surviving target without reopening or rewinding it.
        self.finalize_local_playlist_selection_switch_if_needed(
            selected_target_changed
                || dedicated_index_request
                || (force_selection_reset && selected_target_after.is_some()),
        )?;
        self.begin_v2_replay_episode(replay_media);
        Ok(true)
    }

    fn v2_replay_media_for_playlist_actions(
        &self,
        actions: &[ClientRuntimeAction],
    ) -> Option<(LogicalMediaId, MediaTransportKind)> {
        if !self.session.server_readiness_v2_supported() {
            return None;
        }
        let playlist = self.session.current_room_playlist()?;
        let current_index = usize::try_from(playlist.index?).ok()?;
        let current_target = playlist.files.get(current_index)?;
        let selected_index = actions.iter().find_map(|action| match action {
            ClientRuntimeAction::SetPlaylistIndex { index } => usize::try_from(*index).ok(),
            _ => None,
        })?;
        let files = actions
            .iter()
            .find_map(|action| match action {
                ClientRuntimeAction::SetPlaylist { files } => Some(files),
                _ => None,
            })
            .unwrap_or(&playlist.files);
        // Explicit selection can restart the same logical target at another
        // numeric index, including after deleting one of two duplicate rows.
        (files.get(selected_index) == Some(current_target))
            .then(|| self.playback_coordination.current_media_for_replay())
            .flatten()
    }

    fn begin_v2_replay_episode(
        &mut self,
        replay_media: Option<(LogicalMediaId, MediaTransportKind)>,
    ) {
        let Some((logical_id, kind)) = replay_media else {
            return;
        };
        self.prepare_playback_media_with_intent(
            logical_id,
            kind,
            MediaLoadIntent::Replay,
            unix_wall_clock_time_seconds(),
        );
    }

    pub fn run_queue_playlist_item(
        &mut self,
        file_name: impl Into<String>,
        select_after_queue: bool,
    ) -> Result<bool, PlayerError> {
        let actions = self
            .session
            .runtime_actions_for_local_playlist_queue(file_name.into(), select_after_queue);
        let intent = if select_after_queue {
            PlaylistEditIntent::Replace
        } else {
            PlaylistEditIntent::Append
        };
        self.run_local_playlist_action_batch_with_guard(actions, None, intent)
    }

    pub fn run_delete_playlist_index(&mut self, index: i64) -> Result<bool, PlayerError> {
        let actions = self
            .session
            .runtime_actions_for_local_playlist_delete(index);
        let deletes_active_row = self.session.deletion_requires_replay(index, &actions);
        let intent = if deletes_active_row {
            PlaylistEditIntent::Replay
        } else {
            PlaylistEditIntent::Replace
        };
        self.run_local_playlist_action_batch_with_guard(actions, None, intent)
    }

    pub fn run_replace_playlist(
        &mut self,
        files: Vec<String>,
        selected_index: Option<usize>,
    ) -> Result<bool, PlayerError> {
        let actions = self
            .session
            .runtime_actions_for_local_playlist_replace(files, selected_index);
        self.run_local_playlist_action_batch(actions)
    }

    pub fn run_undo_playlist_change(&mut self) -> Result<bool, PlayerError> {
        let actions = self.session.runtime_actions_for_local_playlist_undo();
        self.run_local_playlist_action_batch(actions)
    }

    pub fn run_shuffle_remaining_playlist(&mut self) -> Result<bool, PlayerError> {
        let actions = self
            .session
            .runtime_actions_for_local_playlist_shuffle_remaining();
        self.run_local_playlist_action_batch(actions)
    }

    pub fn run_shuffle_entire_playlist(&mut self) -> Result<bool, PlayerError> {
        let actions = self
            .session
            .runtime_actions_for_local_playlist_shuffle_entire();
        self.run_local_playlist_action_batch(actions)
    }

    pub fn run_seek_to_position(&mut self, target_position: f64) -> Result<bool, PlayerError> {
        self.run_room_seek(Some((target_position, false)))
    }

    pub fn run_seek_by_offset(&mut self, offset_seconds: f64) -> Result<bool, PlayerError> {
        self.run_room_seek(Some((offset_seconds, true)))
    }

    pub fn run_undo_seek(&mut self) -> Result<bool, PlayerError> {
        self.run_room_seek(None)
    }

    fn run_room_seek(&mut self, request: Option<(f64, bool)>) -> Result<bool, PlayerError> {
        if let Err(error) = self.refresh_player_projection_before_local_transport_intent() {
            self.playback_coordination.clear_local_transport_echo();
            return Err(error);
        }
        let clock = self
            .held_room_position_at(unix_wall_clock_time_seconds())
            .or_else(|| {
                self.session
                    .current_room_playstate()
                    .and_then(|p| p.position)
            })
            .or(self.session.model.playback.local_position)
            .unwrap_or(0.);
        let target = if let Some((value, relative)) = request {
            let pending = self.waiting_command();
            let anchor = pending.map_or(clock, |command| command.seek_anchor(clock));
            let target = if relative { anchor + value } else { value };
            if !target.is_finite() || self.session.redundant_end_seek(target, pending) {
                return Ok(false);
            }
            Some(self.session.room_seek_target(target))
        } else {
            None
        };
        if let Some(result) = self.defer_seek_command(target) {
            return Ok(result);
        }
        self.dispatch_room_seek(target)
    }

    /// Commit a new wire command. A superseding dispatch must invalidate
    /// all earlier correlation even if the player or sink then fails.
    pub(super) fn dispatch_room_seek(&mut self, target: Option<f64>) -> Result<bool, PlayerError> {
        self.playback_coordination.clear_local_transport_echo();
        let _ = self.interrupt_playback_recovery(unix_wall_clock_time_seconds());
        let session_snapshot = self.session.snapshot_local_action_state();
        let history = self.session.last_seek_position_before_manual_seek();
        let origin = self.held_room_position_at(unix_wall_clock_time_seconds());
        let actions = self.session.plan_manual_seek(target, origin);
        let causal_state = self.causal_state_for_local_seek_actions(&actions);
        let sent = !actions.is_empty();
        self.dispatch_local_seek_with_session_rollback(session_snapshot, &actions, causal_state)?;
        self.defer_seek_history(history);
        Ok(sent)
    }

    pub fn run_disconnect(&mut self, now_seconds: f64) -> Result<(), PlayerError> {
        // Disconnect remains authoritative even if the player has already
        // gone away and cannot acknowledge the best-effort rate cleanup.
        let _ = self.interrupt_playback_recovery(now_seconds);
        let session_snapshot = self.session.snapshot_local_action_state();
        let actions = self.session.handle_disconnect(now_seconds);
        self.dispatch_runtime_actions_with_session_rollback_and_pause_cause(
            session_snapshot,
            &actions,
            PlayerCommandCause::TransportRefresh,
        )
    }

    pub fn publish_local_file(
        &mut self,
        file_payload: &Value,
        filename_privacy_mode: PrivacyMode,
        filesize_privacy_mode: PrivacyMode,
    ) -> Result<(), PlayerError> {
        let actions = self.session.runtime_actions_for_local_file_publish(
            file_payload,
            filename_privacy_mode,
            filesize_privacy_mode,
        );
        ClientSession::dispatch_runtime_actions(&actions, &mut self.player, &mut self.control)
    }

    pub fn publish_pending_local_file_update(
        &mut self,
        filename_privacy_mode: PrivacyMode,
        filesize_privacy_mode: PrivacyMode,
    ) -> Result<bool, PlayerError> {
        self.publish_pending_local_file_update_at(
            filename_privacy_mode,
            filesize_privacy_mode,
            unix_wall_clock_time_seconds(),
        )
    }

    /// Publishes one pending file observation using the caller's lifecycle
    /// clock. Runtime owners that use a monotonic clock must call this variant
    /// so startup evidence and later transport/status heartbeats remain in the
    /// same clock domain.
    pub fn publish_pending_local_file_update_at(
        &mut self,
        filename_privacy_mode: PrivacyMode,
        filesize_privacy_mode: PrivacyMode,
        now_seconds: f64,
    ) -> Result<bool, PlayerError> {
        self.drain_player_transport_coordination(now_seconds)?;
        if self
            .playback_coordination
            .ordered_transport_awaits_snapshot()
        {
            return Ok(false);
        }
        let local_file_update = self.pending_ordered_local_file_updates.front().cloned();
        let Some(local_file_update) = local_file_update else {
            return Ok(false);
        };

        let logical_id = logical_media_id_for_local_file_update(&local_file_update);
        let transport_kind = if local_file_update
            .path
            .as_deref()
            .is_some_and(|path| path.contains("://"))
            || local_file_update.name.contains("://")
        {
            MediaTransportKind::NetworkVod
        } else {
            MediaTransportKind::LocalFile
        };
        let file_payload = Self::local_file_update_payload(&local_file_update);
        self.last_local_file_update = Some(local_file_update.clone());
        self.publish_local_file(&file_payload, filename_privacy_mode, filesize_privacy_mode)?;
        // Queue the compatible file announcement before an optional Sorotte
        // start barrier so peers learn the source before their preparation
        // deadline begins.
        self.prepare_playback_media_for_current_file_publication(
            logical_id,
            transport_kind,
            now_seconds,
        )?;
        self.pending_ordered_local_file_updates.acknowledge_front();
        Ok(true)
    }

    pub(crate) fn local_file_update_payload(local_file_update: &LocalFileUpdate) -> Value {
        let mut payload = Map::new();
        payload.insert(
            "name".to_owned(),
            Value::String(local_file_update.name.clone()),
        );
        if let Some(duration_seconds) = local_file_update.duration_seconds {
            payload.insert("duration".to_owned(), Value::from(duration_seconds));
        }
        if let Some(size_bytes) = local_file_update.size_bytes {
            payload.insert("size".to_owned(), Value::from(size_bytes));
        }
        if let Some(path) = local_file_update.path.as_ref() {
            payload.insert("path".to_owned(), Value::String(path.clone()));
        }
        Value::Object(payload)
    }

    fn refresh_player_projection_before_local_transport_intent(
        &mut self,
    ) -> Result<(), PlayerError> {
        // Adjacent user commands must derive their intent from the latest acknowledged
        // player projection, even before the next ordinary runtime tick.
        self.drain_ordered_player_events(unix_wall_clock_time_seconds())
    }

    pub(super) fn causal_state_for_local_seek_actions(
        &mut self,
        actions: &[ClientRuntimeAction],
    ) -> Option<StatePayload> {
        let pending_local_pause_intent = self
            .playback_coordination
            .active_local_pause_state_mutation_intent(&self.session)
            .map(|intent| intent.paused);
        self.session
            .causal_state_for_local_seek_actions(actions, pending_local_pause_intent)
    }
}

pub(super) fn local_file_matches_playlist_target(file: &LocalFileUpdate, target: &str) -> bool {
    if file.name == target || file.path.as_deref() == Some(target) {
        return true;
    }
    if target.contains("://") {
        return false;
    }
    let target_name = std::path::Path::new(target)
        .file_name()
        .and_then(|name| name.to_str());
    target_name.is_some_and(|target_name| {
        target_name == file.name
            || file.path.as_deref().is_some_and(|path| {
                std::path::Path::new(path)
                    .file_name()
                    .and_then(|name| name.to_str())
                    == Some(target_name)
            })
    })
}
