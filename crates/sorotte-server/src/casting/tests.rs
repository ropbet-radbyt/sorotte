use super::*;

mod loopback;

fn login(runtime: &mut ServerRuntime, id: &str, room: &str) -> bool {
    let lines = runtime
        .handle_line(
            id,
            &json!({"Hello":{"username":id,"room":{"name":room},"version":"1.7.5"}}).to_string(),
        )
        .unwrap();
    lines.iter().any(|line| {
        serde_json::from_str::<Value>(line).unwrap()["Hello"]["features"][cast::KEY] == true
    })
}

fn enabled() -> ServerRuntime {
    let mut runtime = ServerRuntime::new();
    runtime
        .enable_casting("127.0.0.1:0".parse().unwrap(), None)
        .unwrap();
    runtime.cast_transport = true;
    assert!(login(&mut runtime, "owner", "one"));
    runtime
}

fn request(runtime: &mut ServerRuntime, id: &str, op: Value) -> Value {
    let replies = runtime
        .handle_protocol_message_fanout(id, cast::message(op))
        .unwrap();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].client_id, id);
    let ProtocolMessage::Set(set) = &replies[0].message else {
        panic!("expected private reply")
    };
    set.set.extra[cast::KEY].clone()
}

#[test]
fn discovery_is_room_scoped_and_never_renews_a_cast_or_exposes_tickets() {
    let mut r = presenting();
    login(&mut r, "guest", "one");
    login(&mut r, "other", "two");
    request(&mut r, "guest", json!({"op":"watch","id":1}));
    let original = r.casting.as_ref().unwrap().rooms["one"].presenter.heartbeat;
    for client in ["owner", "guest"] {
        assert_eq!(
            request(&mut r, client, json!({"op":"status"})),
            json!({"room":"one","status":true,"presenter":"owner"})
        );
    }
    assert_eq!(
        r.casting.as_ref().unwrap().rooms["one"].presenter.heartbeat,
        original
    );
    assert_eq!(
        request(&mut r, "other", json!({"op":"status"})),
        json!({"room":"two","status":true})
    );
    request(&mut r, "owner", json!({"op":"leave","id":1}));
    assert!(request(&mut r, "guest", json!({"op":"status"}))["presenter"].is_null());
}

#[test]
fn mixed_room_and_cast_commands_are_ignored_in_either_order() {
    let mut runtime = presenting();
    for line in [
        r#"{"Set":{"sorotteCastV1":{"op":"leave","id":1},"room":{"name":"two"}}}"#,
        r#"{"Set":{"room":{"name":"two"},"sorotteCastV1":{"op":"leave","id":1}}}"#,
    ] {
        assert!(runtime.handle_line("owner", line).unwrap().is_empty());
        assert_eq!(
            request(&mut runtime, "owner", json!({"op":"status"})),
            json!({"room":"one","status":true,"presenter":"owner"})
        );
    }
}

// Keep the control-plane tests independent of ICE timers and SDP.
fn presenting() -> ServerRuntime {
    let mut r = enabled();
    let epoch = r.room_playlists.get("one").map_or(0, |p| p.epoch);
    let service = r.casting.as_mut().unwrap();
    service.next = 1;
    service.rooms.insert(
        "one".into(),
        Cast {
            id: 1,
            owner: "owner".into(),
            epoch,
            presenter: Participant {
                ticket: 0,
                approved: true,
                heartbeat: Instant::now(),
                link: None,
            },
            viewers: BTreeMap::new(),
        },
    );
    r
}

#[test]
fn casting_requires_opt_in_and_a_protected_authenticated_session() {
    let mut r = ServerRuntime::new();
    r.cast_transport = true;
    assert!(!login(&mut r, "disabled", "one"));
    r.enable_casting("127.0.0.1:0".parse().unwrap(), None)
        .unwrap();
    assert!(
        r.cast_request("stranger", json!({"op":"poll"}))
            .unwrap()
            .is_empty()
    );
    r.cast_transport = false;
    assert!(!login(&mut r, "plain", "one"));
    assert!(
        r.cast_request("plain", json!({"op":"poll"}))
            .unwrap()
            .is_empty()
    );
    assert!(
        r.enable_casting("0.0.0.0:0".parse().unwrap(), None)
            .is_err()
    );
}

