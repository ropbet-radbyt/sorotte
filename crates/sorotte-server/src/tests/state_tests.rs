use super::*;

#[test]
fn current_revision_seek_reaches_every_member_while_previous_ack_is_queued() {
    for paused in [true, false] {
        let mut runtime = ServerRuntime::default();
        runtime.set_time_now_override_seconds(Some(0.0));
        for (client, username) in [("client-1", "alice"), ("client-2", "bob")] {
            runtime.handle_line(client, &format!(
                r#"{{"Hello":{{"username":"{username}","room":{{"name":"room1"}},"version":"1.2.255"}}}}"#
            )).unwrap();
            acknowledge_server_state_counter(&mut runtime, client, 1);
        }
        runtime.next_server_ignoring_counter("client-1");
        // Telemetry and unscoped seeks still cannot bypass the ack fence.
        for playstate in [
            r#"{"position":11.0,"paused":true,"doSeek":false,"sorotteTransportRevision":1}"#,
            r#"{"position":11.0,"paused":true,"doSeek":true}"#,
            r#"{"position":11.0,"paused":true,"doSeek":true,"sorotteTransportRevision":0}"#,
        ] {
            assert!(
                runtime
                    .handle_line_fanout(
                        "client-1",
                        &format!(r#"{{"State":{{"playstate":{playstate}}}}}"#)
                    )
                    .unwrap()
                    .is_empty()
            );
        }
        let lines = runtime.handle_line_fanout("client-1", &format!(
            r#"{{"State":{{"playstate":{{"position":11.0,"paused":{paused},"doSeek":true,"sorotteTransportRevision":1}},"ignoringOnTheFly":{{"client":1}}}}}}"#
        )).unwrap();
        let messages = decode_directed_lines(&lines);
        assert_eq!(
            messages.len(),
            2,
            "the room seek must not silently become local-only"
        );
        for client in ["client-1", "client-2"] {
            assert!(messages.iter().any(|(recipient, message)| recipient == client && matches!(message,
                ProtocolMessage::State(payload) if payload.state.playstate.as_ref().is_some_and(|state|
                    state.position == Some(11.0) && state.do_seek == Some(true)
                        && state.transport_revision().unwrap() == Some(2)))));
        }
        for (client, state) in &messages {
            let ProtocolMessage::State(state) = state else {
                panic!("expected state")
            };
            let extra = &state.state.playstate.as_ref().unwrap().extra;
            if client == "client-1" {
                assert_eq!(extra["sorotteAcceptedSeek"], 11.0);
                assert_eq!(extra["sorotteAcceptedTransportBase"], 1);
            } else {
                assert!(!extra.contains_key("sorotteAcceptedSeek"));
                assert!(!extra.contains_key("sorotteAcceptedTransportBase"));
            }
        }
        assert_eq!(runtime.room_playback_state("room1").position, 11.0);
        // An earlier State can cross the next seek on the wire. Reject that
        // stale seek explicitly even before the earlier State is acknowledged.
        for (revision, counter) in [(1, 2), (3, 3)] {
            let rejected = runtime
                .handle_line_fanout(
                    "client-1",
                    &serde_json::json!({"State": {
                        "playstate": {"position": 19.0, "paused": true, "doSeek": true,
                            "sorotteTransportRevision": revision},
                        "ignoringOnTheFly": {"client": counter}
                    }})
                    .to_string(),
                )
                .unwrap();
            let rejected = decode_directed_lines(&rejected);
            assert_eq!(
                rejected.len(),
                1,
                "a discarded stale or future seek needs a correlated correction"
            );
            assert!(
                matches!(&rejected[0], (recipient, ProtocolMessage::State(message))
                if recipient == "client-1"
                    && message.state.playstate.as_ref().unwrap().position == Some(11.0)
                    && message.state.playstate.as_ref().unwrap().extra["sorotteAcceptedSeek"].is_null()
                    && message.state.ignoring_on_the_fly.as_ref().unwrap().client == Some(counter))
            );
            assert_eq!(runtime.room_playback_state("room1").position, 11.0);
        }
    }
}

#[test]
fn state_playstate_updates_are_broadcast_to_room_members_with_metadata() {
    let mut runtime = ServerRuntime::default();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"bob","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("bob hello should establish session");
    acknowledge_server_state_counter(&mut runtime, "client-1", 1);
    acknowledge_server_state_counter(&mut runtime, "client-2", 1);

    let directed_lines = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"playstate":{"position":12.5,"paused":false,"doSeek":false}}}"#,
        )
        .expect("state playstate update should fan out");
    assert!(
        directed_lines
            .iter()
            .all(|line| { line.delivery == ServerOutboundDelivery::Reliable })
    );
    let directed_messages = decode_directed_lines(&directed_lines);

    assert_eq!(directed_messages.len(), 2);
    assert!(
        has_state_update(&directed_messages, "client-1", "alice", 12.5, false, false),
        "sender should receive reflected state update with setBy and ping metadata"
    );
    assert!(
        has_state_update(&directed_messages, "client-2", "alice", 12.5, false, false),
        "room peer should receive reflected state update with setBy and ping metadata"
    );
}

