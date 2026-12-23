use super::*;
use crate::app::runtime_state::GuiRuntimeState;

impl GuiPersistedConfigRuntimeOwner {
    pub(in crate::app) fn note_local_attached_player_pause_command(&mut self, target_paused: bool) {
        self.pending_attached_player_pause_command = Some(GuiPendingAttachedPlayerPauseCommand {
            target_paused,
            suppress_until: Instant::now() + ATTACHED_PLAYER_PAUSE_COMMAND_SUPPRESSION,
            // A command to an already observed state need not emit a new pause
            // property edge (notably after a native mpv gesture).
            observed: matches!(self.ordered_player_events.transport.logical_pause,
                sorotte_player_api::SnapshotField::Known(paused) if paused == target_paused),
        });
    }

    fn sync_pending_local_attached_pause_override_from_session(&mut self) {
        let session_pause_state = self
            .session
            .as_ref()
            .and_then(|session| session.local_pause_state());
        let room_pause_state = self
            .session
            .as_ref()
            .and_then(|session| session.current_room_playstate_for_attached_player_sync())
            .and_then(|playstate| playstate.paused);
        self.pending_local_attached_pause_override = match (session_pause_state, room_pause_state) {
            (Some(session_pause_state), Some(room_pause_state))
                if room_pause_state != session_pause_state =>
            {
                Some(session_pause_state)
            }
            _ => None,
        };
    }

    pub(in crate::app) fn stage_attached_player_pause_intent(
        &mut self,
        target_paused: bool,
    ) -> Result<(), String> {
        let actions = self
            .session
            .as_mut()
            .map(|session| {
                session.stage_attached_player_pause_intent(target_paused, system_time_seconds())
            })
            .transpose()?
            .unwrap_or_default()
            .into_iter()
            .filter(|action| match action {
                GuiAttachedPlayerRuntimeAction::Paused { paused, .. } => *paused != target_paused,
                GuiAttachedPlayerRuntimeAction::Coordinator {
                    command: CoordinatorPlayerCommand::SetPaused(paused),
                    ..
                } => *paused != target_paused,
                GuiAttachedPlayerRuntimeAction::Coordinator {
                    command: CoordinatorPlayerCommand::Play(_),
                    ..
                } => target_paused,
                GuiAttachedPlayerRuntimeAction::Position(_)
                | GuiAttachedPlayerRuntimeAction::PlaybackRate(_)
                | GuiAttachedPlayerRuntimeAction::DesyncPlaybackRate { .. }
                | GuiAttachedPlayerRuntimeAction::Coordinator { .. } => true,
            })
            .collect();
        let coordination_snapshot = self
            .session
            .as_ref()
            .and_then(|session| session.playback_coordination_snapshot());
        self.pending_local_attached_pause_override =
            coordination_snapshot
                .as_ref()
                .map_or(Some(target_paused), |snapshot| {
                    match snapshot.last_local_pause_intent_stage_accepted {
                        Some(_) => snapshot.pending_local_pause_intent,
                        // Legacy sessions without a prepared coordinator media
                        // episode still need the GUI-side pre-echo guard.
                        None => Some(target_paused),
                    }
                });
        let trace = coordination_snapshot.as_ref();
        crate::app::test_lifecycle::record_playback_control(
            "playback-control-intent-staged",
            crate::app::test_lifecycle::PlaybackControlObservation {
                target_paused: Some(target_paused),
                current_room_paused: self
                    .session
                    .as_ref()
                    .and_then(|session| session.current_room_playstate())
                    .and_then(|playstate| playstate.paused),
                media_generation: trace.and_then(|snapshot| snapshot.media_generation),
                pending_local_pause_intent: trace
                    .and_then(|snapshot| snapshot.pending_local_pause_intent),
                pending_local_pause_intent_dormant: trace
                    .is_some_and(|snapshot| snapshot.pending_local_pause_intent_dormant),
                last_local_pause_intent_stage_accepted: trace
                    .and_then(|snapshot| snapshot.last_local_pause_intent_stage_accepted),
                transport_telemetry_observed: trace
                    .is_some_and(|snapshot| snapshot.transport_telemetry_observed),
                ordinary_correction_blocked: trace
                    .is_some_and(|snapshot| snapshot.ordinary_correction_blocked),
                playlist_reset_pending: self
                    .session
                    .as_ref()
                    .is_some_and(|session| session.has_pending_playlist_index_reset_intent()),
                state_queued: None,
            },
        );
        let _ =
            self.apply_attached_player_runtime_actions_impl(actions, "local pause-intent staging");
        Ok(())
    }

