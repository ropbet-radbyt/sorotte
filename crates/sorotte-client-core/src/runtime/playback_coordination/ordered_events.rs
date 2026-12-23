//! Ordered player delivery owns attachment/sequence continuity, physical load
//! bindings, transport snapshots and acknowledged semantic outcomes. Inputs are
//! typed player batches, snapshots and attempt identities; outputs are validated
//! ordered deliveries and owned transport projections. New attachment epochs
//! reset all state; acknowledgement compacts only already-applied outcomes.
//! Room authority and advisory participant reporting remain separate owners.

use super::*;

#[derive(Clone, PartialEq, Eq)]
pub(in crate::runtime) struct OrderedCompletionSelection {
    room: Option<String>,
    target: Option<String>,
    playlist_revision: Option<u64>,
    selection_revision: Option<u64>,
    playback_reset_generation: u64,
    join_generation: u64,
    membership_epoch: Option<u64>,
    index: Option<i64>,
    target_is_unique: bool,
}

impl std::fmt::Debug for OrderedCompletionSelection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OrderedCompletionSelection")
            .field("room", &self.room)
            .field("target", &self.target.as_ref().map(|_| "<redacted>"))
            .field("playlist_revision", &self.playlist_revision)
            .field("selection_revision", &self.selection_revision)
            .field("playback_reset_generation", &self.playback_reset_generation)
            .field("index", &self.index)
            .finish()
    }
}

impl PendingNativePlayerAuthorityFence {
    fn for_seek(now_seconds: f64, connection_generation: u64, session: &ClientSession) -> Self {
        Self {
            first_observed_at_seconds: now_seconds,
            connection_generation,
            authority: RuntimePlaybackCoordination::current_native_player_authority_state(session),
        }
    }
}

impl OrderedCompletionSelection {
    pub(in crate::runtime) fn capture(session: &ClientSession) -> Self {
        let playlist = session.current_room_playlist();
        let index = playlist.and_then(|playlist| playlist.index);
        let target = playlist.and_then(|playlist| {
            usize::try_from(index?)
                .ok()
                .and_then(|index| playlist.files.get(index))
        });
        Self {
            room: session.room().map(str::to_owned),
            target: target.cloned(),
            playlist_revision: playlist.map(|playlist| playlist.revision),
            selection_revision: session.current_room_playlist_selection_revision(),
            playback_reset_generation: session.playlist_playback_reset_generation(),
            join_generation: session.model.room.join_generation,
            membership_epoch: session.local_membership_epoch(),
            index,
            target_is_unique: target.zip(playlist).is_some_and(|(target, playlist)| {
                playlist.files.iter().filter(|file| *file == target).count() == 1
            }),
        }
    }

    fn belongs_to_join(&self, session: &ClientSession) -> bool {
        self.join_generation == session.model.room.join_generation
            && self.membership_epoch == session.local_membership_epoch()
    }

    // Both ordinary alignment and an explicit rejoin seek can move a
    // retained attempt. Neither can acquire a new membership from cached
    // playlist data or from the previous connection's clock.
    fn rejoin_scope(session: &ClientSession) -> Option<sorotte_protocol::PlaybackScope> {
        if !session.is_active()
            || !session.server_capabilities()?.playlist_completion
            || !session.model.playlist.received_first_list
            || !session.model.playlist.received_first_index
            || session.current_room_playlist_canonical_epoch().is_none()
            || session.has_pending_playlist_index_reset_intent()
            || session
                .model
                .controller
                .pending_local_room_switch_target
                .is_some()
        {
            return None;
        }
        let scope = session.playback_scope()?;
        if session.server_readiness_v2_supported() && scope.membership_epoch.is_none() {
            return None;
        }
        let clock = session.current_room_playstate()?;
        clock.paused?;
        clock.position.filter(|p| p.is_finite() && *p >= 0.)?;
        Some(scope)
    }

    // A reorder sends the list before its index. The old index can briefly
    // point to an unrelated file. Keep the original binding without issuing
    // Next until the index confirms which occurrence survived.
    pub(in crate::runtime) fn awaiting_moved_index(&self, session: &ClientSession) -> bool {
        let (Some(room), Some(target), Some(playlist)) =
            (&self.room, &self.target, session.current_room_playlist())
        else {
            return false;
        };
        self.target_is_unique
            && session.room() == Some(room.as_str())
            && self.playback_reset_generation == session.playlist_playback_reset_generation()
            && session
                .model
                .playlist
                .active_targets_before_index_update
                .get(room)
                == Some(target)
            && playlist.files.iter().filter(|f| *f == target).count() == 1
    }

