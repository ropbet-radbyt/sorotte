//! Classify explicit transport gestures against the pending room command.
//! The physical player may still describe an earlier frame, particularly
//! during a replay. Player observations never create queued gestures.
use super::*;
use crate::session::PendingTransport;

impl RuntimePlaybackCoordination {
    fn commands_authorized(&self, session: &ClientSession) -> bool {
        !session
            .room()
            .is_some_and(ClientSession::is_controlled_room_name)
            || self.current_connection_local_control_is_authorized(session)
    }

    /// A clock update can leave the original request outstanding. Only
    /// consume the follow-up once its receipt has actually been admitted.
    pub(crate) fn take_admitted_commands(
        &mut self,
        session: &ClientSession,
        candidate: Option<local_seek::LocalTransportEchoCandidate>,
    ) -> Option<PendingTransport> {
        if self.finish_local_transport_echo(session, candidate) {
            self.pending_commands.take()
        } else {
            None
        }
    }

    fn waiting_commands(&self, session: &ClientSession) -> Option<&PendingTransport> {
        let echo = self.pending_local_transport_echo.as_ref()?;
        self.pending_commands.as_ref().filter(|commands| {
            commands.waiting(session)
                && self.local_transport_scope_matches(echo, session)
                && self.commands_authorized(session)
                // An interim correction may reset the wire counter while
                // readiness is retrying. Only the final matching receipt
                // can actually dispatch a follow-up.
                && (session.client_ignoring_on_the_fly() == commands.receipt.client_counter
                    || (session.client_ignoring_on_the_fly() == 0
                        && session.pending_readiness_intent().is_some()))
        })
    }
}

impl<P: PlayerAdapter, C: ClientEffectSink> ClientRuntime<P, C> {
    fn waiting_command(&self) -> Option<&PendingTransport> {
        if !self.control.reconciles_transport_receipts() {
            return None;
        }
        self.playback_coordination.waiting_commands(&self.session)
    }

    pub(crate) fn waiting_for_transport_receipt(&self, revision: Option<u64>) -> bool {
        self.waiting_command().is_some_and(|pending| {
            (pending.receipt.is_seek || self.session.pending_readiness_intent().is_some())
                && revision == Some(pending.receipt.base_revision)
        })
    }

    pub(crate) fn defer_seek_history(&mut self, previous: Option<f64>) {
        if self.waiting_command().is_some()
            && let Some(commands) = &mut self.playback_coordination.pending_commands
        {
            commands.seek_origin = self.session.last_seek_position_before_manual_seek();
            self.session
                .model
                .playlist
                .last_seek_position_before_manual_seek = previous;
        }
    }

    pub(crate) fn seek_command_anchor(&self, clock: f64) -> f64 {
        self.waiting_command()
            .map_or(clock, |pending| pending.seek_anchor(clock))
    }

    pub(crate) fn pending_command_pause(&mut self) -> Option<bool> {
        let owner = &self.playback_coordination;
        if let Some(pending) = self.waiting_command() {
            return pending
                .followup_pause
                .or_else(|| owner.active_local_pause_intent(&self.session))
                .or_else(|| Some(pending.desired_pause()));
        }
        // The accepted position can still be on its way to the decoder.
        // At that boundary the old frame is no more authoritative than it
        // was before the receipt arrived.
        if self
            .playback_coordination
            .local_seek_correction_is_current(&self.session)
            || self.holding_first_frame(unix_wall_clock_time_seconds())
        {
            if let Some(intent) = self
                .playback_coordination
                .active_local_pause_intent(&self.session)
            {
                return Some(intent);
            }
            return self
                .session
                .current_room_playstate()
                .and_then(|state| state.paused);
        }
        None
    }

    pub(crate) fn defer_pause_command(&mut self, paused: bool) -> bool {
        let Some(pending) = self.waiting_command() else {
            return false;
        };
        // A pre-applied native gesture can use the immediate local overlay.
        // Defer the readiness action too if it would overtake an outstanding
        // command, or if the physical rewind is still waiting on the room.
        let server_first = self
            .playback_coordination
            .pending_local_transport_echo
            .as_ref()
            .is_some_and(|echo| echo.receipt.is_seek && !echo.position_already_applied);
        if !server_first
            && pending.followup_seek.is_none()
            && pending.followup_pause.is_none()
            && !self.session.server_readiness_v2_supported()
        {
            return false;
        }
        if let Some(commands) = self.playback_coordination.pending_commands.as_mut() {
            commands.queue(None, Some(paused));
        }
        true
    }

    pub(crate) fn defer_seek_command(&mut self, target: Option<f64>) -> Option<bool> {
        self.waiting_command()?;
        let pending = self.playback_coordination.pending_commands.as_mut()?;
        let position = match target {
            Some(position) => position,
            None if pending.undo_queued_seek() => return Some(true),
            None => {
                let Some(origin) = pending
                    .seek_origin
                    .or_else(|| self.session.last_seek_position_before_manual_seek())
                else {
                    return Some(false);
                };
                origin
            }
        };
        pending.queue(Some(position), None);
        Some(true)
    }
}

impl<P: PlayerAdapter> ClientRuntime<P, QueuedRuntimeControl> {
    pub(crate) fn apply_transport_followup(&mut self, commands: PendingTransport, now: f64) {
        if !self
            .playback_coordination
            .commands_authorized(&self.session)
            || self.readiness_gate_holds_current_playback()
            || self.session.has_pending_playlist_index_reset_intent()
        {
            return;
        }
        let Some(next) = commands.admit(&mut self.session, now) else {
            return;
        };
        let Some(paused) = self.session.current_room_playstate().and_then(|s| s.paused) else {
            return;
        };
        if let Some(requested) = next.pause {
            // Re-enter ordinary permission, readiness and buffering checks
            // only after the preceding command was admitted.
            if let Err(error) = self.run_set_paused(requested) {
                self.pending_state_sync_player_error = Some(error);
                return;
            }
        }
        let intent = self
            .playback_coordination
            .active_local_pause_state_mutation_intent(&self.session)
            .map(|intent| intent.paused);
        if next.seek.is_none() && intent.is_none() {
            return;
        }
        let seek = next.seek;
        let mut state = self.session.local_transport_state(
            seek.unwrap_or(next.clock),
            intent.unwrap_or(paused),
            seek.is_some(),
        );
        self.session.scope_queued_transport(&mut state);
        if self
            .control
            .queue_connection_scoped_causal_state(state.clone())
        {
            self.playback_coordination
                .record_emitted_local_transport(&self.session, &state, false);
            if let Some(pending) = self.playback_coordination.pending_commands.as_mut() {
                pending.seek_origin = seek.map(|_| next.seek_origin);
            }
        }
    }
}