    pub(in crate::app) fn begin_attached_player_pause_command(
        &mut self,
        target_paused: bool,
        cause: PlayerCommandCause,
    ) -> Result<Option<PlayerCommandId>, String> {
        if cause == PlayerCommandCause::LocalUserPlaybackControl {
            self.stage_attached_player_pause_intent(target_paused)?;
        } else {
            // System authority explicitly supersedes the GUI's transport-only
            // optimistic user overlay. Canonical readiness intent is held by
            // client-core and is not changed here.
            self.pending_local_attached_pause_override = None;
        }
        self.session
            .as_mut()
            .map(|session| {
                session.begin_external_player_pause_command(
                    target_paused,
                    cause,
                    system_time_seconds(),
                )
            })
            .transpose()
            .map(Option::flatten)
    }

    pub(in crate::app) fn finish_attached_player_pause_command(
        &mut self,
        command_id: Option<PlayerCommandId>,
        succeeded: bool,
    ) -> Result<(), String> {
        if let Some(session) = self.session.as_mut() {
            session.finish_external_player_pause_command(
                command_id,
                succeeded,
                system_time_seconds(),
            )?;
        }
        Ok(())
    }

    pub(in crate::app) fn rollback_attached_player_pause_intent(&mut self, target_paused: bool) {
        self.pending_local_attached_pause_override = None;
        let actions = self.session.as_mut().and_then(|session| {
            match session
                .rollback_attached_player_pause_intent(target_paused, system_time_seconds())
            {
                Ok(actions) => Some(actions),
                Err(error) => {
                    eprintln!(
                        "warning: failed to roll back attached-player local pause intent: {error}"
                    );
                    None
                }
            }
        });
        if let Some(actions) = actions {
            let _ = self
                .apply_attached_player_runtime_actions_impl(actions, "local pause-intent rollback");
        }
    }

    fn clipped_player_room_clock(&self) -> Option<sorotte_client_core::RoomPlaystateView> {
        self.session.as_ref()?.clipped_player_room_clock(
            self.user_offset_seconds,
            self.player_local_file
                .as_ref()
                .and_then(|file| file.duration_seconds),
        )
    }

    pub(in crate::app::runtime_owner) fn position_for_player_control(&self) -> Option<f64> {
        self.clipped_player_room_clock()
            .and_then(|clock| clock.position)
            .or(self.player_position_seconds)
    }

    pub(in crate::app::runtime_owner) fn pause_for_player_control(&self) -> Option<bool> {
        self.clipped_player_room_clock()
            .and_then(|clock| self.pending_local_attached_pause_override.or(clock.paused))
            .or(self.player_paused)
    }

    pub(in crate::app::runtime_owner) fn sync_manual_seek_into_detached_session_impl(
        &mut self,
        state: &GuiRuntimeState,
        previous_position_seconds: f64,
        target_position_seconds: f64,
    ) -> Result<bool, String> {
        self.ensure_detached_client_core_chat_session(state)?;
        let Some(session) = self.session.as_mut() else {
            return Ok(true);
        };
        session
            .sync_local_playback_telemetry(self.player_paused, Some(previous_position_seconds))?;
        let seek_recorded = session.record_manual_seek_to_position(target_position_seconds)?;
        if !seek_recorded {
            return Ok(false);
        }
        session.sync_local_playback_telemetry(self.player_paused, Some(target_position_seconds))?;
        Ok(true)
    }

    fn sync_playback_pause_into_detached_session_impl(
        &mut self,
        state: &GuiRuntimeState,
        previous_paused: bool,
        target_paused: bool,
    ) -> Result<(), String> {
        self.pending_attached_player_pause_confirmation_pump = None;
        self.ensure_detached_client_core_chat_session(state)?;
        let position = self.position_for_player_control();
        let Some(session) = self.session.as_mut() else {
            return Ok(());
        };
        session.sync_local_playback_telemetry(Some(previous_paused), position)?;
        let _ = session.set_playback_paused(target_paused)?;
        session.sync_local_playback_telemetry(Some(target_paused), position)?;
        self.sync_pending_local_attached_pause_override_from_session();
        Ok(())
    }

