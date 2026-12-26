//! Stream recovery owns interrupted-network evidence, attempt counts and the
//! cache-progress watchdog. Inputs are current physical load identity, accepted
//! positions and cache/seek observations; outputs are bounded same-generation
//! reload attempts. New attachment/load, seek, progress or terminal completion
//! resets the corresponding evidence; it never advances a shared playlist.
use super::*;
use sorotte_player_api::recovery::{RecoveryBudget, StallTimer};

#[derive(Clone, Copy)]
pub(super) enum NetworkReload {
    Interrupted,
    YoutubeStartup(usize),
    YoutubeSeek,
}

impl MpvAdapter {
    pub(super) fn interrupted_network_stream_recovery_load_command(
        &self,
        path: &str,
        resume_position_seconds: f64,
        reason: NetworkReload,
    ) -> Value {
        let mut options = self.network_media_options_map();
        // Only pay for a format probe when refreshing an interrupted stream.
        // Append to the player's options for this file, preserving user settings.
        if sorotte_player_api::YoutubeVideo::from_playlist_url(path).is_some() {
            options.insert("end".into(), json!("none"));
            options.insert("ytdl-raw-options-append".into(), json!("check-formats="));
            // Give the player only its previous playlist ID. Missing or stale
            // Lua state leaves mpv's normal checked extraction intact.
            if matches!(reason, NetworkReload::YoutubeSeek)
                && let Some(entry) = self.active_playlist_entry_id
            {
                options.insert(
                    "script-opts-append".into(),
                    json!(format!("sorotte_network_options-seek={entry}")),
                );
            }
        }
        options.insert(
            "start".to_owned(),
            Value::String(resume_position_seconds.to_string()),
        );
        json!([
            MPV_COMMAND_LOADFILE,
            path,
            MPV_LOADFILE_REPLACE,
            -1,
            Value::Object(options)
        ])
    }

    fn can_recover_vod(&self, active: &crate::lifecycle::LoadAttempt) -> bool {
        active.attachment_epoch == self.lifecycle_epoch()
            && !active.state.is_terminal()
            && active.superseded_by.is_none()
            && !active.logical_ownership_revoked
            && self.network_cache_stall_is_not_known_live(active.media_generation)
    }

