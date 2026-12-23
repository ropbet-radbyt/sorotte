//! A newer local Play/Pause can outlive the acknowledgement of its earlier
//! Seek or Play/Pause. The emitted command supplies correlation, consumed once;
//! only an actually admitted canonical revision may rebase that newer intent.
use super::*;
use crate::session::TransportReceipt;

impl RuntimePlaybackCoordination {
    pub(super) fn clear_unacknowledged_local_seek(&mut self) {
        self.unacknowledged_local_seek = None;
        self.unacknowledged_local_seek_position_confirmed = false;
        self.unacknowledged_local_seek_position = None;
    }

    /// A superseding operation cannot reuse an older command's acknowledgement,
    /// even when refreshing or dispatching the newer command fails.
    pub(crate) fn clear_local_transport_echo(&mut self) {
        self.retire_local_transport_echo();
        self.clear_unacknowledged_local_seek();
        self.local_seek_to_apply = None;
    }

    fn retire_local_transport_echo(&mut self) {
        self.pending_local_transport_echo = None;
        self.pending_commands = None;
        if let Some(intent) = self.pending_local_pause_intent.as_mut() {
            intent.preceding_local_transport = None;
        }
    }

    pub(super) fn local_seek_correction_is_current(&mut self, session: &ClientSession) -> bool {
        let current = self
            .local_seek_to_apply
            .as_ref()
            .is_some_and(|(seek, revision)| {
                self.local_transport_scope_matches(seek, session)
                    && session.current_room_transport_revision() == Some(*revision)
            });
        if !current {
            self.local_seek_to_apply = None;
        }
        current
    }

    /// A preceding room update may retire Play/Pause rebase authority before
    /// the seek's own reply arrives. Retain its correction identity separately;
    /// it can reconcile room truth but can never rebase a newer user command.
    pub(crate) fn capture_local_seek_correction(
        &mut self,
        session: &ClientSession,
        inbound: &ClientStateUpdate,
    ) -> Option<LocalSeekCorrectionCandidate> {
        let seek = self.unacknowledged_local_seek.as_ref()?;
        if !self.local_transport_scope_matches(seek, session) {
            self.clear_unacknowledged_local_seek();
            return None;
        }
        if inbound
            .ignoring_on_the_fly
            .as_ref()
            .and_then(|ignore| ignore.client)
            != Some(seek.receipt.client_counter)
        {
            return None;
        }
        let playstate = inbound.playstate.as_ref()?;
        let revision = playstate.transport_revision?;
        let position = playstate.position?;
        let paused = playstate.paused?;
        (revision >= seek.receipt.base_revision
            && playstate.do_seek == Some(true)
            && position.is_finite()
            && position >= 0.0)
            .then(|| LocalSeekCorrectionCandidate {
                seek: seek.clone(),
                expected_position: inbound
                    .transport_receipt(session, seek.receipt)
                    .map(|r| r.target_position),
                revision,
                canonical: RoomPlaystateView {
                    position: Some(position),
                    paused: Some(paused),
                    do_seek: Some(true),
                    set_by: playstate.set_by.clone(),
                },
            })
    }

    pub(crate) fn finish_local_seek_correction(
        &mut self,
        session: &ClientSession,
        candidate: Option<LocalSeekCorrectionCandidate>,
    ) {
        let Some(candidate) = candidate else {
            return;
        };
        if self.unacknowledged_local_seek.as_ref() != Some(&candidate.seek)
            || !self.local_transport_scope_matches(&candidate.seek, session)
            || session.current_room_transport_revision() != Some(candidate.revision)
            || session.current_room_playstate() != Some(&candidate.canonical)
        {
            return;
        }
        let corrected = candidate.canonical.position != candidate.expected_position
            || candidate.canonical.paused != Some(candidate.seek.receipt.paused);
        // A replay of the unchanged base revision cannot acknowledge this
        // seek. Keep its identity until admission or an actual correction.
        if !corrected && candidate.revision == candidate.seek.receipt.base_revision {
            return;
        }
        self.clear_unacknowledged_local_seek();
        if self.pending_local_transport_echo.as_ref() == Some(&candidate.seek) {
            self.retire_local_transport_echo();
        }
        // setBy alone cannot prove the player already moved. Both a
        // corrected seek and a server-confirmed replay need a physical
        // seek, even when this client is the named controller.
        if corrected || !candidate.seek.position_already_applied {
            self.local_seek_to_apply = Some((candidate.seek, candidate.revision));
        }
    }

