use super::*;

impl ClientSession {
    pub(crate) fn confirmed_playback_end(&self) -> bool {
        self.model.playlist.confirmed_end_revision.is_some()
            && self.model.playlist.confirmed_end_revision == self.current_room_transport_revision()
    }

    // Only an explicit Play on the accepted terminal pause means replay.
    // Ordinary samples, physical EOF and manual near-end pauses never do.
    pub(super) fn play_restarts_selection(&self, pause: Option<bool>) -> bool {
        pause == Some(false)
            && self.confirmed_playback_end()
            && self.local_can_control() == Some(true)
    }

    pub(crate) fn terminal_playstate(&self, position: f64) -> PlaystatePayload {
        self.with_current_transport_revision(
            PlaystatePayload::new()
                .with_position(position)
                .with_paused(true)
                .with_do_seek(false),
        )
    }

    pub fn runtime_actions_for_local_seek(
        &mut self,
        target_position: f64,
    ) -> Vec<ClientRuntimeAction> {
        self.plan_manual_seek(Some(target_position), None)
    }

    pub fn local_seek_target_allowed(&self, target_position: f64, _now_seconds: f64) -> bool {
        self.normalized_local_seek_target(target_position).is_some()
    }

    pub(super) fn normalized_local_seek_target(&self, target_position: f64) -> Option<f64> {
        if !target_position.is_finite() {
            return None;
        }

        Some(target_position.max(0.0))
    }

    pub(crate) fn plan_manual_seek(
        &mut self,
        target: Option<f64>,
        room_origin: Option<f64>,
    ) -> Vec<ClientRuntimeAction> {
        let (target_position, fallback_origin) = match target {
            Some(position) if self.redundant_end_seek(position, None) => return Vec::new(),
            Some(position) => (position, 0.),
            None => match self.last_manual_seek_origin() {
                Some(origin) => (origin, origin),
                None => return Vec::new(),
            },
        };
        let previous_position = room_origin
            .or_else(|| self.manual_seek_position())
            .unwrap_or(fallback_origin);
        let actions = self.stage_manual_seek(target_position);
        if !actions.is_empty() {
            self.record_seek_origin(previous_position);
        }
        actions
    }

    pub(crate) fn record_seek_origin(&mut self, position: f64) {
        self.model.playlist.last_seek_position_before_manual_seek = Some(position);
    }

    pub(super) fn stage_manual_seek(&mut self, target_position: f64) -> Vec<ClientRuntimeAction> {
        let Some(target_position) = self.normalized_local_seek_target(target_position) else {
            return Vec::new();
        };
        self.model.playback.local_position = Some(target_position);
        vec![ClientRuntimeAction::SetPosition(target_position)]
    }

    /// Pair a local seek with its ordered protocol edge for both player adapters.
    pub(crate) fn causal_state_for_local_seek_actions(
        &mut self,
        actions: &[ClientRuntimeAction],
        pending_local_pause_intent: Option<bool>,
    ) -> Option<StatePayload> {
        let [ClientRuntimeAction::SetPosition(target_position)] = actions else {
            return None;
        };
        if !self.is_active() {
            return None;
        }
        // Seek mutates position, not pause authority. A still-pending local
        // Play/Pause intent is the newest semantic authority; otherwise the
        // canonical room pause must win over an asynchronously delivered
        // player sample. This prevents a late pre-Pause Play observation from
        // being laundered into the immediately following Seek frame.
        let paused = pending_local_pause_intent
            .or_else(|| {
                self.current_room_playstate()
                    .and_then(|playstate| playstate.paused)
            })
            .or(self.model.playback.local_paused)
            .unwrap_or(true);
        Some(self.local_transport_state(*target_position, paused, true))
    }

    /// Play resumes a revisioned pause at the accepted room position. A
    /// delayed decoder can still be reporting either side of the last seek.
    /// Explicit seeks (including replay) carry their own positions.
    pub(super) fn transport_command_position(
        &self,
        position: f64,
        pause: Option<bool>,
        seek: bool,
    ) -> f64 {
        if !seek
            && pause == Some(false)
            && self.current_room_transport_revision().is_some()
            && let Some(state) = self.current_room_playstate()
            && state.paused == Some(true)
            && let Some(frozen) = state.position
        {
            return sorotte_protocol::resume_position(frozen, position);
        }
        position
    }