#[test]
fn pause_only_forced_state_preserves_null_do_seek() {
    let mut runtime = ServerRuntime::default();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"bob","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("bob hello should establish session");

    let directed_lines = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"playstate":{"position":12.5,"paused":false}}}"#,
        )
        .expect("pause-only state update should fan out");

    assert_eq!(
        directed_lines.len(),
        2,
        "pause transition should force state propagation to room members"
    );
    for line in &directed_lines {
        let value: Value =
            serde_json::from_str(&line.line).expect("state update should be valid json");
        let playstate = value
            .get("State")
            .and_then(|state| state.get("playstate"))
            .expect("state update should include playstate");
        assert!(
            playstate
                .as_object()
                .is_some_and(|playstate| playstate.contains_key("doSeek")),
            "forced pause-only updates should include doSeek"
        );
        assert!(
            playstate.get("doSeek").is_some_and(Value::is_null),
            "missing inbound doSeek should be preserved as null"
        );
    }
}

#[test]
fn state_playstate_without_seek_or_pause_change_produces_no_immediate_outbound_messages() {
    let mut runtime = ServerRuntime::default();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"bob","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("bob hello should establish session");
    acknowledge_server_state_counter(&mut runtime, "client-1", 1);
    acknowledge_server_state_counter(&mut runtime, "client-2", 1);

    let first_update = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"playstate":{"position":12.5,"paused":false,"doSeek":false}}}"#,
        )
        .expect("first state update should trigger forced room fanout");
    assert_eq!(
        first_update.len(),
        2,
        "pause transition should force state propagation to room members"
    );

    let second_update = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"playstate":{"position":13.0,"paused":false,"doSeek":false}}}"#,
        )
        .expect("second state update should be accepted");
    assert!(
        second_update.is_empty(),
        "state updates without seek/pause transitions should not force immediate fanout"
    );
}

#[test]
fn state_forced_update_forwards_sender_client_metadata_once() {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(100.0));
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"bob","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("bob hello should establish session");
    acknowledge_server_state_counter(&mut runtime, "client-1", 1);
    acknowledge_server_state_counter(&mut runtime, "client-2", 1);

    let first_forced_lines = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"playstate":{"position":12.5,"paused":false,"doSeek":false},"ping":{"clientLatencyCalculation":124.1,"clientRtt":0.12},"ignoringOnTheFly":{"client":7}}}"#,
        )
        .expect("first forced state update should fan out");
    let first_forced_messages = decode_directed_lines(&first_forced_lines);
    assert_eq!(first_forced_messages.len(), 2);

    for (recipient, message) in &first_forced_messages {
        let ProtocolMessage::State(payload) = message else {
            panic!("forced state update should produce state messages");
        };
        let ping = payload
            .state
            .ping
            .as_ref()
            .expect("forced state update should include ping");
        let ignore = payload
            .state
            .ignoring_on_the_fly
            .as_ref()
            .expect("forced state update should include ignore counters");
        if recipient == "client-1" {
            assert_eq!(ping.client_latency_calculation, Some(124.1));
            assert_eq!(ignore.client, Some(7));
        } else {
            assert_eq!(ping.client_latency_calculation, None);
            assert_eq!(ignore.client, None);
        }
    }

    let second_forced_lines = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"ignoringOnTheFly":{"server":1},"playstate":{"position":13.0,"paused":false,"doSeek":true}}}"#,
        )
        .expect("second forced state update should fan out");
    let second_forced_messages = decode_directed_lines(&second_forced_lines);
    assert_eq!(second_forced_messages.len(), 2);
    for (recipient, message) in &second_forced_messages {
        let ProtocolMessage::State(payload) = message else {
            panic!("forced state update should produce state messages");
        };
        let ping = payload
            .state
            .ping
            .as_ref()
            .expect("forced state update should include ping");
        let ignore = payload
            .state
            .ignoring_on_the_fly
            .as_ref()
            .expect("forced state update should include ignore counters");
        assert_eq!(
            ping.client_latency_calculation, None,
            "client latency passthrough should be consumed after first forced send"
        );
        assert_eq!(
            ignore.client, None,
            "client ignore passthrough should be consumed after first forced send"
        );
        if recipient == "client-1" {
            assert_eq!(
                ignore.server,
                Some(1),
                "sender counter should reset after ack and increment again"
            );
        } else if recipient == "client-2" {
            assert_eq!(
                ignore.server,
                Some(2),
                "peer counter should continue incrementing without ack"
            );
        } else {
            panic!("unexpected recipient for forced state fanout");
        }
    }
}

#[test]
fn state_ping_only_client_metadata_is_forwarded_on_next_forced_update() {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(100.0));
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"bob","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("bob hello should establish session");
    acknowledge_server_state_counter(&mut runtime, "client-1", 1);
    acknowledge_server_state_counter(&mut runtime, "client-2", 1);

    let ping_only_lines = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"ping":{"clientLatencyCalculation":222.2},"ignoringOnTheFly":{"client":5}}}"#,
        )
        .expect("ping-only update should be accepted");
    assert!(
        ping_only_lines.is_empty(),
        "ping-only updates should still emit no immediate fanout"
    );

    runtime.set_time_now_override_seconds(Some(100.25));
    let forced_lines = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"playstate":{"position":3.0,"paused":false,"doSeek":false}}}"#,
        )
        .expect("subsequent forced state update should fan out");
    let forced_messages = decode_directed_lines(&forced_lines);
    assert_eq!(forced_messages.len(), 2);
    let sender_message = forced_messages
        .iter()
        .find(|(recipient, _)| recipient == "client-1")
        .expect("sender should receive forced update")
        .1
        .clone();
    let ProtocolMessage::State(payload) = sender_message else {
        panic!("sender forced output should be state");
    };
    assert_eq!(
        payload
            .state
            .ping
            .as_ref()
            .and_then(|ping| ping.client_latency_calculation),
        Some(222.45)
    );
    assert_eq!(
        payload
            .state
            .ignoring_on_the_fly
            .as_ref()
            .and_then(|ignore| ignore.client),
        Some(5)
    );
}