    pub(super) fn local_transport_scope_matches(
        &self,
        predecessor: &PendingLocalTransportEcho,
        session: &ClientSession,
    ) -> bool {
        session.is_active()
            && session.room() == Some(predecessor.room.as_str())
            && session.username() == Some(predecessor.username.as_str())
            && self.connection_generation == predecessor.connection_generation
            && self.coordinator.current_media_generation()
                == Some(predecessor.local_media_generation)
            && self
                .participant_status
                .pending_participant_status_room_switch_target
                .is_none()
    }

    /// Arm only after both the player operation and its ordered State have
    /// been accepted. Capture the wire counter before any later heartbeat or
    /// server acknowledgement changes the session's ignore counters.
    pub(crate) fn record_emitted_local_transport(
        &mut self,
        session: &ClientSession,
        state: &StatePayload,
        position_already_applied: bool,
    ) {
        let (Some(room), Some(username), Some(local_media_generation), Some(receipt)) = (
            session.room(),
            session.username(),
            self.coordinator.current_media_generation(),
            TransportReceipt::capture(session, state),
        ) else {
            return;
        };
        let TransportReceipt {
            paused,
            base_revision,
            ..
        } = receipt;
        let explicit_pause = self
            .active_local_pause_state_mutation_intent(session)
            .is_some_and(|intent| {
                intent.paused == paused
                    && intent.base_transport_revision == Some(base_revision)
                    && session.current_room_playstate().is_some_and(|canonical| {
                        canonical
                            .paused
                            .is_some_and(|canonical| canonical != paused)
                    })
            });
        // A reply to an inbound clock may already have carried this gesture.
        if let (true, Some(intent)) = (explicit_pause, &mut self.pending_local_pause_intent) {
            intent.native_sync_due = false;
        }
        if !receipt.is_seek && !explicit_pause {
            return;
        }
        let predecessor = PendingLocalTransportEcho {
            room: room.to_owned(),
            username: username.to_owned(),
            local_media_generation,
            connection_generation: self.connection_generation,
            receipt,
            position_already_applied,
            position_observation_fence: self
                .latest_position_observation
                .map(|position| position.last_actual_position_observed_at_seconds),
        };
        if self.local_transport_scope_matches(&predecessor, session) {
            // The Syncplay counter resets on server acknowledgement and
            // saturates. A repeated wire counter cannot distinguish two
            // same-revision mutations, so it earns no special rebase authority.
            // Keep one bounded watermark across later operation invalidation.
            if self
                .local_transport_counter_high_watermark
                .as_ref()
                .is_some_and(|previous| {
                    previous.room == predecessor.room
                        && previous.username == predecessor.username
                        && previous.local_media_generation == predecessor.local_media_generation
                        && previous.connection_generation == predecessor.connection_generation
                        && receipt.repeats_counter(previous.receipt)
                })
            {
                return;
            }
            self.local_transport_counter_high_watermark = Some(predecessor.clone());
            if predecessor.receipt.is_seek {
                self.unacknowledged_local_seek = Some(predecessor.clone());
                self.unacknowledged_local_seek_position_confirmed = false;
                self.unacknowledged_local_seek_position =
                    self.latest_position_observation.map(|mut position| {
                        position.position_seconds = receipt.target_position;
                        position
                    });
            }
            self.pending_commands = Some(crate::session::PendingTransport::new(
                session, receipt, None,
            ));
            self.pending_local_transport_echo = Some(predecessor);
        }
    }