    // A YouTube seek into a gap behind the current cache can report the
    // requested time indefinitely without ever entering paused-for-cache.
    // Only reopen for the exact outstanding command and physical file.
    pub(super) fn maintain_youtube_seek(&mut self, now: Instant) {
        let Some((attempt_id, command_id)) = self.stream_recovery.youtube_seek else {
            return;
        };
        let Some(command) = self
            .pending_tracked_commands
            .iter()
            .find(|c| c.id == command_id)
        else {
            self.stream_recovery.youtube_seek = None;
            return;
        };
        let TrackedCommandKind::Seek {
            target_seconds,
            seeking_finished: false,
            position_in_tolerance: true,
        } = command.kind
        else {
            return;
        };
        if !command
            .accepted_at
            .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_secs(2))
        {
            return;
        }
        let Some(active) = self.player_lifecycle.active_attempt() else {
            return;
        };
        let generation = active.media_generation;
        let state = &self.observed_state;
        if active.id != attempt_id
            || self.active_load_attempt_id != Some(attempt_id)
            || !self.active_file_loaded
            || !self.can_recover_vod(active)
            || command.media_generation != Some(generation)
            || state.seeking != Some(true)
            || state.eof_reached == Some(true)
            || state.buffered_ahead_seconds.is_some_and(|s| s > 0.0)
            || !state
                .duration_seconds
                .is_some_and(|s| s.is_finite() && target_seconds >= 0.0 && target_seconds < s)
            || self.current_path.as_deref() != Some(active.requested_target.as_str())
            || sorotte_player_api::YoutubeVideo::from_playlist_url(&active.requested_target)
                .is_none()
        {
            return;
        }
        let Some(ranges) = state.seekable_ranges.as_deref() else {
            return;
        };
        if !ranges.iter().any(|r| r.start_seconds > target_seconds)
            || ranges
                .iter()
                .any(|r| (r.start_seconds..=r.end_seconds).contains(&target_seconds))
        {
            return;
        }
        self.stream_recovery.youtube_seek = None;
        self.reload_network_stream(
            generation,
            active.requested_target.clone(),
            target_seconds,
            NetworkReload::YoutubeSeek,
        );
    }

    fn unplayed_youtube_startup(
        &self,
        startup: YoutubeStartup,
        active: &crate::lifecycle::LoadAttempt,
    ) -> bool {
        active.id == startup.attempt_id
            && self.can_recover_vod(active)
            && (!self.active_generation_has_restarted
                || (startup.loaded_at.is_none_or(|t| t.elapsed() <= Duration::from_secs(10))
                    && self.observed_state.logical_pause != Some(false)))
            && self.retained_completion_playing_attempt != Some(active.id)
            // A delayed track can fail after the other track has filled the
            // cache. Buffered bytes only establish a playable start once mpv
            // has also signalled its first playback-restart.
            && !(self.active_generation_has_restarted
                && self.observed_state.buffered_ahead_seconds.is_some_and(|s| s > 0.5))
    }

    // time-pos, duration and eof-reached can arrive in different IPC batches.
    // Keep a possible failed-open endpoint private until the startup check
    // runs. Once emitted, a seek edge and this sample can move the whole room.
    pub(super) fn hold_youtube_startup_position(&self, position: f64) -> bool {
        let Some(startup) = self.stream_recovery.youtube_startup else {
            return false;
        };
        position > 0.5
            && self
                .player_lifecycle
                .active_attempt()
                .is_some_and(|active| self.unplayed_youtube_startup(startup, active))
            && self.observed_state.duration_seconds.is_none_or(|duration| {
                duration > INTERRUPTED_NETWORK_STREAM_MINIMUM_REMAINING_SECONDS
                    && (duration - position).abs() <= 0.5
            })
    }

    // A video may require a manifest skipped on the first pass. Reopen only
    // the matching, still-owned attempt and never repeat the fast selection.
    pub(super) fn retry_fast_youtube_open(&mut self, id: LoadAttemptId) -> bool {
        if !self
            .stream_recovery
            .youtube_startup
            .is_some_and(|startup| startup.attempt_id == id && startup.fast_extraction)
        {
            return false;
        }
        let Some(attempt) = self.player_lifecycle.load_attempts.get(&id) else {
            return false;
        };
        if !self.can_recover_vod(attempt)
            || attempt.semantic_load_result.is_some()
            || !matches!(attempt.state, crate::lifecycle::LoadAttemptState::Starting)
        {
            return false;
        }
        self.reload_network_stream(
            attempt.media_generation,
            attempt.requested_target.clone(),
            0.0,
            NetworkReload::YoutubeStartup(1),
        )
    }

    // With keep-open, a failed delayed track open can look like a successful
    // load followed by a seek to the very end, before any playable frame.
    // Only the Sorotte-issued YouTube load may retry from the beginning.
    pub(super) fn maintain_youtube_startup(&mut self) {
        let Some(mut startup) = self.stream_recovery.youtube_startup else {
            return;
        };
        let Some(active) = self.player_lifecycle.active_attempt() else {
            return;
        };
        if active.id != startup.attempt_id
            || !self.active_file_loaded
            || self.active_load_attempt_id != Some(active.id)
        {
            return;
        }
        let generation = active.media_generation;
        let state = &self.observed_state;
        startup.loaded_at.get_or_insert_with(Instant::now);
        if !self.unplayed_youtube_startup(startup, active) {
            self.stream_recovery.youtube_startup = None;
            return;
        }
        // The normal rebuffer watchdog only starts after playback-restart.
        // During the initial cache pause require evidence of a *stationary*
        // first frame. A healthy slow download resets the timer.
        let stalled = if !self.active_generation_has_restarted
            && state.paused_for_cache == Some(true)
            && state.eof_reached != Some(true)
            && state
                .position_seconds
                .is_some_and(|s| (0.0..=0.5).contains(&s))
        {
            let now = Instant::now();
            let sample = NetworkCacheProgressSample::from_observed_state(state);
            let (timer, previous) = startup.stall.get_or_insert((StallTimer(now), sample));
            let progress = sample.made_progress_since(*previous);
            *previous = sample;
            timer.due(now, progress, Duration::from_secs(8))
        } else {
            startup.stall = None;
            false
        };
        self.stream_recovery.youtube_startup = Some(startup);
        let Some((position, duration)) = state.position_seconds.zip(state.duration_seconds) else {
            return;
        };
        if startup.retries >= MAX_CONSECUTIVE_INTERRUPTED_NETWORK_STREAM_RECOVERY_ATTEMPTS
            || duration <= INTERRUPTED_NETWORK_STREAM_MINIMUM_REMAINING_SECONDS
            || !duration.is_finite()
            || !position.is_finite()
            || (!stalled
                && ((duration - position).abs() > 0.5
                    || state.logical_pause != Some(true)
                    || state.eof_reached != Some(true)
                    || state.seeking == Some(true)))
            || self.current_path.as_deref() != Some(active.requested_target.as_str())
        {
            return;
        }
        let path = active.requested_target.clone();
        self.stream_recovery.youtube_startup = None;
        self.reload_network_stream(
            generation,
            path,
            0.0,
            NetworkReload::YoutubeStartup(startup.retries + 1),
        );
    }

    pub(super) fn observe_interrupted_network_stream_recovery_progress(
        &mut self,
        position_seconds: f64,
    ) {
        let generation = self.observation_media_generation();
        if let Some(recovery) = self
            .stream_recovery
            .interrupted_network_stream_recovery
            .as_mut()
            .filter(|recovery| Some(recovery.media_generation) == generation)
        {
            recovery.budget.observe_progress(
                &mut recovery.resume_position_seconds,
                position_seconds,
                INTERRUPTED_NETWORK_STREAM_RECOVERY_PROGRESS_SECONDS,
            );
        }
    }

    pub(super) fn refresh_network_stream_recovery_evidence(&mut self) {
        let attachment_epoch = self.lifecycle_epoch();
        let Some(active_attempt) = self.player_lifecycle.active_attempt().cloned() else {
            self.stream_recovery.network_stream_recovery_evidence = None;
            return;
        };
        let media_generation = active_attempt.media_generation;
        let identity_matches = self
            .stream_recovery
            .network_stream_recovery_evidence
            .as_ref()
            .is_some_and(|evidence| {
                evidence.attachment_epoch == attachment_epoch
                    && evidence.media_generation == media_generation
                    && evidence.load_attempt_id == active_attempt.id
            });
        if !identity_matches {
            self.stream_recovery.network_stream_recovery_evidence = None;
        }
        if active_attempt.attachment_epoch != attachment_epoch
            || active_attempt.state.is_terminal()
            || active_attempt.superseded_by.is_some()
        {
            self.stream_recovery.network_stream_recovery_evidence = None;
            return;
        }
        if self.timeline_kind == PlayerTimelineKind::SlidingLive
            || (self.ytdl_is_live
                && self.ytdl_is_live_metadata_generation == Some(media_generation))
        {
            self.stream_recovery.network_stream_recovery_evidence = None;
            return;
        }
        if !self.active_file_loaded {
            return;
        }
        if self.observed_state.seeking == Some(true) {
            return;
        }

        let position_seconds = self
            .observed_state
            .position_seconds
            .filter(|position| position.is_finite() && *position >= 0.0);
        if let Some(position_seconds) = position_seconds
            && let Some(evidence) = self
                .stream_recovery
                .network_stream_recovery_evidence
                .as_mut()
                .filter(|evidence| {
                    evidence.attachment_epoch == attachment_epoch
                        && evidence.media_generation == media_generation
                        && evidence.load_attempt_id == active_attempt.id
                })
        {
            evidence.position_seconds = position_seconds;
        }

        let Some(path) = self.current_path.clone() else {
            // mpv commonly clears path immediately before end-file. Keep the
            // last coherent evidence until that causal terminal is classified.
            return;
        };
        if !uses_network_media_options(&path) {
            self.stream_recovery.network_stream_recovery_evidence = None;
            return;
        }
        let Some(duration_seconds) = self
            .observed_state
            .duration_seconds
            .filter(|duration| duration.is_finite() && *duration > 0.0)
        else {
            return;
        };
        let Some(position_seconds) = position_seconds else {
            return;
        };
        self.stream_recovery.network_stream_recovery_evidence =
            Some(NetworkStreamRecoveryEvidence {
                attachment_epoch,
                media_generation,
                load_attempt_id: active_attempt.id,
                path,
                duration_seconds,
                position_seconds,
            });
    }

    pub(super) fn try_recover_interrupted_network_stream(
        &mut self,
        generation: PlayerMediaGeneration,
    ) -> bool {
        self.try_recover_network_stream_with_minimum_remaining(
            generation,
            INTERRUPTED_NETWORK_STREAM_MINIMUM_REMAINING_SECONDS,
        )
    }

    pub(super) fn observe_network_cache_pause_for_recovery(&mut self, paused_for_cache: bool) {
        if !paused_for_cache {
            self.stream_recovery.network_cache_stall = None;
            return;
        }
        let Some(media_generation) = self.observation_media_generation() else {
            return;
        };
        let is_recoverable_network_rebuffer = self.active_file_loaded
            && self.active_generation_has_restarted
            && self.network_cache_stall_is_not_known_live(media_generation)
            && self.observed_state.seeking != Some(true)
            && self
                .current_path
                .as_deref()
                .is_some_and(uses_network_media_options);
        if !is_recoverable_network_rebuffer {
            return;
        }
        if self
            .stream_recovery
            .network_cache_stall
            .is_none_or(|stall| stall.media_generation != media_generation)
        {
            self.stream_recovery.network_cache_stall = Some(NetworkCacheStall {
                media_generation,
                timer: StallTimer(Instant::now()),
                last_sample: NetworkCacheProgressSample::from_observed_state(&self.observed_state),
            });
        }
    }

    pub(super) fn network_cache_stall_recovery_delay(&self) -> Duration {
        let configured_wait = self
            .network_options
            .network_media_options
            .get("cache-pause-wait")
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| value.is_finite() && *value > 0.0)
            .and_then(|value| Duration::try_from_secs_f64(value).ok())
            .unwrap_or_default();
        NETWORK_CACHE_STALL_RECOVERY_DELAY.max(
            configured_wait
                .checked_add(NETWORK_CACHE_STALL_RECOVERY_MARGIN)
                .unwrap_or(Duration::MAX),
        )
    }

    pub(super) fn network_cache_stall_is_not_known_live(
        &self,
        media_generation: PlayerMediaGeneration,
    ) -> bool {
        self.timeline_kind != PlayerTimelineKind::SlidingLive
            && !(self.ytdl_is_live
                && self.ytdl_is_live_metadata_generation == Some(media_generation))
    }

    pub(super) fn maintain_network_cache_stall_recovery(&mut self) {
        let Some(stall) = self.stream_recovery.network_cache_stall else {
            return;
        };
        let still_stalled = self.observation_media_generation() == Some(stall.media_generation)
            && self.active_file_loaded
            && self.active_generation_has_restarted
            && self.network_cache_stall_is_not_known_live(stall.media_generation)
            && self.observed_state.paused_for_cache == Some(true)
            && self.observed_state.seeking != Some(true)
            && self.observed_state.eof_reached != Some(true)
            && self.observed_state.cache_eof != Some(true)
            && self
                .current_path
                .as_deref()
                .is_some_and(uses_network_media_options);
        if !still_stalled {
            self.stream_recovery.network_cache_stall = None;
            return;
        }

        let sample = NetworkCacheProgressSample::from_observed_state(&self.observed_state);
        let delay = self.network_cache_stall_recovery_delay();
        let Some(active) = self.stream_recovery.network_cache_stall.as_mut() else {
            return;
        };
        let progress = sample.made_progress_since(active.last_sample);
        active.last_sample = sample;
        if active.timer.due(Instant::now(), progress, delay)
            && self.try_recover_stalled_network_stream(stall.media_generation)
        {
            self.stream_recovery.network_cache_stall = None;
        }
    }

    /// Returns the number of bounded same-generation network reload attempts
    /// made since the most recent logical media load.
    pub fn network_stream_recovery_attempt_count(&self) -> usize {
        self.stream_recovery
            .interrupted_network_stream_recovery
            .map_or(0, |recovery| recovery.budget.total_attempts)
    }

    pub(super) fn invalidate_network_stream_recovery_position_for_seek(&mut self) {
        // A seek makes the previously observed time-pos causally stale. Keep
        // recovery disabled until mpv publishes a fresh post-seek time-pos and
        // leaves its seeking state.
        self.stream_recovery.network_stream_recovery_evidence = None;
        self.observed_state.position_seconds = None;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct InterruptedNetworkStreamRecovery {
    pub(super) media_generation: PlayerMediaGeneration,
    pub(super) latest_attempt_id: LoadAttemptId,
    pub(super) resume_position_seconds: f64,
    pub(super) budget: RecoveryBudget,
}

#[derive(Clone, PartialEq)]
pub(super) struct NetworkStreamRecoveryEvidence {
    pub(super) attachment_epoch: PlayerAttachmentEpoch,
    pub(super) media_generation: PlayerMediaGeneration,
    pub(super) load_attempt_id: LoadAttemptId,
    pub(super) path: String,
    pub(super) duration_seconds: f64,
    pub(super) position_seconds: f64,
}

impl fmt::Debug for NetworkStreamRecoveryEvidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetworkStreamRecoveryEvidence")
            .field("attachment_epoch", &self.attachment_epoch)
            .field("media_generation", &self.media_generation)
            .field("load_attempt_id", &self.load_attempt_id)
            .field("path", &sorotte_secret::REDACTED_SECRET)
            .field("duration_seconds", &self.duration_seconds)
            .field("position_seconds", &self.position_seconds)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct NetworkCacheStall {
    pub(super) media_generation: PlayerMediaGeneration,
    pub(super) timer: StallTimer<Instant>,
    pub(super) last_sample: NetworkCacheProgressSample,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct NetworkCacheProgressSample {
    pub(super) position_seconds: Option<f64>,
    pub(super) buffered_ahead_seconds: Option<f64>,
    pub(super) buffered_ahead_bytes: Option<u64>,
    pub(super) cache_reader_position_seconds: Option<f64>,
    pub(super) cache_end_seconds: Option<f64>,
}

impl NetworkCacheProgressSample {
    pub(super) fn from_observed_state(state: &MpvObservedState) -> Self {
        Self {
            position_seconds: state.position_seconds,
            buffered_ahead_seconds: state.buffered_ahead_seconds,
            buffered_ahead_bytes: state.buffered_ahead_bytes,
            cache_reader_position_seconds: state.cache_reader_position_seconds,
            cache_end_seconds: state.cache_end_seconds,
        }
    }

    pub(super) fn made_progress_since(self, previous: Self) -> bool {
        fn f64_increased(current: Option<f64>, previous: Option<f64>) -> bool {
            match (current, previous) {
                (Some(current), Some(previous)) => {
                    current > previous + PLAYBACK_ADVANCEMENT_EPSILON_SECONDS
                }
                (Some(current), None) => current > PLAYBACK_ADVANCEMENT_EPSILON_SECONDS,
                _ => false,
            }
        }

        fn u64_increased(current: Option<u64>, previous: Option<u64>) -> bool {
            match (current, previous) {
                (Some(current), Some(previous)) => current > previous,
                (Some(current), None) => current > 0,
                _ => false,
            }
        }

        f64_increased(self.position_seconds, previous.position_seconds)
            || f64_increased(self.buffered_ahead_seconds, previous.buffered_ahead_seconds)
            || u64_increased(self.buffered_ahead_bytes, previous.buffered_ahead_bytes)
            || f64_increased(
                self.cache_reader_position_seconds,
                previous.cache_reader_position_seconds,
            )
            || f64_increased(self.cache_end_seconds, previous.cache_end_seconds)
    }
}

#[derive(Clone, Copy)]
pub(super) struct YoutubeStartup {
    pub(super) attempt_id: LoadAttemptId,
    pub(super) fast_extraction: bool,
    pub(super) loaded_at: Option<Instant>,
    pub(super) stall: Option<(StallTimer<Instant>, NetworkCacheProgressSample)>,
    pub(super) retries: usize,
}

#[derive(Default)]
pub(super) struct StreamRecoveryState {
    pub(super) youtube_startup: Option<YoutubeStartup>,
    pub(super) youtube_seek: Option<(LoadAttemptId, PlayerCommandId)>,
    pub(super) interrupted_network_stream_recovery: Option<InterruptedNetworkStreamRecovery>,
    pub(super) network_stream_recovery_evidence: Option<NetworkStreamRecoveryEvidence>,
    pub(super) network_cache_stall: Option<NetworkCacheStall>,
}

impl MpvAdapter {
    pub(super) fn try_recover_stalled_network_stream(
        &mut self,
        generation: PlayerMediaGeneration,
    ) -> bool {
        // A sustained, progress-free cache pause is independent evidence that
        // the request is dead, including near the media tail.
        self.try_recover_network_stream_with_minimum_remaining(
            generation,
            PLAYBACK_ADVANCEMENT_EPSILON_SECONDS,
        )
    }

    pub(super) fn try_recover_network_stream_with_minimum_remaining(
        &mut self,
        generation: PlayerMediaGeneration,
        minimum_remaining_seconds: f64,
    ) -> bool {
        let Some(active_attempt) = self.player_lifecycle.active_attempt().cloned() else {
            return false;
        };
        if active_attempt.media_generation != generation
            || active_attempt.state.is_terminal()
            || active_attempt.superseded_by.is_some()
        {
            return false;
        }
        self.refresh_network_stream_recovery_evidence();
        let Some(evidence) = self
            .stream_recovery
            .network_stream_recovery_evidence
            .as_ref()
            .filter(|evidence| {
                evidence.attachment_epoch == self.lifecycle_epoch()
                    && evidence.media_generation == generation
                    && evidence.load_attempt_id == active_attempt.id
            })
            .cloned()
        else {
            return false;
        };
        let NetworkStreamRecoveryEvidence {
            path,
            duration_seconds,
            position_seconds,
            ..
        } = evidence;
        if duration_seconds - position_seconds <= minimum_remaining_seconds {
            return false;
        }

        self.reload_network_stream(
            generation,
            path,
            position_seconds,
            NetworkReload::Interrupted,
        )
    }

    fn reload_network_stream(
        &mut self,
        generation: PlayerMediaGeneration,
        path: String,
        position_seconds: f64,
        reason: NetworkReload,
    ) -> bool {
        let mut budget = self
            .stream_recovery
            .interrupted_network_stream_recovery
            .filter(|recovery| recovery.media_generation == generation)
            .map_or_else(Default::default, |recovery| recovery.budget);
        if !budget.try_retry(
            MAX_CONSECUTIVE_INTERRUPTED_NETWORK_STREAM_RECOVERY_ATTEMPTS,
            MAX_TOTAL_INTERRUPTED_NETWORK_STREAM_RECOVERY_ATTEMPTS,
        ) {
            return false;
        }

        let command =
            self.interrupted_network_stream_recovery_load_command(&path, position_seconds, reason);
        let attachment_epoch = self.lifecycle_epoch();
        let baseline_playlist_entry_ids = self.capture_authoritative_playlist_baseline();
        let attempt_id =
            self.submit_lifecycle_load(None, generation, &path, baseline_playlist_entry_ids);
        self.stream_recovery.youtube_startup = match reason {
            // The final attempt still needs to suppress a failed open's
            // synthetic seek, even though it cannot request another retry.
            NetworkReload::YoutubeStartup(retries) => Some(YoutubeStartup {
                attempt_id,
                fast_extraction: false,
                loaded_at: None,
                stall: None,
                retries,
            }),
            _ => None,
        };
        self.stream_recovery.interrupted_network_stream_recovery =
            Some(InterruptedNetworkStreamRecovery {
                media_generation: generation,
                latest_attempt_id: attempt_id,
                resume_position_seconds: position_seconds,
                budget,
            });
        if self
            .send_ipc_command_if_attached_without_draining_events(command)
            .is_err()
        {
            self.apply_lifecycle_input(PlayerLifecycleInput::LoadAttemptRejected {
                attachment_epoch,
                attempt_id,
                failure: PlayerCommandFailureKind::TransportDisconnected,
            });
            return false;
        }

        self.apply_lifecycle_input(PlayerLifecycleInput::LoadAttemptAccepted {
            attachment_epoch,
            attempt_id,
        });
        self.network_options.network_media_options_embedded_load =
            (!self.network_options.network_media_options.is_empty()).then_some(
                EmbeddedNetworkMediaOptions {
                    media_generation: generation,
                    requested_target: path,
                },
            );

        self.lifecycle_reconciliation_due = true;
        #[cfg(not(test))]
        self.reconcile_lifecycle_from_authority();
        self.drain_ipc_events_if_attached();
        true
    }
}