#[test]
fn state_ping_metrics_apply_forward_delay_and_non_zero_server_rtt_for_sender() {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(90.0));
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"bob","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("bob hello should establish session");
    acknowledge_server_state_counter(&mut runtime, "client-1", 1);
    acknowledge_server_state_counter(&mut runtime, "client-2", 1);

    let challenge = runtime
        .periodic_state_sync_message_for_client_at("client-1", 0.0, true, None, 90.0)
        .unwrap();
    let ProtocolMessage::State(challenge) = challenge else {
        panic!("expected State challenge");
    };
    let echo = challenge.state.ping.unwrap().latency_calculation.unwrap();
    runtime.set_time_now_override_seconds(Some(100.0));
    let directed_lines = runtime
        .handle_line_fanout(
            "client-1",
            &json!({"State":{"playstate":{"position":5.0,"paused":false,"doSeek":true},"ping":{"latencyCalculation":echo,"clientRtt":2.0}}}).to_string(),
        )
        .expect("state update with ping metrics should be accepted");
    let directed_messages = decode_directed_lines(&directed_lines);
    assert_eq!(directed_messages.len(), 2);

    for (recipient, message) in directed_messages {
        let ProtocolMessage::State(payload) = message else {
            panic!("state update should fanout as state messages");
        };
        let playstate = payload
            .state
            .playstate
            .as_ref()
            .expect("fanout state should include playstate");
        assert!(
            playstate
                .position
                .is_some_and(|position| (position - 18.0).abs() <= 0.000_001),
            "forward delay should be applied to unpaused position updates"
        );
        assert_eq!(playstate.paused, Some(false));
        assert_eq!(playstate.do_seek, Some(true));
        let server_rtt = payload
            .state
            .ping
            .as_ref()
            .and_then(|ping| ping.server_rtt)
            .expect("fanout state should include ping.serverRtt");
        if recipient == "client-1" {
            assert!(
                (server_rtt - 10.0).abs() <= 0.000_001,
                "sender should receive updated non-zero serverRtt from ping metrics"
            );
        } else if recipient == "client-2" {
            assert_eq!(
                server_rtt, 0.0,
                "peer without inbound ping metrics should keep default zero serverRtt"
            );
        } else {
            panic!("unexpected recipient");
        }
    }
}

#[test]
fn controlled_room_non_controller_state_update_gets_forced_corrections() {
    let controlled_room_name = controlled_room_name_for_test("room1", "AB-123-456");
    let mut runtime = server_runtime_with_default_controlled_room_salt_for_test();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"bob","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("bob hello should establish session");
    acknowledge_server_state_counter(&mut runtime, "client-1", 1);
    acknowledge_server_state_counter(&mut runtime, "client-2", 1);
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"controllerAuth":{"room":"room1","password":"AB-123-456"}}}"#,
        )
        .expect("controller auth on uncontrolled room should respond");
    runtime
        .handle_line_fanout(
            "client-1",
            &format!(r#"{{"Set":{{"room":{{"name":"{controlled_room_name}"}}}}}}"#),
        )
        .expect("alice switch to controlled room should succeed");
    runtime
        .handle_line_fanout(
            "client-2",
            &format!(r#"{{"Set":{{"room":{{"name":"{controlled_room_name}"}}}}}}"#),
        )
        .expect("bob switch to controlled room should succeed");
    runtime
        .handle_line_fanout(
            "client-2",
            r#"{"State":{"ignoringOnTheFly":{"server":1},"ping":{"latencyCalculation":100.0}}}"#,
        )
        .expect("bob should ack room-switch forced state before sending updates");

    let directed_lines = runtime
        .handle_line_fanout(
            "client-2",
            r#"{"State":{"playstate":{"position":42.0,"paused":false,"doSeek":false}}}"#,
        )
        .expect("non-controller state update should receive correction pair");
    let directed_messages = decode_directed_lines(&directed_lines);

    assert_eq!(
        directed_messages.len(),
        2,
        "non-controller forced correction should emit exactly two directed state updates"
    );
    assert!(
        directed_messages
            .iter()
            .all(|(recipient, _)| recipient == "client-2"),
        "non-controller correction flow should be directed only to sender"
    );

    let ProtocolMessage::State(first_state) = &directed_messages[0].1 else {
        panic!("first correction should be a state message");
    };
    let first_playstate = first_state
        .state
        .playstate
        .as_ref()
        .expect("first correction should include playstate");
    assert_eq!(first_playstate.position, Some(0.0));
    assert_eq!(first_playstate.paused, Some(false));
    assert_eq!(first_playstate.do_seek, Some(false));
    assert_eq!(first_playstate.set_by.as_deref(), Some("bob"));
    assert_eq!(
        first_state
            .state
            .ignoring_on_the_fly
            .as_ref()
            .and_then(|ignore| ignore.server),
        Some(1)
    );

    let ProtocolMessage::State(second_state) = &directed_messages[1].1 else {
        panic!("second correction should be a state message");
    };
    let second_playstate = second_state
        .state
        .playstate
        .as_ref()
        .expect("second correction should include playstate");
    assert_eq!(second_playstate.position, Some(0.0));
    assert_eq!(second_playstate.paused, Some(true));
    assert_eq!(second_playstate.do_seek, Some(true));
    assert_eq!(second_playstate.set_by, None);
    assert_eq!(
        second_state
            .state
            .ignoring_on_the_fly
            .as_ref()
            .and_then(|ignore| ignore.server),
        Some(2)
    );
}

#[test]
fn state_ping_only_update_produces_no_immediate_outbound_messages() {
    let mut runtime = ServerRuntime::default();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    acknowledge_server_state_counter(&mut runtime, "client-1", 1);

    let directed_lines = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"ping":{"latencyCalculation":123.4,"clientLatencyCalculation":124.1,"clientRtt":0.12}}}"#,
        )
        .expect("state ping-only update should be accepted");

    assert!(
        directed_lines.is_empty(),
        "ping-only update should not emit immediate state fanout"
    );
}