    pub(in crate::app::runtime_owner) fn apply_playback_pause_change_with_detached_session_impl(
        &mut self,
        state: &GuiRuntimeState,
        previous_paused: bool,
        target_paused: bool,
    ) -> Result<(bool, Option<String>), String> {
        self.pending_attached_player_pause_confirmation_pump = None;
        let mut sync_error = None;
        if let Err(error) = self.ensure_detached_client_core_chat_session(state) {
            sync_error = Some(error);
        }

        // Evaluate the Syncplay gate against the state that existed before this
        // gesture. Recording Play as Ready must not make the same gesture
        // bypass a readiness rejection. The semantic intent is still recorded
        // before any physical player command is attempted below.
        let unpause_decision = if !target_paused && self.player_paused_for_cache != Some(true) {
            match self.preflight_local_player_unpause_against_detached_session_impl(
                state,
                previous_paused,
            ) {
                Ok(decision) => Some(decision),
                Err(error) => {
                    if sync_error.is_none() {
                        sync_error = Some(error);
                    }
                    None
                }
            }
        } else {
            None
        };

        if let Some(session) = self.session.as_mut()
            && let Err(error) = session.record_intentional_player_pause_action(target_paused)
            && sync_error.is_none()
        {
            // User intent is independent from physical player success. Keep
            // executing the player command even when delivery must be retried.
            sync_error = Some(error);
        }
        if target_paused {
            let _ = self.interrupt_attached_playback_recovery_impl("local pause");
        }
        if !target_paused {
            if self.player_paused_for_cache == Some(true) {
                self.refresh_player_state_impl();
                return Ok((true, sync_error));
            }
            match unpause_decision.unwrap_or(GuiLocalPlayerUnpauseDecision::NotApplicable) {
                GuiLocalPlayerUnpauseDecision::Allow => {
                    if self.player.is_none() {
                        return Err(
                            "Playback pause toggle requires a playback runtime connection."
                                .to_owned(),
                        );
                    }
                    let command_id = self.begin_attached_player_pause_command(
                        false,
                        PlayerCommandCause::LocalUserPlaybackControl,
                    )?;
                    let set_paused_result = self
                        .player
                        .as_mut()
                        .expect("attached player was checked before staging")
                        .set_paused(false);
                    let command_succeeded = set_paused_result.is_ok();
                    let command_result_error = self
                        .finish_attached_player_pause_command(command_id, command_succeeded)
                        .err();
                    if let Err(error) = set_paused_result {
                        if let Some(command_result_error) = command_result_error {
                            eprintln!(
                                "warning: failed to record attached-player resume command failure: {command_result_error}"
                            );
                        }
                        self.rollback_attached_player_pause_intent(false);
                        return Err(format!(
                            "Playback pause toggle through the attached player failed while resuming playback: {error}"
                        ));
                    }
                    if let Some(error) = command_result_error
                        && sync_error.is_none()
                    {
                        sync_error = Some(error);
                    }
                    self.note_local_attached_player_pause_command(false);
                    self.player_paused = Some(false);
                    self.refresh_player_state_impl();
                    let mut telemetry_synced = false;
                    if let Some(session) = self.session.as_mut() {
                        match session.sync_local_playback_telemetry(
                            Some(false),
                            self.player_position_seconds,
                        ) {
                            Ok(()) => {
                                telemetry_synced = true;
                                if let Err(error) = session.finalize_local_player_unpause_attempt()
                                {
                                    if sync_error.is_none() {
                                        sync_error = Some(error);
                                    } else {
                                        eprintln!(
                                            "warning: failed to finalize attached-player readiness after Play: {error}"
                                        );
                                    }
                                }
                            }
                            Err(error) => {
                                if sync_error.is_none() {
                                    sync_error = Some(error);
                                } else {
                                    eprintln!(
                                        "warning: failed to mirror attached-player telemetry after Play: {error}"
                                    );
                                }
                            }
                        }
                        // A successful physical Play is an independent
                        // semantic command. Readiness and telemetry
                        // housekeeping may fail or lag, but neither is allowed
                        // to suppress the canonical server mutation attempt.
                        if let Err(error) = session.emit_immediate_playback_state_update() {
                            if sync_error.is_none() {
                                sync_error = Some(error);
                            } else {
                                eprintln!(
                                    "warning: failed to publish attached-player Play immediately: {error}"
                                );
                            }
                        }
                    }
                    if telemetry_synced {
                        self.sync_pending_local_attached_pause_override_from_session();
                    }
                    return Ok((false, sync_error));
                }
                GuiLocalPlayerUnpauseDecision::Block => {
                    self.player_paused = Some(true);
                    self.refresh_player_state_impl();
                    return Ok((true, sync_error));
                }
                GuiLocalPlayerUnpauseDecision::NotApplicable => {}
            }
        }

        if self.player.is_none() {
            return Err("Playback pause toggle requires a playback runtime connection.".to_owned());
        }
        let command_id = self.begin_attached_player_pause_command(
            target_paused,
            PlayerCommandCause::LocalUserPlaybackControl,
        )?;
        let set_paused_result = self
            .player
            .as_mut()
            .expect("attached player was checked before staging")
            .set_paused(target_paused);
        let command_succeeded = set_paused_result.is_ok();
        let command_result_error = self
            .finish_attached_player_pause_command(command_id, command_succeeded)
            .err();
        if let Err(error) = set_paused_result {
            if let Some(command_result_error) = command_result_error {
                eprintln!(
                    "warning: failed to record attached-player pause command failure: {command_result_error}"
                );
            }
            self.rollback_attached_player_pause_intent(target_paused);
            return Err(format!(
                "Playback pause toggle through the attached player failed: {error}"
            ));
        }
        if let Some(error) = command_result_error
            && sync_error.is_none()
        {
            sync_error = Some(error);
        }
        self.note_local_attached_player_pause_command(target_paused);
        self.player_paused = Some(target_paused);
        self.refresh_player_state_impl();
        if let Err(error) = self.sync_playback_pause_into_detached_session_impl(
            state,
            previous_paused,
            target_paused,
        ) && sync_error.is_none()
        {
            sync_error = Some(error);
        }
        if let Some(session) = self.session.as_mut()
            && let Err(error) = session.emit_immediate_playback_state_update()
        {
            if sync_error.is_none() {
                sync_error = Some(error);
            } else {
                eprintln!(
                    "warning: failed to publish attached-player {} immediately: {error}",
                    if target_paused { "Pause" } else { "Play" }
                );
            }
        }
        Ok((target_paused, sync_error))
    }