    pub(super) fn observe_unacknowledged_local_seek_position(
        &mut self,
        observation: &PlayerTransportObservation,
    ) {
        let Some(seek) = self.unacknowledged_local_seek.as_ref() else {
            return;
        };
        let expected_position = self
            .unacknowledged_local_seek_position
            .and_then(|position| {
                self.project_position_observation(position, observation.observed_at_seconds)
            });
        // Fresh positions must corroborate the requested target or its bounded
        // playing trajectory. Retain this anchor in room coordinates through
        // local offset changes, until their physical seek is also observed.
        if observation.media_generation == seek.local_media_generation
            // Start at the pre-seek sample and only advance the anchor. A
            // newly delivered snapshot may carry an older capture time.
            && self.unacknowledged_local_seek_position.is_some_and(|anchor| {
                observation.observed_at_seconds > anchor.last_actual_position_observed_at_seconds
            })
            && self
                .latest_observation
                .as_ref()
                .is_some_and(|current| current.seeking != Some(true))
            && observation.position_seconds.is_some_and(|position| {
                self.coordinator
                    .position_matches_target(position, seek.receipt.target_position)
                    || expected_position.is_some_and(|expected| {
                        self.coordinator
                            .position_matches_target(position, expected.position_seconds)
                    })
            })
        {
            self.unacknowledged_local_seek_position_confirmed = true;
            self.unacknowledged_local_seek_position = self.latest_position_observation;
        }
    }

    // One source of truth for the decoder target, local offset and drift
    // correction while the server still advertises the preceding revision.
    pub(super) fn seek_is_pending(
        &self,
        session: &ClientSession,
        seek: &PendingLocalTransportEcho,
    ) -> bool {
        self.waiting_commands(session)
            .is_some_and(|command| command.receipt == seek.receipt)
    }

    // An outbound seek can be ahead of the previous room anchor for a
    // round trip. Ordinary drift correction must not undo it in that gap.
    pub(crate) fn awaiting_seek_echo(&self, session: &ClientSession, now_seconds: f64) -> bool {
        self.unacknowledged_local_seek.as_ref().is_some_and(|seek| {
            self.seek_is_pending(session, seek)
                && session.model.playback.client_ignoring_on_the_fly == seek.receipt.client_counter
                && seek.position_observation_fence.is_some_and(|start| {
                    (0.0..=MAX_DESYNC_POSITION_SAMPLE_AGE_SECONDS)
                        .contains(&(self.coordinator_now(now_seconds) - start))
                })
        })
    }

    pub(super) fn unacknowledged_seek_position_at(
        &self,
        seek: &PendingLocalTransportEcho,
        now_seconds: f64,
    ) -> f64 {
        if !seek.receipt.paused
            && self.unacknowledged_local_seek_position_confirmed
            && let Some(position) = self.unacknowledged_local_seek_position
        {
            return self
                .project_position_observation(position, self.coordinator_now(now_seconds))
                .map_or(position.position_seconds, |projected| {
                    projected.position_seconds
                });
        }
        seek.receipt.target_position
    }

    /// A successful dispatch does not guarantee that the decoder stayed
    /// there. Require a settled position *after* one that corroborated the
    /// seek. An old frame still in transit at dispatch is not a rollback.
    fn paused_seek_displaced(
        &self,
        session: &ClientSession,
        seek: &PendingLocalTransportEcho,
    ) -> bool {
        seek.receipt.is_seek
            && self.unacknowledged_local_seek.as_ref() == Some(seek)
            && self
                .pending_commands
                .as_ref()
                .is_some_and(|p| p.current(session))
            && self.unacknowledged_local_seek_position_confirmed
            && self.latest_observation.as_ref().is_some_and(|o| {
                o.phase == Some(sorotte_player_api::PlayerTransportPhase::ReadyPaused)
                    && o.seeking != Some(true)
                    && o.paused_for_cache != Some(true)
            })
            && self
                .latest_position_observation
                .zip(self.unacknowledged_local_seek_position)
                .is_some_and(|(latest, confirmed)| {
                    latest.last_actual_position_observed_at_seconds
                        > confirmed.last_actual_position_observed_at_seconds
                        && !self.coordinator.position_matches_target(
                            latest.position_seconds,
                            seek.receipt.target_position,
                        )
                })
    }

