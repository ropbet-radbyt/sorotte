//! For players that follow accepted room state and send explicit controls
//! immediately. Unlike a polled player, samples never imply user intent.
use super::*;
use crate::control::client_effect_player_error;

#[derive(Default)]
pub struct DirectPlayback {
    ping: ClientPingMetrics,
    pending: Option<DirectTransport>,
    last_receipt: Option<TransportReceipt>,
    terminal_revision: Option<u64>,
    pending_file_end: Option<PendingFileEnd>,
    remote_start_phase: Option<sorotte_protocol::PlaybackBarrierPhase>,
}

#[derive(PartialEq, Eq)]
struct PendingFileEnd {
    scope: sorotte_protocol::PlaybackScope,
    generation: u64,
    endpoint_revision: u64,
}

struct DirectTransport {
    receipt: TransportReceipt,
    // Visible to a queued Undo, committed to session history only on admission.
    seek_origin: Option<f64>,
    room: Option<String>,
    playlist_epoch: Option<u64>,
    generation: u64,
    followup_pause: Option<bool>,
    followup_seek: Option<f64>,
    // A queued edit has not changed the room. Undo restores the previous
    // queued target, or removes the edit if the first request suffices.
    previous_followup_seek: Option<f64>,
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
        let Some(pending) = self.current_intent(session) else {
            return projected;
        };
        if let Some(position) = pending.followup_seek {
            position
        } else if pending.receipt.is_seek {
            pending.receipt.target_position
        } else {
            projected
        }
    }

    /// Compare the intent in room time before a newly shorter copy can
    /// clamp a forward skip into a rewind. Preserve the normal pending-seek
    /// anchor for successive relative commands.
    pub fn room_seek_target(
        &self,
        session: &ClientSession,
        clock: f64,
        position: f64,
        relative: bool,
    ) -> f64 {
        let target = if relative {
            self.seek_anchor(session, clock) + position
        } else {
            position
        };
        if self.confirmed_end(session) && target >= clock {
            return clock;
        }
        session.room_seek_target(target)
    }

    fn desired_pause(&self, session: &ClientSession) -> Option<bool> {
        self.current_intent(session)
            .map(|pending| pending.followup_pause.unwrap_or(pending.receipt.paused))
            .or_else(|| {
                session
                    .current_room_playstate()
                    .and_then(|state| state.paused)
            })
    }

    fn confirmed_end(&self, session: &ClientSession) -> bool {
        self.terminal_revision.is_some()
            && self.terminal_revision == session.current_room_transport_revision()
    }

    /// A decoder can supply replay evidence on older servers. A remote
    /// at an unconfirmed file boundary must ask for an explicit seek.
    pub(crate) fn request_pause(
        &mut self,
        session: &mut ClientSession,
        paused: Option<bool>,
        local_end: Option<f64>,
        clock: f64,
    ) -> Option<Vec<ProtocolMessage>> {
        let previous = self.desired_pause(session);
        let pause = paused.or_else(|| previous.map(|value| !value));
        let resume = previous == Some(true)
            && pause == Some(false)
            && self.current_intent(session).is_none();
        let file_only = session
            .current_room_playlist()
            .is_none_or(|list| list.files.is_empty());
        let supported = session.server_capabilities().is_some_and(|caps| {
            if file_only {
                caps.file_completion
            } else {
                caps.playlist_completion
            }
        });
        let legacy_replay = resume
            && !supported
            && local_end.is_some_and(|end| {
                end > 0. && clock >= end && session.duration_can_complete_selection(end)
            });
        if file_only && resume && !legacy_replay && !self.confirmed_end(session) {
            let boundary = session.selection_end_position(0.);
            if boundary > 0. && clock >= boundary {
                return None;
            }
        }
        let position = if legacy_replay { 0. } else { clock };
        Some(self.request(session, position, legacy_replay, pause, clock))
    }

    pub fn barrier_phase(
        &self,
        session: &ClientSession,
    ) -> Option<sorotte_protocol::PlaybackBarrierPhase> {
        self.remote_start_phase
            .or_else(|| session.playback_barrier_status().map(|s| s.phase))
    }

    pub fn forward_delay_seconds(&self) -> f64 {
        self.ping.forward_delay_seconds().clamp(0.0, 1.0)
    }

    /// One report per playing clock and observed endpoint. A competing
    /// seek can reach EOF without ever moving the decoder off its last
    /// frame. The old report cannot settle that new clock.
    pub(crate) fn begin_file_completion(
        &mut self,
        session: &ClientSession,
        scope: &sorotte_protocol::PlaybackScope,
    ) -> bool {
        let boundary = PendingFileEnd {
            scope: scope.clone(),
            generation: session.playlist_playback_reset_generation(),
            endpoint_revision: session.model.room.file_endpoint_revision,
        };
        if self.current_intent(session).is_some()
            || session.current_room_playstate().and_then(|p| p.paused) != Some(false)
            || self.pending_file_end.as_ref() == Some(&boundary)
        {
            return false;
        }
        self.pending_file_end = Some(boundary);
        true
    }

    /// A forced correction goes only to the sender. Earlier servers
    /// acknowledge rejected seeks with a null target and no rejection flag.
    pub fn transport_rejected(&self, state: &StatePayload) -> bool {
        let Some(sample) = &state.playstate else {
            return false;
        };
        if sample
            .extra
            .get(sorotte_protocol::SOROTTE_TRANSPORT_REJECTED)
            == Some(&Value::Bool(true))
        {
            return true;
        }
        let counter = state.ignoring_on_the_fly.as_ref().and_then(|i| i.client);
        self.pending.as_ref().is_some_and(|pending| {
            pending.receipt.is_seek
                && counter == Some(pending.receipt.client_counter)
                && sample.extra.get(sorotte_protocol::SOROTTE_ACCEPTED_SEEK) == Some(&Value::Null)
        })
    }

    pub fn receive(
        &mut self,
        session: &mut ClientSession,
        state: StatePayload,
        now: f64,
    ) -> Vec<ProtocolMessage> {
        let before = session.current_room_playstate_receipt_sequence();
        let terminal = state.playstate.as_ref().is_some_and(|p| {
            p.paused == Some(true)
                && p.extra
                    .get(sorotte_protocol::SOROTTE_PLAYLIST_ENDED)
                    .and_then(Value::as_bool)
                    == Some(true)
        });
        let remote_start_phase = state.playstate.as_ref().and_then(|p| {
            if p.paused != Some(true) {
                return None;
            }
            if p.extra.get(sorotte_protocol::SOROTTE_PREPARING) == Some(&Value::Bool(true)) {
                return Some(sorotte_protocol::PlaybackBarrierPhase::Preparing);
            }
            (p.extra.get(sorotte_protocol::SOROTTE_AWAITING_DECISION) == Some(&Value::Bool(true)))
                .then_some(sorotte_protocol::PlaybackBarrierPhase::AwaitingDecision)
        });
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
        if session.current_room_playstate_receipt_sequence() != before {
            self.remote_start_phase = remote_start_phase;
            self.terminal_revision = if terminal {
                session.current_room_transport_revision()
            } else {
                None
            };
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
            && let Some(pending) = self.pending.take()
            && pending.current(session)
            && acknowledgement.is_some_and(|r| r.admitted(session))
        {
            if let Some(position) = pending.seek_origin {
                session.record_seek_origin(position);
            }
            if pending.followup_seek.is_none() && pending.followup_pause.is_none() {
                return messages;
            }
            let clock = session
                .current_room_playstate_at(now)
                .and_then(|p| p.position)
                .unwrap_or(pending.receipt.target_position);
            let mut followup = self.request(
                session,
                pending.followup_seek.unwrap_or(clock),
                pending.followup_seek.is_some(),
                pending.followup_pause,
                pending.previous_followup_seek.unwrap_or(clock),
            );
            if let Some(scope) = session.playback_scope() {
                for message in &mut followup {
                    if let ProtocolMessage::State(state) = message
                        && let Some(sample) = &mut state.state.playstate
                    {
                        sample.extra.insert(
                            sorotte_protocol::SOROTTE_QUEUED_TRANSPORT.into(),
                            serde_json::json!(scope),
                        );
                    }
                }
            }
            messages.extend(followup);
        }
        messages
    }

    /// None means unavailable. An empty batch means the undo is queued
    /// behind an in-flight transport. Freeze its target now so subsequent
    /// relative controls build on the same position as an immediate undo.
    pub fn undo_seek(
        &mut self,
        session: &mut ClientSession,
        clock: f64,
    ) -> Option<Vec<ProtocolMessage>> {
        if !session.is_active() || session.local_can_control() != Some(true) {
            return None;
        }
        if let Some(pending) = self.pending.as_mut()
            && pending.current(session)
            && session.current_room_transport_revision() == Some(pending.receipt.base_revision)
            && pending.followup_seek.is_some()
        {
            pending.followup_seek = pending.previous_followup_seek.take();
            return Some(Vec::new());
        }
        let position = self
            .current_intent(session)
            .and_then(|p| p.seek_origin)
            .or_else(|| session.last_manual_seek_origin())?;
        Some(self.request(session, position, true, None, clock))
    }

    /// A plain seek carries no pause mutation. Replay explicitly requests
    /// both a position and Play, subject to the ordinary readiness policy.
    pub fn request(
        &mut self,
        session: &mut ClientSession,
        position: f64,
        seek: bool,
        pause: Option<bool>,
        clock: f64,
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
                pending.previous_followup_seek = pending.followup_seek.replace(position);
            }
            return messages;
        }
        self.pending = None;
        let state = session.current_room_playstate();
        let previous = state.and_then(|p| p.paused);
        // Use the accepted endpoint, never the duration of an alternate
        // copy. A clamped skip must not replace replay or seek undo history.
        let ended = previous == Some(true) && self.confirmed_end(session);
        if ended
            && seek
            && pause.is_none()
            && state
                .and_then(|p| p.position)
                .is_some_and(|end| position >= end)
        {
            return messages;
        }
        let replay = ended && !seek && pause == Some(false);
        let position = if replay { 0. } else { position };
        let change = pause.filter(|&value| Some(value) != previous);
        // Stay paused answers Ask Controller through the same readiness
        // intent as Pause. No artificial play/pause edge is needed.
        let answer = pause == Some(true)
            && previous == pause
            && self.barrier_phase(session)
                == Some(sorotte_protocol::PlaybackBarrierPhase::AwaitingDecision);
        if let Some(paused) = change.or(answer.then_some(true)) {
            let actions = session.runtime_actions_for_local_pause_set(paused);
            messages.extend(session.direct_commands(&actions));
            if session.local_paused() != Some(paused) {
                return messages;
            }
        }
        if session.local_can_control() != Some(true) {
            return messages;
        }
        let state = if seek || replay {
            let actions = session.stage_manual_seek(position);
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
                    seek_origin: receipt.is_seek.then_some(clock),
                    receipt,
                    room: session.room().map(str::to_owned),
                    playlist_epoch: session.current_room_playlist_canonical_epoch(),
                    generation: session.playlist_playback_reset_generation(),
                    followup_pause: None,
                    followup_seek: None,
                    previous_followup_seek: None,
                });
            } else if (seek || replay) && session.current_room_transport_revision().is_none() {
                // Legacy servers have no admission receipts.
                session.record_seek_origin(clock);
            }
            messages.push(ProtocolMessage::state(state));
        }
        messages
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlaylistEditIntent {
    Replace,
    Append,
    Replay,
}

