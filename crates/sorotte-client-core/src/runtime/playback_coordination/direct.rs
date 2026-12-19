//! A player with explicit controls never infers a user gesture from an
//! observed pause (including buffering and browser autoplay restrictions).
use super::*;

impl PlayerAdapter for DirectPlayback {
    fn name(&self) -> &'static str {
        "direct"
    }
}

impl ClientRuntime<DirectPlayback, QueuedRuntimeControl> {
    pub fn receive_direct_state(&mut self, state: StatePayload, now: f64) -> Vec<ProtocolMessage> {
        self.player.receive(&mut self.session, state, now)
    }

    pub fn request_direct_transport(
        &mut self,
        position: f64,
        seek: bool,
        pause: Option<bool>,
    ) -> Vec<ProtocolMessage> {
        self.player
            .request(&mut self.session, position, seek, pause)
    }

    pub fn direct_file_publication(&mut self, file: &Value) -> Vec<ProtocolMessage> {
        let actions = self.session.runtime_actions_for_local_file_publish(
            file,
            PrivacyMode::SendRaw,
            PrivacyMode::SendRaw,
        );
        self.session.direct_commands(&actions)
    }

    pub fn direct_playlist_edit(&mut self, files: Vec<String>) -> Vec<ProtocolMessage> {
        let actions = self
            .session
            .runtime_actions_for_local_playlist_replace(files, None);
        self.session.direct_commands(&actions)
    }

    pub fn direct_delete(&mut self, index: i64) -> Vec<ProtocolMessage> {
        let actions = self
            .session
            .runtime_actions_for_local_playlist_delete(index);
        self.session.direct_commands(&actions)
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
