//! A player with explicit controls never infers a user gesture from an
//! observed pause (including buffering and browser autoplay restrictions).
use super::*;

impl PlayerAdapter for DirectPlayback {
    fn name(&self) -> &'static str {
        "direct"
    }
}

impl ClientRuntime<DirectPlayback, QueuedRuntimeControl> {
    pub fn begin_direct_room_switch(&mut self, room: String) {
        self.session
            .model
            .controller
            .set_room_switch_target(Some(room));
        self.retire_direct_player();
    }

    pub fn retire_direct_player(&mut self) {
        let _ = self.retire_playback_media();
        self.drain_direct_messages();
        self.player = DirectPlayback::default();
    }

    pub fn receive_direct_state(&mut self, state: StatePayload, now: f64) -> Vec<ProtocolMessage> {
        self.player.receive(&mut self.session, state, now)
    }

    pub fn request_direct_transport(
        &mut self,
        position: f64,
        seek: bool,
        pause: Option<bool>,
        clock: f64,
    ) -> Vec<ProtocolMessage> {
        self.player
            .request(&mut self.session, position, seek, pause, clock)
    }

    /// Only an observed natural end can supply this proof. On older
    /// servers use the normal readiness and pause path.
    pub fn request_direct_file_completion(&mut self, end: f64) -> Vec<ProtocolMessage> {
        if !self
            .session
            .server_capabilities()
            .is_some_and(|caps| caps.file_completion)
        {
            let messages = self.request_direct_transport(end, false, Some(true), end);
            if !messages.is_empty() {
                self.session.record_submitted_end(end);
            }
            return messages;
        }
        let Some(scope) = self.session.playback_scope() else {
            return Vec::new();
        };
        if !self.player.begin_file_completion(&self.session, &scope) {
            return Vec::new();
        }
        let mut state = self.session.terminal_playstate(end);
        state.extra.insert(
            sorotte_protocol::SOROTTE_FILE_COMPLETION.into(),
            serde_json::json!(scope),
        );
        vec![ProtocolMessage::state(
            StatePayload::new().with_playstate(state),
        )]
    }

    /// None means playback is parked at an unconfirmed file endpoint.
    pub fn request_direct_pause(
        &mut self,
        paused: Option<bool>,
        local_end: Option<f64>,
        clock: f64,
    ) -> Option<Vec<ProtocolMessage>> {
        self.player
            .request_pause(&mut self.session, paused, local_end, clock)
    }

    pub fn direct_shuffle(&mut self, all: bool) -> Vec<ProtocolMessage> {
        let actions = if all {
            self.session
                .runtime_actions_for_local_playlist_shuffle_entire()
        } else {
            self.session
                .runtime_actions_for_local_playlist_shuffle_remaining()
        };
        self.session.direct_commands(&actions)
    }

    pub fn direct_autoplay_tick(&mut self, now: f64) -> Vec<ProtocolMessage> {
        let supported = self.session.server_readiness_supported();
        let control = self.session.local_can_control() == Some(true);
        self.update_autoplay_check(supported, control, false, false);
        let actions = self
            .session
            .autoplay_countdown_tick(supported, control, false, false);
        if matches!(actions.as_slice(), [ClientRuntimeAction::SetPaused(false)]) {
            let position = self
                .session
                .current_room_playstate_at(now)
                .and_then(|s| s.position)
                .unwrap_or(0.);
            return self.request_direct_transport(position, false, Some(false), position);
        }
        Vec::new()
    }

    pub fn direct_undo_seek(&mut self, clock: f64) -> Option<Vec<ProtocolMessage>> {
        self.player.undo_seek(&mut self.session, clock)
    }

    pub fn direct_file_publication(&mut self, file: &Value) -> Vec<ProtocolMessage> {
        self.direct_file_publication_with_privacy(file, PrivacyMode::SendRaw, PrivacyMode::SendRaw)
    }

    /// Direct adapters apply the resulting physical seek on their next
    /// reconciliation. No transport command goes to the room.
    pub fn set_direct_offset(&mut self, seconds: f64) {
        if seconds.is_finite() && self.local_playback_offset_seconds() != seconds {
            self.invalidate_pending_natural_playback_completion();
            self.commit_local_offset(seconds, None);
        }
    }

    pub fn direct_file_publication_with_privacy(
        &mut self,
        file: &Value,
        name: PrivacyMode,
        size: PrivacyMode,
    ) -> Vec<ProtocolMessage> {
        let actions = self
            .session
            .runtime_actions_for_local_file_publish(file, name, size);
        self.session.direct_commands(&actions)
    }

    pub fn direct_playlist_edit(&mut self, files: Vec<String>) -> Vec<ProtocolMessage> {
        let actions = self
            .session
            .runtime_actions_for_local_playlist_replace(files, None);
        self.session.direct_commands(&actions)
    }

    pub fn direct_playlist_append(&mut self, files: Vec<String>) -> Vec<ProtocolMessage> {
        let actions = self
            .session
            .runtime_actions_for_local_playlist_replace(files, None);
        self.session
            .direct_commands_with_intent(&actions, PlaylistEditIntent::Append)
    }

    pub fn direct_delete(&mut self, index: i64) -> Vec<ProtocolMessage> {
        let actions = self
            .session
            .runtime_actions_for_local_playlist_delete(index);
        let reset = self.session.deletion_requires_replay(index, &actions);
        let intent = if reset {
            PlaylistEditIntent::Replay
        } else {
            PlaylistEditIntent::Replace
        };
        self.session.direct_commands_with_intent(&actions, intent)
    }

    pub fn direct_undo(&mut self) -> Vec<ProtocolMessage> {
        let actions = self.session.runtime_actions_for_local_playlist_undo();
        self.session.direct_commands(&actions)
    }

    pub fn reconcile_direct_player(
        &mut self,
        now: f64,
        target: f64,
        force: bool,
    ) -> Vec<PlaybackCoordinatorAction> {
        let actions = self.playback_coordination.project_room_target(
            &self.session,
            now,
            true,
            Some((target, force)),
            None,
        );
        let _ = self.report_playback_barrier_observations(&actions);
        self.apply_external_coordinator_control_actions(&actions);
        actions
    }

    pub fn observe_direct_player(
        &mut self,
        update: PlayerTransportTelemetryUpdate,
        now: f64,
    ) -> Vec<PlaybackCoordinatorAction> {
        let mut actions = self.playback_coordination.observe_transport(update, now);
        self.playback_coordination
            .fence_playlist_predecessor_actions(&self.session, &mut actions);
        let _ = self.report_technical_readiness();
        let _ = self.report_playback_barrier_observations(&actions);
        self.apply_external_coordinator_control_actions(&actions);
        let _ = self.emit_participant_status_transition(now);
        actions
    }

    pub fn drain_direct_messages(&mut self) -> Vec<ProtocolMessage> {
        let mut messages = Vec::new();
        while let Ok(Some(line)) = self.pending_protocol_line() {
            let Some(message) = self.acknowledge_protocol_line(line.lease()) else {
                break;
            };
            messages.push(message);
        }
        messages
    }
}