#[test]
fn state_requires_existing_session() {
    let mut runtime = ServerRuntime::default();
    let err = runtime
        .handle_line(
            "unknown-client",
            r#"{"State":{"playstate":{"position":1.0,"paused":false,"doSeek":false}}}"#,
        )
        .expect_err("state without hello should fail");
    assert!(matches!(err, ServerRuntimeError::MissingSession(_)));
}

#[test]
fn first_join_state_emits_after_initial_delay() {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(0.0));
    let hello_lines = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    let hello_messages = decode_directed_lines(&hello_lines);
    assert!(
        hello_messages
            .iter()
            .all(|(_, message)| !matches!(message, ProtocolMessage::State(_))),
        "initial state is emitted by the scheduled watcher tick, not the Hello response"
    );

    let first_state_lines = runtime
        .advance_time_and_collect_fanout(super::INITIAL_SERVER_STATE_DELAY_SECONDS)
        .expect("initial state tick should encode outbound fanout lines");
    let first_state_messages = decode_directed_lines(&first_state_lines);
    assert_eq!(first_state_messages.len(), 1);
    let (recipient, message) = &first_state_messages[0];
    assert_eq!(recipient, "client-1");
    let ProtocolMessage::State(payload) = message else {
        panic!("initial scheduled update should be a state message");
    };
    let playstate = payload
        .state
        .playstate
        .as_ref()
        .expect("initial scheduled state should include playstate");
    assert_eq!(playstate.position, Some(0.0));
    assert_eq!(playstate.paused, Some(true));
    assert_eq!(playstate.do_seek, Some(false));
}

#[test]
fn periodic_state_updates_emit_after_time_advance() {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(0.0));
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"bob","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("bob hello should establish session");
    acknowledge_server_state_counter(&mut runtime, "client-1", 1);
    acknowledge_server_state_counter(&mut runtime, "client-2", 1);

    let periodic_lines = runtime
        .advance_time_and_collect_fanout(super::SERVER_STATE_INTERVAL_SECONDS)
        .expect("periodic state tick should encode outbound fanout lines");
    let periodic_messages = decode_directed_lines(&periodic_lines);

    assert_eq!(
        periodic_messages.len(),
        2,
        "one periodic idle state update should be emitted per connected client"
    );
    let mut recipients = BTreeSet::new();
    for (recipient, message) in periodic_messages {
        recipients.insert(recipient);
        let ProtocolMessage::State(payload) = message else {
            panic!("periodic output should be state message");
        };
        let playstate = payload
            .state
            .playstate
            .as_ref()
            .expect("periodic state update should include playstate");
        assert_eq!(playstate.position, Some(0.0));
        assert_eq!(playstate.paused, Some(true));
        assert_eq!(playstate.do_seek, Some(false));
        assert_eq!(
            playstate.set_by.as_deref(),
            Some("alice"),
            "periodic idle updates should carry room setBy watcher identity"
        );
        assert!(
            payload.state.ignoring_on_the_fly.is_none(),
            "periodic idle updates should not include server ignore counters"
        );
    }
    assert_eq!(
        recipients,
        BTreeSet::from(["client-1".to_owned(), "client-2".to_owned()])
    );
}

#[test]
fn server_runtime_tick_uses_supplied_absolute_time() {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(100.0));
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");

    let dispatch = runtime
        .collect_dispatch_at(100.0 + super::INITIAL_SERVER_STATE_DELAY_SECONDS)
        .expect("absolute-time tick should collect due state");
    assert!(
        dispatch
            .outbound_lines
            .iter()
            .all(|line| { line.delivery == ServerOutboundDelivery::CoalesciblePeriodicState })
    );
    let messages = decode_directed_lines(&dispatch.outbound_lines);

    assert_eq!(messages.len(), 1);
    assert_eq!(
        runtime.time_now_override_seconds,
        Some(100.0),
        "absolute collection should not mutate the deterministic test override"
    );
}

#[test]
fn server_runtime_delta_helper_remains_deterministic_for_tests() {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(10.0));

    runtime
        .advance_time_and_collect_dispatch(1.5)
        .expect("delta helper should collect at deterministic advanced time");

    assert_eq!(runtime.time_now_override_seconds, Some(11.5));
}