    pub(crate) fn local_transport_state(
        &mut self,
        position: f64,
        paused: bool,
        seek: bool,
    ) -> StatePayload {
        let position = self.transport_command_position(position, Some(paused), seek);
        let playstate = self.with_current_transport_revision(
            PlaystatePayload::new()
                .with_position(position)
                .with_paused(paused)
                .with_do_seek(seek),
        );
        // A user command is not a receipt for a pending server correction.
        StatePayload::new()
            .with_playstate(playstate)
            .with_ignoring_on_the_fly(
                IgnoringOnTheFlyPayload::new().with_client(self.advance_local_transport_counter()),
            )
    }

    /// A shorter alternate copy cannot turn a forward gesture into
    /// a rewind. Classify against the accepted endpoint before clamping.
    fn confirmed_seek_endpoint(&self, position: f64) -> Option<f64> {
        let end = self.current_room_playstate()?.position?;
        (self.confirmed_playback_end() && position >= end).then_some(end)
    }

    /// A rewind already on the wire or in the queue makes a return to
    /// the endpoint meaningful. Once queued, another skip must leave
    /// that return and its Undo origin intact.
    pub(crate) fn redundant_end_seek(
        &self,
        position: f64,
        pending: Option<&PendingTransport>,
    ) -> bool {
        self.confirmed_seek_endpoint(position)
            .is_some_and(|end| pending.is_none_or(|command| command.seek_anchor(end) >= end))
    }

    /// Bound room-time commands using the selection, independently of the
    /// local decoder. Physical scrubbing and seek undo retain their own time.
    pub fn room_seek_target(&self, position: f64) -> f64 {
        if !position.is_finite() {
            return position;
        }
        if let Some(end) = self.confirmed_seek_endpoint(position) {
            return end;
        }
        position.clamp(
            0.,
            self.current_room_media_duration().unwrap_or(f64::INFINITY),
        )
    }

    pub fn runtime_actions_for_local_seek_offset(
        &mut self,
        offset_seconds: f64,
    ) -> Vec<ClientRuntimeAction> {
        if !offset_seconds.is_finite() {
            return Vec::new();
        }
        let baseline_position = self
            .current_room_playstate()
            .and_then(|playstate| playstate.position)
            .or(self.model.playback.local_position)
            .unwrap_or(0.0);
        self.runtime_actions_for_local_seek(
            self.room_seek_target(baseline_position + offset_seconds),
        )
    }

    fn manual_seek_position(&self) -> Option<f64> {
        if self.confirmed_playback_end() {
            return self.current_room_playstate().and_then(|p| p.position);
        }
        self.model.playback.local_position.or_else(|| {
            self.current_room_playstate()
                .and_then(|playstate| playstate.position)
        })
    }

    pub(super) fn last_manual_seek_origin(&self) -> Option<f64> {
        self.model.playlist.last_seek_position_before_manual_seek
    }

    pub fn runtime_actions_for_local_seek_undo(&mut self) -> Vec<ClientRuntimeAction> {
        self.plan_manual_seek(None, None)
    }

