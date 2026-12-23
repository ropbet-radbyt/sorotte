//! Local player offsets change coordinates, never canonical room transport.
use super::*;
use std::borrow::Cow;

fn shifted_position(position: f64, delta: f64) -> f64 {
    if position.is_finite() {
        (position + delta).max(0.0)
    } else {
        position
    }
}

fn shift_transport_snapshot(transport: &mut PlayerTransportSnapshot, delta: f64) {
    if let SnapshotField::Known(position) = &mut transport.position_seconds {
        *position = shifted_position(*position, delta);
    }
    if let SnapshotField::Known(ranges) = &mut transport.seekable_ranges {
        for range in ranges {
            *range = range.shifted(delta);
        }
    }
    if let SnapshotField::Known(range) = &mut transport.known_live_seekable_window {
        *range = range.shifted(delta);
    }
}

impl RuntimePlaybackCoordination {
    pub(super) fn before_first_frame(&self, room_position: f64) -> bool {
        room_position + self.local_offset_seconds < 0.
    }

    // The player can only acknowledge positions between its first and last
    // frames. Use the same room coordinates for targeting and seek detection.
    pub(super) fn reachable_room_position(&self, position: f64, duration: Option<f64>) -> f64 {
        let position = position.max(-self.local_offset_seconds);
        match duration.filter(|d| d.is_finite() && *d > 0.) {
            Some(end) => position.min((end - self.local_offset_seconds).max(0.)),
            None => position,
        }
    }

    fn shift_local_player_timeline(&mut self, delta: f64, held_end: Option<f64>) {
        // Ranges describe the same file. A sample taken before the move
        // cannot describe the decoder after it, even in new coordinates.
        if let Some(observation) = self.latest_observation.as_mut() {
            observation.position_seconds = None;
            if let Some(ranges) = observation.seekable_ranges.as_mut() {
                for range in ranges {
                    *range = range.shifted(delta);
                }
            }
            observation.known_live_seekable_window = observation
                .known_live_seekable_window
                .map(|range| range.shifted(delta));
        }
        // A paused seek can only be displaced after we have seen it
        // settle at the new offset. Keep the playing trajectory for progress.
        if self
            .unacknowledged_local_seek
            .as_ref()
            .is_some_and(|seek| seek.receipt.paused)
        {
            self.unacknowledged_local_seek_position_confirmed = false;
        }
        self.latest_position_observation = None;
        self.awaiting_offset_position = true;
        self.coordinator
            .shift_local_player_timeline(delta, held_end);
    }
}

