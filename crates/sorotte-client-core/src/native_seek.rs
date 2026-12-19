//! Native seek evidence shared by the desktop GUI and the managed player.
//! The caller owns command correlation and room authority.
use sorotte_player_api::{
    PlayerTransportDelta, PlayerTransportPhase, PlayerTransportTelemetryUpdate,
};

const ATTACHED_NATIVE_SEEK_THRESHOLD_SECONDS: f64 = 1.0;
const ATTACHED_NATIVE_SEEK_MAX_OBSERVATION_AGE_SECONDS: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionObservation {
    pub media_generation: u64,
    pub observed_at_seconds: f64,
    pub position_seconds: f64,
    pub phase: PlayerTransportPhase,
    pub playback_rate: f64,
    pub logical_pause: bool,
    pub paused_for_cache: bool,
    pub core_idle: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct NativeSeekTracker {
    pub media_generation: Option<u64>,
    pub last_observed_at_seconds: Option<f64>,
    pub phase: Option<PlayerTransportPhase>,
    pub playback_rate: Option<f64>,
    pub logical_pause: Option<bool>,
    pub paused_for_cache: Option<bool>,
    pub seeking: Option<bool>,
    pub core_idle: Option<bool>,
    pub position_anchor: Option<PositionObservation>,
    pub interval_disarmed: bool,
    pub seeking_since_anchor: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TransportObservationDisposition {
    Accepted {
        update: Box<PlayerTransportTelemetryUpdate>,
        native_seek_classification: Option<bool>,
    },
    Rejected,
}

impl TransportObservationDisposition {
    pub(crate) fn seek_position(&self) -> Option<f64> {
        match self {
            Self::Accepted {
                update,
                native_seek_classification,
            } if *native_seek_classification == Some(true) => update.position_seconds,
            _ => None,
        }
    }
}

impl NativeSeekTracker {
    fn position_observation(
        &self,
        media_generation: u64,
        observed_at_seconds: f64,
        position_seconds: f64,
    ) -> Option<PositionObservation> {
        if self.seeking? {
            return None;
        }
        Some(PositionObservation {
            media_generation,
            observed_at_seconds,
            position_seconds,
            phase: self.phase?,
            playback_rate: self.playback_rate?,
            logical_pause: self.logical_pause?,
            paused_for_cache: self.paused_for_cache?,
            core_idle: self.core_idle?,
        })
    }

    pub fn disarm_untrusted_position_evidence(&mut self) {
        self.position_anchor = None;
        self.interval_disarmed = true;
        self.seeking_since_anchor = false;
    }

    pub fn observe(
        &mut self,
        mut update: PlayerTransportTelemetryUpdate,
    ) -> TransportObservationDisposition {
        let Some(media_generation) = update.media_generation.map(|generation| generation.get())
        else {
            if update.position_seconds.is_some() {
                self.disarm_untrusted_position_evidence();
            }
            return TransportObservationDisposition::Rejected;
        };
        let same_media_generation = self.media_generation == Some(media_generation);
        if self
            .media_generation
            .is_some_and(|current_generation| media_generation < current_generation)
        {
            return TransportObservationDisposition::Rejected;
        }
        let observed_at_seconds = update
            .observed_at
            .map(|timestamp| timestamp.elapsed_since_adapter_start().as_secs_f64());
        let timestamp_regressed = same_media_generation
            && observed_at_seconds.is_some_and(|observed| {
                !observed.is_finite()
                    || self
                        .last_observed_at_seconds
                        .is_some_and(|latest| observed < latest)
            });

        if timestamp_regressed && update.position_seconds.is_some() {
            self.disarm_untrusted_position_evidence();
            update.position_seconds = None;
        }
        if !same_media_generation {
            *self = Self {
                media_generation: Some(media_generation),
                ..Self::default()
            };
        }
        if let Some(observed_at_seconds) = observed_at_seconds.filter(|seconds| seconds.is_finite())
        {
            self.last_observed_at_seconds = Some(
                self.last_observed_at_seconds
                    .map_or(observed_at_seconds, |latest| {
                        latest.max(observed_at_seconds)
                    }),
            );
        }

        let observation_is_fresh = update.observed_at.is_some_and(|timestamp| {
            let observed = timestamp.elapsed_since_adapter_start().as_secs_f64();
            let delivered = timestamp
                .delivery_reference_since_adapter_start()
                .as_secs_f64();
            let age = delivered - observed;
            observed.is_finite()
                && delivered.is_finite()
                && (0.0..=ATTACHED_NATIVE_SEEK_MAX_OBSERVATION_AGE_SECONDS).contains(&age)
        });
        let position_is_fresh =
            update.position_seconds.is_some_and(f64::is_finite) && observation_is_fresh;
        if update.position_seconds.is_some() && !position_is_fresh {
            self.disarm_untrusted_position_evidence();
            update.position_seconds = None;
        }
        if update.playback_rate.is_some() && !observation_is_fresh {
            update.playback_rate = None;
        }

        let previously_seeking = self.seeking == Some(true)
            || self.phase == Some(PlayerTransportPhase::Seeking)
            || self.seeking_since_anchor;
        let state_transition = update.phase.is_some_and(|phase| self.phase != Some(phase))
            || update
                .playback_rate
                .is_some_and(|rate| self.playback_rate != Some(rate))
            || update
                .logical_pause
                .is_some_and(|paused| self.logical_pause != Some(paused))
            || update
                .paused_for_cache
                .is_some_and(|paused| self.paused_for_cache != Some(paused))
            || update
                .core_idle
                .is_some_and(|core_idle| self.core_idle != Some(core_idle));

        if let Some(phase) = update.phase {
            self.phase = Some(phase);
        }
        if let Some(playback_rate) = update.playback_rate {
            self.playback_rate =
                (playback_rate.is_finite() && playback_rate > 0.0).then_some(playback_rate);
        }
        if let Some(logical_pause) = update.logical_pause {
            self.logical_pause = Some(logical_pause);
        }
        if let Some(paused_for_cache) = update.paused_for_cache {
            self.paused_for_cache = Some(paused_for_cache);
        }
        if let Some(seeking) = update.seeking {
            self.seeking = Some(seeking);
        }
        if let Some(core_idle) = update.core_idle {
            self.core_idle = Some(core_idle);
        }

        if self.phase == Some(PlayerTransportPhase::Loading) {
            self.disarm_untrusted_position_evidence();
            return TransportObservationDisposition::Accepted {
                update: Box::new(update),
                native_seek_classification: None,
            };
        }

        let currently_seeking =
            self.seeking == Some(true) || self.phase == Some(PlayerTransportPhase::Seeking);
        if currently_seeking {
            self.seeking_since_anchor = true;
            if let Some(anchor) = self.position_anchor.as_mut()
                && let Some(observed_at_seconds) = observed_at_seconds
            {
                anchor.observed_at_seconds = anchor.observed_at_seconds.max(observed_at_seconds);
            }
            return TransportObservationDisposition::Accepted {
                update: Box::new(update),
                native_seek_classification: None,
            };
        }
        if state_transition && !previously_seeking {
            self.interval_disarmed = true;
        }

        let Some(position_seconds) = update.position_seconds else {
            return TransportObservationDisposition::Accepted {
                update: Box::new(update),
                native_seek_classification: None,
            };
        };
        let observed_at_seconds = observed_at_seconds
            .expect("fresh position evidence always has a finite observation timestamp");
        let Some(current) =
            self.position_observation(media_generation, observed_at_seconds, position_seconds)
        else {
            self.position_anchor = None;
            self.interval_disarmed = true;
            return TransportObservationDisposition::Accepted {
                update: Box::new(update),
                native_seek_classification: Some(false),
            };
        };
        if !current.is_stable() {
            // mpv can report the new position while still refilling the
            // cache. It is neither confirmation nor a new motion baseline.
            if !self.seeking_since_anchor || current.phase != PlayerTransportPhase::Rebuffering {
                self.position_anchor = Some(current);
            }
            self.interval_disarmed = true;
            return TransportObservationDisposition::Accepted {
                update: Box::new(update),
                native_seek_classification: Some(false),
            };
        }
        if self.interval_disarmed && !self.seeking_since_anchor {
            self.position_anchor = Some(current);
            self.interval_disarmed = false;
            return TransportObservationDisposition::Accepted {
                update: Box::new(update),
                native_seek_classification: Some(false),
            };
        }

        let unexpected_position_jump = self.position_anchor.is_some_and(|previous| {
            previous.media_generation == current.media_generation
                && previous.is_stable()
                && current.observed_at_seconds >= previous.observed_at_seconds
                && (self.seeking_since_anchor || previous.same_motion_regime(current))
                && {
                    let elapsed_seconds =
                        current.observed_at_seconds - previous.observed_at_seconds;
                    let expected_advance = if previous.logical_pause {
                        0.0
                    } else {
                        elapsed_seconds * previous.playback_rate
                    };
                    let actual_advance = current.position_seconds - previous.position_seconds;
                    actual_advance < expected_advance - ATTACHED_NATIVE_SEEK_THRESHOLD_SECONDS
                        || actual_advance
                            > expected_advance + ATTACHED_NATIVE_SEEK_THRESHOLD_SECONDS
                }
        });
        self.position_anchor = Some(current);
        self.interval_disarmed = false;
        self.seeking_since_anchor = false;
        TransportObservationDisposition::Accepted {
            update: Box::new(update),
            native_seek_classification: Some(unexpected_position_jump),
        }
    }
}

impl PositionObservation {
    fn is_stable(self) -> bool {
        !self.paused_for_cache
            && self.playback_rate.is_finite()
            && self.playback_rate > 0.0
            && match self.phase {
                PlayerTransportPhase::Playing => !self.logical_pause && !self.core_idle,
                PlayerTransportPhase::ReadyPaused => self.logical_pause,
                _ => false,
            }
    }

    fn same_motion_regime(self, other: Self) -> bool {
        self.phase == other.phase
            && self.playback_rate == other.playback_rate
            && self.logical_pause == other.logical_pause
            && self.paused_for_cache == other.paused_for_cache
            && self.core_idle == other.core_idle
    }
}

pub fn transport_update_from_delta(
    delta: PlayerTransportDelta,
    user_offset_seconds: f64,
) -> sorotte_player_api::PlayerTransportTelemetryUpdate {
    let mut update = sorotte_player_api::PlayerTransportTelemetryUpdate {
        media_generation: delta.media_generation,
        observed_at: delta.observed_at,
        phase: delta.phase,
        position_seconds: delta.position_seconds,
        playback_rate: delta.playback_rate,
        logical_pause: delta.logical_pause,
        paused_for_cache: delta.paused_for_cache,
        cache_buffering_percent: delta.cache_percentage,
        seeking: delta.seeking,
        seekable: delta.seekable,
        timeline_kind: delta.timeline_kind,
        core_idle: delta.core_idle,
        demuxer_cache_idle: delta.demuxer_cache_idle,
        playback_restart_sequence: delta.playback_restart_sequence,
        eof_reached: delta.eof_reached,
        seekable_ranges: delta.seekable_ranges,
        known_live_seekable_window: delta.known_live_seekable_window,
        buffered_ahead_seconds: delta.buffered_duration_seconds,
        buffered_ahead_bytes: delta.buffered_bytes,
        input_rate_bytes_per_second: delta.input_rate_bytes_per_second,
        error_kind: delta.error_kind,
    };
    update.position_seconds = update
        .position_seconds
        .map(|position| position - user_offset_seconds);
    update.seekable_ranges = update.seekable_ranges.map(|ranges| {
        Vec::from_iter(
            ranges
                .into_iter()
                .map(|range| range.shifted(-user_offset_seconds)),
        )
    });
    update.known_live_seekable_window = update
        .known_live_seekable_window
        .map(|range| range.shifted(-user_offset_seconds));
    update
}
