//! The browser adapter exports a small numeric interface. Each Wasm instance
//! owns one viewer. JS drains actions synchronously, then reports the actual
//! HTMLMediaElement observations. A successful call is not evidence of playback.
#![cfg(any(target_arch = "wasm32", test))]

mod browser;
mod matching;
mod recovery;

#[unsafe(no_mangle)]
pub extern "C" fn part_page_size() -> usize {
    sorotte_plex::PART_SEARCH_PAGE_SIZE
}

#[unsafe(no_mangle)]
pub extern "C" fn part_page_complete(rows: usize, total: f64, size: f64) -> bool {
    let count = |n: f64| (n.is_finite() && n >= 0.0 && n.fract() == 0.0).then_some(n as u64);
    sorotte_plex::complete_part_search_page(rows, count(total), count(size))
}

use browser::BROWSER;
use sorotte_client_core::{
    CoordinatorCommandId, CoordinatorPlayerCommand as Command, MediaTransportKind,
    PlaybackCoordinatorAction as Action, PlaybackCoordinatorConfig, RecoveryPolicy,
    logical_media_id_for_local_file_update,
};
use sorotte_player_api::{
    LocalFileUpdate, PlayerPlaybackTelemetryUpdate, PlayerTimelineKind, PlayerTransportPhase,
    PlayerTransportTelemetryUpdate,
};
use std::collections::VecDeque;

const YOUTUBE_DRIFT_SECONDS: f64 = 0.5;

#[derive(Default)]
struct Viewer {
    youtube: bool,
    attached: bool,
    binding: Option<(u64, LocalFileUpdate)>,
    initiated: bool,
    completed_at: Option<f64>,
    completion_revision: Option<u64>,
    completion_epoch: Option<u64>,
    retry_revision: Option<u64>,
    ended_at: Option<f64>,
    now: f64,
    outbox: VecDeque<Action>,
}

impl browser::Browser {
    fn attach(
        &mut self,
        file: matching::Media,
        streaming: bool,
        youtube: bool,
        initiate: bool,
        now: f64,
    ) {
        // The browser asks to correct a delayed pause at 180 ms. The default
        // 350 ms desktop tolerance would mark that request complete too early.
        let mut config = PlaybackCoordinatorConfig {
            position_tolerance_seconds: 0.15,
            ..Default::default()
        };
        config.recovery_policy = self.recovery.unwrap_or(config.recovery_policy);
        if youtube {
            // YouTube can defer all buffering until play and supports only
            // discrete rates. Settle on playability, then recover by seeking.
            config.seek_preparation_minimum_headroom_seconds = 0.0;
            config.recovery_policy = RecoveryPolicy::StayClosest;
            // Use the coordinator's normal seek tolerance for its one
            // post-buffer alignment. Keep ordinary drift corrections less
            // sensitive so jitter cannot trigger a stream of embed seeks.
            config.negligible_lag_seconds =
                PlaybackCoordinatorConfig::default().position_tolerance_seconds;
        }
        self.runtime.set_playback_coordinator_config(config);
        let kind = if streaming || youtube {
            MediaTransportKind::NetworkVod
        } else {
            MediaTransportKind::LocalFile
        };
        let physical = LocalFileUpdate {
            name: file.name,
            size_bytes: file.size,
            duration_seconds: file.duration,
            path: None,
        };
        let logical_id = logical_media_id_for_local_file_update(&physical);
        self.viewer = Viewer {
            youtube,
            attached: true,
            initiated: initiate || self.runtime.session().pending_playlist_start().is_some(),
            binding: Some((
                self.runtime.session().playlist_playback_reset_generation(),
                physical,
            )),
            now,
            ..Default::default()
        };
        self.runtime.reset_playback_transport_adapter_epoch(now);
        if initiate {
            self.runtime.prepare_playback_media(logical_id, kind, now);
        } else {
            self.runtime
                .prepare_playback_media_for_room_participation(logical_id, kind, now);
        }
        self.runtime.observe_direct_player(
            PlayerTransportTelemetryUpdate {
                media_generation: Some(1.into()),
                phase: Some(PlayerTransportPhase::Loading),
                ..Default::default()
            },
            now,
        );
    }

