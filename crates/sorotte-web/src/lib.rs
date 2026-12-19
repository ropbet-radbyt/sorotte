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

use sorotte_player_api::{PlayerPlaybackTelemetryUpdate, PlayerTransportPhase};
use std::{cell::RefCell, collections::VecDeque};

use sorotte_client_core::{
    CoordinatorCommandId, CoordinatorPlayerCommand as Command, DesiredRoomPlayback,
    DesiredRoomPlaybackUpdateKind, LogicalMediaId, MediaTransportKind, PlaybackCoordinator,
    PlaybackCoordinatorAction as Action, PlaybackCoordinatorConfig, PlayerTransportObservation,
    RecoveryPolicy,
};

// The IFrame API reports positions intermittently and only offers preset rates.
const YOUTUBE_DRIFT_SECONDS: f64 = 0.5;

struct Viewer {
    player: PlaybackCoordinator,
    youtube: bool,
    generation: u64,
    revision: u64,
    paused: Option<bool>,
    outbox: VecDeque<Action>,
}

impl Viewer {
    fn new(streaming: bool, youtube: bool) -> Self {
        // The browser asks to correct a delayed pause at 180 ms. The default
        // 350 ms desktop tolerance would mark that request complete too early.
        let mut config = PlaybackCoordinatorConfig {
            position_tolerance_seconds: 0.15,
            ..Default::default()
        };
        if youtube {
            // YouTube can defer all buffering until play and supports only
            // discrete rates. Settle on playability, then recover by seeking.
            config.seek_preparation_minimum_headroom_seconds = 0.0;
            config.recovery_policy = RecoveryPolicy::StayClosest;
            config.negligible_lag_seconds = YOUTUBE_DRIFT_SECONDS;
        }
        let mut player = PlaybackCoordinator::new(config);
        let kind = if streaming || youtube {
            MediaTransportKind::NetworkVod
        } else {
            MediaTransportKind::LocalFile
        };
        // Media is scoped by instance reset. Paths and Plex URLs stay in the browser.
        let generation = player
            .prepare_media(LogicalMediaId::new("selection").unwrap(), kind, 0.0)
            .media_generation;
        Self {
            player,
            youtube,
            generation,
            revision: 0,
            paused: None,
            outbox: VecDeque::new(),
        }
    }

    fn room(&mut self, now: f64, position: f64, paused: bool, seek: bool) {
        if !position.is_finite() || position < 0.0 || !now.is_finite() {
            return;
        }
        if seek || self.paused != Some(paused) {
            self.revision += 1;
            self.paused = Some(paused);
        }
        self.outbox
            .extend(self.player.update_desired_room_state_with_kind(
                DesiredRoomPlayback {
                    media_generation: self.generation,
                    state_revision: self.revision,
                    paused,
                    anchor_position_seconds: position,
                    anchor_observed_at_seconds: now,
                    force_seek: seek,
                },
                if seek {
                    DesiredRoomPlaybackUpdateKind::ExplicitSeek
                } else {
                    DesiredRoomPlaybackUpdateKind::Ordinary
                },
            ));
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
        let paused = flags & 1 != 0;
        let seeking = flags & 2 != 0;
        let waiting = flags & 4 != 0;
        browser::BROWSER.with_borrow_mut(|app| {
            app.session.apply_player_playback_telemetry_update(
                &PlayerPlaybackTelemetryUpdate::default()
                    .with_paused(paused)
                    .with_position_seconds(position)
                    .with_playback_rate(rate),
            );
        });
        let phase = if seeking {
            PlayerTransportPhase::Seeking
        } else if waiting {
            PlayerTransportPhase::Rebuffering
        } else if paused {
            PlayerTransportPhase::ReadyPaused
        } else {
            PlayerTransportPhase::Playing
        };
        let observation = PlayerTransportObservation::new(self.generation, now)
            .with_phase(phase)
            .with_position(position)
            .with_logical_pause(paused)
            .with_cache_pause(waiting)
            .with_seeking(seeking)
            .with_seekable(true)
            .with_playback_rate(rate)
            .with_restart_sequence(restarts.into())
            .with_buffered_ahead_seconds(buffered);
        self.outbox.extend(self.player.observe(observation));
        self.outbox.extend(self.player.tick(now));
    }
}

thread_local! {static VIEWER: RefCell<Viewer> = RefCell::new(Viewer::new(false, false));}

#[unsafe(no_mangle)]
pub extern "C" fn reset(streaming: bool, youtube: bool) {
    VIEWER.with_borrow_mut(|v| *v = Viewer::new(streaming, youtube))
}

#[unsafe(no_mangle)]
pub extern "C" fn room(now: f64, position: f64, paused: bool, seek: bool) {
    VIEWER.with_borrow_mut(|v| v.room(now, position, paused, seek))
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
    VIEWER.with_borrow_mut(|v| v.sample(now, position, flags, rate, restarts, buffered))
}

fn can_correct() -> bool {
    VIEWER.with_borrow(|v| !v.player.ordinary_correction_blocked())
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
    let mut position = desired;
    let mut rate = 0.0;
    if !seek && can_correct() {
        let youtube = VIEWER.with_borrow(|v| v.youtube);
        let drift = (current - desired).abs();
        if (settle && drift > 0.18) || (youtube && playing && drift > YOUTUBE_DRIFT_SECONDS) {
            seek = true;
        } else if !paused {
            browser::BROWSER.with_borrow_mut(|app| {
                let session = &mut app.session;
                let Some(mut state) = session.current_room_playstate().cloned() else {
                    return;
                };
                state.position = Some(desired);
                for action in session.runtime_actions_for_desync_correction_against_room_playstate(
                    state,
                    now,
                    current,
                    session.local_can_control().unwrap_or(false),
                    false,
                    !youtube,
                ) {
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
    room(now, position, paused, seek);
    rate
}

// Action tags correspond to the dispatch loop in player.js.
#[unsafe(no_mangle)]
pub extern "C" fn action() -> u32 {
    VIEWER.with_borrow(|v| match v.outbox.front() {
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
    VIEWER.with_borrow(|v| match v.outbox.front() {
        Some(Action::Execute {
            command: Command::SetPosition(p) | Command::SetPlaybackRate(p),
            ..
        }) => *p,
        _ => 0.0,
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn dispatch() -> u64 {
    VIEWER.with_borrow_mut(|v| match v.outbox.pop_front() {
        Some(Action::Execute { command_id, .. }) => {
            v.player.command_accepted(command_id);
            command_id.get()
        }
        _ => 0,
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn failed(id: u64, now: f64) {
    VIEWER.with_borrow_mut(|v| {
        v.player.command_failed(CoordinatorCommandId::new(id), now);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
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
