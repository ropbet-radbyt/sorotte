//! Read unchanged transport properties without blocking the runtime owner.
use super::*;

pub(super) const TRANSPORT_READBACK_COMMAND_TOKEN: u64 = 6;
const READBACK_INTERVAL: Duration = Duration::from_millis(100);
const PROPERTIES: &[&str] = &[
    MPV_PROPERTY_TIME_POS,
    MPV_PROPERTY_PAUSE,
    MPV_PROPERTY_SPEED,
    MPV_PROPERTY_PAUSED_FOR_CACHE,
    MPV_PROPERTY_SEEKING,
    MPV_PROPERTY_SEEKABLE,
    MPV_PROPERTY_CORE_IDLE,
    MPV_PROPERTY_DEMUXER_CACHE_STATE,
    MPV_PROPERTY_DEMUXER_CACHE_IDLE,
    MPV_PROPERTY_CACHE_BUFFERING_STATE,
    MPV_PROPERTY_EOF_REACHED,
];

#[derive(Default)]
pub(super) struct TransportReadbackState {
    last_dispatched_at: Option<Instant>,
    next_property: usize,
    pending: Option<PendingTransportReadback>,
    end_pause: Option<PendingEndPause>,
}

// keep-open can publish pause before time-pos, core-idle and eof-reached.
// A read dispatched before that edge cannot distinguish it from a user pause.
struct PendingEndPause {
    attempt: LoadAttemptId,
    probe: Option<u64>,
}

struct PendingTransportReadback {
    command_id: u64,
    attachment_epoch: PlayerAttachmentEpoch,
    media_generation: PlayerMediaGeneration,
    attempt_id: LoadAttemptId,
    property: &'static str,
}

impl MpvAdapter {
    pub(super) fn observe_end_pause(&mut self, paused: bool) {
        if !paused || self.logical_pause_explicit {
            self.clear_end_pause();
            return;
        }
        if let Some(attempt) = self.active_load_attempt_id
            && self.retained_completion_playing_attempt == Some(attempt)
            && self.observed_state.logical_pause == Some(false)
            && self.at_finite_endpoint()
            && self.ipc_client.is_some()
            && !self.simulation_mode
        {
            self.transport_readback.end_pause = Some(PendingEndPause {
                attempt,
                probe: None,
            });
            self.transport_readback.last_dispatched_at = None;
        }
    }

    pub(super) fn awaiting_end_pause(&self) -> bool {
        self.transport_readback
            .end_pause
            .as_ref()
            .is_some_and(|pause| Some(pause.attempt) == self.active_load_attempt_id)
    }

    pub(super) fn defer_end_pause_confirmation(&mut self, delta: &mut PlayerTransportDelta) {
        if !self.awaiting_end_pause()
            || delta.load_attempt_id != self.active_load_attempt_id
            || delta.media_generation != self.active_media_generation
        {
            return;
        }
        if delta.seeking == Some(true)
            || delta.paused_for_cache == Some(true)
            || delta.playback_restart_sequence.is_some()
            || delta.logical_pause == Some(false)
        {
            self.clear_end_pause();
        } else if delta.phase == Some(PlayerTransportPhase::ReadyPaused) {
            // Keep the physical edge so drift correction cannot undo a real
            // gesture. Confirm stability only after a negative EOF probe.
            // An actual terminal consumes this edge as a technical pause.
            delta.phase = None;
        }
    }

    pub(super) fn clear_end_pause(&mut self) {
        self.transport_readback.end_pause = None;
    }