    pub(super) fn evaluate_desync_correction_for_room_playstate(
        &mut self,
        global_playstate: &RoomPlaystateView,
        now_seconds: f64,
        local_position: f64,
        local_can_control: bool,
        dont_slow_down_with_me: bool,
        speed_supported: bool,
    ) -> DesyncCorrectionAction {
        if self.model.playback.local_paused_for_cache == Some(true)
            || self.model.playback.pending_cache_room_playstate_resync
        {
            self.model.playback.behind_first_detected_at_seconds = None;
            return DesyncCorrectionAction::None;
        }

        let (Some(global_position), Some(global_paused)) =
            (global_playstate.position, global_playstate.paused)
        else {
            self.model.playback.behind_first_detected_at_seconds = None;
            return DesyncCorrectionAction::None;
        };

        if global_playstate.do_seek == Some(true) {
            self.model.playback.behind_first_detected_at_seconds = None;
            return DesyncCorrectionAction::None;
        }

        let diff = local_position - global_position;
        let set_by = global_playstate.set_by.clone();
        let set_by_is_self = self
            .model
            .connection
            .username
            .as_deref()
            .zip(set_by.as_deref())
            .is_some_and(|(username, set_by)| username == set_by);
        let self_origin_grace_active = set_by_is_self
            && self
                .model
                .room
                .name
                .as_deref()
                .and_then(|room| {
                    self.model
                        .room
                        .playstate_authority_changed_at_seconds
                        .get(room)
                })
                .is_none_or(|updated_at| {
                    let elapsed_seconds = now_seconds - updated_at;
                    (0.0..=SELF_ORIGIN_CORRECTION_GRACE_SECONDS).contains(&elapsed_seconds)
                });
        let fastforward_sustain_seconds = (self
            .model
            .playback
            .desync_config
            .fastforward_threshold_seconds
            - self
                .model
                .playback
                .desync_config
                .fastforward_behind_threshold_seconds)
            .max(0.0);
        let self_origin_fastforward_grace_active = set_by_is_self
            && self
                .model
                .room
                .name
                .as_deref()
                .and_then(|room| {
                    self.model
                        .room
                        .playstate_authority_changed_at_seconds
                        .get(room)
                })
                .is_none_or(|updated_at| {
                    let elapsed_seconds = now_seconds - updated_at;
                    (0.0..=SELF_ORIGIN_CORRECTION_GRACE_SECONDS + fastforward_sustain_seconds)
                        .contains(&elapsed_seconds)
                });

        if self.model.playback.desync_config.rewind_on_desync
            && diff > self.model.playback.desync_config.rewind_threshold_seconds
        {
            self.model.playback.behind_first_detected_at_seconds = None;
            if self_origin_grace_active {
                return DesyncCorrectionAction::None;
            }
            if self.model.playback.speed_changed {
                self.model.playback.speed_changed = false;
                self.model.playback.speed_correction_rate = None;
                self.model.playback.local_playback_rate = Some(NORMAL_PLAYBACK_RATE);
                return DesyncCorrectionAction::RestoreSpeed {
                    rate: NORMAL_PLAYBACK_RATE,
                };
            }
            return DesyncCorrectionAction::Rewind {
                target_position: global_position,
                set_by,
            };
        }

        if self.model.playback.desync_config.fastforward_on_desync
            && (!local_can_control || dont_slow_down_with_me)
        {
            if diff
                < -self
                    .model
                    .playback
                    .desync_config
                    .fastforward_behind_threshold_seconds
            {
                if let Some(first_detected_at) =
                    self.model.playback.behind_first_detected_at_seconds
                {
                    let duration_behind = now_seconds - first_detected_at;
                    if duration_behind
                        > (self
                            .model
                            .playback
                            .desync_config
                            .fastforward_threshold_seconds
                            - self
                                .model
                                .playback
                                .desync_config
                                .fastforward_behind_threshold_seconds)
                        && diff
                            < -self
                                .model
                                .playback
                                .desync_config
                                .fastforward_threshold_seconds
                    {
                        self.model.playback.behind_first_detected_at_seconds = Some(
                            now_seconds
                                + self
                                    .model
                                    .playback
                                    .desync_config
                                    .fastforward_reset_threshold_seconds,
                        );
                        if self_origin_fastforward_grace_active {
                            return DesyncCorrectionAction::None;
                        }
                        if self.model.playback.speed_changed {
                            self.model.playback.speed_changed = false;
                            self.model.playback.speed_correction_rate = None;
                            self.model.playback.local_playback_rate = Some(NORMAL_PLAYBACK_RATE);
                            return DesyncCorrectionAction::RestoreSpeed {
                                rate: NORMAL_PLAYBACK_RATE,
                            };
                        }
                        return DesyncCorrectionAction::FastForward {
                            target_position: global_position
                                + self.model.playback.desync_config.fastforward_extra_seconds,
                            set_by,
                        };
                    }
                } else {
                    self.model.playback.behind_first_detected_at_seconds = Some(now_seconds);
                }
            } else {
                self.model.playback.behind_first_detected_at_seconds = None;
            }
        } else {
            self.model.playback.behind_first_detected_at_seconds = None;
        }

        if speed_supported
            && self.model.playback.speed_changed
            && !self.model.playback.desync_config.slow_on_desync
        {
            self.model.playback.speed_changed = false;
            self.model.playback.speed_correction_rate = None;
            self.model.playback.local_playback_rate = Some(NORMAL_PLAYBACK_RATE);
            return DesyncCorrectionAction::RestoreSpeed {
                rate: NORMAL_PLAYBACK_RATE,
            };
        }

        if speed_supported && !global_paused && self.model.playback.desync_config.slow_on_desync {
            let threshold = self.model.playback.desync_config.slowdown_threshold_seconds;
            let reset_threshold = self
                .model
                .playback
                .desync_config
                .slowdown_reset_threshold_seconds;
            let active_correction_crossed_target = self
                .model
                .playback
                .speed_correction_rate
                .is_some_and(|rate| rate < NORMAL_PLAYBACK_RATE && diff <= reset_threshold);
            if self.model.playback.speed_changed && active_correction_crossed_target {
                self.model.playback.speed_changed = false;
                self.model.playback.speed_correction_rate = None;
                self.model.playback.local_playback_rate = Some(NORMAL_PLAYBACK_RATE);
                return DesyncCorrectionAction::RestoreSpeed {
                    rate: NORMAL_PLAYBACK_RATE,
                };
            }
            if diff > threshold {
                if self_origin_grace_active {
                    return DesyncCorrectionAction::None;
                }
                let target_rate = self.model.playback.desync_config.slowdown_rate;
                let correction_matches = self
                    .model
                    .playback
                    .speed_correction_rate
                    .is_some_and(|rate| (rate - target_rate).abs() <= 0.001);
                let observed_rate_matches = self
                    .model
                    .playback
                    .local_playback_rate
                    .is_none_or(|rate| (rate - target_rate).abs() <= 0.001);
                if correction_matches && observed_rate_matches {
                    return DesyncCorrectionAction::None;
                }
                self.model.playback.speed_changed = true;
                self.model.playback.speed_correction_rate = Some(target_rate);
                // Treat the accepted command as the current value until fresh player telemetry
                // arrives. If the coordinator or mpv restores 1.0, that observation re-arms this
                // correction instead of leaving the client to drift at the wrong rate.
                self.model.playback.local_playback_rate = Some(target_rate);
                return DesyncCorrectionAction::SlowDown {
                    rate: target_rate,
                    set_by,
                };
            }
            // Ordinary behind-client drift is handled by the existing sustained
            // fast-forward policy for followers. Speeding a client up here is
            // unstable under asymmetric RTT: its samples can become the room
            // clock while other clients respond with the opposite correction.
            // Recovery-owned catch-up remains in PlaybackCoordinator, where it
            // is scoped to a verified cache-recovery episode.
            if self.model.playback.speed_changed && diff.abs() < reset_threshold {
                self.model.playback.speed_changed = false;
                self.model.playback.speed_correction_rate = None;
                self.model.playback.local_playback_rate = Some(NORMAL_PLAYBACK_RATE);
                return DesyncCorrectionAction::RestoreSpeed {
                    rate: NORMAL_PLAYBACK_RATE,
                };
            }
        }

        DesyncCorrectionAction::None
    }