#[test]
fn room_playback_position_ages_by_actual_elapsed_seconds() {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(100.0));
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"playstate":{"position":12.0,"paused":false,"doSeek":true}}}"#,
        )
        .expect("playing state update should apply");

    let aged_playback = runtime.room_playback_state_at("room1", 103.0);

    assert!(
        (aged_playback.position - 15.0).abs() <= 0.000_001,
        "playback should age by the supplied absolute elapsed time"
    );
}

#[test]
fn state_timeout_uses_actual_elapsed_seconds() {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(100.0));
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");

    let before_timeout = runtime
        .collect_dispatch_at(100.0 + crate::PROTOCOL_TIMEOUT_SECONDS - 1.0)
        .expect("pre-timeout absolute tick should collect");
    assert!(
        !has_close_transport_action(&before_timeout.transport_actions, "client-1"),
        "client should remain connected before the protocol timeout elapses"
    );
    assert!(runtime.session("client-1").is_some());

    let timeout_dispatch = runtime
        .collect_dispatch_at(100.0 + crate::PROTOCOL_TIMEOUT_SECONDS + 0.7)
        .expect("timeout absolute tick should collect");
    assert!(
        has_close_transport_action(&timeout_dispatch.transport_actions, "client-1"),
        "client should close once actual elapsed time exceeds the protocol timeout"
    );
    assert!(runtime.session("client-1").is_none());
}

#[test]
fn periodic_state_updates_age_playing_room_position() {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(0.0));
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .advance_time_and_collect_fanout(super::INITIAL_SERVER_STATE_DELAY_SECONDS)
        .expect("initial scheduled state should encode");
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"playstate":{"position":12.0,"paused":false,"doSeek":true}}}"#,
        )
        .expect("playing state update should be accepted");
    runtime
        .handle_line_fanout("client-1", r#"{"State":{"ignoringOnTheFly":{"server":1}}}"#)
        .expect("client should acknowledge forced state before periodic tick");

    let periodic_lines = runtime
        .advance_time_and_collect_fanout(super::SERVER_STATE_INTERVAL_SECONDS)
        .expect("periodic state tick should encode outbound fanout lines");
    let periodic_messages = decode_directed_lines(&periodic_lines);
    let state_message = periodic_messages
        .iter()
        .find_map(|(recipient, message)| {
            if recipient == "client-1" {
                Some(message)
            } else {
                None
            }
        })
        .expect("client should receive a periodic state update");
    let ProtocolMessage::State(payload) = state_message else {
        panic!("periodic output should be state message");
    };
    let playstate = payload
        .state
        .playstate
        .as_ref()
        .expect("periodic state update should include playstate");

    assert!(
        playstate
            .position
            .is_some_and(|position| (position - 13.0).abs() <= 0.000_001),
        "playing room position should be aged by elapsed playback time"
    );
    assert_eq!(playstate.paused, Some(false));
}

#[test]
fn periodic_playing_room_state_uses_slowest_watcher_position() {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(0.0));
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"bob","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("bob hello should establish session");
    runtime
        .advance_time_and_collect_fanout(super::INITIAL_SERVER_STATE_DELAY_SECONDS)
        .expect("initial scheduled states should encode");
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"Set":{"file":{"name":"movie.mkv","duration":95.0}}}"#,
        )
        .expect("alice file update should succeed");
    runtime
        .handle_line_fanout(
            "client-2",
            r#"{"Set":{"file":{"name":"movie.mkv","duration":95.0}}}"#,
        )
        .expect("bob file update should succeed");

    let sample_time = -0.25;
    runtime.set_time_now_override_seconds(Some(sample_time));
    let start_lines = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"playstate":{"position":10.0,"paused":false,"doSeek":true}}}"#,
        )
        .expect("alice should start playback");
    let start_messages = decode_directed_lines(&start_lines);
    acknowledge_directed_state_counters(&mut runtime, &start_messages);

    let bob_sample_lines = runtime
        .handle_line_fanout(
            "client-2",
            r#"{"State":{"playstate":{"position":5.0,"paused":false,"doSeek":false}}}"#,
        )
        .expect("bob playback sample should be accepted");
    assert!(
        bob_sample_lines.is_empty(),
        "non-seek playing samples should not force immediate room fanout"
    );

    let elapsed_seconds = super::SERVER_STATE_INTERVAL_SECONDS
        + super::INITIAL_SERVER_STATE_DELAY_SECONDS
        - sample_time;
    let periodic_lines = runtime
        .advance_time_and_collect_fanout(elapsed_seconds)
        .expect("periodic state tick should encode outbound fanout lines");
    let periodic_messages = decode_directed_lines(&periodic_lines);
    assert_eq!(periodic_messages.len(), 2);
    for (_, message) in periodic_messages {
        let ProtocolMessage::State(payload) = message else {
            panic!("periodic output should be state message");
        };
        let playstate = payload
            .state
            .playstate
            .as_ref()
            .expect("periodic state update should include playstate");
        let position = playstate
            .position
            .expect("periodic state update should include position");
        let expected_position = 5.0 + elapsed_seconds;
        assert!(
            (position - expected_position).abs() <= 0.000_001,
            "playing room position should follow the slowest watcher: expected {expected_position}, got {position}"
        );
        assert_eq!(playstate.paused, Some(false));
        assert_eq!(playstate.set_by.as_deref(), Some("bob"));
    }
}