    fn preflight_local_player_unpause_against_detached_session_impl(
        &mut self,
        state: &GuiRuntimeState,
        previous_paused: bool,
    ) -> Result<GuiLocalPlayerUnpauseDecision, String> {
        self.ensure_detached_client_core_chat_session(state)?;
        let Some(session) = self.session.as_mut() else {
            return Ok(GuiLocalPlayerUnpauseDecision::NotApplicable);
        };
        session
            .sync_local_playback_telemetry(Some(previous_paused), self.player_position_seconds)?;
        let decision = session.handle_local_player_unpause_attempt()?;
        if decision == GuiLocalPlayerUnpauseDecision::Block {
            session.sync_local_playback_telemetry(Some(true), self.player_position_seconds)?;
        }
        Ok(decision)
    }

    pub(in crate::app::runtime_owner) fn undo_seek_target_position_from_detached_session_impl(
        &mut self,
        state: &GuiRuntimeState,
    ) -> Result<Option<f64>, String> {
        self.ensure_detached_client_core_chat_session(state)?;
        let position = self.position_for_player_control();
        let Some(session) = self.session.as_mut() else {
            return Ok(None);
        };
        session.sync_local_playback_telemetry(self.player_paused, position)?;
        Ok(session.pending_undo_seek_target_position())
    }

    pub(in crate::app::runtime_owner) fn commit_undo_seek_into_detached_session_impl(
        &mut self,
        state: &GuiRuntimeState,
        target_position_seconds: f64,
    ) -> Result<(), String> {
        self.ensure_detached_client_core_chat_session(state)?;
        let Some(session) = self.session.as_mut() else {
            return Ok(());
        };
        if !session.undo_seek()? {
            return Err(
                "Playback undo seek is unavailable because no earlier seek target is recorded."
                    .to_owned(),
            );
        }
        session.sync_local_playback_telemetry(self.player_paused, Some(target_position_seconds))?;
        Ok(())
    }
}