    pub fn evaluate_desync_correction(
        &mut self,
        now_seconds: f64,
        local_position: f64,
        local_can_control: bool,
        dont_slow_down_with_me: bool,
        speed_supported: bool,
    ) -> DesyncCorrectionAction {
        let Some(global_playstate) = self.current_room_playstate().cloned() else {
            self.model.playback.behind_first_detected_at_seconds = None;
            return DesyncCorrectionAction::None;
        };

        self.evaluate_desync_correction_for_room_playstate(
            &global_playstate,
            now_seconds,
            local_position,
            local_can_control,
            dont_slow_down_with_me,
            speed_supported,
        )
    }

    pub fn runtime_actions_for_desync_correction(
        &mut self,
        now_seconds: f64,
        local_position: f64,
        local_can_control: bool,
        dont_slow_down_with_me: bool,
        speed_supported: bool,
    ) -> Vec<ClientRuntimeAction> {
        match self.evaluate_desync_correction(
            now_seconds,
            local_position,
            local_can_control,
            dont_slow_down_with_me,
            speed_supported,
        ) {
            DesyncCorrectionAction::None => Vec::new(),
            DesyncCorrectionAction::Rewind {
                target_position, ..
            }
            | DesyncCorrectionAction::FastForward {
                target_position, ..
            } => {
                vec![ClientRuntimeAction::SetPosition(target_position)]
            }
            DesyncCorrectionAction::SlowDown { rate, .. }
            | DesyncCorrectionAction::RestoreSpeed { rate } => {
                vec![ClientRuntimeAction::SetPlaybackRate(rate)]
            }
        }
    }