impl<P, C> ClientRuntime<P, C>
where
    P: PlayerAdapter,
    C: ClientEffectSink,
{
    pub fn local_playback_offset_seconds(&self) -> f64 {
        self.playback_coordination.local_offset_seconds
    }

    /// The room coordinate used to change a local offset. An emitted seek is
    /// newer than its still-pending canonical echo, but cannot outrank a new
    /// canonical transport revision or a different playback membership.
    pub fn local_offset_room_position_at(&self, now_seconds: f64) -> f64 {
        let playback = &self.playback_coordination;
        playback
            .unacknowledged_local_seek
            .as_ref()
            .filter(|seek| playback.seek_is_pending(&self.session, seek))
            .map(|seek| playback.unacknowledged_seek_position_at(seek, now_seconds))
            .or_else(|| {
                self.session
                    .current_room_playstate_at(now_seconds)
                    .and_then(|state| state.position)
            })
            .or(self.session.model.playback.local_position)
            .unwrap_or(0.0)
    }

    pub(crate) fn holding_first_frame(&self, now_seconds: f64) -> bool {
        self.playback_coordination
            .before_first_frame(self.local_offset_room_position_at(now_seconds))
    }

    /// A held frame has no unique inverse in room time. Use the projected
    /// room clock for gestures and state reports while the player cannot
    /// represent it. An unrelated or superseded EOF carries no authority.
    pub(crate) fn held_room_position_at(&self, now: f64) -> Option<f64> {
        if self
            .pending_natural_playback_completion
            .as_ref()
            .is_some_and(|end| {
                end.selection.matches_current(&self.session)
                    && end.scope.as_ref().map(|s| s.membership_epoch)
                        == self.session.playback_scope().map(|s| s.membership_epoch)
            })
        {
            return self.session.current_room_playstate_at(now)?.position;
        }
        let offset = self.local_playback_offset_seconds();
        let duration = self
            .last_local_file_update
            .as_ref()
            .and_then(|file| file.duration_seconds);
        let clock = self
            .session
            .room_playstate_for_clipped_player_at(now, offset, duration)?;
        clock.position
    }

    /// Convert a canonical target only at the actual player command boundary.
    pub fn player_position_for_room(&self, position_seconds: f64) -> f64 {
        shifted_position(
            position_seconds,
            self.playback_coordination.local_offset_seconds,
        )
    }

    /// Apply a local synchronization offset without issuing a room seek.
    /// The setting survives transport reconnection and changes only on success.
    pub fn set_local_playback_offset_seconds(
        &mut self,
        offset_seconds: f64,
        now_seconds: f64,
    ) -> Result<bool, PlayerError> {
        if !offset_seconds.is_finite() || !now_seconds.is_finite() {
            return Err(PlayerError::OperationFailed(
                "local playback offset must be finite".to_owned(),
            ));
        }
        if offset_seconds == self.playback_coordination.local_offset_seconds {
            return Ok(false);
        }
        // Consume preceding physical samples in their original coordinates.
        self.drain_ordered_player_events(now_seconds)?;
        let room_position = self.local_offset_room_position_at(now_seconds);
        let player_target = room_position + offset_seconds;
        if !player_target.is_finite() {
            return Err(PlayerError::OperationFailed(
                "local playback offset exceeds the player timeline".to_owned(),
            ));
        }
        // A decoder parked at its own end need not emit another EOF.
        // Only moving it back into the file retires this physical proof.
        let held_duration = self
            .pending_natural_playback_completion
            .as_ref()
            .filter(|end| {
                end.selection.matches_current(&self.session)
                    || end.selection.awaiting_moved_index(&self.session)
            })
            .and_then(|end| end.completed_file.as_ref()?.duration_seconds)
            .or_else(|| {
                // Play and an offset change can arrive before the adapter
                // publishes EOF. Two targets past the same last frame are
                // still the same physical seek. Reissuing it clears EOF.
                let duration = self.last_local_file_update.as_ref()?.duration_seconds?;
                (duration > 0. && room_position + self.local_playback_offset_seconds() >= duration)
                    .then_some(duration)
            });
        let held_end =
            if let Some(duration) = held_duration.filter(|duration| player_target >= *duration) {
                Some((duration - offset_seconds).max(0.))
            } else {
                self.interrupt_playback_recovery(now_seconds)?;
                self.player_mut().set_position(player_target.max(0.0))?;
                self.playback_coordination.releasing_end_frame |= held_duration.is_some();
                self.invalidate_pending_natural_playback_completion();
                None
            };
        self.commit_local_offset(offset_seconds, held_end);
        Ok(true)
    }

    /// The adapter can still deliver pre-command positions after a seek.
    /// Resume publishing only once a fresh sample agrees with the current
    /// room trajectory (including any more recent explicit seek).
    pub(in crate::runtime) fn awaiting_local_offset_position(&mut self, now_seconds: f64) -> bool {
        if !self.playback_coordination.awaiting_offset_position {
            return false;
        }
        if let Some(position) = self.projected_local_position_at(now_seconds)
            && self
                .playback_coordination
                .coordinator
                .position_matches_target(position, self.local_offset_room_position_at(now_seconds))
        {
            self.playback_coordination.awaiting_offset_position = false;
        }
        self.playback_coordination.awaiting_offset_position
    }

    pub(super) fn commit_local_offset(&mut self, offset_seconds: f64, held_end: Option<f64>) {
        let delta = self.playback_coordination.local_offset_seconds - offset_seconds;
        self.playback_coordination.local_offset_seconds = offset_seconds;
        let transport = &mut self.ordered_player_events.transport;
        transport.position_seconds = SnapshotField::Unavailable;
        shift_transport_snapshot(transport, delta);
        self.playback_coordination
            .shift_local_player_timeline(delta, held_end);
        self.session.model.playback.local_position = None;
        if let Some(update) = self.pending_player_playback_telemetry_updates.back_mut() {
            update.position_seconds = None;
        }
    }

    pub fn room_position_for_player(&self, position_seconds: f64) -> f64 {
        shifted_position(
            position_seconds,
            -self.playback_coordination.local_offset_seconds,
        )
    }

    pub(in crate::runtime) fn project_player_batch_to_room<'a>(
        &self,
        batch: &'a PlayerEventBatch,
    ) -> Cow<'a, PlayerEventBatch> {
        if self.playback_coordination.local_offset_seconds == 0.0 {
            return Cow::Borrowed(batch);
        }
        let delta = -self.playback_coordination.local_offset_seconds;
        let mut projected = batch.clone();
        if let Some(snapshot) = projected.authoritative_snapshot.as_mut() {
            shift_transport_snapshot(&mut snapshot.transport, delta);
        }
        for event in &mut projected.events {
            if let PlayerEvent::TransportDelta(transport) = &mut event.event {
                transport.position_seconds = transport
                    .position_seconds
                    .map(|position| shifted_position(position, delta));
                if let Some(ranges) = transport.seekable_ranges.as_mut() {
                    for range in ranges {
                        *range = range.shifted(delta);
                    }
                }
                transport.known_live_seekable_window = transport
                    .known_live_seekable_window
                    .map(|range| range.shifted(delta));
            }
        }
        Cow::Owned(projected)
    }
}
