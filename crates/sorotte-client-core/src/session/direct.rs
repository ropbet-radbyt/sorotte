//! For players that follow accepted room state and send explicit controls
//! immediately. Unlike a polled player, samples never imply user intent.
use super::*;
use crate::control::client_effect_player_error;

#[derive(Default)]
pub struct DirectPlayback {
    ping: ClientPingMetrics,
    pending: Option<DirectTransport>,
    last_receipt: Option<TransportReceipt>,
}

struct DirectTransport {
    receipt: TransportReceipt,
    room: Option<String>,
    playlist_epoch: Option<u64>,
    generation: u64,
    followup_pause: Option<bool>,
    followup_seek: Option<(f64, bool)>,
}

impl DirectTransport {
    fn current(&self, session: &ClientSession) -> bool {
        self.room.as_deref() == session.room()
            && self.playlist_epoch == session.current_room_playlist_canonical_epoch()
            && self.generation == session.playlist_playback_reset_generation()
            && session.local_can_control() == Some(true)
    }
}

impl DirectPlayback {
    fn current_intent(&self, session: &ClientSession) -> Option<&DirectTransport> {
        self.pending.as_ref().filter(|pending| {
            pending.current(session)
                && session.current_room_transport_revision() == Some(pending.receipt.base_revision)
        })
    }

    /// Rapid relative gestures build on the last requested seek. An
    /// unconfirmed pause alone does not pin the projected room clock.
    pub fn seek_anchor(&self, session: &ClientSession, projected: f64) -> f64 {
        self.current_intent(session)
            .and_then(|pending| {
                pending
                    .followup_seek
                    .map(|(position, _)| position)
                    .or_else(|| {
                        pending
                            .receipt
                            .is_seek
                            .then_some(pending.receipt.target_position)
                    })
            })
            .unwrap_or(projected)
    }

    pub fn desired_pause(&self, session: &ClientSession) -> Option<bool> {
        self.current_intent(session)
            .map(|pending| pending.followup_pause.unwrap_or(pending.receipt.paused))
            .or_else(|| {
                session
                    .current_room_playstate()
                    .and_then(|state| state.paused)
            })
    }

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
        let acknowledgement = self.pending.as_ref().and_then(|pending| {
            let receipt = pending.receipt;
            if !receipt.matches_counter(&inbound)
                || session.current_room_transport_revision() != Some(receipt.base_revision)
            {
                return None;
            }
            inbound.transport_receipt(session, receipt)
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
            && let Some(pending) = self.pending.take()
            && pending.current(session)
            && acknowledgement.is_some_and(|r| r.admitted(session))
            && (pending.followup_seek.is_some() || pending.followup_pause.is_some())
        {
            let (position, undo) = pending.followup_seek.unwrap_or_else(|| {
                let position = session
                    .current_room_playstate_at(now)
                    .and_then(|p| p.position)
                    .unwrap_or(pending.receipt.target_position);
                (position, false)
            });
            messages.extend(self.transport(
                session,
                position,
                pending.followup_seek.is_some(),
                pending.followup_pause,
                undo,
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
        // Keep one mutation on the wire per revision. A seek and a pause
        // are independent intents. Coalesce the latest of each, then issue
        // them together against the admitted successor of this operation.
        if let Some(pending) = self.pending.as_mut()
            && pending.current(session)
            && session.current_room_transport_revision() == Some(pending.receipt.base_revision)
        {
            if let Some(paused) = pause {
                pending.followup_pause = (paused != pending.receipt.paused).then_some(paused);
            }
            if seek {
                pending.followup_seek = Some((position, undo));
            }
            return messages;
        }
        self.pending = None;
        let previous = session.current_room_playstate().and_then(|p| p.paused);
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
            session.causal_state_for_local_seek_actions(&actions, change)
        } else {
            change.map(|paused| session.local_transport_state(position, paused, false))
        };
        if let Some(state) = state {
            // Each join creates a new direct player. Within that connection
            // apply the same counter reuse guard as the desktop runtime.
            if let Some(receipt) = TransportReceipt::capture(session, &state)
                && !self
                    .last_receipt
                    .is_some_and(|last| receipt.repeats_counter(last))
            {
                self.last_receipt = Some(receipt);
                self.pending = Some(DirectTransport {
                    receipt,
                    room: session.room().map(str::to_owned),
                    playlist_epoch: session.current_room_playlist_canonical_epoch(),
                    generation: session.playlist_playback_reset_generation(),
                    followup_pause: None,
                    followup_seek: None,
                });
            }
            messages.push(ProtocolMessage::state(state));
        }
        messages
    }
}

impl ClientSession {
    /// Removing the current occurrence needs a separate replay only if the
    /// successor has the same label. A changed target already resets on commit.
    pub(crate) fn deletion_requires_replay(
        &self,
        deleted: i64,
        actions: &[ClientRuntimeAction],
    ) -> bool {
        let [
            ClientRuntimeAction::SetPlaylist { files },
            ClientRuntimeAction::SetPlaylistIndex { index },
        ] = actions
        else {
            return false;
        };
        self.current_room_playlist().is_some_and(|playlist| {
            playlist.index == Some(deleted)
                && playlist
                    .files
                    .get(deleted as usize)
                    .is_some_and(|old| files.get(*index as usize) == Some(old))
        })
    }

    /// Both players must send the same transaction. An explicit replay after
    /// removal distinguishes a same-label successor from a simple reorder.
    pub(crate) fn send_compound_playlist_edit(
        &self,
        actions: &[ClientRuntimeAction],
        sink: &mut impl ClientEffectSink,
        reset: bool,
    ) -> Result<Option<i64>, PlayerError> {
        use ClientRuntimeAction::{SetPlaylist, SetPlaylistIndex};
        if !self.playback_barrier_v1_negotiated() && !self.server_readiness_v2_supported() {
            return Ok(None);
        }
        let [SetPlaylist { files }, SetPlaylistIndex { index }] = actions else {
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
                    sink.emit_playlist_index_if_current(*index, expected, epoch, None)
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