#[test]
fn only_the_presenter_can_approve_a_specific_current_room_member() {
    let mut r = presenting();
    login(&mut r, "viewer", "one");
    login(&mut r, "other", "two");
    let watch = json!({"op":"watch","id":1});
    let join = json!({"op":"join","id":1,"offer":"bad"});
    let poll = json!({"op":"poll"});
    assert!(request(&mut r, "other", watch.clone())["error"].is_string());
    assert!(
        request(&mut r, "other", poll.clone())
            .get("presenter")
            .is_none()
    );
    let reply = request(&mut r, "viewer", watch.clone());
    assert_eq!(reply["role"], "waiting");
    assert!(reply.get("viewers").is_none());
    assert_eq!(
        request(&mut r, "viewer", join.clone())["error"],
        "Presenter approval required."
    );
    let ticket = request(&mut r, "owner", poll.clone())["viewers"][0]["ticket"].clone();
    let mut decide = json!({"op":"decide","id":1,"ticket":ticket,"allow":true});
    assert!(request(&mut r, "viewer", decide.clone())["error"].is_string());
    assert_eq!(
        request(&mut r, "owner", decide.clone())["viewers"][0]["approved"],
        true
    );
    assert_eq!(request(&mut r, "viewer", poll.clone())["role"], "approved");
    decide["allow"] = json!(false);
    request(&mut r, "owner", decide.clone());
    assert!(request(&mut r, "viewer", join)["error"].is_string());
    request(&mut r, "viewer", watch);
    assert!(request(&mut r, "owner", decide)["error"].is_string());
    r.handle_transport_disconnect_fanout("viewer").unwrap();
    assert_eq!(request(&mut r, "owner", poll)["viewers"], json!([]));
}

#[test]
fn casting_ends_on_playback_playlist_change_timeout_room_change_or_disconnect() {
    for reason in 0..6 {
        let mut r = presenting();
        assert_eq!(
            request(&mut r, "owner", json!({"op":"poll"}))["role"],
            "presenter"
        );
        match reason {
            0 => r.room_playback_state_mut("one").paused = false,
            1 => r.room_playlists.entry("one".into()).or_default().epoch += 1,
            2 => {
                r.casting
                    .as_mut()
                    .unwrap()
                    .rooms
                    .get_mut("one")
                    .unwrap()
                    .presenter
                    .heartbeat -= LEASE
            }
            3 => {
                r.handle_line("owner", r#"{"Set":{"room":{"name":"two"}}}"#)
                    .unwrap();
            }
            4 => {
                r.handle_transport_disconnect_fanout("owner").unwrap();
            }
            _ => {
                login(&mut r, "owner", "one");
            }
        }
        r.prune_casts();
        assert!(r.casting.unwrap().rooms.is_empty(), "case {reason}");
    }
}

#[test]
fn reject_invalid_start_before_submitting_media_work() {
    let mut r = enabled();
    let controlled = "+screen:123456789012";
    login(&mut r, "guest", controlled);
    let denied = request(
        &mut r,
        "guest",
        json!({"op":"start","room":controlled,"offer":"test"}),
    );
    assert_eq!(denied["canPresent"], false);
    assert_eq!(denied["error"], "Only a controller can present here.");
    for (room, offer) in [
        ("wrong", "test".into()),
        ("one", "X".repeat(cast::MAX_OFFER + 1)),
    ] {
        let response = request(
            &mut r,
            "owner",
            json!({"op":"start","room":room,"offer":offer}),
        );
        assert!(response["error"].is_string());
    }
    r.room_playback_state_mut("one").paused = false;
    let start = json!({"op":"start","room":"one","offer":"test"});
    assert!(request(&mut r, "owner", start)["error"].is_string());
    assert!(r.casting.unwrap().last_offer.is_empty());
}