#[test]
fn delayed_playstate_sample_cannot_cross_a_newer_transport_revision() {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(0.0));
    for (client_id, username) in [("client-1", "alice"), ("client-2", "bob")] {
        runtime
            .handle_line(
                client_id,
                &format!(
                    r#"{{"Hello":{{"username":"{username}","room":{{"name":"room1"}},"version":"1.2.255"}}}}"#
                ),
            )
            .expect("hello should establish a session");
        acknowledge_server_state_counter(&mut runtime, client_id, 1);
        runtime
            .handle_line_fanout(
                client_id,
                r#"{"Set":{"file":{"name":"movie.mkv","duration":95.0}}}"#,
            )
            .expect("file update should succeed");
    }

    assert_eq!(
        runtime.transport_authority_revision_for_room("room1"),
        Some(1)
    );
    let seek_lines = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"playstate":{"position":7.0,"paused":true,"doSeek":true,"sorotteTransportRevision":1}}}"#,
        )
        .expect("current-revision seek should commit");
    let seek_messages = decode_directed_lines(&seek_lines);
    assert_eq!(
        runtime.transport_authority_revision_for_room("room1"),
        Some(2)
    );
    assert!(seek_messages.iter().all(|(_, message)| {
        matches!(
            message,
            ProtocolMessage::State(payload)
                if payload.state.playstate.as_ref().is_some_and(|playstate| {
                    playstate.position == Some(7.0)
                        && playstate.transport_revision().ok().flatten() == Some(2)
                })
        )
    }));
    acknowledge_directed_state_counters(&mut runtime, &seek_messages);

    let stale_sample_lines = runtime
        .handle_line_fanout(
            "client-2",
            r#"{"State":{"playstate":{"position":0.9,"paused":true,"doSeek":false,"sorotteTransportRevision":1}}}"#,
        )
        .expect("stale telemetry should be handled without mutating authority");
    let stale_sample_messages = decode_directed_lines(&stale_sample_lines);
    assert_eq!(stale_sample_messages.len(), 1);
    assert!(matches!(
        &stale_sample_messages[0],
        (recipient, ProtocolMessage::State(payload))
            if recipient == "client-2"
                && payload.state.playstate.as_ref().is_some_and(|playstate| {
                    playstate.position == Some(7.0)
                        && playstate.paused == Some(true)
                        && playstate.do_seek == Some(true)
                        && playstate.transport_revision().ok().flatten() == Some(2)
                })
    ));
    assert_eq!(
        runtime.client_playback_states["client-2"].position,
        Some(7.0),
        "the delayed sample must not refresh the slowest-client projection"
    );
    acknowledge_directed_state_counters(&mut runtime, &stale_sample_messages);

    for invalid_revision in ["0", "3", r#""invalid""#] {
        let invalid_lines = runtime
            .handle_line_fanout(
                "client-2",
                &format!(
                    r#"{{"State":{{"playstate":{{"position":2.0,"paused":false,"doSeek":true,"sorotteTransportRevision":{invalid_revision}}}}}}}"#,
                ),
            )
            .expect("an impossible revision should receive an authoritative correction");
        let invalid_messages = decode_directed_lines(&invalid_lines);
        assert_eq!(invalid_messages.len(), 1);
        assert!(matches!(
            &invalid_messages[0],
            (recipient, ProtocolMessage::State(payload))
                if recipient == "client-2"
                    && payload.state.playstate.as_ref().is_some_and(|playstate| {
                        playstate.position == Some(7.0)
                            && playstate.paused == Some(true)
                            && playstate.transport_revision().ok().flatten() == Some(2)
                    })
        ));
        acknowledge_directed_state_counters(&mut runtime, &invalid_messages);
        let room = runtime.room_playback_state("room1");
        assert_eq!(room.position, 7.0);
        assert!(room.paused);
    }

    let stale_seek_lines = runtime
        .handle_line_fanout(
            "client-2",
            r#"{"State":{"playstate":{"position":2.0,"paused":false,"doSeek":true,"sorotteTransportRevision":1}}}"#,
        )
        .expect("stale seek should receive an authoritative correction");
    assert_eq!(stale_seek_lines.len(), 1);
    let room = runtime.room_playback_state("room1");
    assert_eq!(room.position, 7.0);
    assert!(room.paused);
    assert_eq!(room.set_by.as_deref(), Some("alice"));

    let refreshed = runtime
        .refresh_room_playback_state_from_clients_at("room1", SERVER_STATE_INTERVAL_SECONDS + 0.1);
    assert_eq!(refreshed.position, 7.0);
    assert_eq!(refreshed.set_by.as_deref(), Some("alice"));
}