    pub fn runtime_actions_for_desync_correction_against_room_playstate(
        &mut self,
        room_playstate: RoomPlaystateView,
        now_seconds: f64,
        local_position: f64,
        local_can_control: bool,
        dont_slow_down_with_me: bool,
        speed_supported: bool,
    ) -> Vec<ClientRuntimeAction> {
        match self.evaluate_desync_correction_for_room_playstate(
            &room_playstate,
            now_seconds,
            local_position,
            local_can_control,
            dont_slow_down_with_me,
            speed_supported,
        ) {
            DesyncCorrectionAction::None => Vec::new(),
            DesyncCorrectionAction::Rewind {
                target_position, ..
            }
            | DesyncCorrectionAction::FastForward {
                target_position, ..
            } => {
                vec![ClientRuntimeAction::SetPosition(target_position)]
            }
            DesyncCorrectionAction::SlowDown { rate, .. }
            | DesyncCorrectionAction::RestoreSpeed { rate } => {
                vec![ClientRuntimeAction::SetPlaybackRate(rate)]
            }
        }
    }

    pub fn handle_disconnect(&mut self, now_seconds: f64) -> Vec<ClientRuntimeAction> {
        self.mark_disconnected();
        if !self.behavior_config.pause_on_leave {
            return Vec::new();
        }

        self.model.playback.last_paused_on_leave_at_seconds = Some(now_seconds);
        let should_pause = self.model.playback.local_paused != Some(true);
        self.model.playback.local_paused = Some(true);

        if should_pause {
            vec![ClientRuntimeAction::SetPaused(true)]
        } else {
            Vec::new()
        }
    }

    pub fn instaplay_conditions_met(
        &self,
        local_can_control: bool,
        is_playing_music: bool,
    ) -> bool {
        if is_playing_music {
            return true;
        }

        if !local_can_control {
            return false;
        }

        if self.local_user_ready()
            || self.model.readiness.config.unpause_action == UnpauseActionMode::Always
        {
            return true;
        }

        let all_other_users_ready = self.all_other_users_in_current_room_ready();
        match self.model.readiness.config.unpause_action {
            UnpauseActionMode::IfAlreadyReady => false,
            UnpauseActionMode::IfOthersReady => all_other_users_ready,
            UnpauseActionMode::IfMinUsersReady => {
                all_other_users_ready
                    && self
                        .model
                        .readiness
                        .config
                        .auto_play_threshold
                        .is_some_and(|threshold| {
                            self.users_in_current_room_count_for_threshold() >= threshold
                        })
            }
            UnpauseActionMode::Always => true,
        }
    }

    pub fn runtime_actions_for_readiness_unpause_attempt(
        &mut self,
        now_seconds: f64,
        readiness_supported: bool,
        local_can_control: bool,
        is_playing_music: bool,
    ) -> Vec<ClientRuntimeAction> {
        self.runtime_actions_for_readiness_unpause_attempt_with_gate_hold(
            now_seconds,
            readiness_supported,
            local_can_control,
            is_playing_music,
            None,
        )
    }