    /// Capture wire identity before Session consumes its ignore counters.
    /// Rejected traffic cannot consume the still-unacknowledged predecessor.
    pub(crate) fn capture_local_transport_echo(
        &mut self,
        session: &ClientSession,
        inbound: &ClientStateUpdate,
    ) -> Option<LocalTransportEchoCandidate> {
        let predecessor = self.pending_local_transport_echo.as_ref()?;
        let scope_matches = self.local_transport_scope_matches(predecessor, session)
            && session.current_room_transport_revision() == Some(predecessor.receipt.base_revision);
        if !scope_matches {
            self.retire_local_transport_echo();
            return None;
        }
        Some(LocalTransportEchoCandidate {
            predecessor: predecessor.clone(),
            matching_client_counter: predecessor.receipt.matches_counter(inbound),
            receipt: inbound.transport_receipt(session, predecessor.receipt),
        })
    }

    /// Rebase after Session actually accepts this next revision. The first
    /// response still observes the normal post-revision player fence; the
    /// following heartbeat can publish the newer explicit Play/Pause.
    pub(super) fn finish_local_transport_echo(
        &mut self,
        session: &ClientSession,
        candidate: Option<LocalTransportEchoCandidate>,
    ) -> bool {
        let Some(LocalTransportEchoCandidate {
            predecessor,
            matching_client_counter,
            receipt,
        }) = candidate
        else {
            return false;
        };
        if self.pending_local_transport_echo.as_ref() != Some(&predecessor) {
            return false;
        }
        let scope_matches = self.local_transport_scope_matches(&predecessor, session);
        if scope_matches
            && session.current_room_transport_revision() == Some(predecessor.receipt.base_revision)
        {
            // In particular, a matching client counter without an accepted
            // playstate is not an acknowledgement of the command's authority.
            return false;
        }
        self.pending_local_transport_echo = None;
        // Both Session reconciliation paths require a complete position and
        // pause before admission and replace the canonical doSeek/setBy.
        // Validate that admitted transport once, using the counter captured
        // before Session reset it and the revision captured before admission.
        let admitted = matching_client_counter
            && scope_matches
            && receipt.is_some_and(|r| r.admitted(session));
        if !admitted {
            self.pending_commands = None;
        }
        // A queued pause freezes the room at the accepted clock. The
        // decoder can already be a round trip ahead of that frame.
        if admitted
            && predecessor.receipt.paused
            && (!predecessor.position_already_applied
                || self.paused_seek_displaced(session, &predecessor))
        {
            self.local_seek_to_apply = session
                .current_room_transport_revision()
                .map(|revision| (predecessor.clone(), revision));
        }
        let authorized = self
            .pending_local_pause_intent
            .as_ref()
            .is_some_and(|intent| {
                intent.authorization == LocalIntentAuthorization::Authorized
                    && intent.connection_generation == predecessor.connection_generation
                    && intent.local_media_generation == predecessor.local_media_generation
                    && intent.room == predecessor.room
                    && intent.base_transport_revision == Some(predecessor.receipt.base_revision)
                    && session
                        .current_room_playstate_authority()
                        .is_some_and(|authority| {
                            self.room_authority_may_accept_local_pause_intent(
                                session,
                                authority,
                                intent.paused,
                            )
                        })
            });
        let Some(intent) = self.pending_local_pause_intent.as_mut() else {
            return admitted;
        };
        let matching_predecessor =
            intent.preceding_local_transport.take().as_ref() == Some(&predecessor);
        if !matching_predecessor || !admitted || !authorized {
            return admitted;
        }
        intent.base_transport_revision = session.current_room_transport_revision();
        intent.last_canonical_playstate_updated_at_seconds = session
            .model
            .room
            .playstate_updated_at_seconds
            .get(&predecessor.room)
            .copied();
        intent.mismatching_canonical_playstate_updates = 0;
        intent.first_mismatching_canonical_playstate_at_seconds = None;
        admitted
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PendingLocalTransportEcho {
    room: String,
    username: String,
    local_media_generation: u64,
    connection_generation: u64,
    pub(super) receipt: TransportReceipt,
    pub(super) position_already_applied: bool,
    position_observation_fence: Option<f64>,
}

#[derive(Debug)]
pub(crate) struct LocalTransportEchoCandidate {
    predecessor: PendingLocalTransportEcho,
    matching_client_counter: bool,
    receipt: Option<TransportReceipt>,
}

#[derive(Debug)]
pub(crate) struct LocalSeekCorrectionCandidate {
    seek: PendingLocalTransportEcho,
    expected_position: Option<f64>,
    revision: u64,
    canonical: RoomPlaystateView,
}