fn returning_watcher(paused: bool, revisioned: bool) -> ServerRuntime {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(0.));
    for (id, room) in [("owner", "screening"), ("returning", "away")] {
        runtime
            .handle_line(
                id,
                &serde_json::json!({
                    "Hello":{"username":id,"room":{"name":room},"version":"1.2.255"}
                })
                .to_string(),
            )
            .unwrap();
        acknowledge_server_state_counter(&mut runtime, id, 1);
    }
    runtime
        .handle_line_fanout(
            "returning",
            r#"{"Set":{"file":{"name":"One.webm","duration":50}}}"#,
        )
        .unwrap();
    if revisioned {
        runtime.handle_line_fanout("returning",r#"{"State":{"playstate":{"position":0,"paused":true,"sorotteTransportRevision":1}}}"#).unwrap();
    }
    runtime.handle_line_fanout("owner",&serde_json::json!({
        "State":{"playstate":{"position":32,"paused":paused,"doSeek":true,"sorotteTransportRevision":1}}
    }).to_string()).unwrap();
    let switch = runtime
        .handle_line_fanout("returning", r#"{"Set":{"room":{"name":"screening"}}}"#)
        .unwrap();
    acknowledge_directed_state_counters(&mut runtime, &decode_directed_lines(&switch));
    assert_eq!(
        runtime.transport_authority_revision_for_room("screening"),
        Some(2)
    );
    assert_eq!(
        runtime.client_playback_states["returning"].transport_revision,
        Some(2)
    );
    runtime
}

#[test]
fn room_switch_passive_samples_cannot_rewrite_a_paused_revision() {
    let mut runtime = returning_watcher(true, true);
    for (i, (pos, revision)) in [(10, false), (10, true), (32, true), (0, true), (12, false)]
        .into_iter()
        .enumerate()
    {
        let now = 2. * (i + 1) as f64;
        runtime.set_time_now_override_seconds(Some(now));
        let mut sample = serde_json::json!({"position":pos,"paused":true});
        if revision {
            sample["sorotteTransportRevision"] = serde_json::json!(2);
        }
        runtime
            .handle_line_fanout(
                "returning",
                &serde_json::json!({"State":{"playstate":sample}}).to_string(),
            )
            .unwrap();
        let room = runtime.refresh_room_playback_state_from_clients_at("screening", now);
        assert!(room.paused);
        assert_eq!(room.position, 32.);
        assert_eq!(
            runtime.transport_authority_revision_for_room("screening"),
            Some(2)
        );
    }
    runtime.handle_line_fanout("returning",r#"{"State":{"playstate":{"position":10,"paused":true,"doSeek":true,"sorotteTransportRevision":2}}}"#).unwrap();
    assert_eq!(runtime.room_playback_state("screening").position, 10.);
    assert_eq!(
        runtime.transport_authority_revision_for_room("screening"),
        Some(3)
    );
}

#[test]
fn room_switch_waits_for_alignment_before_slowing_a_playing_room() {
    let mut runtime = returning_watcher(false, true);
    let slowest = |r: &ServerRuntime| r.slowest_room_playback_client_at("screening", false, 0.);
    assert!(slowest(&runtime).is_none());
    for pos in [10, 32, 29] {
        runtime.handle_line_fanout("returning",&serde_json::json!({
            "State":{"playstate":{"position":pos,"paused":false,"sorotteTransportRevision":2}}
        }).to_string()).unwrap();
        assert_eq!(
            slowest(&runtime),
            (pos != 10).then(|| ("returning".to_owned(), f64::from(pos)))
        );
    }
    runtime
        .handle_line_fanout(
            "returning",
            r#"{"State":{"playstate":{"position":0,"paused":false}}}"#,
        )
        .unwrap();
    assert!(slowest(&runtime).is_none());
    let mut legacy = returning_watcher(false, false);
    legacy
        .handle_line_fanout(
            "returning",
            r#"{"State":{"playstate":{"position":29,"paused":false}}}"#,
        )
        .unwrap();
    assert_eq!(slowest(&legacy), Some(("returning".to_owned(), 29.)));
}

#[test]
fn room_switch_sends_destination_room_playstate() {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(100.0));
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"bob","room":{"name":"room2"},"version":"1.2.255"}}"#,
        )
        .expect("bob hello should establish session");
    acknowledge_server_state_counter(&mut runtime, "client-1", 1);
    acknowledge_server_state_counter(&mut runtime, "client-2", 1);
    runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"playstate":{"position":40.0,"paused":false,"doSeek":true}}}"#,
        )
        .expect("alice should make room1 active");

    runtime.set_time_now_override_seconds(Some(103.0));
    let directed_lines = runtime
        .handle_line_fanout("client-2", r#"{"Set":{"room":{"name":"room1"}}}"#)
        .expect("bob room switch should succeed");
    let directed_messages = decode_directed_lines(&directed_lines);

    assert!(
        has_state_update(&directed_messages, "client-2", "alice", 43.0, false, true),
        "switching client should receive destination room's aged playstate"
    );
}