    pub(super) fn maintain_transport_readback_nonblocking(&mut self) {
        if self.simulation_mode || !self.active_file_loaded {
            return;
        }
        let Some(attempt) = self.player_lifecycle.active_attempt() else {
            return;
        };
        let now = Instant::now();
        if self.transport_readback.pending.is_some()
            || self
                .transport_readback
                .last_dispatched_at
                .is_some_and(|last| now.saturating_duration_since(last) < READBACK_INTERVAL)
        {
            return;
        }
        let index = self.transport_readback.next_property;
        // Probe the edge first. If a read fails, use the next paused
        // position slot to retry without starving the other properties.
        let probe_end_pause = self
            .transport_readback
            .end_pause
            .as_ref()
            .is_some_and(|pause| {
                pause.attempt == attempt.id
                    && (pause.probe.is_none()
                        || (index.is_multiple_of(2)
                            && self.observed_state.eof_reached != Some(true)))
            });
        // Paused mpv often omits position events, including native seeks.
        // Interleave position reads with the unchanged-state heartbeat.
        let property = if probe_end_pause {
            MPV_PROPERTY_EOF_REACHED
        } else if self.paused && index.is_multiple_of(2) {
            MPV_PROPERTY_TIME_POS
        } else {
            PROPERTIES[(if self.paused { index / 2 } else { index }) % PROPERTIES.len()]
        };
        let (attempt_id, media_generation) = (attempt.id, attempt.media_generation);
        let attachment_epoch = self.lifecycle_epoch();
        let Some(client) = self.ipc_client.as_mut() else {
            return;
        };
        match client.try_get_property_nonblocking(property, TRANSPORT_READBACK_COMMAND_TOKEN) {
            Ok(Some(command_id)) => {
                self.transport_readback.last_dispatched_at = Some(now);
                self.transport_readback.next_property = index.wrapping_add(1);
                if property == MPV_PROPERTY_EOF_REACHED
                    && let Some(pause) = &mut self.transport_readback.end_pause
                    && pause.attempt == attempt_id
                {
                    pause.probe = Some(command_id);
                }
                self.transport_readback.pending = Some(PendingTransportReadback {
                    command_id,
                    attachment_epoch,
                    media_generation,
                    attempt_id,
                    property,
                });
            }
            Ok(None) => {}
            Err(_) => {
                self.transport_readback.last_dispatched_at = Some(now);
                self.transport_readback.next_property = index.wrapping_add(1);
            }
        }
    }

    pub(super) fn complete_transport_readback(
        &mut self,
        command_id: u64,
        response: Option<(Value, Instant)>,
    ) {
        if !self
            .transport_readback
            .pending
            .as_ref()
            .is_some_and(|pending| pending.command_id == command_id)
        {
            return;
        }
        let pending = self
            .transport_readback
            .pending
            .take()
            .expect("matched readback");
        let Some((response, received_at)) = response else {
            return;
        };
        if pending.attachment_epoch != self.lifecycle_epoch()
            || !self.active_file_loaded
            || !self
                .player_lifecycle
                .active_attempt()
                .is_some_and(|attempt| {
                    attempt.id == pending.attempt_id
                        && attempt.media_generation == pending.media_generation
                        && !attempt.logical_ownership_revoked
                })
        {
            return;
        }
        let Some(data) = response.get("data").filter(|value| !value.is_null()) else {
            return;
        };
        let valid = match pending.property {
            MPV_PROPERTY_TIME_POS | MPV_PROPERTY_SPEED | MPV_PROPERTY_CACHE_BUFFERING_STATE => {
                data.as_f64().is_some_and(f64::is_finite)
            }
            MPV_PROPERTY_DEMUXER_CACHE_STATE => data.is_object(),
            _ => data.is_boolean(),
        };
        if !valid {
            return;
        }
        let previous = self
            .current_ipc_event_observed_at
            .replace(self.observation_timestamp_for(received_at));
        // IPC delivers all earlier structural events before this response.
        // Reuse ordinary property classification at that exact boundary.
        self.handle_ipc_event(&serde_json::json!({
            "event": "property-change", "name": pending.property, "data": data,
        }));
        // Only the matching post-edge probe may release this pause. An
        // actual EOF is published by the existing retained-terminal reducer.
        if pending.property == MPV_PROPERTY_EOF_REACHED
            && data.as_bool() == Some(false)
            && self
                .transport_readback
                .end_pause
                .as_ref()
                .is_some_and(|pause| {
                    pause.attempt == pending.attempt_id && pause.probe == Some(command_id)
                })
        {
            self.clear_end_pause();
        }
        // Phase is inferred from the ordered property state, and must also be
        // available when the consumer has expired its pre-stall observation.
        // EOF remains provisional until the lifecycle reducer confirms it.
        // A sampled phase must neither publish Ended early nor erase that
        // candidate with a phase inferred from pre-EOF transport fields.
        if self.observed_state.eof_reached != Some(true) {
            let phase = self.inferred_transport_phase();
            self.queue_transport_telemetry_update(self.transport_update().with_phase(phase));
        }
        self.current_ipc_event_observed_at = previous;
    }