    pub(crate) fn runtime_actions_for_readiness_unpause_attempt_with_gate_hold(
        &mut self,
        now_seconds: f64,
        readiness_supported: bool,
        local_can_control: bool,
        is_playing_music: bool,
        current_gate_holds_play: Option<bool>,
    ) -> Vec<ClientRuntimeAction> {
        if !readiness_supported {
            return Vec::new();
        }
        if self.model.playback.local_paused_for_cache == Some(true) {
            return Vec::new();
        }

        if self.server_readiness_v2_supported() {
            let gate_holds_play =
                current_gate_holds_play.unwrap_or_else(|| self.readiness_gate_holds_room_pause());
            if !local_can_control || gate_holds_play {
                self.model.playback.local_paused = Some(true);
                // This observation-only seam has no proof of a user gesture.
                // Shared causal classification emits any indirect Ready before
                // the gate-hold correction is issued.
                return vec![ClientRuntimeAction::SetPaused(true)];
            }

            // An authorized controller resolves AwaitingDecision or a
            // terminal/precommit barrier with ordinary playback control. V2
            // does not inherit the Syncplay instaplay preference matrix.
            self.model.playback.local_paused = Some(false);
            return Vec::new();
        }

        let instaplay = self.instaplay_conditions_met(local_can_control, is_playing_music);
        if !instaplay {
            self.model.playback.local_paused = Some(true);
            // This periodic compatibility check observes state but has no
            // proof of a user gesture. The causal player classifier owns
            // native Play detection; a gate correction is system-owned and
            // must not manufacture readiness intent.
            return vec![ClientRuntimeAction::SetPaused(true)];
        }

        if let Some(last_paused_on_leave_at_seconds) =
            self.model.playback.last_paused_on_leave_at_seconds
            && now_seconds - last_paused_on_leave_at_seconds
                < self
                    .model
                    .readiness
                    .config
                    .last_paused_diff_threshold_seconds
        {
            self.model.playback.last_paused_on_leave_at_seconds = None;
            self.model.playback.local_paused = Some(false);
            return Vec::new();
        }

        self.model.playback.local_paused = Some(false);
        Vec::new()
    }

    pub fn autoplay_conditions_met(
        &self,
        readiness_supported: bool,
        local_can_control: bool,
        is_playing_music: bool,
        recently_advanced: bool,
    ) -> bool {
        if self.server_readiness_v2_supported() {
            return false;
        }
        if self.model.playback.local_paused_for_cache == Some(true) {
            return false;
        }
        if self.has_pending_playlist_index_reset_intent() {
            return false;
        }
        if is_playing_music {
            return true;
        }

        let threshold_met = self
            .model
            .readiness
            .config
            .auto_play_threshold
            .is_some_and(|threshold| self.users_in_current_room_count_for_threshold() >= threshold);

        self.model.playback.local_paused.unwrap_or(true)
            && (self.model.readiness.autoplay_enabled || recently_advanced)
            && local_can_control
            && readiness_supported
            && self.all_users_in_current_room_ready()
            && (threshold_met || recently_advanced)
    }

    pub fn autoplay_check(
        &mut self,
        readiness_supported: bool,
        local_can_control: bool,
        is_playing_music: bool,
        recently_advanced: bool,
    ) {
        if is_playing_music {
            return;
        }

        if self.autoplay_conditions_met(
            readiness_supported,
            local_can_control,
            is_playing_music,
            recently_advanced,
        ) {
            self.start_autoplay_countdown();
        } else {
            self.stop_autoplay_countdown();
        }
    }

    pub fn autoplay_countdown_tick(
        &mut self,
        readiness_supported: bool,
        local_can_control: bool,
        is_playing_music: bool,
        recently_advanced: bool,
    ) -> Vec<ClientRuntimeAction> {
        if !self.model.readiness.autoplay_timer_running {
            return Vec::new();
        }

        if !self.autoplay_conditions_met(
            readiness_supported,
            local_can_control,
            is_playing_music,
            recently_advanced,
        ) {
            self.stop_autoplay_countdown();
            return Vec::new();
        }

        if self.model.readiness.autoplay_time_left_seconds <= 0.0 {
            self.model.playback.local_paused = Some(false);
            self.stop_autoplay_countdown();
            return vec![ClientRuntimeAction::SetPaused(false)];
        }

        let notification = AutoplayCountdownNotification {
            ready_user_count: self.ready_user_count_in_current_room(),
            seconds_left: self
                .model
                .readiness
                .autoplay_time_left_seconds
                .max(0.0)
                .floor() as u32,
        };
        self.model.readiness.autoplay_time_left_seconds -= AUTOPLAY_COUNTDOWN_STEP_SECONDS;
        vec![ClientRuntimeAction::NotifyAutoplayCountdown(notification)]
    }
}