#[test]
fn idle_set_by_tie_break_uses_room_join_order() {
    let mut runtime = ServerRuntime::default();
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"bob","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("bob hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");

    assert_eq!(
        runtime.fallback_room_set_by_username("room1").as_deref(),
        Some("bob"),
        "idle setBy fallback should use room insertion order instead of lexicographic username order"
    );

    runtime
        .handle_line_fanout("client-1", r#"{"Set":{"room":{"name":"room2"}}}"#)
        .expect("bob room switch should succeed");
    runtime
        .handle_line_fanout("client-1", r#"{"Set":{"room":{"name":"room1"}}}"#)
        .expect("bob room switch back should succeed");

    assert_eq!(
        runtime.fallback_room_set_by_username("room1").as_deref(),
        Some("alice"),
        "room switches should reinsert the watcher after existing destination-room peers"
    );
}

#[test]
fn periodic_timeout_disconnects_stale_client_and_broadcasts_left_event() {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(0.0));
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"bob","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("bob hello should establish session");
    acknowledge_server_state_counter(&mut runtime, "client-1", 1);
    acknowledge_server_state_counter(&mut runtime, "client-2", 1);

    let _ = runtime
        .advance_time_and_collect_fanout(crate::PROTOCOL_TIMEOUT_SECONDS - 2.0)
        .expect("periodic state ticks before timeout should encode");
    runtime
        .handle_line_fanout(
            "client-2",
            r#"{"State":{"ping":{"latencyCalculation":10.0}}}"#,
        )
        .expect("ping-only update should refresh client timeout timestamp");

    let timeout_dispatch = runtime
        .advance_time_and_collect_dispatch(3.0)
        .expect("timeout tick should encode outbound fanout lines");
    let timeout_messages = decode_directed_lines(&timeout_dispatch.outbound_lines);

    assert!(
        runtime.session("client-1").is_none(),
        "stale client should be dropped after protocol timeout"
    );
    assert!(
        runtime.session("client-2").is_some(),
        "recently updated peer should remain connected"
    );
    assert!(
        has_user_event(&timeout_messages, "client-2", "alice", "left"),
        "peer should receive left event when stale client is dropped"
    );
    assert!(
        has_close_transport_action(&timeout_dispatch.transport_actions, "client-1"),
        "stale network clients should be closed after timeout"
    );
}

#[test]
fn state_packets_refresh_timeout_while_forced_sync_ack_is_pending() {
    let mut runtime = ServerRuntime::default();
    runtime.set_time_now_override_seconds(Some(0.0));
    runtime
        .handle_line(
            "client-1",
            r#"{"Hello":{"username":"alice","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("alice hello should establish session");
    runtime
        .handle_line(
            "client-2",
            r#"{"Hello":{"username":"bob","room":{"name":"room1"},"version":"1.2.255"}}"#,
        )
        .expect("bob hello should establish session");
    acknowledge_server_state_counter(&mut runtime, "client-1", 1);
    acknowledge_server_state_counter(&mut runtime, "client-2", 1);

    let forced_sync_lines = runtime
        .handle_line_fanout(
            "client-1",
            r#"{"State":{"playstate":{"position":10.0,"paused":false,"doSeek":true}}}"#,
        )
        .expect("controller playstate should force room sync");
    let forced_sync_messages = decode_directed_lines(&forced_sync_lines);
    assert!(
        has_state_update(
            &forced_sync_messages,
            "client-2",
            "alice",
            10.0,
            false,
            true
        ),
        "bob should receive a forced state sync that requires an ignoringOnTheFly.server ack"
    );

    for now_seconds in [4.0, 8.0, 12.0] {
        runtime.set_time_now_override_seconds(Some(now_seconds));
        runtime
            .handle_line_fanout(
                "client-2",
                r#"{"State":{"ping":{"latencyCalculation":1.0}}}"#,
            )
            .expect("bob keepalive state should be accepted while forced-sync ack is pending");
    }

    let dispatch = runtime
        .collect_dispatch_at(14.0)
        .expect("timeout tick should collect dispatch");

    assert!(
        runtime.session("client-2").is_some(),
        "bob should not be treated as stale while he is still sending State packets"
    );
    assert!(
        !has_close_transport_action(&dispatch.transport_actions, "client-2"),
        "bob should not be closed while forced-sync acknowledgement is pending"
    );
}

#[test]
fn resume_without_seek_holds_the_accepted_position_for_every_viewer() {
    for (target, old, resumed) in [
        (27.5, 3., 27.5),
        (3., 27.5, 3.),
        (7., 6.9, 7.),
        (7., 7.75, 7.75),
        (7., 8., 8.),
        (7., 8.01, 7.),
    ] {
        for seek in [false, true] {
            for author in ["controller", "follower"] {
                let mut runtime = ServerRuntime::default();
                runtime.set_time_now_override_seconds(Some(0.));
                for client in ["controller", "follower"] {
                    runtime.handle_line(client, &format!(
                        r#"{{"Hello":{{"username":"{client}","room":{{"name":"room1"}},"version":"1.2.255"}}}}"#
                    )).unwrap();
                    acknowledge_server_state_counter(&mut runtime, client, 1);
                }
                for (rev, position, paused, do_seek) in [
                    (1, old, true, true),
                    (2, target, true, true),
                    (3, old, false, seek),
                ] {
                    let lines = runtime.handle_line_fanout(if paused { "controller" } else { author },
                        &serde_json::json!({"State":{"playstate":{"position":position,"paused":paused,
                           "doSeek":do_seek,"sorotteTransportRevision":rev}}}).to_string()).unwrap();
                    let messages = decode_directed_lines(&lines);
                    assert_eq!(messages.len(), 2);
                    acknowledge_directed_state_counters(&mut runtime, &messages);
                    let expected = if do_seek { position } else { resumed };
                    assert_eq!(runtime.room_playback_state("room1").position, expected);
                    for (_, state) in messages {
                        let ProtocolMessage::State(state) = state else {
                            panic!("expected State")
                        };
                        let play = state.state.playstate.unwrap();
                        assert_eq!(play.position, Some(expected));
                        assert_eq!(play.paused, Some(paused));
                        assert_eq!(play.do_seek, Some(do_seek));
                    }
                }
            }
        }
    }
}