    #[cfg(test)]
    pub(super) fn force_transport_readback_due_for_test(&mut self) {
        self.transport_readback.last_dispatched_at = None;
        self.transport_readback.next_property = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sorotte_player_api::{PlayerAdapter, PlayerEvent};
    use std::{collections::VecDeque, io};

    struct PropertyTransport {
        responses: VecDeque<String>,
        paused: bool,
        reject_first_read: bool,
    }

    impl MpvJsonIpcTransport for PropertyTransport {
        fn send_line_until(&mut self, line: &str, _deadline: Instant) -> io::Result<()> {
            let request: Value = serde_json::from_str(line).map_err(io::Error::other)?;
            let property = request["command"][1].as_str().unwrap_or_default();
            if self.reject_first_read && request["command"][0] == "get_property" {
                self.reject_first_read = false;
                self.responses.push_back(
                    json!({"request_id": request["request_id"], "error":"property unavailable"})
                        .to_string()
                        + "\n",
                );
                return Ok(());
            }
            let data = match property {
                MPV_PROPERTY_TIME_POS => json!(12.0),
                MPV_PROPERTY_PAUSE => json!(self.paused),
                MPV_PROPERTY_SPEED => json!(1.0),
                MPV_PROPERTY_SEEKABLE => json!(true),
                MPV_PROPERTY_PAUSED_FOR_CACHE
                | MPV_PROPERTY_SEEKING
                | MPV_PROPERTY_CORE_IDLE
                | MPV_PROPERTY_EOF_REACHED => json!(false),
                MPV_PROPERTY_CACHE_BUFFERING_STATE => json!(100.0),
                _ => Value::Null,
            };
            self.responses.push_back(
                json!({"request_id": request["request_id"], "error":"success", "data":data})
                    .to_string()
                    + "\n",
            );
            Ok(())
        }
        fn read_line_until(&mut self, line: &mut String, _deadline: Instant) -> io::Result<usize> {
            *line = self.responses.pop_front().unwrap_or_default();
            Ok(line.len())
        }
    }

    fn adapter(paused: bool) -> MpvAdapter {
        adapter_with_readback_rejection(paused, false)
    }

    fn adapter_with_readback_rejection(paused: bool, reject_first_read: bool) -> MpvAdapter {
        let mut adapter = MpvAdapter::with_test_transport_and_ipc_timeout(
            PropertyTransport {
                responses: VecDeque::new(),
                paused,
                reject_first_read,
            },
            Duration::from_secs(1),
        );
        let generation = PlayerMediaGeneration::new(7);
        adapter.apply_lifecycle_input(PlayerLifecycleInput::ExternalLoadObserved {
            attachment_epoch: adapter.lifecycle_epoch(),
            media_generation: generation,
            playlist_entry_id: 70,
            observed_target: "heartbeat.mkv".to_owned(),
            file_loaded: true,
        });
        adapter.active_media_generation = Some(generation);
        adapter.active_file_loaded = true;
        adapter.active_generation_has_restarted = true;
        adapter.paused = paused;
        adapter
    }

    #[test]
    fn property_rejection_releases_readback_without_disconnect_or_fresh_evidence() {
        let mut adapter = adapter_with_readback_rejection(false, true);
        adapter.observers_registered = true;
        adapter.transport_observers_registered = true;
        adapter.last_ipc_event_fence_at = Some(Instant::now());
        while let Some(batch) = adapter.player_lifecycle.peek_event_batch() {
            adapter
                .acknowledge_player_event_batch(batch.acknowledgement_token)
                .unwrap();
        }
        adapter.maintain_transport_readback_nonblocking();
        assert!(adapter.transport_readback.pending.is_some());
        let deadline = Instant::now() + Duration::from_secs(2);
        while adapter.transport_readback.pending.is_some() {
            adapter.drain_runtime_lease_events_nonblocking();
            assert!(
                Instant::now() < deadline,
                "rejected read must release its slot"
            );
            std::thread::yield_now();
        }
        assert!(adapter.is_connected());
        assert!(adapter.player_lifecycle.peek_event_batch().is_none());
        adapter.force_transport_readback_due_for_test();
        loop {
            if let Some(batch) = adapter.take_player_event_batch() {
                let recovered = batch.events.iter().any(|event| {
                    matches!(
                        &event.event,
                        PlayerEvent::TransportDelta(delta) if delta.position_seconds == Some(12.0)
                    )
                });
                adapter
                    .acknowledge_player_event_batch(batch.acknowledgement_token)
                    .unwrap();
                if recovered {
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "a later successful read must restore sampling"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn unchanged_transport_fields_are_resampled_in_both_playing_and_paused_rooms() {
        for paused in [false, true] {
            let mut adapter = adapter(paused);
            for _ in 0..2 {
                let mut seen = [false; 7];
                let deadline = Instant::now() + Duration::from_secs(2);
                while !seen.iter().all(|seen| *seen) {
                    adapter.transport_readback.last_dispatched_at = None;
                    if let Some(batch) = adapter.take_player_event_batch() {
                        for event in &batch.events {
                            if let PlayerEvent::TransportDelta(delta) = &event.event {
                                seen[0] |= delta.position_seconds == Some(12.0);
                                seen[1] |= delta.logical_pause == Some(paused);
                                seen[2] |= delta.playback_rate == Some(1.0);
                                seen[3] |= delta.paused_for_cache == Some(false);
                                seen[4] |= delta.seekable == Some(true);
                                seen[5] |= delta.seeking == Some(false);
                                seen[6] |= delta.phase
                                    == Some(if paused {
                                        PlayerTransportPhase::ReadyPaused
                                    } else {
                                        PlayerTransportPhase::Playing
                                    });
                            }
                        }
                        adapter
                            .acknowledge_player_event_batch(batch.acknowledgement_token)
                            .unwrap();
                    }
                    assert!(
                        Instant::now() < deadline,
                        "missing unchanged telemetry {seen:?}, paused={paused}"
                    );
                    std::thread::yield_now();
                }
            }
        }
    }

    #[test]
    fn readback_rejects_retired_media_and_attachment_and_preserves_ingress_age() {
        let mut adapter = adapter(false);
        let attempt = adapter.player_lifecycle.active_attempt().unwrap();
        let (attempt_id, media_generation) = (attempt.id, attempt.media_generation);
        let epoch = adapter.lifecycle_epoch();
        let ingress = Instant::now() - Duration::from_secs(20);
        adapter.observation_clock_origin = ingress - Duration::from_secs(1);
        for (command_id, attachment_epoch, generation, expected) in [
            (
                1,
                PlayerAttachmentEpoch::new(epoch.get() + 1),
                media_generation,
                false,
            ),
            (2, epoch, PlayerMediaGeneration::new(99), false),
            (3, epoch, media_generation, true),
        ] {
            adapter.transport_readback.pending = Some(PendingTransportReadback {
                command_id,
                attachment_epoch,
                media_generation: generation,
                attempt_id,
                property: MPV_PROPERTY_TIME_POS,
            });
            adapter.complete_transport_readback(command_id + 10, None);
            assert!(adapter.transport_readback.pending.is_some());
            adapter.complete_transport_readback(command_id, Some((json!({"data":42.0}), ingress)));
            assert_eq!(
                adapter.observed_state.position_seconds == Some(42.0),
                expected
            );
        }
        let batch = adapter.take_player_event_batch().unwrap();
        let timestamp = batch
            .events
            .iter()
            .find_map(|event| match &event.event {
                PlayerEvent::TransportDelta(delta) if delta.position_seconds == Some(42.0) => {
                    delta.observed_at
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(
            timestamp.elapsed_since_adapter_start(),
            Duration::from_secs(1)
        );
        assert!(timestamp.delivery_reference_since_adapter_start() >= Duration::from_secs(21));
    }

    fn read_property(adapter: &mut MpvAdapter, property: &'static str, response: Option<Value>) {
        let attempt = adapter.player_lifecycle.active_attempt().unwrap();
        adapter.transport_readback.pending = Some(PendingTransportReadback {
            command_id: 1,
            attachment_epoch: adapter.lifecycle_epoch(),
            media_generation: attempt.media_generation,
            attempt_id: attempt.id,
            property,
        });
        adapter.complete_transport_readback(1, response.map(|value| (value, Instant::now())));
        assert!(adapter.transport_readback.pending.is_none());
    }

    fn playing_near_end() -> MpvAdapter {
        start_at_end(adapter(false))
    }

    fn start_at_end(mut a: MpvAdapter) -> MpvAdapter {
        let attempt = a.player_lifecycle.active_attempt().unwrap().id;
        a.active_load_attempt_id = Some(attempt);
        a.active_playlist_entry_id = Some(70);
        a.observed_state.duration_seconds = Some(50.);
        a.observed_state.position_seconds = Some(49.9);
        a.observed_state.core_idle = Some(false);
        a.observed_state.paused_for_cache = Some(false);
        a.observed_state.seeking = Some(false);
        a.transport_phase = PlayerTransportPhase::Playing;
        property(&mut a, MPV_PROPERTY_PAUSE, false);
        drain(&mut a);
        a
    }

    fn property(adapter: &mut MpvAdapter, name: &str, value: bool) {
        adapter.handle_ipc_event(&json!({"event":"property-change","name":name,"data":value}));
    }

    fn drain(adapter: &mut MpvAdapter) -> Vec<PlayerEvent> {
        let mut events = Vec::new();
        while let Some(batch) = adapter.player_lifecycle.peek_event_batch() {
            events.extend(batch.events.into_iter().map(|e| e.event));
            adapter
                .acknowledge_player_event_batch(batch.acknowledgement_token)
                .unwrap();
        }
        events
    }

    fn ready_pause(event: &PlayerEvent) -> bool {
        matches!(event, PlayerEvent::TransportDelta(d) if d.phase == Some(PlayerTransportPhase::ReadyPaused))
    }

    fn start_probe(a: &mut MpvAdapter) -> u64 {
        a.maintain_transport_readback_nonblocking();
        let request = a.transport_readback.pending.as_ref().unwrap();
        assert_eq!(request.property, MPV_PROPERTY_EOF_REACHED);
        request.command_id
    }

    #[test]
    fn keep_open_pause_and_late_eof_do_not_publish_a_stable_native_pause() {
        for eof_first in [false, true] {
            let mut a = playing_near_end();
            if eof_first {
                property(&mut a, MPV_PROPERTY_EOF_REACHED, true);
            }
            property(&mut a, MPV_PROPERTY_PAUSE, true);
            let probe = start_probe(&mut a);
            property(&mut a, MPV_PROPERTY_PAUSE, true);
            property(&mut a, MPV_PROPERTY_PAUSED_FOR_CACHE, false);
            let early = drain(&mut a);
            assert!(early.iter().any(
                |e| matches!(e, PlayerEvent::TransportDelta(d) if d.logical_pause == Some(true))
            ));
            assert!(!early.iter().any(ready_pause));
            property(&mut a, MPV_PROPERTY_CORE_IDLE, true);
            a.complete_transport_readback(probe, Some((json!({"data":true}), Instant::now())));
            let terminal = drain(&mut a);
            assert!(!terminal.iter().any(ready_pause));
            assert_eq!(
                terminal
                    .iter()
                    .filter(|e| matches!(
                        e,
                        PlayerEvent::LogicalPlaybackTerminal {
                            outcome: PlayerPhysicalLoadOutcome::Ended,
                            ..
                        }
                    ))
                    .count(),
                1
            );
            assert!(!a.awaiting_end_pause());
        }
    }

    #[test]
    fn a_genuine_pause_near_the_end_needs_a_fresh_negative_eof_read() {
        let mut a = playing_near_end();
        property(&mut a, MPV_PROPERTY_PAUSE, true);
        // An older heartbeat completing after the pause is insufficient.
        read_property(
            &mut a,
            MPV_PROPERTY_EOF_REACHED,
            Some(json!({"data":false})),
        );
        assert!(!drain(&mut a).iter().any(ready_pause));
        let id = start_probe(&mut a);
        property(&mut a, MPV_PROPERTY_CORE_IDLE, true);
        assert!(!drain(&mut a).iter().any(ready_pause));
        a.complete_transport_readback(id, Some((json!({"data":false}), Instant::now())));
        assert!(drain(&mut a).iter().any(ready_pause));
        assert!(!a.awaiting_end_pause());
    }

    #[test]
    fn a_failed_probe_does_not_confirm_the_pause_or_block_a_retry() {
        let mut a = start_at_end(adapter_with_readback_rejection(false, true));
        property(&mut a, MPV_PROPERTY_PAUSE, true);
        for expected in [false, true] {
            a.force_transport_readback_due_for_test();
            start_probe(&mut a);
            let deadline = Instant::now() + Duration::from_secs(2);
            while a.transport_readback.pending.is_some() {
                a.drain_runtime_lease_events_nonblocking();
                assert!(Instant::now() < deadline, "EOF probe did not finish");
                std::thread::yield_now();
            }
            assert_eq!(drain(&mut a).iter().any(ready_pause), expected);
            assert_eq!(a.awaiting_end_pause(), !expected);
        }
    }

    #[test]
    fn a_probe_cannot_confirm_a_later_pause_or_cross_a_seek() {
        let mut a = playing_near_end();
        property(&mut a, MPV_PROPERTY_PAUSE, true);
        let stale = start_probe(&mut a);
        property(&mut a, MPV_PROPERTY_PAUSE, false);
        property(&mut a, MPV_PROPERTY_PAUSE, true);
        a.complete_transport_readback(stale, Some((json!({"data":false}), Instant::now())));
        assert!(!drain(&mut a).iter().any(ready_pause));
        assert!(a.awaiting_end_pause());
        property(&mut a, MPV_PROPERTY_SEEKING, true);
        assert!(!a.awaiting_end_pause());
    }

    #[test]
    fn ordinary_and_explicit_pauses_do_not_wait_for_a_terminal_probe() {
        for endpoint in [false, true] {
            let mut a = playing_near_end();
            if endpoint {
                a.logical_pause_explicit = true;
            } else {
                a.observed_state.position_seconds = Some(12.);
            }
            property(&mut a, MPV_PROPERTY_PAUSE, true);
            assert!(!a.awaiting_end_pause());
            assert!(drain(&mut a).iter().any(ready_pause));
        }
    }

    #[test]
    fn unsuccessful_property_reads_do_not_publish_fresh_transport_evidence() {
        let mut adapter = adapter(false);
        while let Some(batch) = adapter.player_lifecycle.peek_event_batch() {
            adapter
                .acknowledge_player_event_batch(batch.acknowledgement_token)
                .unwrap();
        }
        for (property, response) in [
            (MPV_PROPERTY_TIME_POS, None),
            (MPV_PROPERTY_TIME_POS, Some(json!({}))),
            (MPV_PROPERTY_PAUSE, Some(json!({"data":null}))),
            (MPV_PROPERTY_PAUSE, Some(json!({"data":"false"}))),
            (MPV_PROPERTY_TIME_POS, Some(json!({"data":"NaN"}))),
            (MPV_PROPERTY_DEMUXER_CACHE_STATE, Some(json!({"data":[]}))),
        ] {
            read_property(&mut adapter, property, response);
            assert!(adapter.player_lifecycle.peek_event_batch().is_none());
            assert_eq!(adapter.observed_state.position_seconds, None);
            assert_eq!(adapter.observed_state.logical_pause, None);
        }
    }

    #[test]
    fn eof_sampling_preserves_provisional_eof_without_publishing_a_terminal_phase() {
        let mut adapter = adapter(false);
        let attempt_id = adapter.player_lifecycle.active_attempt().unwrap().id;
        adapter.active_load_attempt_id = Some(attempt_id);
        adapter.active_playlist_entry_id = Some(70);
        adapter.observed_state.position_seconds = Some(12.0);
        read_property(
            &mut adapter,
            MPV_PROPERTY_EOF_REACHED,
            Some(json!({"data":true})),
        );
        assert_eq!(
            adapter.player_lifecycle.provisional_eof_attempt(),
            Some(attempt_id)
        );
        read_property(&mut adapter, MPV_PROPERTY_SPEED, Some(json!({"data":1.0})));
        assert_eq!(
            adapter.player_lifecycle.provisional_eof_attempt(),
            Some(attempt_id)
        );
        let batch = adapter.player_lifecycle.peek_event_batch().unwrap();
        assert!(!batch.events.iter().any(|event| matches!(
            &event.event,
            PlayerEvent::TransportDelta(delta) if delta.phase == Some(PlayerTransportPhase::Ended)
        )), "only confirmed lifecycle completion can publish a terminal phase");
        adapter
            .acknowledge_player_event_batch(batch.acknowledgement_token)
            .unwrap();
        read_property(
            &mut adapter,
            MPV_PROPERTY_EOF_REACHED,
            Some(json!({"data":false})),
        );
        assert_eq!(adapter.player_lifecycle.provisional_eof_attempt(), None);
        let resumed = adapter.player_lifecycle.peek_event_batch().unwrap();
        assert!(resumed.events.iter().any(|event| matches!(
            &event.event,
            PlayerEvent::TransportDelta(delta) if delta.phase == Some(PlayerTransportPhase::Playing)
        )));
    }
}