    fn room(&mut self, now: f64, position: f64, seek: bool) {
        if !self.viewer.attached || !position.is_finite() || position < 0. || !now.is_finite() {
            return;
        }
        self.viewer.now = now;
        let epoch = self.runtime.playback_transport_adapter_epoch();
        let mut session = self.runtime.session_mut();
        session.mark_pending_playlist_index_reset_physical_effect_applied(epoch);
        session.complete_pending_playlist_index_reset_for_attachment(epoch);
        self.viewer
            .outbox
            .extend(self.runtime.reconcile_direct_player(now, position, seek));
    }

    fn sample(
        &mut self,
        now: f64,
        position: f64,
        flags: u32,
        rate: f64,
        restarts: u32,
        buffered: f64,
    ) {
        let position = self.runtime.room_position_for_player(position);
        let paused = flags & 1 != 0;
        let seeking = flags & 2 != 0;
        let waiting = flags & 4 != 0;
        if !self.viewer.attached {
            return;
        }
        self.viewer.now = now;
        self.runtime
            .session_mut()
            .apply_player_playback_telemetry_update(
                &PlayerPlaybackTelemetryUpdate::default()
                    .with_paused(paused)
                    .with_position_seconds(position)
                    .with_playback_rate(rate),
            );
        let phase = if flags & 8 != 0 {
            PlayerTransportPhase::Failed
        } else if flags & 16 != 0 {
            PlayerTransportPhase::Ended
        } else if seeking {
            PlayerTransportPhase::Seeking
        } else if waiting {
            PlayerTransportPhase::Rebuffering
        } else if paused {
            PlayerTransportPhase::ReadyPaused
        } else {
            PlayerTransportPhase::Playing
        };
        let observation = PlayerTransportTelemetryUpdate {
            media_generation: Some(1.into()),
            phase: Some(phase),
            position_seconds: Some(position),
            logical_pause: Some(paused),
            paused_for_cache: Some(waiting),
            seeking: Some(seeking),
            seekable: Some(flags & 32 == 0),
            playback_rate: Some(rate),
            playback_restart_sequence: Some(restarts.into()),
            buffered_ahead_seconds: Some(buffered),
            timeline_kind: Some(PlayerTimelineKind::Vod),
            eof_reached: Some(flags & 16 != 0),
            ..Default::default()
        };
        let actions = self.runtime.observe_direct_player(observation, now);
        if phase == PlayerTransportPhase::Ended || flags & 64 != 0 {
            // Keep People fresh at either boundary without executing play
            // or seek while the decoder is held outside its local timeline.
            self.viewer.outbox.clear();
        } else {
            self.viewer.outbox.extend(actions);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sample(
    now: f64,
    position: f64,
    flags: u32,
    rate: f64,
    restarts: u32,
    buffered: f64,
) {
    BROWSER.with_borrow_mut(|v| v.sample(now, position, flags, rate, restarts, buffered))
}

#[unsafe(no_mangle)]
pub extern "C" fn before_offset(position: f64) -> bool {
    BROWSER.with_borrow(|v| position + 0.05 < v.runtime.local_playback_offset_seconds())
}

fn can_correct() -> bool {
    BROWSER.with_borrow(|v| {
        !v.runtime
            .playback_coordination_snapshot()
            .ordinary_correction_blocked
    })
}

/// Use the desktop desync policy between explicit seeks. During a media
/// change, seek or buffer recovery the coordinator owns the correction.
#[unsafe(no_mangle)]
pub extern "C" fn align(
    now: f64,
    desired: f64,
    current: f64,
    paused: bool,
    mut seek: bool,
    settle: bool,
    playing: bool,
) -> f64 {
    let (desired, current) = BROWSER.with_borrow(|v| {
        (
            v.runtime.room_position_for_player(desired),
            v.runtime.room_position_for_player(current),
        )
    });
    let mut position = desired;
    let mut rate = 0.0;
    if !seek && can_correct() {
        let youtube = BROWSER.with_borrow(|v| v.viewer.youtube);
        let drift = (current - desired).abs();
        if (settle && drift > 0.18) || (youtube && playing && drift > YOUTUBE_DRIFT_SECONDS) {
            seek = true;
        } else if !paused {
            browser::BROWSER.with_borrow_mut(|app| {
                let session = app.runtime.session();
                let Some(mut state) = session.current_room_playstate().cloned() else {
                    return;
                };
                state.position = Some(desired);
                let can_control = session.local_can_control().unwrap_or(false);
                for action in app
                    .runtime
                    .session_mut()
                    .runtime_actions_for_desync_correction_against_room_playstate(
                        state,
                        now,
                        current,
                        can_control,
                        false,
                        !youtube,
                    )
                {
                    match action {
                        sorotte_client_core::ClientRuntimeAction::SetPosition(p) => {
                            position = p;
                            seek = true;
                        }
                        sorotte_client_core::ClientRuntimeAction::SetPlaybackRate(r) => rate = r,
                        _ => {}
                    }
                }
            });
        }
    }
    BROWSER.with_borrow_mut(|app| app.room(now, position, seek));
    rate
}

// Action tags correspond to the dispatch loop in player.js.
#[unsafe(no_mangle)]
pub extern "C" fn action() -> u32 {
    BROWSER.with_borrow(|v| match v.viewer.outbox.front() {
        None => 0,
        Some(Action::Execute { command, .. }) => match command {
            Command::SetPaused(true) => 1,
            Command::SetPaused(false) | Command::Play(_) => 2,
            Command::SetPosition(_) => 3,
            Command::SetPlaybackRate(_) => 4,
        },
        Some(Action::Degraded { .. }) => 5,
        Some(_) => 6,
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn argument() -> f64 {
    BROWSER.with_borrow(|v| match v.viewer.outbox.front() {
        Some(Action::Execute { command, .. }) => match command {
            Command::SetPosition(p) => v.runtime.player_position_for_room(*p),
            Command::SetPlaybackRate(p) => *p,
            _ => 0.0,
        },
        _ => 0.0,
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn dispatch() -> u64 {
    BROWSER.with_borrow_mut(|v| match v.viewer.outbox.pop_front() {
        Some(Action::Execute { command_id, .. }) => {
            v.runtime.report_external_coordinator_command_dispatch(
                command_id,
                Ok(()),
                v.viewer.now,
            );
            command_id.get()
        }
        _ => 0,
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn failed(id: u64, now: f64) {
    BROWSER.with_borrow_mut(|v| {
        v.runtime.report_external_coordinator_command_dispatch(
            CoordinatorCommandId::new(id),
            Err(sorotte_player_api::PlayerError::Unsupported("playback")),
            now,
        );
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reset(streaming: bool, youtube: bool) {
        BROWSER.with_borrow_mut(|app| {
            *app = browser::Browser::default();
            app.runtime
                .session_mut()
                .initialize_local_identity("A".into(), "Room".into());
            app.runtime.session_mut().mark_awaiting_hello();
            app.runtime
                .session_mut()
                .apply_protocol_message_at(
                    sorotte_protocol::ProtocolMessage::hello(sorotte_protocol::HelloPayload::new(
                        "A", "Room", "1.7.5",
                    )),
                    0.,
                )
                .unwrap();
            app.attach(
                serde_json::from_str(r#"{"name":"video"}"#).unwrap(),
                streaming,
                youtube,
                false,
                0.,
            );
        });
    }
    fn room(now: f64, position: f64, paused: bool, seek: bool) {
        BROWSER.with_borrow_mut(|app| {
            app.runtime.receive_direct_state(
                sorotte_protocol::StatePayload::new().with_playstate(
                    sorotte_protocol::PlaystatePayload::new()
                        .with_position(position)
                        .with_paused(paused)
                        .with_do_seek(seek),
                ),
                now,
            );
            app.room(now, position, seek);
        });
    }
    fn drain() -> Vec<(u32, f64)> {
        let mut result = Vec::new();
        while action() != 0 {
            result.push((action(), argument()));
            dispatch();
        }
        result
    }

    #[test]
    fn paused_seek_waits_for_observed_target_and_survives_heartbeat() {
        reset(false, false);
        room(0., 42., true, true);
        sample(0.01, 0., 1, 1., 0, 1.);
        assert!(drain().contains(&(3, 42.)));
        assert!(!can_correct());
        room(0.1, 42., true, false);
        sample(0.11, 0., 3, 1., 0, 1.);
        assert!(!drain().iter().any(|a| a.0 == 3));
        sample(0.2, 42., 1, 1., 0, 1.);
        drain();
        assert!(can_correct());
    }

    #[test]
    fn late_pause_corrects_a_quarter_second_of_overshoot() {
        reset(false, false);
        room(0., 20., true, true);
        sample(0.01, 20.25, 1, 1., 0, 1.);
        assert!(drain().contains(&(3, 20.)));
        sample(0.1, 20., 1, 1., 0, 1.);
        drain();
        assert!(can_correct());
    }

    #[test]
    fn parked_decoder_samples_retire_play_commands_without_restarting() {
        for (position, flags) in [(0., 1 | 64), (50., 1 | 16)] {
            reset(false, false);
            room(0., position, false, false);
            sample(0.01, position, 1, 1., 0, 1.);
            assert_eq!(action(), 2);
            for i in 1..=80 {
                sample(f64::from(i) / 10., position, flags, 1., 0, 0.);
                assert_eq!(action(), 0);
            }
        }
    }

    #[test]
    fn loading_another_file_discards_old_actions() {
        reset(false, false);
        room(0., 0., false, false);
        sample(0.01, 0., 1, 1., 0, 1.);
        assert_eq!(action(), 2);
        reset(true, false);
        assert_eq!(action(), 0);
        assert_eq!(dispatch(), 0);
    }

    #[test]
    fn youtube_ignores_sample_jitter_and_seeks_once_for_larger_drift() {
        reset(false, true);
        room(0., 10., false, false);
        sample(0.1, 10.1, 0, 1., 1, 10.);
        sample(0.2, 10.2, 0, 1., 1, 10.);
        drain();
        assert!(can_correct());
        assert_eq!(align(0.4, 10.4, 10.2, false, false, false, true), 0.);
        assert!(drain().is_empty());
        assert_eq!(align(1., 11., 10.3, false, false, false, true), 0.);
        sample(1., 10.3, 0, 1., 1, 10.);
        assert!(drain().contains(&(3, 11.)));
        align(1.1, 11.1, 10.4, false, false, false, false);
        sample(1.1, 10.4, 2, 1., 1, 10.);
        assert!(!drain().iter().any(|a| a.0 == 3));
    }

    #[test]
    fn youtube_realigns_once_after_a_slow_seek_but_tolerates_small_lag() {
        for lag in [0.25, 0.42] {
            reset(false, true);
            room(0., 320., false, false);
            sample(0.1, 320.1, 0, 1., 1, 10.);
            sample(0.2, 320.2, 0, 1., 1, 10.);
            drain();

            room(1., 120., false, true);
            sample(1.01, 321., 1, 1., 1, 0.);
            let mut commands = drain();
            sample(1.05, 120., 1, 1., 1, 0.);
            commands.extend(drain());
            sample(1.10, 120., 4, 1., 1, 0.);
            commands.extend(drain());
            sample(1. + lag, 120., 0, 1., 2, 5.);
            commands.extend(drain());
            sample(1.1 + lag, 120.1, 0, 1., 2, 5.);
            commands.extend(drain());
            let seeks: Vec<_> = commands.iter().filter(|a| a.0 == 3).map(|a| a.1).collect();
            assert_eq!(
                seeks.len(),
                if lag > 0.35 { 2 } else { 1 },
                "{lag}: {commands:?}"
            );
            assert_eq!(seeks[0], 120.);
            if lag > 0.35 {
                assert!((seeks[1] - (120.1 + lag)).abs() < 0.001);
                sample(1.2 + lag, 120.2, 2, 1., 2, 0.);
                assert!(!drain().iter().any(|a| a.0 == 3));
            }
        }
    }

    #[test]
    fn cued_youtube_seek_can_play_before_the_first_buffer() {
        reset(false, true);
        room(0., 10., true, true);
        sample(0.01, 0., 1, 1., 0, 0.);
        assert!(drain().contains(&(3, 10.)));
        sample(0.1, 10., 1, 1., 0, 0.);
        let mut actions = drain();
        room(1., 10., false, false);
        sample(1.1, 10., 1, 1., 0, 0.);
        actions.extend(drain());
        assert!(actions.contains(&(2, 0.)));
    }
}
