//! For players that follow accepted room state and send explicit controls
//! immediately. Unlike a polled player, samples never imply user intent.
use super::*;
use crate::control::client_effect_player_error;

#[derive(Default)]
pub struct DirectPlayback {
    ping: ClientPingMetrics,
    pending_pause: Option<bool>,
    pending_seek: Option<DirectSeek>,
    last_receipt: Option<TransportReceipt>,
}

struct DirectSeek {
    receipt: TransportReceipt,
    playlist_epoch: Option<u64>,
    followup_pause: Option<bool>,
}

impl DirectPlayback {
    pub fn forward_delay_seconds(&self) -> f64 {
        self.ping.forward_delay_seconds().clamp(0.0, 1.0)
    }

    pub fn receive(
        &mut self,
        session: &mut ClientSession,
        state: StatePayload,
        now: f64,
    ) -> Vec<ProtocolMessage> {
        let inbound = normalize_client_state_payload(state);
        let ping_requested = inbound.ping.is_some();
        let matching_seek = self.pending_seek.as_ref().is_some_and(|seek| {
            seek.receipt.matches_counter(&inbound)
                && session.current_room_transport_revision() == Some(seek.receipt.base_revision)
        });
        self.ping.observe_normalized_inbound_state_at(&inbound, now);
        // Apply a state exactly once. The same reconciliation as a desktop
        // player without a fresh sample handles stale revisions and counters.
        let mut reply = session.reconcile_ping_only_state_response(
            inbound,
            now,
            self.ping.client_rtt_seconds(),
            now,
        );
        if session.client_ignoring_on_the_fly() == 0 {
            self.pending_pause = None;
        }
        if !ping_requested {
            reply.ping = None;
        }
        let mut messages = Vec::new();
        if ping_requested || reply.ignoring_on_the_fly.is_some() {
            messages.push(ProtocolMessage::state(reply));
        }
        // Acknowledge the server before sending the follow-up to avoid
        // racing the server's in-flight correction guard.
        if session.client_ignoring_on_the_fly() == 0
            && let Some(seek) = self.pending_seek.take()
            && let Some(paused) = seek.followup_pause
            && matching_seek
            && seek.receipt.admitted(session)
            && seek.playlist_epoch == session.current_room_playlist_canonical_epoch()
            && session.local_can_control() == Some(true)
        {
            messages.extend(self.request(
                session,
                seek.receipt.target_position,
                false,
                Some(paused),
            ));
        }
        messages
    }

    /// A plain seek carries no pause mutation. Replay explicitly requests
    /// both a position and Play, subject to the ordinary readiness policy.
    pub fn request(
        &mut self,
        session: &mut ClientSession,
        position: f64,
        seek: bool,
        pause: Option<bool>,
    ) -> Vec<ProtocolMessage> {
        self.transport(session, position, seek, pause, false)
    }

    pub fn undo_seek(&mut self, session: &mut ClientSession) -> Vec<ProtocolMessage> {
        self.transport(session, 0., true, None, true)
    }

    fn transport(
        &mut self,
        session: &mut ClientSession,
        position: f64,
        seek: bool,
        pause: Option<bool>,
        undo: bool,
    ) -> Vec<ProtocolMessage> {
        let mut messages = Vec::new();
        let Some(position) = session.normalized_local_seek_target(position) else {
            return messages;
        };
        if !session.is_active() {
            return messages;
        }
        // Sending Play immediately after Seek would put the old revision
        // on both messages. Retain only the newest requested pause state.
        if !seek && let Some(pending) = self.pending_seek.as_mut() {
            pending.followup_pause = pause.filter(|&p| p != pending.receipt.paused);
            return messages;
        }
        let previous = self
            .pending_pause
            .or_else(|| session.current_room_playstate().and_then(|p| p.paused));
        let change = pause.filter(|&value| Some(value) != previous);
        if let Some(paused) = change {
            let actions = session.runtime_actions_for_local_pause_set(paused);
            messages.extend(session.direct_commands(&actions));
            if session.local_paused() != Some(paused) {
                return messages;
            }
        }
        if session.local_can_control() != Some(true) {
            return messages;
        }
        let state = if seek {
            let actions = if undo {
                session.runtime_actions_for_local_seek_undo()
            } else {
                session.runtime_actions_for_local_seek(position)
            };
            session.causal_state_for_local_seek_actions(&actions, change.or(self.pending_pause))
        } else {
            change.map(|paused| session.local_transport_state(position, paused, false))
        };
        if let Some(state) = state {
            self.pending_pause = change.or(self.pending_pause);
            // Each join creates a new direct player. Within that connection
            // apply the same counter reuse guard as the desktop runtime.
            self.pending_seek = None;
            if let Some(receipt) = TransportReceipt::capture(session, &state)
                && !self
                    .last_receipt
                    .is_some_and(|last| receipt.repeats_counter(last))
            {
                self.last_receipt = Some(receipt);
                if receipt.is_seek {
                    self.pending_seek = Some(DirectSeek {
                        receipt,
                        playlist_epoch: session.current_room_playlist_canonical_epoch(),
                        followup_pause: None,
                    });
                }
            }
            messages.push(ProtocolMessage::state(state));
        }
        messages
    }
}

impl ClientSession {
    /// Both players must send the same transaction. An explicit replay after
    /// removal distinguishes a same-label successor from a simple reorder.
    pub(crate) fn send_compound_playlist_edit(
        &self,
        actions: &[ClientRuntimeAction],
        sink: &mut impl ClientEffectSink,
        reset: bool,
    ) -> Result<Option<i64>, PlayerError> {
        use ClientRuntimeAction as Action;
        if !self.playback_barrier_v1_negotiated() && !self.server_readiness_v2_supported() {
            return Ok(None);
        }
        let [
            Action::SetPlaylist { files },
            Action::SetPlaylistIndex { index },
        ] = actions
        else {
            return Ok(None);
        };
        sink.emit_playlist_edit(files.clone(), *index)
            .map_err(client_effect_player_error)?;
        if reset {
            sink.emit(ClientEffect::SetPlaylistIndex(*index))
                .map_err(client_effect_player_error)?;
        }
        Ok(Some(*index))
    }

    /// A direct player follows the accepted room state, so dispatch only the
    /// wire effects. Keep the entire batch, including List after SetFile.
    pub fn direct_commands(&self, actions: &[ClientRuntimeAction]) -> Vec<ProtocolMessage> {
        self.direct_commands_with_reset(actions, false)
    }

    pub(crate) fn direct_commands_with_reset(
        &self,
        actions: &[ClientRuntimeAction],
        reset: bool,
    ) -> Vec<ProtocolMessage> {
        use ClientRuntimeAction as Action;
        let mut sink = QueuedRuntimeControl::default();
        match self.send_compound_playlist_edit(actions, &mut sink, reset) {
            Err(_) => return Vec::new(),
            Ok(Some(_)) => {}
            Ok(None) => {
                let expected = self.current_room_playlist().and_then(|p| p.index);
                let epoch = self.current_room_playlist_canonical_epoch();
                let result = if let [Action::SetPlaylistIndex { index }] = actions
                    && let Some((expected, epoch)) = expected.zip(epoch)
                {
                    sink.emit_playlist_index_if_current(*index, expected, epoch)
                        .map_err(client_effect_player_error)
                } else {
                    Self::dispatch_with_player(actions, |_| Ok(()), &mut sink)
                };
                if result.is_err() {
                    return Vec::new();
                }
            }
        }
        sink.outbound_messages().iter().cloned().collect()
    }
}