    pub(in crate::runtime) fn matches_current(&self, session: &ClientSession) -> bool {
        let current = Self::capture(session);
        self.room == current.room
            && self.target == current.target
            && self.playback_reset_generation == current.playback_reset_generation
            && ((self.selection_revision == current.selection_revision
                && self.index == current.index)
                // A compound edit can move the currently playing entry. Core
                // has no row IDs, so only an unambiguous retained target can
                // carry that physical playback through a changed selection.
                || (self.playlist_revision != current.playlist_revision
                    && self.target_is_unique
                    && current.target_is_unique
                    && !session.has_pending_playlist_index_reset_intent()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OrderedCompletionBinding {
    media_generation: PlayerMediaGeneration,
    selection: OrderedCompletionSelection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OrderedCompletionSeek {
    attempt_id: LoadAttemptId,
    binding: OrderedCompletionBinding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OrderedLoadBinding {
    pub(super) media_generation: PlayerMediaGeneration,
    pub(super) command_id: Option<PlayerCommandId>,
    pub(super) playlist_entry_id: Option<i64>,
    pub(super) owns_transport: bool,
    pub(super) semantic_load_result: Option<PlayerLoadAttemptResult>,
    pub(super) physical_terminal: bool,
    pub(super) logical_ownership_revoked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OrderedLoadInstall {
    pub(super) media_generation: PlayerMediaGeneration,
    pub(super) command_id: Option<PlayerCommandId>,
    pub(super) playlist_entry_id: Option<i64>,
    pub(super) owns_transport: bool,
    pub(super) semantic_load_result: Option<PlayerLoadAttemptResult>,
    pub(super) logical_ownership_revoked: bool,
}

// mpv can deliver time-pos before the seeking flag in the next IPC batch.
const SEEK_EDGE_GRACE_SECONDS: f64 = 0.25;

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct OrderedPlayerEventConsumer {
    pub(super) attachment_epoch: Option<PlayerAttachmentEpoch>,
    pub(super) last_sequence: u64,
    pub(super) last_snapshot_boundary: Option<PlayerSequenceBoundary>,
    pub(super) transport: PlayerTransportSnapshot,
    seek_tracker: crate::native_seek::NativeSeekTracker,
    native_seek: Option<PendingNativePlayerAuthorityFence>,
    before_early_jump: Option<crate::native_seek::PositionObservation>,
    pub(super) attempts: BTreeMap<LoadAttemptId, OrderedLoadBinding>,
    pub(super) transport_owner_attempt: Option<LoadAttemptId>,
    pub(super) acknowledged_semantic_sequence: u64,
    pub(super) applied_semantic_outcomes: BTreeSet<PlayerEventOrder>,
    pub(super) applied_unacknowledged_token: Option<PlayerEventAcknowledgementToken>,
    completion_bindings: BTreeMap<LoadAttemptId, OrderedCompletionBinding>,
    submitted_completion_selections: BTreeMap<PlayerCommandId, OrderedCompletionSelection>,
    submitted_completion_seeks: Vec<(PlayerCommandId, OrderedCompletionSeek)>,
    last_rejoin_seek: Option<(LoadAttemptId, u64, sorotte_protocol::PlaybackScope)>,
    completion_binding_initialized: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum OrderedPlayerDelivery {
    Event(SequencedPlayerEvent),
    SemanticOutcome(SequencedPlayerSemanticOutcome),
}

impl OrderedPlayerDelivery {
    pub(super) fn order(&self) -> PlayerEventOrder {
        match self {
            Self::Event(event) => event.order,
            Self::SemanticOutcome(outcome) => outcome.order,
        }
    }
}

pub(super) fn ordered_batch_error(message: impl Into<String>) -> PlayerError {
    PlayerError::OperationFailed(format!(
        "invalid ordered player event batch: {}",
        message.into()
    ))
}

pub(super) fn snapshot_known_copy<T: Copy>(field: &SnapshotField<T>) -> Option<T> {
    match field {
        SnapshotField::Known(value) => Some(*value),
        SnapshotField::KnownAbsent | SnapshotField::Unavailable => None,
    }
}

pub(super) fn snapshot_known_clone<T: Clone>(field: &SnapshotField<T>) -> Option<T> {
    match field {
        SnapshotField::Known(value) => Some(value.clone()),
        SnapshotField::KnownAbsent | SnapshotField::Unavailable => None,
    }
}

pub(super) fn local_file_updates_share_identity(
    left: &LocalFileUpdate,
    right: &LocalFileUpdate,
) -> bool {
    match (&left.path, &right.path) {
        (Some(left_path), Some(right_path)) => left_path == right_path,
        _ => left.name == right.name,
    }
}

#[cfg(feature = "test-support")]
pub(super) fn verification_optional_field<T>(value: Option<T>) -> SnapshotField<T> {
    match value {
        Some(value) => SnapshotField::Known(value),
        None => SnapshotField::KnownAbsent,
    }
}

impl OrderedPlayerEventConsumer {
    pub(super) fn reset_for_epoch(&mut self, attachment_epoch: PlayerAttachmentEpoch) {
        if self.attachment_epoch.is_some() {
            self.submitted_completion_selections.clear();
            self.submitted_completion_seeks.clear();
            self.last_rejoin_seek = None;
        }
        self.attachment_epoch = Some(attachment_epoch);
        self.last_sequence = 0;
        self.last_snapshot_boundary = None;
        self.native_seek = None;
        self.seek_tracker = Default::default();
        self.before_early_jump = None;
        self.transport = PlayerTransportSnapshot::default();
        self.attempts.clear();
        self.transport_owner_attempt = None;
        self.acknowledged_semantic_sequence = 0;
        self.applied_semantic_outcomes.clear();
        self.applied_unacknowledged_token = None;
        self.completion_bindings.clear();
        self.completion_binding_initialized = false;
    }

    pub(in crate::runtime) fn record_submitted_completion_selection(
        &mut self,
        command_id: PlayerCommandId,
        session: &ClientSession,
    ) {
        self.submitted_completion_selections
            .insert(command_id, OrderedCompletionSelection::capture(session));
    }

    fn bind_completion_selection(
        &mut self,
        attempt_id: LoadAttemptId,
        media_generation: PlayerMediaGeneration,
        command_id: Option<PlayerCommandId>,
        session: &ClientSession,
        allow_current_selection: bool,
    ) {
        if self.completion_bindings.contains_key(&attempt_id) {
            return;
        }
        let submitted = command_id
            .and_then(|command_id| self.submitted_completion_selections.remove(&command_id));
        let selection = submitted
            .or_else(|| {
                // Recovery replaces a physical attempt, not the playlist
                // episode that owned its predecessor.
                self.completion_bindings
                    .values()
                    .rev()
                    .find(|binding| binding.media_generation == media_generation)
                    .map(|binding| binding.selection.clone())
            })
            .or_else(|| {
                allow_current_selection.then(|| OrderedCompletionSelection::capture(session))
            });
        if let Some(selection) = selection {
            self.completion_bindings.insert(
                attempt_id,
                OrderedCompletionBinding {
                    media_generation,
                    selection,
                },
            );
            self.completion_binding_initialized = true;
        }
    }

    pub(in crate::runtime) fn record_submitted_completion_seek(
        &mut self,
        command_id: PlayerCommandId,
        session: &ClientSession,
    ) {
        let Some(attempt_id) = self.transport_owner_attempt else {
            return;
        };
        let Some(binding) = self.completion_bindings.get(&attempt_id) else {
            return;
        };
        let current = OrderedCompletionSelection::capture(session);
        if current.target == binding.selection.target
            && (binding.selection.belongs_to_join(session)
                || !session
                    .server_capabilities()
                    .is_some_and(|caps| caps.playlist_completion)
                || OrderedCompletionSelection::rejoin_scope(session).is_some())
        {
            self.submitted_completion_seeks.push((
                command_id,
                OrderedCompletionSeek {
                    attempt_id,
                    binding: OrderedCompletionBinding {
                        media_generation: binding.media_generation,
                        selection: current,
                    },
                },
            ));
        }
    }

    fn observe_completion_seek_result(
        &mut self,
        outcome: sorotte_player_api::PlayerCommandOutcome,
    ) {
        let Some(index) = self
            .submitted_completion_seeks
            .iter()
            .position(|(id, _)| *id == outcome.command_id)
        else {
            return;
        };
        let (_, seek) = self.submitted_completion_seeks.remove(index);
        if outcome.result == PlayerCommandSemanticResult::Completed
            && outcome.media_generation == Some(seek.binding.media_generation)
            && self.attempt_owns_transport(seek.attempt_id, seek.binding.media_generation)
        {
            // Only a successful seek supersedes earlier evidence. Keep the
            // original submission order even if receipts arrive in reverse,
            // or a later command fails before we can drain the first one.
            self.submitted_completion_seeks.drain(..index);
            self.completion_bindings
                .insert(seek.attempt_id, seek.binding);
        }
    }

    fn completion_selection(
        &self,
        attempt_id: LoadAttemptId,
        media_generation: PlayerMediaGeneration,
        session: &ClientSession,
    ) -> Option<OrderedCompletionSelection> {
        let binding = self.completion_bindings.get(&attempt_id)?;
        if binding.media_generation != media_generation
            || (session
                .server_capabilities()
                .is_some_and(|caps| caps.playlist_completion)
                && !binding.selection.belongs_to_join(session))
        {
            return None;
        }
        if binding.selection.matches_current(session) {
            return Some(OrderedCompletionSelection::capture(session));
        }
        binding
            .selection
            .awaiting_moved_index(session)
            .then(|| binding.selection.clone())
    }

    pub(super) fn begin_batch(&mut self, batch: &PlayerEventBatch) -> Result<(), PlayerError> {
        if batch.sequence_boundary.attachment_epoch != batch.attachment_epoch {
            return Err(ordered_batch_error(
                "batch sequence boundary belongs to another attachment",
            ));
        }
        if batch.acknowledgement_token.attachment_epoch() != batch.attachment_epoch {
            return Err(ordered_batch_error(
                "acknowledgement token belongs to another attachment",
            ));
        }
        if let Some(snapshot) = batch.authoritative_snapshot.as_ref()
            && (snapshot.attachment_epoch != batch.attachment_epoch
                || snapshot.sequence_boundary.attachment_epoch != batch.attachment_epoch
                || snapshot.sequence_boundary.through_sequence
                    > batch.sequence_boundary.through_sequence)
        {
            return Err(ordered_batch_error(
                "authoritative snapshot boundary is inconsistent with its batch",
            ));
        }

        match self.attachment_epoch {
            None => self.reset_for_epoch(batch.attachment_epoch),
            Some(current) if batch.attachment_epoch < current => {
                return Err(ordered_batch_error("stale attachment epoch"));
            }
            Some(current) if batch.attachment_epoch > current => {
                let replacement_announced = batch.events.iter().any(|event| {
                    event.order.attachment_epoch == batch.attachment_epoch
                        && matches!(
                            event.event,
                            PlayerEvent::AttachmentReplaced { previous_epoch }
                                if previous_epoch == current
                        )
                });
                if batch.authoritative_snapshot.is_none() && !replacement_announced {
                    return Err(ordered_batch_error(
                        "new attachment epoch lacks replacement evidence",
                    ));
                }
                self.reset_for_epoch(batch.attachment_epoch);
            }
            Some(_) => {}
        }

        let mut previous = None;
        let mut orders = batch
            .events
            .iter()
            .map(|event| event.order)
            .chain(batch.semantic_outcomes.iter().map(|outcome| outcome.order))
            .collect::<Vec<_>>();
        orders.sort_unstable();
        for order in orders {
            if order.attachment_epoch != batch.attachment_epoch {
                return Err(ordered_batch_error(
                    "delivery belongs to another attachment",
                ));
            }
            if order.sequence > batch.sequence_boundary.through_sequence {
                return Err(ordered_batch_error(
                    "delivery exceeds the batch sequence boundary",
                ));
            }
            if previous == Some(order.sequence) {
                return Err(ordered_batch_error("duplicate delivery order"));
            }
            previous = Some(order.sequence);
        }
        Ok(())
    }

    pub(super) fn merged_deliveries(batch: &PlayerEventBatch) -> Vec<OrderedPlayerDelivery> {
        let mut deliveries = batch
            .events
            .iter()
            .cloned()
            .map(OrderedPlayerDelivery::Event)
            .chain(
                batch
                    .semantic_outcomes
                    .iter()
                    .cloned()
                    .map(OrderedPlayerDelivery::SemanticOutcome),
            )
            .collect::<Vec<_>>();
        deliveries.sort_by_key(OrderedPlayerDelivery::order);
        deliveries
    }

    pub(super) fn validate_sequence_continuity(
        &self,
        batch: &PlayerEventBatch,
    ) -> Result<(), PlayerError> {
        let snapshot_boundary = batch
            .authoritative_snapshot
            .as_ref()
            .filter(|snapshot| self.should_rebase_snapshot(snapshot.sequence_boundary))
            .map(|snapshot| snapshot.sequence_boundary.through_sequence);
        let mut cursor = snapshot_boundary.map_or(self.last_sequence, |boundary| {
            self.last_sequence.max(boundary)
        });
        for delivery in Self::merged_deliveries(batch) {
            let order = delivery.order();
            let covered_event = matches!(delivery, OrderedPlayerDelivery::Event(_))
                && snapshot_boundary.is_some_and(|boundary| order.sequence <= boundary);
            let covered_outcome = matches!(delivery, OrderedPlayerDelivery::SemanticOutcome(_))
                && order.sequence <= cursor;
            if covered_event || covered_outcome || order.sequence <= cursor {
                continue;
            }
            let expected = cursor.saturating_add(1);
            if order.sequence != expected {
                return Err(ordered_batch_error(format!(
                    "sequence gap: expected {expected}, received {}",
                    order.sequence
                )));
            }
            cursor = order.sequence;
        }
        Ok(())
    }

    pub(super) fn should_rebase_snapshot(&self, boundary: PlayerSequenceBoundary) -> bool {
        self.last_snapshot_boundary
            .is_none_or(|current| boundary.through_sequence > current.through_sequence)
    }

    pub(super) fn rebase_snapshot(
        &mut self,
        snapshot: &sorotte_player_api::PlayerAuthoritativeSnapshot,
    ) {
        self.native_seek = None;
        self.seek_tracker = Default::default();
        self.before_early_jump = None;
        self.transport.rebase(snapshot.transport.clone());
        self.attempts.clear();
        self.transport_owner_attempt = None;
        if let SnapshotField::Known(active) = &snapshot.active_load {
            self.install_active_load(*active);
        }
        self.last_snapshot_boundary = Some(snapshot.sequence_boundary);
        self.last_sequence = self
            .last_sequence
            .max(snapshot.sequence_boundary.through_sequence);
    }

    pub(super) fn install_active_load(&mut self, active: PlayerActiveLoadSnapshot) {
        self.install_attempt(
            active.attempt_id,
            OrderedLoadInstall {
                media_generation: active.media_generation,
                command_id: active.command_id,
                playlist_entry_id: active.playlist_entry_id,
                owns_transport: true,
                semantic_load_result: active.semantic_load_result,
                logical_ownership_revoked: active.logical_ownership_revoked,
            },
        );
    }

    pub(super) fn install_attempt(
        &mut self,
        attempt_id: LoadAttemptId,
        install: OrderedLoadInstall,
    ) {
        let OrderedLoadInstall {
            media_generation,
            command_id,
            playlist_entry_id,
            owns_transport,
            semantic_load_result,
            logical_ownership_revoked,
        } = install;
        let existing = self.attempts.get(&attempt_id).copied();
        let physical_terminal = existing.is_some_and(|binding| binding.physical_terminal);
        let owns_transport = owns_transport && !physical_terminal;
        self.attempts.insert(
            attempt_id,
            OrderedLoadBinding {
                media_generation,
                command_id: command_id.or_else(|| existing.and_then(|binding| binding.command_id)),
                playlist_entry_id: playlist_entry_id
                    .or_else(|| existing.and_then(|binding| binding.playlist_entry_id)),
                owns_transport,
                semantic_load_result: semantic_load_result
                    .or_else(|| existing.and_then(|binding| binding.semantic_load_result)),
                physical_terminal,
                logical_ownership_revoked: logical_ownership_revoked
                    || existing.is_some_and(|binding| binding.logical_ownership_revoked),
            },
        );
        if owns_transport {
            for (other_attempt_id, binding) in &mut self.attempts {
                if *other_attempt_id != attempt_id {
                    binding.owns_transport = false;
                }
            }
            self.transport_owner_attempt = Some(attempt_id);
        }
    }

    pub(super) fn ensure_attempt(
        &mut self,
        attempt_id: LoadAttemptId,
        media_generation: PlayerMediaGeneration,
        command_id: Option<PlayerCommandId>,
    ) {
        if !self.attempts.contains_key(&attempt_id) {
            self.install_attempt(
                attempt_id,
                OrderedLoadInstall {
                    media_generation,
                    command_id,
                    playlist_entry_id: None,
                    owns_transport: false,
                    semantic_load_result: None,
                    logical_ownership_revoked: false,
                },
            );
        }
    }

    pub(super) fn mark_semantic_load_result(
        &mut self,
        attempt_id: LoadAttemptId,
        media_generation: PlayerMediaGeneration,
        result: PlayerLoadAttemptResult,
    ) {
        if let Some(binding) = self.attempts.get_mut(&attempt_id)
            && binding.media_generation == media_generation
        {
            binding.semantic_load_result.get_or_insert(result);
        }
    }

    pub(super) fn revoke_logical_ownership(
        &mut self,
        attempt_id: LoadAttemptId,
        media_generation: PlayerMediaGeneration,
    ) {
        if let Some(binding) = self.attempts.get_mut(&attempt_id)
            && binding.media_generation == media_generation
        {
            binding.logical_ownership_revoked = true;
        }
    }

    pub(super) fn attempt_can_clear_timeout_player_failure(
        &self,
        attempt_id: LoadAttemptId,
        media_generation: PlayerMediaGeneration,
    ) -> bool {
        self.attempts.get(&attempt_id).is_some_and(|binding| {
            binding.media_generation == media_generation
                && matches!(
                    binding.semantic_load_result,
                    Some(PlayerLoadAttemptResult::Loaded | PlayerLoadAttemptResult::Indeterminate)
                )
                && !binding.physical_terminal
                && !binding.logical_ownership_revoked
        })
    }

    pub(super) fn attempt_owns_transport(
        &self,
        attempt_id: LoadAttemptId,
        media_generation: PlayerMediaGeneration,
    ) -> bool {
        self.transport_owner_attempt == Some(attempt_id)
            && self.attempts.get(&attempt_id).is_some_and(|binding| {
                binding.media_generation == media_generation
                    && binding.owns_transport
                    && !binding.physical_terminal
            })
    }

    pub(super) fn mark_indeterminate(
        &mut self,
        attempt_id: LoadAttemptId,
        media_generation: PlayerMediaGeneration,
    ) {
        let Some(binding) = self.attempts.get_mut(&attempt_id) else {
            return;
        };
        if binding.media_generation != media_generation {
            return;
        }
        binding
            .semantic_load_result
            .get_or_insert(PlayerLoadAttemptResult::Indeterminate);
    }

    pub(super) fn terminate_attempt(
        &mut self,
        attempt_id: LoadAttemptId,
        media_generation: PlayerMediaGeneration,
    ) {
        let Some(binding) = self.attempts.get_mut(&attempt_id) else {
            return;
        };
        if binding.media_generation != media_generation {
            return;
        }
        binding.physical_terminal = true;
        binding.owns_transport = false;
        if self.transport_owner_attempt == Some(attempt_id) {
            self.transport_owner_attempt = None;
        }
    }

    pub(super) fn apply_delta_if_owned(
        &mut self,
        delta: PlayerTransportDelta,
    ) -> Option<PlayerTransportDelta> {
        let mut candidate = self.transport.clone();
        candidate.apply_delta(delta.clone());
        let attempt_id = snapshot_known_copy(&candidate.load_attempt_id)?;
        let media_generation = snapshot_known_copy(&candidate.media_generation)?;
        let binding = self.attempts.get(&attempt_id)?;
        if binding.physical_terminal
            || !binding.owns_transport
            || binding.media_generation != media_generation
            || self.transport_owner_attempt != Some(attempt_id)
        {
            return None;
        }
        self.transport = candidate;
        Some(delta)
    }

    pub(super) fn event_is_covered_by_snapshot(&self, order: PlayerEventOrder) -> bool {
        self.last_snapshot_boundary.is_some_and(|boundary| {
            boundary.attachment_epoch == order.attachment_epoch
                && order.sequence <= boundary.through_sequence
        })
    }

    pub(super) fn require_next_order(&self, order: PlayerEventOrder) -> Result<(), PlayerError> {
        if order.sequence <= self.last_sequence {
            return Ok(());
        }
        let expected = self.last_sequence.saturating_add(1);
        if order.sequence != expected {
            return Err(ordered_batch_error(format!(
                "sequence gap: expected {expected}, received {}",
                order.sequence
            )));
        }
        Ok(())
    }

    pub(super) fn record_order(&mut self, order: PlayerEventOrder) {
        self.last_sequence = self.last_sequence.max(order.sequence);
    }

    pub(super) fn semantic_outcome_was_applied(&self, order: PlayerEventOrder) -> bool {
        order.sequence <= self.acknowledged_semantic_sequence
            || self.applied_semantic_outcomes.contains(&order)
    }

    pub(super) fn record_semantic_outcome(&mut self, order: PlayerEventOrder) {
        self.applied_semantic_outcomes.insert(order);
        self.record_order(order);
    }

    pub(super) fn compact_acknowledged_delivery(
        &mut self,
        acknowledgement_token: PlayerEventAcknowledgementToken,
        sequence_boundary: PlayerSequenceBoundary,
    ) {
        if self.applied_unacknowledged_token != Some(acknowledgement_token) {
            return;
        }
        self.acknowledged_semantic_sequence = self
            .acknowledged_semantic_sequence
            .max(sequence_boundary.through_sequence);
        self.applied_semantic_outcomes.clear();
        let transport_owner_attempt = self.transport_owner_attempt;
        self.attempts.retain(|attempt_id, binding| {
            !binding.physical_terminal || Some(*attempt_id) == transport_owner_attempt
        });
        let latest_completion_attempt =
            self.completion_bindings.last_key_value().map(|(id, _)| *id);
        self.completion_bindings.retain(|attempt_id, _| {
            Some(*attempt_id) == latest_completion_attempt || self.attempts.contains_key(attempt_id)
        });
        self.applied_unacknowledged_token = None;
    }

    #[cfg(feature = "test-support")]
    pub(super) fn lifecycle_verification_projection(&self) -> LifecycleVerificationProjection {
        let physical_binding = self
            .transport_owner_attempt
            .and_then(|attempt_id| self.attempts.get(&attempt_id));
        let attempts: BTreeMap<_, _> = self
            .attempts
            .iter()
            .map(|(attempt_id, binding)| {
                (
                    *attempt_id,
                    LifecycleVerificationAttemptProjection {
                        media_generation: binding.media_generation,
                        command_id: binding.command_id,
                        playlist_entry_id: binding.playlist_entry_id,
                        owns_transport: SnapshotField::Known(binding.owns_transport),
                        semantic_load_result: SnapshotField::Known(binding.semantic_load_result),
                        logical_ownership_revoked: SnapshotField::Known(
                            binding.logical_ownership_revoked,
                        ),
                        physical_terminal: SnapshotField::Known(binding.physical_terminal),
                    },
                )
            })
            .collect();
        let terminal_load_results = attempts
            .iter()
            .filter_map(|(attempt_id, attempt)| match attempt.semantic_load_result {
                SnapshotField::Known(Some(result)) => Some((*attempt_id, result)),
                SnapshotField::Known(None)
                | SnapshotField::KnownAbsent
                | SnapshotField::Unavailable => None,
            })
            .collect();

        LifecycleVerificationProjection {
            attachment_epoch: verification_optional_field(self.attachment_epoch),
            sequence_boundary: self.attachment_epoch.map_or(
                SnapshotField::KnownAbsent,
                |attachment_epoch| {
                    SnapshotField::Known(PlayerSequenceBoundary::new(
                        attachment_epoch,
                        self.last_sequence,
                    ))
                },
            ),
            in_flight_acknowledgement: verification_optional_field(
                self.applied_unacknowledged_token,
            ),
            pending_event_count: SnapshotField::Unavailable,
            retained_semantic_outcome_count: SnapshotField::Known(
                self.applied_semantic_outcomes.len(),
            ),
            snapshot_required: SnapshotField::Unavailable,

            physical_transport_owner: verification_optional_field(self.transport_owner_attempt),
            physical_media_generation: verification_optional_field(
                physical_binding.map(|binding| binding.media_generation),
            ),
            physical_playlist_entry_id: match physical_binding {
                Some(binding) => verification_optional_field(binding.playlist_entry_id),
                None => SnapshotField::KnownAbsent,
            },
            physical_path: SnapshotField::Unavailable,
            physical_file_loaded: SnapshotField::Unavailable,
            logical_owner: SnapshotField::Unavailable,

            transport: self.transport.clone(),
            attempts,
            pending_commands: SnapshotField::Unavailable,
            terminal_command_results: SnapshotField::Unavailable,
            terminal_load_results: SnapshotField::Known(terminal_load_results),

            pending_playlist_resolution_attempt: SnapshotField::Unavailable,
            playlist_resolution_state: SnapshotField::Unavailable,
            fallback_pending: SnapshotField::Unavailable,
            player_local_file: SnapshotField::Unavailable,
            player_local_file_placeholder: SnapshotField::Unavailable,
        }
    }
}

impl RuntimePlaybackCoordination {
    pub(super) fn observation_from_ordered_transport(
        &mut self,
        transport: &PlayerTransportSnapshot,
        external_now_seconds: f64,
    ) -> Option<(PlayerTransportObservation, Option<f64>, f64)> {
        if matches!(
            self.external_player_availability,
            Some(
                ExternalPlayerAvailability::Unavailable
                    | ExternalPlayerAvailability::TelemetryUnavailable
                    | ExternalPlayerAvailability::Disconnected
                    | ExternalPlayerAvailability::Failed,
            )
        ) {
            return None;
        }
        let adapter_generation = snapshot_known_copy(&transport.media_generation)?;
        let media_generation =
            self.bind_adapter_generation(adapter_generation, external_now_seconds)?;
        let (observed_at_seconds, candidate_offset_seconds, delivery_reference_seconds) = self
            .map_observation_time(
                snapshot_known_copy(&transport.observed_at),
                external_now_seconds,
            );
        Some((
            PlayerTransportObservation {
                media_generation,
                observed_at_seconds,
                phase: snapshot_known_copy(&transport.phase),
                position_seconds: snapshot_known_copy(&transport.position_seconds),
                playback_rate: snapshot_known_copy(&transport.playback_rate),
                logical_pause: snapshot_known_copy(&transport.logical_pause),
                paused_for_cache: snapshot_known_copy(&transport.paused_for_cache),
                seeking: snapshot_known_copy(&transport.seeking),
                seekable: snapshot_known_copy(&transport.seekable),
                timeline_kind: snapshot_known_copy(&transport.timeline_kind),
                seekable_ranges: snapshot_known_clone(&transport.seekable_ranges),
                known_live_seekable_window: snapshot_known_copy(
                    &transport.known_live_seekable_window,
                ),
                core_idle: snapshot_known_copy(&transport.core_idle),
                playback_restart_sequence: snapshot_known_copy(
                    &transport.playback_restart_sequence,
                ),
                cache_buffering_percent: snapshot_known_copy(&transport.cache_percentage),
                buffered_ahead_seconds: snapshot_known_copy(&transport.buffered_duration_seconds),
                input_rate_bytes_per_second: snapshot_known_copy(
                    &transport.input_rate_bytes_per_second,
                ),
            },
            candidate_offset_seconds,
            delivery_reference_seconds,
        ))
    }

    pub(super) fn observation_from_ordered_delta(
        delta: &PlayerTransportDelta,
        mapped_observation: &PlayerTransportObservation,
    ) -> PlayerTransportObservation {
        PlayerTransportObservation {
            media_generation: mapped_observation.media_generation,
            observed_at_seconds: mapped_observation.observed_at_seconds,
            phase: delta.phase,
            position_seconds: delta.position_seconds,
            playback_rate: delta.playback_rate,
            logical_pause: delta.logical_pause,
            paused_for_cache: delta.paused_for_cache,
            seeking: delta.seeking,
            seekable: delta.seekable,
            timeline_kind: delta.timeline_kind,
            seekable_ranges: delta.seekable_ranges.clone(),
            known_live_seekable_window: delta.known_live_seekable_window,
            core_idle: delta.core_idle,
            playback_restart_sequence: delta.playback_restart_sequence,
            // Only fields present in this delta are fresh physical evidence.
            cache_buffering_percent: delta.cache_percentage,
            buffered_ahead_seconds: delta.buffered_duration_seconds,
            input_rate_bytes_per_second: delta.input_rate_bytes_per_second,
        }
    }

    pub(super) fn fence_ordered_transport_until_snapshot(&mut self, external_now_seconds: f64) {
        let lifecycle_fence = self.coordinator_now(external_now_seconds);
        self.awaiting_ordered_snapshot = true;
        self.latest_observation = None;
        self.latest_position_observation = None;
        self.participant_status_evidence_times = ParticipantStatusEvidenceTimes::default();
        self.transport_telemetry_observed = false;
        self.last_transport_telemetry_received_at_seconds = None;
        self.external_player_availability = Some(ExternalPlayerAvailability::Connecting);
        self.external_player_lifecycle_observed = true;
        self.transport_telemetry_wait_started_at_seconds = Some(external_now_seconds);
        self.transport_telemetry_lifecycle_fence_at_seconds =
            lifecycle_fence.is_finite().then_some(lifecycle_fence);
        self.participant_status_owner_clock_invalidated = false;
        self.participant_status.last_participant_status_fingerprint = None;
        let coordinator_now = lifecycle_fence;
        self.coordinator
            .reset_transport_adapter_epoch(coordinator_now);
    }

    pub(crate) fn ordered_transport_awaits_snapshot(&self) -> bool {
        self.awaiting_ordered_snapshot
    }

    pub(crate) fn rebase_ordered_transport_snapshot(
        &mut self,
        transport: &PlayerTransportSnapshot,
        external_now_seconds: f64,
    ) -> Vec<PlaybackCoordinatorAction> {
        self.awaiting_ordered_snapshot = false;
        self.transport_telemetry_available = true;
        self.latest_observation = None;
        self.latest_position_observation = None;
        self.participant_status_evidence_times = ParticipantStatusEvidenceTimes::default();
        self.transport_telemetry_observed = false;
        let Some((observation, candidate_offset_seconds, delivery_reference_seconds)) =
            self.observation_from_ordered_transport(transport, external_now_seconds)
        else {
            return Vec::new();
        };
        let position_update = observation.clone();
        if self.commit_mapped_transport_observation(
            observation.clone(),
            &position_update,
            external_now_seconds,
            delivery_reference_seconds,
            candidate_offset_seconds,
            true,
            true,
        ) != MappedTransportCommitOutcome::Committed
        {
            return Vec::new();
        }
        let actions = self.coordinator.observe(observation);
        self.record_observation_outcomes(&actions);
        actions
    }

    pub(crate) fn observe_ordered_transport_delta(
        &mut self,
        transport: &PlayerTransportSnapshot,
        delta: &PlayerTransportDelta,
        external_now_seconds: f64,
    ) -> Vec<PlaybackCoordinatorAction> {
        if self.awaiting_ordered_snapshot {
            return Vec::new();
        }
        self.transport_telemetry_available = true;
        let Some((observation, candidate_offset_seconds, delivery_reference_seconds)) =
            self.observation_from_ordered_transport(transport, external_now_seconds)
        else {
            return Vec::new();
        };
        let position_update = Self::observation_from_ordered_delta(delta, &observation);
        if self.commit_mapped_transport_observation(
            observation.clone(),
            &position_update,
            external_now_seconds,
            delivery_reference_seconds,
            candidate_offset_seconds,
            true,
            false,
        ) != MappedTransportCommitOutcome::Committed
        {
            return Vec::new();
        }
        // The retained transport snapshot is a projection, not a fresh sample.
        // In particular, seek invalidation must not re-label old cache metrics
        // as headroom observed at the new target.
        let actions = self.coordinator.observe(position_update);
        self.record_observation_outcomes(&actions);
        actions
    }
}

impl<P, C> ClientRuntime<P, C>
where
    P: PlayerAdapter,
    C: ClientEffectSink,
{
    /// On a rejoin the decoder can already be at the requested frame. The
    /// old binding still cannot prove completion in this membership. Request
    /// one tracked seek if normal reconciliation has not already sent one.
    pub(super) fn take_rejoin_seek_target(&mut self, now_seconds: f64) -> Option<f64> {
        let session = &self.session;
        let events = &self.ordered_player_events;
        let attempt = events.transport_owner_attempt?;
        let binding = events.completion_bindings.get(&attempt)?;
        use sorotte_player_api::PlayerTransportPhase::{Ended, Playing, ReadyPaused};
        if binding.selection.belongs_to_join(session)
            // During initial startup the application can fill in a late
            // readiness epoch on the same active load without seeking it.
            || (binding.selection.join_generation == session.model.room.join_generation
                && binding.selection.membership_epoch.is_none()
                && self.player.retained_end_frame().is_none())
            || !matches!(events.transport.phase, SnapshotField::Known(ReadyPaused | Playing | Ended))
            || events.transport.seeking == SnapshotField::Known(true)
            || events.transport.paused_for_cache == SnapshotField::Known(true)
            || self.readiness_gate_holds_current_playback()
            || self.playback_coordination.awaiting_ordered_snapshot
            || !events.attempt_owns_transport(attempt, binding.media_generation)
            || events.attempts.get(&attempt)?.logical_ownership_revoked
            || self
                .playback_coordination
                .unacknowledged_local_seek
                .as_ref()
                .is_some_and(|seek| self.playback_coordination.seek_is_pending(session, seek))
        {
            return None;
        }
        let scope = OrderedCompletionSelection::rejoin_scope(session)?;
        let request = (attempt, session.model.room.join_generation, scope);
        if events.last_rejoin_seek.as_ref() == Some(&request) {
            return None;
        }
        let selection = OrderedCompletionSelection::capture(session);
        let file = self.last_local_file_update.as_ref()?;
        if binding.selection.target != selection.target
            || !crate::runtime::local_actions::local_file_matches_playlist_target(
                file,
                selection.target.as_deref()?,
            )
            || events
                .submitted_completion_seeks
                .iter()
                .any(|(_, seek)| seek.attempt_id == attempt && seek.binding.selection == selection)
        {
            return None;
        }
        let clock = self.current_room_playstate_with_ping_at(now_seconds)?;
        let target = self.player_position_for_room(clock.position?);
        let duration = file.duration_seconds.filter(|d| d.is_finite() && *d > 0.)?;
        // A playing reconnect normally waits for advancement to validate
        // the restore. At the last frame the only fresh proof can be a seek.
        if session.model.reconnect.state_restore_validation_pending && target < duration {
            return None;
        }
        // A failed dispatch cannot grant ownership or cause a seek on
        // every poll. A new room revision can retry it.
        self.ordered_player_events.last_rejoin_seek = Some(request);
        Some(target.min(duration))
    }

    /// Seeking a paused decoder to its last frame can leave no playing
    /// samples before EOF. Recheck the frame and projected player target
    /// on every poll so a rewind, shorter copy or offset change is respected.
    pub(in crate::runtime) fn retained_frame_completion(
        &self,
    ) -> Option<PendingNaturalPlaybackCompletion> {
        let offset = self.local_playback_offset_seconds();
        if !self.session.server_capabilities()?.playlist_completion
            || self.session.has_pending_playlist_index_reset_intent()
            || self.session.submitted_playback_end().is_some()
            || self.session.local_can_control() != Some(true)
            || !self
                .playback_coordination
                .commands_authorized(&self.session)
        {
            return None;
        }
        let (epoch, attempt_id, media_generation) = self.player.retained_end_frame()?;
        let file = self.last_local_file_update.as_ref()?;
        let duration = file.duration_seconds.filter(|d| d.is_finite() && *d > 0.)?;
        let clock = self.current_room_playstate_with_ping_now()?;
        if clock.paused != Some(false) || clock.position? + offset < duration {
            return None;
        }
        let events = &self.ordered_player_events;
        let scope = self.session.playback_scope()?;
        let binding = events.completion_bindings.get(&attempt_id)?;
        if self.playback_coordination.awaiting_ordered_snapshot
            || events.attachment_epoch != Some(epoch)
            || !events.attempt_owns_transport(attempt_id, media_generation)
            || events.attempts.get(&attempt_id)?.logical_ownership_revoked
            || binding.media_generation != media_generation
            || !binding.selection.belongs_to_join(&self.session)
            || !binding.selection.matches_current(&self.session)
        {
            return None;
        }
        Some(PendingNaturalPlaybackCompletion {
            scope: Some(scope),
            attempt_id: Some(attempt_id),
            media_generation: Some(media_generation),
            selection: binding.selection.clone(),
            canonical_playlist_epoch: self.session.current_room_playlist_canonical_epoch(),
            completed_file: Some(file.clone()),
            terminal_position_seconds: None,
        })
    }

    /// Confirms an already-playing direct file as the first canonical
    /// selection after the application's source-resolution check. The first
    /// readiness snapshot can also arrive after the load. Neither a terminal
    /// observation nor a later selection/replay can adopt this scope.
    pub fn confirm_initial_playlist_selection_for_current_player(&mut self) -> bool {
        if !self.session.is_active()
            || self.session.has_pending_playlist_index_reset_intent()
            || self.pending_natural_playback_completion.is_some()
            || self.player.retained_end_frame().is_some()
            || self.ordered_player_events.transport.eof_reached == SnapshotField::Known(true)
            || self.ordered_player_events.transport.phase
                == SnapshotField::Known(sorotte_player_api::PlayerTransportPhase::Ended)
        {
            return false;
        }
        let current = OrderedCompletionSelection::capture(&self.session);
        let Some(target) = current.target.as_deref() else {
            return false;
        };
        if !self.last_local_file_update.as_ref().is_some_and(|file| {
            crate::runtime::local_actions::local_file_matches_playlist_target(file, target)
        }) {
            return false;
        }
        let Some(attempt_id) = self.ordered_player_events.transport_owner_attempt else {
            return false;
        };
        let Some(binding) = self
            .ordered_player_events
            .completion_bindings
            .get_mut(&attempt_id)
        else {
            return false;
        };
        if binding.selection.target.is_some() {
            // Complete only the missing epoch on the exact same join and
            // occurrence. Never replace an epoch or rebind at completion.
            if binding.selection.membership_epoch.is_some() || current.membership_epoch.is_none() {
                return false;
            }
            let mut initial = current;
            let membership = initial.membership_epoch.take();
            if binding.selection != initial {
                return false;
            }
            binding.selection.membership_epoch = membership;
            return true;
        }
        if binding.selection.room.is_some() && binding.selection.room != current.room {
            return false;
        }
        binding.selection = current;
        true
    }

    fn native_seek_is_current(
        &self,
        fence: &PendingNativePlayerAuthorityFence,
        now_seconds: f64,
    ) -> bool {
        fence.connection_generation == self.playback_coordination.connection_generation
            && fence.authority
                == RuntimePlaybackCoordination::current_native_player_authority_state(&self.session)
            && (0.0..=MAX_DESYNC_POSITION_SAMPLE_AGE_SECONDS)
                .contains(&(now_seconds - fence.first_observed_at_seconds))
            && self.session.is_active()
            && !self.session.awaiting_room_playback()
            && !self.session.has_pending_playlist_index_reset_intent()
            && !self
                .session
                .model
                .reconnect
                .state_restore_validation_pending
            && self
                .playback_coordination
                .current_connection_local_control_is_authorized(&self.session)
            && !self.readiness_gate_holds_current_playback()
    }

    // A settled phase and the first post-seek position can arrive in
    // separate batches. Wait for fresh evidence before correcting drift.
    pub(in crate::runtime) fn awaiting_native_seek_sample(&self, now_seconds: f64) -> bool {
        self.ordered_player_events
            .native_seek
            .as_ref()
            .is_some_and(|fence| {
                (self.ordered_player_events.before_early_jump.is_none()
                    || now_seconds - fence.first_observed_at_seconds <= SEEK_EDGE_GRACE_SECONDS)
                    && self.native_seek_is_current(fence, now_seconds)
            })
    }

    // Classify the original ordered delta before replacing the session's
    // position baseline. A physical seek has already moved the player. Send
    // the same causal State as a UI seek without seeking mpv a second time.
    fn observe_native_seek(
        &mut self,
        delta: &PlayerTransportDelta,
        now_seconds: f64,
    ) -> Result<(), PlayerError> {
        use crate::native_seek::transport_update_from_delta;

        let events = &mut self.ordered_player_events;
        // Deltas are already projected into room coordinates at batch entry.
        let update = transport_update_from_delta(delta.clone(), 0.0);
        let from_seek = events.seek_tracker.seeking_since_anchor;
        let previous = events.seek_tracker.position_anchor;
        let seek_position = events.seek_tracker.observe(update).seek_position();
        // An observed seek edge can be produced by a room command too.
        // Retain ownership across completion, which can precede the first
        // stable position, and retire evidence on a new room decision.
        if !events.submitted_completion_seeks.is_empty() {
            events.native_seek = None;
            events.before_early_jump = None;
        } else if !from_seek {
            if events.before_early_jump.is_some_and(|anchor| {
                events.seek_tracker.media_generation != Some(anchor.media_generation)
                    || events.seek_tracker.position_anchor.is_none()
                    || events.native_seek.as_ref().is_none_or(|fence| {
                        !(0.0..=SEEK_EDGE_GRACE_SECONDS)
                            .contains(&(now_seconds - fence.first_observed_at_seconds))
                    })
            }) {
                events.before_early_jump = None;
                events.native_seek = None;
            }
            if events.seek_tracker.seeking_since_anchor {
                if let Some(anchor) = events.before_early_jump.take() {
                    // Reclassify the settled position against the last sample
                    // before the jump, retaining the original authority fence.
                    events.seek_tracker.position_anchor = Some(anchor);
                } else {
                    events.native_seek = Some(PendingNativePlayerAuthorityFence::for_seek(
                        now_seconds,
                        self.playback_coordination.connection_generation,
                        &self.session,
                    ));
                }
            } else {
                if seek_position.is_some() {
                    events.before_early_jump = previous;
                    events.native_seek = Some(PendingNativePlayerAuthorityFence::for_seek(
                        now_seconds,
                        self.playback_coordination.connection_generation,
                        &self.session,
                    ));
                }
                // A jump alone, even when repeated, cannot publish a seek.
                return Ok(());
            }
        }
        if events.seek_tracker.seeking_since_anchor {
            return Ok(());
        }
        let Some(fence) = events.native_seek.take() else {
            return Ok(());
        };
        let Some(position) = seek_position else {
            return Ok(());
        };
        if !self.native_seek_is_current(&fence, now_seconds)
            || self
                .playback_coordination
                .coordinator
                .ordinary_correction_blocked()
            || self
                .session
                .current_room_playstate_at(now_seconds)
                .and_then(|state| state.position)
                .is_none_or(|room| {
                    let duration = self
                        .last_local_file_update
                        .as_ref()
                        .and_then(|file| file.duration_seconds);
                    let expected = self
                        .playback_coordination
                        .reachable_room_position(room, duration);
                    (expected - position).abs() <= 1.0
                })
        {
            return Ok(());
        }
        self.playback_coordination.clear_local_transport_echo();
        let snapshot = self.session.snapshot_local_action_state();
        let actions = self.session.runtime_actions_for_local_seek(position);
        let state = self.causal_state_for_local_seek_actions(&actions);
        self.dispatch_local_seek_with_session_rollback(snapshot, &[], state)
    }

    pub(super) fn record_ordered_playback_projection(&mut self, delta: &PlayerTransportDelta) {
        let update = PlayerPlaybackTelemetryUpdate {
            paused: delta.logical_pause,
            position_seconds: delta.position_seconds,
            playback_rate: delta.playback_rate,
            paused_for_cache: delta.paused_for_cache,
            cache_buffering_percent: delta.cache_percentage,
        };
        self.record_player_playback_projection(update);
    }

    pub(super) fn apply_ordered_coordination_actions(
        &mut self,
        mut actions: Vec<PlaybackCoordinatorAction>,
        now_seconds: f64,
        first_error: &mut Option<PlayerError>,
    ) {
        self.playback_coordination
            .fence_playlist_predecessor_actions(&self.session, &mut actions);
        if let Err(error) = self.handle_latest_player_readiness_observation()
            && first_error.is_none()
        {
            *first_error = Some(error);
        }
        if let Err(error) = self.promote_pending_native_play_before_pause_correction(&mut actions)
            && first_error.is_none()
        {
            *first_error = Some(error);
        }
        self.preserve_native_pause_before_unpause_correction(&mut actions, now_seconds);
        if let Err(error) = self.report_playback_barrier_observations(&actions)
            && first_error.is_none()
        {
            *first_error = Some(crate::control::client_effect_player_error(error));
        }
        if let Err(error) = self.execute_playback_coordinator_actions(actions, now_seconds)
            && first_error.is_none()
        {
            *first_error = Some(error);
        }
    }

    pub(super) fn apply_ordered_snapshot(
        &mut self,
        snapshot: &sorotte_player_api::PlayerAuthoritativeSnapshot,
        now_seconds: f64,
        first_error: &mut Option<PlayerError>,
    ) {
        // A reacquisition is a replacement proof boundary. A terminal edge
        // from the discarded prefix cannot safely drive an application side
        // effect after the snapshot has established a possibly newer owner.
        self.pending_natural_playback_completion = None;
        let previous_file = self.last_local_file_update.clone();
        let snapshot_file = match (&snapshot.active_load, &snapshot.current_path) {
            (SnapshotField::Known(active), SnapshotField::Known(path))
                if active.physical_file_loaded =>
            {
                Some(LocalFileUpdate::new(path.clone()).with_path(path.clone()))
            }
            _ => None,
        };
        let matching_pending_file = snapshot_file.as_ref().and_then(|snapshot_file| {
            self.pending_ordered_local_file_updates
                .pending()
                .iter()
                .rev()
                .find(|pending| local_file_updates_share_identity(pending, snapshot_file))
                .cloned()
        });
        let had_matching_pending_file = matching_pending_file.is_some();
        let recovered_file = matching_pending_file.or_else(|| snapshot_file.clone());

        let may_bind_initial_snapshot = !self.ordered_player_events.completion_binding_initialized
            && !self.session.has_pending_playlist_index_reset_intent();
        self.ordered_player_events.rebase_snapshot(snapshot);
        if let SnapshotField::Known(active) = snapshot.active_load {
            self.ordered_player_events.bind_completion_selection(
                active.attempt_id,
                active.media_generation,
                active.command_id,
                &self.session,
                may_bind_initial_snapshot,
            );
        }
        self.observe_pending_reconnect_rate_reset(snapshot_known_copy(
            &snapshot.transport.playback_rate,
        ));
        self.pending_player_playback_telemetry_updates = EffectOutbox::default();
        self.pending_ordered_local_file_updates = EffectOutbox::default();
        self.session
            .replace_player_playback_telemetry_from_authoritative_snapshot(
                &PlayerPlaybackTelemetryUpdate {
                    paused: snapshot_known_copy(&snapshot.transport.logical_pause),
                    position_seconds: snapshot_known_copy(&snapshot.transport.position_seconds),
                    playback_rate: snapshot_known_copy(&snapshot.transport.playback_rate),
                    paused_for_cache: snapshot_known_copy(&snapshot.transport.paused_for_cache),
                    cache_buffering_percent: snapshot_known_copy(
                        &snapshot.transport.cache_percentage,
                    ),
                },
            );
        self.last_local_file_update.clone_from(&recovered_file);
        if let Some(recovered_file) = recovered_file
            && (had_matching_pending_file
                || previous_file.as_ref().is_none_or(|previous| {
                    !local_file_updates_share_identity(previous, &recovered_file)
                }))
        {
            self.pending_ordered_local_file_updates
                .push_back(recovered_file);
        }
        let actions = self
            .playback_coordination
            .rebase_ordered_transport_snapshot(&snapshot.transport, now_seconds);
        self.apply_ordered_coordination_actions(actions, now_seconds, first_error);
    }

    pub(super) fn apply_ordered_event(
        &mut self,
        event: SequencedPlayerEvent,
        now_seconds: f64,
        first_error: &mut Option<PlayerError>,
    ) {
        match event.event {
            PlayerEvent::AttachmentReplaced { .. } | PlayerEvent::EventGapDetected => {
                self.pending_natural_playback_completion = None;
                self.pending_player_playback_telemetry_updates = EffectOutbox::default();
                self.session
                    .replace_player_playback_telemetry_from_authoritative_snapshot(
                        &PlayerPlaybackTelemetryUpdate::default(),
                    );
                self.playback_coordination
                    .fence_ordered_transport_until_snapshot(now_seconds);
            }
            PlayerEvent::LocalFileChanged {
                attempt_id,
                media_generation,
                update,
            } => {
                if self
                    .pending_natural_playback_completion
                    .as_ref()
                    .is_some_and(|pending| {
                        pending.attempt_id != Some(attempt_id)
                            || pending.media_generation != Some(media_generation)
                    })
                {
                    self.pending_natural_playback_completion = None;
                }
                if !self
                    .ordered_player_events
                    .attempt_owns_transport(attempt_id, media_generation)
                {
                    return;
                }
                self.last_local_file_update = Some(update.clone());
                self.pending_ordered_local_file_updates.push_back(update);
            }
            PlayerEvent::TransportDelta(delta) => {
                let Some(accepted) = self.ordered_player_events.apply_delta_if_owned(delta) else {
                    return;
                };
                if self.playback_coordination.awaiting_ordered_snapshot {
                    return;
                }
                if accepted.seeking == Some(true)
                    || accepted.eof_reached == Some(false)
                    || accepted.logical_pause == Some(false)
                    || accepted.paused_for_cache == Some(true)
                {
                    self.invalidate_pending_natural_playback_completion();
                }
                self.observe_pending_reconnect_rate_reset(accepted.playback_rate);
                let transport = self.ordered_player_events.transport.clone();
                let actions = self.playback_coordination.observe_ordered_transport_delta(
                    &transport,
                    &accepted,
                    now_seconds,
                );
                if let Err(error) = self.observe_native_seek(&accepted, now_seconds) {
                    first_error.get_or_insert(error);
                }
                self.record_ordered_playback_projection(&accepted);
                self.apply_ordered_coordination_actions(actions, now_seconds, first_error);
            }
            PlayerEvent::LoadAttemptBound {
                attempt_id,
                media_generation,
                command_id,
                playlist_entry_id,
            } => {
                self.ordered_player_events.install_attempt(
                    attempt_id,
                    OrderedLoadInstall {
                        media_generation,
                        command_id,
                        playlist_entry_id: Some(playlist_entry_id),
                        owns_transport: false,
                        semantic_load_result: None,
                        logical_ownership_revoked: false,
                    },
                );
                self.ordered_player_events.bind_completion_selection(
                    attempt_id,
                    media_generation,
                    command_id,
                    &self.session,
                    true,
                );
            }
            PlayerEvent::LoadAttemptStarting {
                attempt_id,
                media_generation,
                command_id,
                playlist_entry_id,
                owns_transport,
            } => {
                self.ordered_player_events.install_attempt(
                    attempt_id,
                    OrderedLoadInstall {
                        media_generation,
                        command_id,
                        playlist_entry_id: Some(playlist_entry_id),
                        owns_transport,
                        semantic_load_result: None,
                        logical_ownership_revoked: false,
                    },
                );
                self.ordered_player_events.bind_completion_selection(
                    attempt_id,
                    media_generation,
                    command_id,
                    &self.session,
                    true,
                );
            }
            PlayerEvent::LoadAttemptActive {
                attempt_id,
                media_generation,
                command_id,
                playlist_entry_id,
            } => {
                self.ordered_player_events.install_attempt(
                    attempt_id,
                    OrderedLoadInstall {
                        media_generation,
                        command_id,
                        playlist_entry_id: Some(playlist_entry_id),
                        owns_transport: true,
                        semantic_load_result: None,
                        logical_ownership_revoked: false,
                    },
                );
                self.ordered_player_events.bind_completion_selection(
                    attempt_id,
                    media_generation,
                    command_id,
                    &self.session,
                    true,
                );
                if self
                    .ordered_player_events
                    .attempt_can_clear_timeout_player_failure(attempt_id, media_generation)
                {
                    self.playback_coordination
                        .clear_timeout_player_failure_for_recovered_load(media_generation);
                }
            }
            PlayerEvent::LoadAttemptLogicalOwnershipRevoked {
                attempt_id,
                media_generation,
                ..
            } => self
                .ordered_player_events
                .revoke_logical_ownership(attempt_id, media_generation),
            PlayerEvent::LoadAttemptTerminal {
                attempt_id,
                media_generation,
                ..
            } => self
                .ordered_player_events
                .terminate_attempt(attempt_id, media_generation),
            PlayerEvent::LogicalPlaybackTerminal {
                attempt_id,
                media_generation,
                outcome,
            } => {
                let terminal_is_owned = self
                    .ordered_player_events
                    .attempts
                    .get(&attempt_id)
                    .is_some_and(|binding| binding.media_generation == media_generation);
                if terminal_is_owned {
                    if outcome == sorotte_player_api::PlayerPhysicalLoadOutcome::Ended
                        && let Some(selection) = self.ordered_player_events.completion_selection(
                            attempt_id,
                            media_generation,
                            &self.session,
                        )
                    {
                        self.pending_natural_playback_completion =
                            Some(PendingNaturalPlaybackCompletion {
                                scope: self.session.playback_scope(),
                                attempt_id: Some(attempt_id),
                                media_generation: Some(media_generation),
                                selection,
                                canonical_playlist_epoch: self
                                    .session
                                    .current_room_playlist_canonical_epoch(),
                                completed_file: self.last_local_file_update.clone(),
                                terminal_position_seconds: self
                                    .last_local_file_update
                                    .as_ref()
                                    .and_then(|file| file.duration_seconds)
                                    .filter(|duration| duration.is_finite() && *duration >= 0.0)
                                    .map(|duration| {
                                        (duration - self.local_playback_offset_seconds()).max(0.0)
                                    }),
                            });
                    } else {
                        self.pending_natural_playback_completion = None;
                    }
                    let mut terminal = self.ordered_player_events.transport.clone();
                    terminal.load_attempt_id = SnapshotField::Known(attempt_id);
                    terminal.media_generation = SnapshotField::Known(media_generation);
                    terminal.phase = SnapshotField::Known(match outcome {
                        sorotte_player_api::PlayerPhysicalLoadOutcome::Ended => {
                            sorotte_player_api::PlayerTransportPhase::Ended
                        }
                        sorotte_player_api::PlayerPhysicalLoadOutcome::Failed(_)
                        | sorotte_player_api::PlayerPhysicalLoadOutcome::TransportDisconnected => {
                            sorotte_player_api::PlayerTransportPhase::Failed
                        }
                        _ => sorotte_player_api::PlayerTransportPhase::Empty,
                    });
                    terminal.eof_reached = SnapshotField::Known(
                        outcome == sorotte_player_api::PlayerPhysicalLoadOutcome::Ended,
                    );
                    terminal.logical_pause = SnapshotField::Known(true);
                    self.ordered_player_events.transport = terminal.clone();
                    let terminal_delta = PlayerTransportDelta {
                        phase: snapshot_known_copy(&terminal.phase),
                        logical_pause: Some(true),
                        ..PlayerTransportDelta::default()
                    };
                    self.record_ordered_playback_projection(&terminal_delta);
                    let actions = self.playback_coordination.observe_ordered_transport_delta(
                        &terminal,
                        &terminal_delta,
                        now_seconds,
                    );
                    self.apply_ordered_coordination_actions(actions, now_seconds, first_error);
                }
            }
        }
    }

    pub(super) fn apply_ordered_semantic_outcome(
        &mut self,
        outcome: SequencedPlayerSemanticOutcome,
        now_seconds: f64,
        first_error: &mut Option<PlayerError>,
    ) {
        match outcome.outcome {
            PlayerSemanticOutcome::Command(command) => {
                self.ordered_player_events
                    .observe_completion_seek_result(command);
                if self
                    .playback_coordination
                    .apply_player_command_outcome(command, now_seconds)
                    && let Err(error) = self.report_player_command_failure_readiness(now_seconds)
                    && first_error.is_none()
                {
                    *first_error = Some(error);
                }
            }
            PlayerSemanticOutcome::LoadAttempt(load) => {
                self.ordered_player_events.ensure_attempt(
                    load.attempt_id,
                    load.media_generation,
                    load.command_id,
                );
                self.ordered_player_events.bind_completion_selection(
                    load.attempt_id,
                    load.media_generation,
                    load.command_id,
                    &self.session,
                    false,
                );
                self.ordered_player_events.mark_semantic_load_result(
                    load.attempt_id,
                    load.media_generation,
                    load.result,
                );
                match load.result {
                    PlayerLoadAttemptResult::Loaded => {}
                    PlayerLoadAttemptResult::Superseded => self
                        .ordered_player_events
                        .revoke_logical_ownership(load.attempt_id, load.media_generation),
                    PlayerLoadAttemptResult::Indeterminate => self
                        .ordered_player_events
                        .mark_indeterminate(load.attempt_id, load.media_generation),
                    PlayerLoadAttemptResult::Failed(_)
                    | PlayerLoadAttemptResult::NeverStarted
                    | PlayerLoadAttemptResult::TransportDisconnected => self
                        .ordered_player_events
                        .terminate_attempt(load.attempt_id, load.media_generation),
                }
            }
        }
    }

    pub(super) fn apply_ordered_player_event_batch(
        &mut self,
        batch: &PlayerEventBatch,
        now_seconds: f64,
    ) -> Result<Option<PlayerError>, PlayerError> {
        let projected = self.project_player_batch_to_room(batch);
        let batch = projected.as_ref();
        let mut prepared_consumer = self.ordered_player_events.clone();
        prepared_consumer.begin_batch(batch)?;
        prepared_consumer.validate_sequence_continuity(batch)?;
        self.ordered_player_events = prepared_consumer;
        if let Some(pending) = self.ordered_player_events.applied_unacknowledged_token
            && pending != batch.acknowledgement_token
        {
            return Err(ordered_batch_error(
                "adapter replaced an applied batch before acknowledgement",
            ));
        }
        if self.ordered_player_events.applied_unacknowledged_token
            == Some(batch.acknowledgement_token)
        {
            return Ok(None);
        }

        let mut first_error = None;
        if let Some(snapshot) = batch.authoritative_snapshot.as_ref()
            && self
                .ordered_player_events
                .should_rebase_snapshot(snapshot.sequence_boundary)
        {
            self.apply_ordered_snapshot(snapshot, now_seconds, &mut first_error);
        }

        for delivery in OrderedPlayerEventConsumer::merged_deliveries(batch) {
            let order = delivery.order();
            match delivery {
                OrderedPlayerDelivery::Event(event) => {
                    if self
                        .ordered_player_events
                        .event_is_covered_by_snapshot(order)
                        || order.sequence <= self.ordered_player_events.last_sequence
                    {
                        continue;
                    }
                    self.ordered_player_events.require_next_order(order)?;
                    self.apply_ordered_event(event, now_seconds, &mut first_error);
                    self.ordered_player_events.record_order(order);
                }
                OrderedPlayerDelivery::SemanticOutcome(outcome) => {
                    if self
                        .ordered_player_events
                        .semantic_outcome_was_applied(order)
                    {
                        continue;
                    }
                    if order.sequence > self.ordered_player_events.last_sequence {
                        self.ordered_player_events.require_next_order(order)?;
                    }
                    self.apply_ordered_semantic_outcome(outcome, now_seconds, &mut first_error);
                    self.ordered_player_events.record_semantic_outcome(order);
                }
            }
        }
        self.ordered_player_events.applied_unacknowledged_token = Some(batch.acknowledgement_token);
        Ok(first_error)
    }

    /// Applies an ordered batch through the exact production consumer.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn apply_ordered_player_event_batch_for_verification(
        &mut self,
        batch: &PlayerEventBatch,
        now_seconds: f64,
    ) -> Result<Option<PlayerError>, PlayerError> {
        self.apply_ordered_player_event_batch(batch, now_seconds)
    }

    pub(in crate::runtime) fn drain_ordered_player_events(
        &mut self,
        now_seconds: f64,
    ) -> Result<(), PlayerError> {
        loop {
            let Some(batch) = self.player.take_player_event_batch() else {
                return Ok(());
            };
            let application_error = self.apply_ordered_player_event_batch(&batch, now_seconds)?;
            self.player
                .acknowledge_player_event_batch(batch.acknowledgement_token)?;
            self.ordered_player_events.compact_acknowledged_delivery(
                batch.acknowledgement_token,
                batch.sequence_boundary,
            );
            if let Some(error) = application_error {
                return Err(error);
            }
        }
    }
}