impl ClientSession {
    /// Removing the current occurrence needs a separate replay only if the
    /// successor has the same label. A changed target already resets on commit.
    pub(crate) fn deletion_requires_replay(
        &self,
        deleted: i64,
        actions: &[ClientRuntimeAction],
    ) -> bool {
        use ClientRuntimeAction::{SetPlaylist, SetPlaylistIndex};
        let [SetPlaylist { files }, SetPlaylistIndex { index }] = actions else {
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

    /// Use the same pre-edit snapshot for native and direct players, before
    /// native optimistic state or any intervening echo can change the index.
    pub(crate) fn send_playlist_edit(
        &self,
        actions: &[ClientRuntimeAction],
        sink: &mut impl ClientEffectSink,
        intent: PlaylistEditIntent,
    ) -> Result<bool, PlayerError> {
        let reset = intent == PlaylistEditIntent::Replay;
        use ClientRuntimeAction::{SetPlaylist, SetPlaylistIndex};
        let (files, index) = match actions {
            [SetPlaylist { files }] => (files, None),
            [SetPlaylist { files }, SetPlaylistIndex { index }] => (files, Some(*index)),
            _ => return Ok(false),
        };
        let base = self
            .server_capabilities()
            .filter(|caps| caps.playlist_edit_base)
            .map(|_| {
                // Before the first snapshot, only a pristine room can match.
                let epoch = self
                    .current_room_playlist_canonical_epoch()
                    .unwrap_or_default();
                let current = self.current_room_playlist();
                let append_from = current
                    .filter(|list| {
                        intent == PlaylistEditIntent::Append
                            && index.is_none()
                            && !list.files.is_empty()
                            && files.len() > list.files.len()
                            && files.starts_with(&list.files)
                    })
                    .map(|list| list.files.len());
                sorotte_protocol::PlaylistEditBase {
                    epoch,
                    index: current.and_then(|list| list.index),
                    replay: reset,
                    append_from,
                }
            });
        if base.is_none()
            && (index.is_none()
                || (!self.playback_barrier_v1_negotiated()
                    && !self.server_readiness_v2_supported()))
        {
            return Ok(false);
        }
        sink.emit_playlist_edit(files.clone(), index, base)
            .map_err(client_effect_player_error)?;
        if reset
            && base.is_none()
            && let Some(index) = index
        {
            // Older lifecycle-aware servers need a standalone replay.
            sink.emit(ClientEffect::SetPlaylistIndex(index))
                .map_err(client_effect_player_error)?;
        }
        Ok(true)
    }

    /// A direct player follows the accepted room state, so dispatch only the
    /// wire effects. Keep the entire batch, including List after SetFile.
    pub fn direct_commands(&self, actions: &[ClientRuntimeAction]) -> Vec<ProtocolMessage> {
        self.direct_commands_with_intent(actions, PlaylistEditIntent::Replace)
    }

    pub(crate) fn direct_commands_with_intent(
        &self,
        actions: &[ClientRuntimeAction],
        intent: PlaylistEditIntent,
    ) -> Vec<ProtocolMessage> {
        use ClientRuntimeAction as Action;
        let mut sink = QueuedRuntimeControl::default();
        match self.send_playlist_edit(actions, &mut sink, intent) {
            Err(_) => return Vec::new(),
            Ok(true) => {}
            Ok(false) => {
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
