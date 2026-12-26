use super::*;

fn call(value: Value) -> Value {
    let bytes = serde_json::to_vec(&value).unwrap();
    assert!(!request_buffer(bytes.len()).is_null());
    BUFFER.with_borrow_mut(|buffer| buffer.copy_from_slice(&bytes));
    let len = process_request();
    assert!(len > 0, "{value}");
    assert!(!response_buffer().is_null());
    BUFFER.with_borrow(|buffer| {
        assert_eq!(buffer.len(), len);
        serde_json::from_slice(buffer).unwrap()
    })
}

fn receive(frame: Value) -> Value {
    call(json!({"op":"receive","line":frame.to_string(),"now":1.}))[0].clone()
}

fn join() {
    let hello = call(json!({"op":"join","name":"Viewer","room":"Movies"}));
    assert_eq!(hello["Hello"]["features"]["uiMode"], "Web");
    let view = receive(
        json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},"version":"1.7.5",
        "features":{"managedRooms":true,"sharedPlaylists":true,"sorottePlexPlaylistUris":true,
         "readiness":true,"chat":true,"setOthersReadiness":true}}}),
    );
    assert_eq!(view["Hello"]["room"]["name"], "Movies");
}

fn configure(offset: f64) {
    let mut config = call(json!({"op":"defaults"}));
    assert_eq!(config["quorum"], 75);
    for (k, v) in json!({"op":"configure","offset":offset,"buffering":"quorum","start":"controller",
      "namePrivacy":"SendHashed","sizePrivacy":"DoNotSend","recovery":"closest","minUsers":2,
      "loopList":true,"countdown":5})
    .as_object()
    .unwrap()
    {
        config[k] = v.clone();
    }
    assert_eq!(call(config), true);
}

fn playlist() {
    let view = receive(
        json!({"Set":{"playlistChange":{"files":["a.mkv","b.mkv","c.mkv","https://youtu.be/abcDEF12_3-"],"sorottePlaylistEpoch":4}}}),
    );
    assert_eq!(view["playlist"]["items"][3]["youtube"], "abcDEF12_3-");
    let index = receive(json!({"Set":{"playlistIndex":{"index":0,"sorottePlaylistEpoch":5}}}));
    assert_eq!(index["playlist"]["index"], 0);
}

fn attach() {
    let reply = call(
        json!({"op":"attach","file":{"name":"a.mkv","size":42},"streaming":false,"youtube":false,"initiate":false,"now":1.,"key":"a.mkv"}),
    );
    assert!(reply.is_array());
    crate::sample(1., 0., 1, 1., 0, 2.);
}

#[test]
fn command_buffer_rejects_malformed_or_oversized_requests() {
    assert!(request_buffer(8 * 1024 * 1024 + 1).is_null());
    BUFFER.with_borrow_mut(|b| b.clear());
    assert_eq!(process_request(), 0);
}

#[test]
fn new_connection_keeps_only_the_same_viewers_reconnect_identity() {
    let remote = call(json!({"op":"join","name":"Viewer","room":"Movies","remote":true}));
    assert!(
        remote["Hello"]["features"]
            .get("sorottePlaybackBarrierV1")
            .is_none()
    );
    receive(
        json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},"version":"1.7.5",
        "features":{"sorotteReadinessV2":true}, "sorotteReadinessReconnectToken":"opaque"}}),
    );
    let delay = call(json!({"op":"retry","attempt":1}));
    assert!(delay.as_f64().unwrap() >= 0.5);
    let request = call(json!({"op":"join","name":"Viewer","room":"Movies","reconnect":true}));
    assert_eq!(request["Hello"]["sorotteReadinessReconnectToken"], "opaque");
    let changed = call(json!({"op":"join","name":"Viewer","room":"Other","reconnect":true}));
    assert!(
        changed["Hello"]
            .get("sorotteReadinessReconnectToken")
            .is_none()
    );
}

#[test]
fn buffering_and_recovery_can_reach_the_room_between_polls() {
    call(json!({"op":"join","name":"Viewer","room":"Movies"}));
    receive(
        json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},"version":"1.7.5",
        "features":{"sharedPlaylists":true,"sorottePlaybackBarrierV1":true}}}),
    );
    playlist();
    attach();
    receive(json!({"State":{"playstate":{"position":1.,"paused":false}}}));
    receive(
        json!({"Set":{"sorottePlaybackBarrierV1":{"bufferingPolicy":{
            "mediaGeneration":7,"policy":"pauseAnyEligible"
        }}}}),
    );
    let flush = || call(json!({"op":"flushPlayback"}));
    for (now, flags, buffering) in [(2.0, 4, true), (2.4, 0, false)] {
        crate::sample(now, 1.0, flags, 1.0, 1, 0.0);
        let messages = flush();
        let report = &messages[0]["State"]["sorottePlaybackBarrierV1"]["transport"];
        assert_eq!(report["mediaGeneration"], 7, "{messages}");
        assert_eq!(report["buffering"], buffering);
        assert_eq!(flush(), json!([]));
    }
}

#[test]
fn detaching_a_video_cancels_the_legacy_autoplay_countdown() {
    join();
    let mut config = call(json!({"op":"defaults"}));
    config["op"] = json!("configure");
    config["buffering"] = json!("quorum");
    config["minUsers"] = json!(1);
    config["sameNames"] = json!(false);
    config["countdown"] = json!(3);
    assert_eq!(call(config), true);
    attach();
    receive(json!({"State":{"playstate":{"position":0.,"paused":true}}}));
    receive(json!({"Set":{"ready":{"username":"Viewer","isReady":true}}}));
    let poll = |now: f64| call(json!({"op":"poll","now":now}));
    assert_eq!(poll(2.)["countdown"], 2.);
    assert_eq!(poll(3.)["countdown"], 1.);
    call(json!({"op":"detach"}));
    let detached = poll(4.);
    call(
        json!({"op":"attach","file":{"name":"b.mkv","size":42},"streaming":false,
        "youtube":false,"initiate":false,"now":5.,"key":"b.mkv"}),
    );
    crate::sample(5., 0., 1, 1., 0, 2.);
    let next = poll(6.);
    assert_eq!(
        json!([detached["countdown"], next["countdown"]]),
        json!([null, 2.])
    );
}

#[test]
fn direct_session_applies_the_room_clock_and_keeps_personal_offset_private() {
    join();
    configure(2.5);
    attach();
    let state = receive(
        json!({"State":{"playstate":{"position":10.,"paused":true,"sorotteTransportRevision":3}}}),
    );
    assert_eq!(state["playback"]["position"], 10.);
    assert_eq!(room_position(2.), 12.5);
    assert!(crate::before_offset(0.));
    crate::sample(1.1, 12.5, 1, 1., 0, 2.);
    let seek = call(json!({"op":"transport","paused":true,"position":25.5,"seek":true}));
    assert_eq!(seek[0]["State"]["playstate"]["position"], 23.);
    let next = call(json!({"op":"transport","paused":false,"position":25.5,"seek":false}));
    assert_eq!(next, json!([]));
    let ack = receive(
        json!({"State":{"playstate":{"position":23.,"paused":true,"doSeek":true,"setBy":"Viewer","sorotteTransportRevision":4},
       "ignoringOnTheFly":{"client":1,"server":5}}}),
    );
    assert_eq!(ack["reply"][0]["State"]["ignoringOnTheFly"]["server"], 5);
    assert!(
        ack["reply"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["State"]["playstate"]["paused"] == false)
    );
    assert_eq!(call(json!({"op":"undoSeek"})), json!({"queued":true}));
    let played = receive(
        json!({"State":{"playstate":{"position":23.01,"paused":false,
        "doSeek":false,"setBy":"Viewer","sorotteTransportRevision":5},
        "ignoringOnTheFly":{"client":1,"server":6}}}),
    );
    assert!(
        played["reply"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["State"]["playstate"]["position"] == 10.)
    );
    let file = call(json!({"op":"publish","file":{"name":"a.mkv","size":42,"duration":123}}));
    assert_ne!(file[0]["Set"]["file"]["name"], "a.mkv");
    assert_ne!(file[0]["Set"]["file"]["size"], 42);
    assert_eq!(file[1], json!({"List":null}));
    assert!(call(json!({"op":"detach"})).is_array());
}

#[test]
fn completion_requires_the_original_selection_and_is_consumed_once() {
    for changed in [false, true] {
        join();
        playlist();
        attach();
        receive(json!({"State":{"playstate":{"position":99.,"paused":false}}}));
        if changed {
            receive(json!({"Set":{"playlistIndex":{"index":1,"sorottePlaylistEpoch":6}}}));
        }
        let complete = json!({"op":"ended","position":100.,"now":2.});
        let frames = call(complete.clone());
        let edit = frames
            .as_array()
            .unwrap()
            .iter()
            .find_map(|m| m["Set"].get("playlistIndex"));
        if changed {
            assert!(edit.is_none())
        } else {
            assert_eq!(edit.unwrap()["index"], 1);
        }
        assert_eq!(call(complete), json!([]));
    }
}

#[test]
fn text_import_rejects_hls_manifests_before_publishing_segments() {
    join();
    playlist();
    for m3u in [false, true] {
        let result = call(json!({
            "op":"import", "m3u":m3u, "next":false,
            "text":"\u{feff}#EXTM3U\r\n#EXT-X-TARGETDURATION:10\r\n#EXTINF:10,\r\npart-01.ts\r\n#EXT-X-ENDLIST"
        }));
        assert_eq!(
            result,
            json!({"error":"Streaming manifests cannot be imported."})
        );
    }
    let ordinary =
        call(json!({"op":"import","m3u":false,"next":false,"text":"#EXT-X-1.mkv\nmovie.ts"}));
    let rows = ordinary["message"][0]["Set"]["playlistChange"]["files"]
        .as_array()
        .unwrap();
    assert_eq!(
        &rows[rows.len() - 2..],
        &[json!("#EXT-X-1.mkv"), json!("movie.ts")]
    );
}

#[test]
fn playlist_commands_surface_parser_errors_without_dispatching() {
    join();
    playlist();
    let cmd = |text: &str| call(json!({"op":"command","text":text,"now":1.}));
    for text in ["select", "qs zero", "delete 0", "qd -1", "queue", "qa"] {
        let response = cmd(text);
        assert!(response["error"].is_string(), "{text} gave {response}");
        assert!(response.get("reply").is_none());
    }
}

#[test]
fn playlist_commands_explain_out_of_bounds_rows() {
    join();
    playlist();
    for text in ["select 5", "delete 5"] {
        let response = call(json!({"op":"command","text":text,"now":1.}));
        assert!(response["error"].is_string(), "{text} gave {response}");
        assert!(response.get("reply").is_none());
    }
}

#[test]
fn room_actions_keep_server_authority_and_reject_duplicate_or_unsafe_entries() {
    join();
    playlist();
    let cmd = |text: &str| call(json!({"op":"command","text":text,"now":1.}));
    assert_eq!(cmd("list")["reply"], json!({"List":null}));
    assert_eq!(cmd("playlist")["panel"], "queue");
    assert_eq!(cmd("room Two")["room"], "Two");
    assert_eq!(cmd("seek 1:30")["seek"], 90.);
    assert_eq!(cmd("play")["pause"], false);
    assert_eq!(cmd("pause")["pause"], true);
    assert_eq!(cmd("help")["help"], true);
    assert_eq!(cmd("select 2")["reply"]["Set"]["playlistIndex"]["index"], 1);
    assert_eq!(cmd("chat Hi")["reply"]["Chat"], "Hi");
    for alias in ["ch", "chat"] {
        // The legacy Hello in join() omits maxChatMessageLength.
        let full = "🎞".repeat(50);
        assert_eq!(cmd(&format!("{alias} {full}"))["reply"]["Chat"], full);
        let too_long = cmd(&format!("{alias} {full}!"));
        assert!(too_long["reply"].is_null(), "{too_long}");
        assert!(too_long["error"].as_str().unwrap().contains("50"));
    }
    assert_eq!(cmd("offset 2")["offset"], 2.);
    assert_eq!(cmd("undo")["undoSeek"], true);
    assert_eq!(
        call(json!({"op":"undoSeek"}))["error"],
        "There is no seek to undo."
    );
    for entry in [
        "toggle",
        "next",
        "shuffleremainingplaylist",
        "shuffleentireplaylist",
        "delete 2",
        "undoplaylist",
        "auth test",
        "queue https://youtu.be/0123456789a",
    ] {
        assert!(cmd(entry).get("reply").is_some(), "{entry}");
    }
    for choice in ["join", "wait", "cancel"] {
        assert_eq!(
            call(json!({"op":"seekDecision","choice":choice,"now":1.})),
            true
        );
    }
    assert_eq!(call(json!({"op":"select","index":42})), Value::Null);
    assert_eq!(call(json!({"op":"move","index":4,"to":2})), json!([]));
    assert!(call(json!({"op":"move","index":1,"to":2}))[0]["Set"].is_object());
    assert!(call(json!({"op":"clear"}))[0]["Set"].is_object());
    for text in [
        "#EXT-X-VERSION:4\nsegment.ts",
        "https://example.invalid/private",
        "a.mkv",
    ] {
        assert!(
            call(json!({"op":"import","m3u":true,"next":true,"text":text}))["error"].is_string()
        );
    }
    let list = call(
        json!({"op":"import","text":"#EXTM3U\n/private/d.mkv\nhttps://youtu.be/0123456789a","m3u":true,"next":true}),
    );
    assert_eq!(
        list["message"][0]["Set"]["playlistChange"]["files"][1],
        "d.mkv"
    );
    assert!(!list.to_string().contains("private"));
    assert!(call(json!({"op":"addYoutube","url":"file:///wrong"}))["error"].is_string());
    let plex = call(
        json!({"op":"append","files":[{"name":"Screen.mkv","size":5000,"duration":120000,"plex":{"machine":"home","key":"42"}}]}),
    );
    assert!(
        plex["added"][0][0]
            .as_str()
            .unwrap()
            .starts_with("plex://home/")
    );
    assert!(
        call(json!({"op":"append","files":[{"name":"a","plex":{"machine":"","key":""}}]}))["error"]
            .is_string()
    );
    assert!(call(json!({"op":"append","files":[{"name":"x".repeat(10001)}]}))["error"].is_string());
}

#[test]
fn playlist_confirmation_requires_the_editors_own_echo() {
    join();
    for (user, own_edit) in [
        (None, false),
        (Some("Guest"), false),
        (Some("Viewer"), true),
    ] {
        let update = receive(json!({"Set":{"playlistChange":{"user":user,"files":["a.mkv"]}}}));
        assert_eq!(update["editAck"], own_edit);
    }
    let selection = receive(json!({"Set":{"playlistIndex":{"user":"Viewer","index":0}}}));
    assert!(selection.get("editAck").is_none());
}

#[test]
fn room_projection_tracks_participants_chat_and_authority() {
    join();
    let roster = receive(
        json!({"List":{"Movies":{"Viewer":{"isReady":false,"file":{}},"Guest":{"isReady":true,"file":{"name":"a.mkv","size":42,"duration":100}}}}}),
    );
    assert_eq!(roster["users"]["Guest"]["file"]["name"], "a.mkv");
    assert!(call(json!({"op":"initialReady"})).is_array());
    assert!(call(json!({"op":"userReady","name":"Guest","ready":false})).is_array());
    configure(0.);
    playlist();
    attach();
    let status = call(json!({"op":"poll","now":2.}));
    assert!(status["people"]["Guest"].is_object());
    assert_eq!(
        receive(json!({"Chat":{"username":"Guest","message":"hello"}}))["Chat"]["message"],
        "hello"
    );
    assert_eq!(
        receive(json!({"Error":{"message":"oops"}}))["Error"]["message"],
        "oops"
    );
    let password = call(json!({"op":"control","password":"test"}));
    assert_eq!(password[0]["Set"]["controllerAuth"]["room"], "Movies");
    let switched = call(json!({"op":"switchRoom","room":"Second"}));
    assert_eq!(switched[0]["Set"]["room"]["name"], "Second");
    let changed = receive(json!({"Set":{"room":{"name":"Second"}}}));
    assert_eq!(changed["switched"], true);
}

#[test]
fn browser_abi_translates_existing_source_and_timeline_contracts() {
    assert!(crate::part_page_size() > 0);
    assert!(crate::part_page_complete(1, 1., 1.));
    let peer = json!({"name":"file.mkv","size":42,"duration":90});
    let file = call(json!({"op":"target","item":null,"peers":[peer]}));
    assert_eq!(file["duration"], 90000);
    let uri = "plex://home/metadata/42?file=file.mkv&size=42&duration=90000";
    let target = call(json!({"op":"target","item":{"key":uri,"plex":uri},"peers":[]}));
    assert_eq!(target["name"], file["name"]);
    let local = json!({"name":"file.mkv","size":42,"root":0,"depth":0});
    assert_eq!(
        call(json!({"op":"local","target":target,"files":[local]}))["index"],
        0
    );
    assert_eq!(
        call(json!({"op":"local","target":target,"files":[]}))["trySize"],
        true
    );
    for (scanning, local, plex, result) in [
        (true, false, true, "wait"),
        (false, true, true, "local"),
        (false, false, true, "plex"),
        (false, false, false, "missing"),
    ] {
        assert_eq!(
            call(json!({"op":"source","scanning":scanning,"local":local,"plex":plex})),
            result
        );
    }
    let part = json!({"name":"file.mkv","kind":"episode","id":"123","key":"42","size":42,"duration":90000});
    for mode in ["item", "file", "mediaSize"] {
        let result = call(json!({"op":"parts","target":target,"mode":mode,"parts":[part]}));
        assert_eq!(result["index"], 0, "{mode} {result}");
    }
    assert!(call(json!({"op":"sections","types":["show","movie"]})).is_array());
    let event =
        json!({"op":"timeline","key":"42","time":12.34,"duration":90.,"now":10.,"state":"playing"});
    let pending = call(event.clone());
    assert_eq!(pending["query"][2][1], "12340");
    let mut ack = event;
    ack["previous"] = pending["previous"].clone();
    assert_eq!(call(ack), Value::Null);
}

#[test]
fn embed_recovery_requires_progress_before_another_retry() {
    use crate::recovery::*;
    reset_watch(true);
    assert_eq!(watch_embed(1., 2., true), 0);
    assert_eq!(watch_embed(9., 2., true), 1);
    embed_seek();
    reset_watch(false);
    assert_eq!(watch_embed(10., 0., false), 0);
    assert_eq!(watch_embed(19., 0., false), 2);
    reset_watch(true);
    assert_eq!(watch_embed(f64::NAN, 0., false), 0);
}

#[test]
fn controlled_rooms_count_unicode_scalars_and_validate_the_destination() {
    let base = "映".repeat(21);
    let room = format!("+{base}:ABCDEF123456");
    for name in [base.as_str(), &format!("{base}a"), &room] {
        call(json!({"op":"join","name":"Viewer","room":name}));
        receive(
            json!({"Hello":{"username":"Viewer","room":{"name":name},"version":"1.7.5",
            "features":{"managedRooms":true,"maxRoomNameLength":35}}}),
        );
        let auth = call(json!({"op":"control","password":"AB-123-456"}));
        if name.chars().count() == 22 {
            assert!(auth["error"].as_str().unwrap().contains("21"));
        } else {
            assert_eq!(auth[0]["Set"]["controllerAuth"]["room"], name);
        }
        if name == base {
            let created = |room: &str| json!({"Set":{"newControlledRoom":{"roomName":room,"password":"AB-123-456"}}});
            assert!(receive(created("+wrong:ABCDEF123456"))["Error"].is_object());
            assert!(!receive(created(&room))["Error"].is_object());
            let mismatch = receive(json!({"Set":{"room":{"name":"unprotected"}}}));
            assert_eq!(mismatch["unsafeRoom"], true);
        }
    }
}

#[test]
fn a_personal_offset_cannot_pause_at_the_local_boundary_or_advance_before_room_end() {
    join();
    configure(-10.);
    playlist();
    attach();
    receive(
        json!({"State":{"playstate":{"position":0.,"paused":false,"sorotteTransportRevision":1}}}),
    );
    let pause = call(json!({"op":"transport","now":4.,"position":0.,"seek":false,"paused":true}));
    assert_eq!(
        pause.as_array().unwrap().last().unwrap()["State"]["playstate"]["position"],
        3.
    );
    join();
    configure(10.);
    playlist();
    attach();
    receive(
        json!({"State":{"playstate":{"position":90.,"paused":false,"sorotteTransportRevision":1}}}),
    );
    assert_eq!(room_position(1.), 100.);
    assert_eq!(canonical_position(1.), 90.);
    assert_eq!(
        call(json!({"op":"ended","position":100.,"now":1.})),
        json!([])
    );
    assert_eq!(
        call(json!({"op":"ended","position":100.,"now":11.}))[0]["Set"]["playlistIndex"]["index"],
        1
    );
}

#[test]
fn only_a_preserved_occurrence_may_retry_an_unconfirmed_completion() {
    for replaced in [false, true] {
        join();
        playlist();
        attach();
        receive(json!({"State":{"playstate":{"position":99.,"paused":false}}}));
        let ended = json!({"op":"ended","position":100.,"now":2.});
        let first = call(ended.clone());
        assert_eq!(
            first[0]["Set"]["playlistIndex"]["sorotteExpectedPlaylistEpoch"],
            5
        );
        let file = if replaced { "new.mkv" } else { "a.mkv" };
        let change = receive(
            json!({"Set":{"playlistChange":{"user":"Peer","sorottePlaylistEpoch":6,
            "files":[file,"b.mkv","c.mkv","https://youtu.be/abcDEF12_3-","last.mkv"]}}}),
        );
        assert_eq!(change["playlist"]["index"], 0);
        let index = receive(
            json!({"Set":{"playlistIndex":{"user":"Peer","index":0,"sorottePlaylistEpoch":6}}}),
        );
        assert_eq!(index["playlist"]["legacyEcho"], false);
        let retry = call(json!({"op":"ended","position":100.,"now":3.}));
        if replaced {
            assert_eq!(retry, json!([]));
        } else {
            assert_eq!(
                retry[0]["Set"]["playlistIndex"]["sorotteExpectedPlaylistEpoch"],
                6
            );
            assert_eq!(call(ended), json!([]));
        }
    }
}

#[test]
fn projected_seek_requires_a_matching_local_receipt_before_sending_pause() {
    for (original, base, actor, delay, allowed) in [
        (Some(20.), 3, "Viewer", 0.012, true),
        (None, 3, "Viewer", 0., false),
        (Some(19.), 3, "Viewer", 0.012, false),
        (Some(20.), 4, "Viewer", 0.012, false),
        (Some(20.), 3, "Guest", 0.012, false),
        (Some(20.), 3, "Viewer", -0.012, false),
        (Some(20.), 3, "Viewer", 100., false),
        (None, 0, "Viewer", 0.012, true),
        (None, 0, "Viewer", 1.5, false),
    ] {
        join();
        receive(
            json!({"State":{"playstate":{"position":0.,"paused":false,"sorotteTransportRevision":3}}}),
        );
        call(json!({"op":"transport","paused":false,"position":20.,"seek":true}));
        assert_eq!(
            call(json!({"op":"transport","paused":true,"position":0.,"seek":false})),
            json!([])
        );
        let mut state = json!({"position":20.+delay,"paused":false,"doSeek":true,"setBy":actor,"sorotteTransportRevision":4});
        if base > 0 {
            state["sorotteAcceptedTransportBase"] = json!(base);
            state["sorotteAcceptedSeek"] = json!(original);
        }
        let reply = receive(
            json!({"State":{"playstate":state,"ping":{"serverRtt":0.024},
            "ignoringOnTheFly":{"server":3,"client":1}}}),
        );
        assert_eq!(reply["reply"][0]["State"]["ignoringOnTheFly"]["server"], 3);
        let pause = &reply["reply"][1]["State"]["playstate"];
        assert_eq!(pause.is_object(), allowed);
        if allowed {
            assert_eq!(pause["paused"], true);
            assert_eq!(pause["position"], 20. + delay);
        }
    }
}

#[test]
fn pause_then_seek_uses_the_accepted_clock_after_pause_ownership_changes() {
    for upgraded in [true, false] {
        join();
        receive(
            json!({"State":{"playstate":{"position":0.,"paused":false,"sorotteTransportRevision":3}}}),
        );
        call(json!({"op":"transport","paused":true,"position":0.,"seek":false}));
        for position in [40., 98.] {
            assert_eq!(
                call(json!({"op":"transport","paused":false,"position":position,"seek":true})),
                json!([])
            );
        }
        let mut state = json!({"position":0.,"paused":true,"doSeek":false,"setBy":"Viewer","sorotteTransportRevision":5});
        if upgraded {
            state["sorotteAcceptedTransportBase"] = json!(3);
        }
        let reply = receive(
            json!({"State":{"playstate":state,"ping":{"serverRtt":0.024},
            "ignoringOnTheFly":{"server":4,"client":1}}}),
        );
        let seek = &reply["reply"][1]["State"]["playstate"];
        assert_eq!(seek["position"], 98.);
        assert_eq!(seek["paused"], true);
        assert_eq!(seek["sorotteTransportRevision"], 5);
    }
}

#[test]
fn manual_next_uses_the_room_index_and_blocked_commands_emit_no_partial_edit() {
    for remote in [true, false] {
        call(json!({"op":"join","name":"Viewer","room":"Movies","remote":remote}));
        receive(
            json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},"version":"1.7.5",
            "features":{"sharedPlaylists":true,"chat":true}}}),
        );
        playlist();
        for text in ["delete 1", "next", "select 2"] {
            assert_eq!(
                call(json!({"op":"command","text":text,"editing":true,"now":1.})),
                json!({"waiting":true})
            );
        }
        let next = call(json!({"op":"command","text":"next","now":1.}));
        assert_eq!(next["reply"][0]["Set"]["playlistIndex"]["index"], 1);
        assert!(
            next["reply"][0]["Set"]["playlistIndex"]
                .get("sorottePlaylistCompletion")
                .is_none()
        );
    }
}

#[test]
fn a_sorotte_room_switch_keeps_the_clock_through_the_new_playlist() {
    call(json!({"op":"join","name":"Viewer","room":"Movies"}));
    receive(
        json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},"version":"1.7.5",
        "features":{"sharedPlaylists":true,"sorottePlaylistCompletion":true}}}),
    );
    playlist();
    call(json!({"op":"beginSwitch","room":"Other"}));
    assert!(
        receive(json!({"State":{"playstate":{
        "position":32.,"paused":false,"doSeek":true,"sorotteTransportRevision":2}}}))
        .is_null()
    );
    let echo = call(
        json!({"op":"receive","now":2.,"line":json!({"Set":{"room":{"name":"Other"}}}).to_string()}),
    );
    assert_eq!(echo[0]["membership"], true);
    assert_eq!(echo.as_array().unwrap().len(), 1);
    let list = json!({"Set":{"playlistChange":{"files":["second.mkv"],"sorottePlaylistEpoch":1}}});
    let index = json!({"Set":{"playlistIndex":{"index":0,"sorottePlaylistEpoch":1}}});
    let events = call(json!({"op":"receive","now":3.,"line":list.to_string()}));
    assert_eq!(events.as_array().unwrap().len(), 1);
    let events = call(json!({"op":"receive","now":3.25,"line":index.to_string()}));
    assert_eq!(events[0]["playlist"]["index"], 0);
    assert_eq!(events[1]["playback"]["position"], 34.25);
    assert_eq!(canonical_position(3.5), 34.5);
}

#[test]
fn room_switch_buffers_the_destination_clock_and_discards_queued_intent() {
    join();
    playlist();
    let room = "+Film 20:00:ABCDEF123456";
    assert_eq!(call(json!({"op":"inlinePassword","room":room})), false);
    assert_eq!(
        call(json!({"op":"inlinePassword","room":format!("{room}:AB-123-456")})),
        true
    );
    receive(
        json!({"State":{"playstate":{"position":5.,"paused":true,"sorotteTransportRevision":29}}}),
    );
    for t in [10., 20.] {
        call(json!({"op":"transport","position":t,"seek":true}));
    }
    assert_eq!(
        call(json!({"op":"switchRoom","room":room}))[0]["Set"]["room"]["name"],
        room
    );
    call(json!({"op":"beginSwitch","room":room}));
    assert!(receive(json!({"Set":{"playlistIndex":{"index":1}}})).is_null());
    assert!(receive(json!({"State":{"playstate":{"position":15.,"paused":true,"sorotteTransportRevision":2}}})).is_null());
    let events = call(
        json!({"op":"receive","now":3.,"line":json!({"Set":{"user":{"Viewer":{"room":{"name":room}}}}}).to_string()}),
    );
    assert_eq!(events[0]["membership"], true);
    assert_eq!(events[0]["Hello"]["room"]["name"], room);
    assert_eq!(events[1]["playback"]["position"], 15.);
    assert!(events[1]["reply"].is_null());
    assert_eq!(canonical_position(3.), 15.);
}

#[test]
fn explicit_room_seeks_and_queued_relative_controls_stay_in_room_seconds() {
    for (offset, target) in [(-10., 3.), (10., 48.)] {
        join();
        configure(offset);
        receive(
            json!({"State":{"playstate":{"position":12.,"paused":true,"sorotteTransportRevision":4}}}),
        );
        let seek = call(
            json!({"op":"transport","position":target,"seek":true,"roomTime":true,"duration":50.}),
        );
        assert_eq!(seek[0]["State"]["playstate"]["position"], target);
    }
    join();
    playlist();
    receive(
        json!({"State":{"playstate":{"position":12.,"paused":true,"sorotteTransportRevision":4}}}),
    );
    receive(json!({"List":{"Movies":{
        "Viewer":{"file":{"name":"short.mkv","duration":8.}},
        "Owner":{"file":{"name":"a.mkv","duration":50.}}
    }}}));
    let skip = json!({"op":"transport","position":10.,"relative":true,"seek":true,"duration":8.});
    assert_eq!(call(skip.clone())[0]["State"]["playstate"]["position"], 22.);
    assert_eq!(call(skip), json!([]));
    let ack = receive(
        json!({"State":{"playstate":{"position":22.,"paused":true,"setBy":"Viewer","doSeek":true,"sorotteTransportRevision":5,"sorotteAcceptedTransportBase":4,"sorotteAcceptedSeek":22.},"ignoringOnTheFly":{"client":1,"server":3}}}),
    );
    assert_eq!(ack["reply"][1]["State"]["playstate"]["position"], 32.);
}

#[test]
fn guarded_end_waits_for_its_retry_snapshot_and_playing_clock() {
    for (revision, paused, retry) in [(8, false, true), (9, false, false), (8, true, false)] {
        call(json!({"op":"join","name":"Viewer","room":"Movies"}));
        receive(
            json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},"version":"1.7.5",
            "features":{"sharedPlaylists":true,"sorottePlaylistCompletion":true}}}),
        );
        playlist();
        attach();
        receive(
            json!({"State":{"playstate":{"position":99.,"paused":false,"sorotteTransportRevision":7}}}),
        );
        let ended = json!({"op":"ended","position":100.,"now":2.});
        let attempt = call(ended.clone());
        assert_eq!(
            attempt[0]["Set"]["playlistIndex"]["sorottePlaylistCompletion"]["transportRevision"],
            7
        );
        receive(
            json!({"Set":{"playlistChange":{"files":["a.mkv","c.mkv"],"user":"Peer","sorottePlaylistEpoch":6}}}),
        );
        receive(
            json!({"Set":{"playlistIndex":{"index":0,"user":"Movies","sorottePlaylistEpoch":6,
            "sorotteCompletionRetry":{"previousRevision":7,"transportRevision":8}}}}),
        );
        assert_eq!(call(ended.clone()), json!([]));
        receive(
            json!({"State":{"playstate":{"position":100.,"paused":paused,"sorotteTransportRevision":revision}}}),
        );
        let messages = call(json!({"op":"ended","position":100.,"now":3.}));
        assert_eq!(
            messages[0]["Set"]["playlistIndex"]["sorotteExpectedPlaylistEpoch"] == 6,
            retry
        );
        assert_eq!(call(ended), json!([]));
    }
}

#[test]
fn an_unconfirmed_toggle_can_be_reversed_before_the_first_reply() {
    join();
    receive(
        json!({"State":{"playstate":{"position":12.,"paused":true,"sorotteTransportRevision":4}}}),
    );
    let toggle = json!({"op":"transport","position":0.,"seek":false});
    let play = call(toggle.clone());
    assert!(
        play.as_array()
            .unwrap()
            .iter()
            .any(|m| m["State"]["playstate"]["paused"] == false),
        "{play}"
    );
    assert_eq!(call(toggle), json!([]));
    // The previous heartbeat still echoes counter 1 on the old clock.
    receive(json!({"State":{"playstate":{"position":12.,"paused":true,
        "doSeek":false,"sorotteTransportRevision":4},"ignoringOnTheFly":{"client":1}}}));
    let ack = receive(
        json!({"State":{"playstate":{"position":12.,"paused":false,"setBy":"Viewer","doSeek":false,"sorotteTransportRevision":5,"sorotteAcceptedTransportBase":4},"ignoringOnTheFly":{"client":1,"server":3}}}),
    );
    assert!(
        ack["reply"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["State"]["playstate"]["paused"] == true),
        "{ack}"
    );
}

#[test]
fn deleting_a_duplicate_replays_only_when_the_active_occurrence_was_removed() {
    for (files, deleted, replay) in [
        (["a", "a", "b"], 0, true),
        (["a", "a", "b"], 1, false),
        (["a", "b", "c"], 0, false),
    ] {
        call(json!({"op":"join","name":"Viewer","room":"Movies"}));
        receive(
            json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},"version":"1.7.5",
            "features":{"sharedPlaylists":true,"sorottePlaybackBarrierV1":true}}}),
        );
        receive(json!({"Set":{"playlistChange":{"files":files,"sorottePlaylistEpoch":5}}}));
        receive(json!({"Set":{"playlistIndex":{"index":0,"sorottePlaylistEpoch":5}}}));
        let commands = call(json!({"op":"delete","index":deleted}));
        assert_eq!(commands[0]["Set"]["playlistIndex"]["index"], 0);
        assert_eq!(commands[1]["Set"]["playlistIndex"]["index"] == 0, replay);
    }
}

#[test]
fn remote_play_restarts_only_the_confirmed_terminal_revision() {
    for (ended, seek_after_end) in [(true, false), (false, false), (true, true)] {
        join();
        playlist();
        receive(json!({"State":{"playstate":{"position":50., "paused":true,
            "sorotteTransportRevision":7, "sorottePlaylistEnded":ended}}}));
        if seek_after_end {
            receive(json!({"State":{"playstate":{"position":23., "paused":true,
                "doSeek":true, "sorotteTransportRevision":8}}}));
            receive(json!({"State":{"playstate":{"position":50., "paused":true,
                "sorotteTransportRevision":7, "sorottePlaylistEnded":true}}}));
        }
        let play = call(json!({"op":"transport","position":0.,"seek":false,"now":1.}));
        let state = &play.as_array().unwrap().last().unwrap()["State"]["playstate"];
        assert_eq!(state["doSeek"], ended && !seek_after_end);
        assert_eq!(state["paused"], false);
        let target = if seek_after_end {
            23.
        } else if ended {
            0.
        } else {
            50.
        };
        assert_eq!(state["position"], target);
    }
}

#[test]
fn returning_from_a_pending_rewind_restores_the_confirmed_end_only_on_admission() {
    for mode in [
        "undo",
        "absolute",
        "forward",
        "overshoot",
        "forwardRejected",
        "forwardReplaced",
        "periodic",
        "undoThenSkip",
        "relative",
        "rejected",
        "replaced",
    ] {
        join();
        playlist();
        receive(json!({"State":{"playstate":{"position":50.,"paused":true,
            "sorotteTransportRevision":8,"sorottePlaylistEnded":true}}}));
        let seek = |value, relative| {
            call(json!({"op":"transport","seek":true,
            "position":value,"relative":relative,"roomTime":true,"now":1.}))
        };
        assert_eq!(seek(15., false)[0]["State"]["playstate"]["position"], 15.);
        match mode {
            "absolute" => assert_eq!(seek(50., false), json!([])),
            "overshoot" => assert_eq!(seek(60., false), json!([])),
            "forward" | "forwardRejected" | "forwardReplaced" | "periodic" => {
                assert_eq!(seek(35., true), json!([]))
            }
            _ => assert_eq!(
                call(json!({"op":"undoSeek","now":1.})),
                json!({"queued":true})
            ),
        }
        if mode == "periodic" {
            receive(
                json!({"State":{"playstate":{"position":50.,"paused":true,"setBy":"Another",
                "doSeek":false,"sorotteTransportRevision":8},"ignoringOnTheFly":{"client":1}}}),
            );
        }
        if mode == "undoThenSkip" {
            assert_eq!(seek(60., false), json!([]));
        }
        if mode == "relative" {
            assert_eq!(seek(-4., true), json!([]));
        }
        if matches!(mode, "replaced" | "forwardReplaced") {
            receive(json!({"Set":{"playlistIndex":{"index":1,"sorottePlaylistEpoch":6}}}));
        }
        let actor = if matches!(mode, "rejected" | "forwardRejected") {
            "Another"
        } else {
            "Viewer"
        };
        let reply = receive(json!({"State":{"playstate":{"position":15.,"paused":true,
            "setBy":actor,"doSeek":true,"sorotteTransportRevision":9,
            "sorotteAcceptedTransportBase":8,"sorotteAcceptedSeek":15.},
            "ignoringOnTheFly":{"client":1,"server":3}}}));
        let seeks = reply["reply"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| &m["State"]["playstate"])
            .filter(|p| p["doSeek"] == true)
            .collect::<Vec<_>>();
        if matches!(
            mode,
            "rejected" | "replaced" | "forwardReplaced" | "forwardRejected"
        ) {
            assert!(seeks.is_empty(), "{mode}");
        } else {
            assert_eq!(seeks.len(), 1, "{mode}");
            assert_eq!(
                seeks[0]["position"],
                if mode == "relative" { 46. } else { 50. }
            );
            assert_eq!(seeks[0]["sorotteQueuedTransport"]["transportRevision"], 9);
        }
    }
}

#[test]
fn a_queued_undo_has_a_real_relative_seek_anchor_and_an_explicit_result() {
    join();
    receive(
        json!({"State":{"playstate":{"position":12.,"paused":true,"sorotteTransportRevision":4}}}),
    );
    let request = |position, relative| {
        call(json!({"op":"transport","position":position,"seek":true,
        "roomTime":true,"relative":relative,"now":1.}))
    };
    assert_eq!(
        request(33., false)[0]["State"]["playstate"]["position"],
        33.
    );
    assert_eq!(
        call(json!({"op":"undoSeek","now":1.})),
        json!({"queued":true})
    );
    assert_eq!(request(10., true), json!([]));
    let ack = receive(
        json!({"State":{"playstate":{"position":33.,"paused":true,"setBy":"Viewer",
        "doSeek":true,"sorotteTransportRevision":5,"sorotteAcceptedTransportBase":4,"sorotteAcceptedSeek":33.},
        "ignoringOnTheFly":{"client":1,"server":3}}}),
    );
    let sample = &ack["reply"][1]["State"]["playstate"];
    assert_eq!(sample["position"], 22.);
    assert_eq!(sample["sorotteQueuedTransport"]["transportRevision"], 5);
    assert_eq!(sample["sorotteQueuedTransport"]["room"], "Movies");
}

#[test]
fn a_parked_player_needs_a_fresh_room_crossing_after_a_pause_or_seek() {
    for paused in [true, false] {
        call(json!({"op":"join","name":"Viewer","room":"Movies"}));
        receive(
            json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},"version":"1.7.5",
            "features":{"sharedPlaylists":true,"sorottePlaylistCompletion":true}}}),
        );
        configure(5.);
        playlist();
        attach();
        let state = |paused, position, revision| {
            receive(json!({"State":{"playstate":{
            "position":position,"paused":paused,"sorotteTransportRevision":revision}}}))
        };
        let end = |now| call(json!({"op":"ended","position":100.,"now":now}));
        state(false, 99., 7);
        assert!(end(2.)[0]["Set"]["playlistIndex"].is_object());
        state(paused, 97., 8);
        assert_eq!(end(3.), json!([]));
        if paused {
            assert_eq!(end(9.), json!([]));
            state(false, 97., 9);
        }
        assert_eq!(end(3.9), json!([]));
        assert!(end(4.1)[0]["Set"]["playlistIndex"].is_object());
        assert_eq!(end(5.), json!([]));
    }
}

#[test]
fn duration_for_the_current_row_is_independent_of_roster_order() {
    for (host, copy) in [("Amy", "Zen"), ("Zen", "Amy")] {
        join();
        playlist();
        let room = receive(json!({"List":{"Movies":{
            (host):{"file":{"name":"a.mkv","duration":50.}},
            (copy):{"file":{"name":"trailer.mkv","duration":8.}}
        }}}));
        assert_eq!(room["duration"], 50.);
        BROWSER.with_borrow(|app| {
            let session = app.runtime.session();
            assert!(!session.duration_can_complete_selection(8.));
            assert!(session.duration_can_complete_selection(50.));
        });
        let conflict = receive(json!({"List":{"Movies":{
            (host):{"file":{"name":"other.mkv","duration":50.}},
            (copy):{"file":{"name":"trailer.mkv","duration":8.}},
            "Unknown":{"file":{"name":"trailer.mkv"}}
        }}}));
        assert!(conflict["duration"].is_null());
        BROWSER
            .with_borrow(|app| assert!(!app.runtime.session().duration_can_complete_selection(8.)));
        let remaining = receive(
            json!({"List":{"Movies":{(copy):{"file":{"name":"trailer.mkv","duration":8.}}}}}),
        );
        assert_eq!(remaining["duration"], 8.);
    }
}

#[test]
fn undo_removes_only_the_last_unconfirmed_seek() {
    for earlier in [None, Some(31.)] {
        join();
        receive(
            json!({"State":{"playstate":{"position":21.,"paused":true,"sorotteTransportRevision":4}}}),
        );
        let seek = |position| {
            call(json!({"op":"transport","position":position,"seek":true,
            "roomTime":true,"now":1.}))
        };
        if let Some(position) = earlier {
            assert_eq!(
                seek(position)[0]["State"]["playstate"]["position"],
                position
            );
        } else {
            call(json!({"op":"transport","position":0.,"seek":false,"paused":false,"now":1.}));
        }
        assert_eq!(seek(42.), json!([]));
        assert_eq!(
            call(json!({"op":"undoSeek","now":1.})),
            json!({"queued":true})
        );
        let ack = receive(json!({"State":{"playstate":{
            "position":earlier.unwrap_or(21.),"paused":earlier.is_some(),"setBy":"Viewer",
            "doSeek":earlier.is_some(),"sorotteTransportRevision":5,"sorotteAcceptedTransportBase":4,
            "sorotteAcceptedSeek":earlier},"ignoringOnTheFly":{"client":1,"server":3}}}));
        assert_eq!(ack["reply"].as_array().unwrap().len(), 1);
        assert!(ack["reply"][0]["State"]["playstate"].is_null());
    }
}

#[test]
fn undo_uses_the_latest_room_position_even_with_a_stale_local_sample() {
    for (offset, origin) in [(-10., 3.), (10., 48.), (0., 24.)] {
        join();
        configure(offset);
        playlist();
        attach();
        receive(
            json!({"State":{"playstate":{"position":origin,"paused":true,"setBy":"Peer",
            "doSeek":true,"sorotteTransportRevision":7}}}),
        );
        let request =
            call(json!({"op":"transport","position":23.,"seek":true,"roomTime":true,"now":1.}));
        assert_eq!(request[0]["State"]["playstate"]["position"], 23.);
        receive(
            json!({"State":{"playstate":{"position":23.,"paused":true,"setBy":"Viewer",
            "doSeek":true,"sorotteTransportRevision":8,"sorotteAcceptedTransportBase":7,"sorotteAcceptedSeek":23.},
            "ignoringOnTheFly":{"client":1,"server":3}}}),
        );
        let undo = call(json!({"op":"undoSeek","now":1.}));
        assert_eq!(undo[0]["State"]["playstate"]["position"], origin);
    }
}

#[test]
fn a_direct_single_video_repeat_uses_the_guarded_index_without_readiness() {
    for manual in [true, false] {
        call(json!({"op":"join","name":"Viewer","room":"Movies"}));
        receive(
            json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},"version":"1.7.5",
            "features":{"sharedPlaylists":true,"sorottePlaylistCompletion":true}}}),
        );
        let mut settings = call(json!({"op":"defaults"}));
        settings["op"] = "configure".into();
        settings["loopOne"] = true.into();
        settings["buffering"] = "quorum".into();
        assert_eq!(call(settings), true);
        receive(json!({"Set":{"playlistChange":{"files":["a.mkv"],"sorottePlaylistEpoch":2}}}));
        receive(json!({"Set":{"playlistIndex":{"index":0,"sorottePlaylistEpoch":3}}}));
        attach();
        receive(
            json!({"State":{"playstate":{"position":100.,"paused":false,"sorotteTransportRevision":7}}}),
        );
        let reply = if manual {
            call(json!({"op":"command","text":"next","now":2.}))["reply"].clone()
        } else {
            call(json!({"op":"ended","position":100.,"now":2.}))
        };
        let index = &reply[0]["Set"]["playlistIndex"];
        assert_eq!(index["index"], 0, "{reply}");
        assert_eq!(index["sorotteExpectedPlaylistEpoch"], 3);
        assert_eq!(index["sorottePlaylistCompletion"].is_object(), !manual);
    }
}

#[test]
fn remote_decisions_and_rejections_follow_the_accepted_room_clock() {
    call(json!({"op":"join","name":"Viewer","room":"Movies","remote":true}));
    receive(
        json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},"version":"1.7.5",
        "features":{"sharedPlaylists":true,"sorotteReadinessV2":true}}}),
    );
    receive(json!({"Set":{"sorotteReadinessV2":{"participant":{
        "roomReadinessRevision":1, "membershipEpoch":2, "username":"Viewer",
        "userIntent":"ready", "userIntentRevision":1,
        "userIntentSource":sorotte_protocol::ReadinessMutationSource::Initialization,
        "technicalState":sorotte_protocol::TechnicalPlayability::Unknown.summary(),
        "participationRole":"spectator", "roomReady":false, "startEligible":false
    }}}}));
    let gate = || call(json!({"op":"poll","now":1.}))["gate"].clone();
    let update = receive(json!({"State":{"playstate":{"paused":true,"position":0.,
        "sorotteTransportRevision":6,"sorottePreparing":true}}}));
    assert_eq!(update["preparing"], true);
    assert_eq!(gate(), "preparing");
    let update = receive(json!({"State":{"playstate":{"paused":true,"position":0.,
        "sorotteTransportRevision":7,"sorotteAwaitingDecision":true}}}));
    assert_eq!(update["preparing"], false);
    assert_eq!(gate(), "awaitingDecision");
    let reply = call(json!({"op":"transport","position":0.,"seek":false,"paused":true,"now":1.}));
    assert!(!reply.as_array().unwrap().is_empty());
    assert!(
        reply
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["State"]["playstate"].is_null())
    );
    let update = receive(json!({"State":{"playstate":{"paused":false,"position":12.,
        "sorotteTransportRevision":8,"sorotteTransportRejected":true}}}));
    assert_eq!(update["transportRejected"], true);
    assert!(update["waitingForMedia"].is_null());
    let update = receive(json!({"State":{"playstate":{"paused":true,"position":12.,
        "sorotteTransportRevision":8,"sorotteTransportRejected":true,"sorotteWaitingForMedia":true}}}));
    assert_eq!(update["waitingForMedia"], true);
    let tick = receive(json!({"State":{"playstate":{"paused":true,"position":12.,
        "sorotteTransportRevision":8}}}));
    assert!(tick["waitingForMedia"].is_null());
    assert!(gate().is_null());
    receive(json!({"State":{"playstate":{"paused":true,"position":0.,
        "sorotteTransportRevision":7,"sorotteAwaitingDecision":true}}}));
    receive(json!({"State":{"playstate":{"paused":true,"position":0.,
        "sorotteTransportRevision":6,"sorottePreparing":true}}}));
    assert!(gate().is_null());
    assert_eq!(call(json!({"op":"readyToPlay"})), json!([]));
}

#[test]
fn end_without_a_shared_list_sends_one_pause_for_the_local_video() {
    join();
    attach();
    receive(
        json!({"State":{"playstate":{"position":100.,"paused":false,"sorotteTransportRevision":4}}}),
    );
    let end = || call(json!({"op":"ended","position":100.,"now":2.}));
    let frames = end();
    let pause = &frames.as_array().unwrap().last().unwrap()["State"]["playstate"];
    assert_eq!(pause["paused"], true);
    assert_eq!(pause["position"], 100.);
    assert_eq!(end(), json!([]));
}

fn join_with_features(features: Value) -> Value {
    call(json!({"op":"join","name":"Viewer","room":"Movies"}));
    receive(
        json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},
        "version":"1.7.5","features":features}}),
    )["Hello"]["features"]
        .clone()
}

#[test]
fn playlist_reply_support_is_independent_of_readiness() {
    for (features, ids, echo) in [
        (json!({"sharedPlaylists":true}), false, false),
        (json!({"sorottePlaybackBarrierV1":true}), false, true),
        (json!({"sorotteReadinessV2":true}), false, true),
        (json!({"sorottePlaylistCompletion":true}), true, false),
        (
            json!({"sorottePlaylistEditId":true, "readiness":false}),
            true,
            false,
        ),
        (
            json!({"sorottePlaylistEditId":false, "sorottePlaylistCompletion":true}),
            false,
            false,
        ),
    ] {
        let hello = join_with_features(features);
        assert_eq!(hello["playlistEditIds"], ids);
        assert_eq!(hello["playlistEcho"], echo);
    }
}

#[test]
fn decoder_eof_does_not_override_pause_resume_or_a_queued_toggle() {
    for (modern, paused, request, terminal, replay) in [
        (true, false, None, false, false),
        (true, false, Some(true), false, false),
        (true, true, None, false, false),
        (true, true, Some(false), true, true),
        (false, false, None, false, false),
        (false, true, None, false, true),
    ] {
        join_with_features(json!({"sharedPlaylists":true,"sorottePlaylistCompletion":modern}));
        playlist();
        receive(
            json!({"State":{"playstate":{"position":18., "paused":paused,
            "sorotteTransportRevision":7,"sorottePlaylistEnded":terminal}}}),
        );
        let play = call(json!({"op":"transport","position":0.,"seek":false,
            "now":1.,"ended":if modern {8.} else {18.},"paused":request}));
        let state = &play.as_array().unwrap().last().unwrap()["State"]["playstate"];
        assert_eq!(state["paused"], !paused, "{play}");
        assert_eq!(state["doSeek"], replay);
        assert_eq!(state["position"], if replay { 0. } else { 18. });
    }
    join();
    playlist();
    receive(json!({"State":{"playstate":{"position":18., "paused":false,
        "sorotteTransportRevision":7}}}));
    let toggle = json!({"op":"transport","position":0.,"seek":false,"now":1.,"ended":18.});
    let mut play = toggle.clone();
    play["paused"] = false.into();
    assert_eq!(call(play), json!([]));
    assert_eq!(
        call(toggle.clone())[0]["State"]["playstate"]["paused"],
        true
    );
    assert_eq!(call(toggle), json!([]));
    let ack = receive(json!({"State":{"playstate":{"position":18., "paused":true,
        "setBy":"Viewer","sorotteTransportRevision":8,"sorotteAcceptedTransportBase":7},
        "ignoringOnTheFly":{"client":1,"server":3}}}));
    let resume = &ack["reply"].as_array().unwrap().last().unwrap()["State"]["playstate"];
    assert_eq!(resume["paused"], false, "{ack}");
    assert_eq!(resume["doSeek"], false);
    assert_eq!(resume["position"], 18.);
}

#[test]
fn room_commands_bound_skips_and_seeks_by_the_selection_even_on_alternate_copies() {
    for (start, copy, relative, amount, expected) in [
        (3., 8., true, 10., 13.),
        (18., 8., true, 10., 28.),
        (18., 8., false, 32., 32.),
        (48., 90., true, 10., 50.),
        (18., 90., false, 78., 50.),
        (3., 8., true, -10., 0.),
    ] {
        join();
        configure(4.);
        playlist();
        receive(json!({"List":{"Movies":{
            "Viewer":{"file":{"name":"alt.mkv","duration":copy}},
            "Owner":{"file":{"name":"a.mkv","duration":50.}}
        }}}));
        receive(
            json!({"State":{"playstate":{"position":start,"paused":true,"sorotteTransportRevision":4}}}),
        );
        let seek = call(json!({"op":"transport","position":amount,"seek":true,
            "roomTime":!relative,"relative":relative,"duration":copy,"now":1.}));
        assert_eq!(
            seek[0]["State"]["playstate"]["position"], expected,
            "{seek}"
        );
    }
    join();
    playlist();
    receive(json!({"List":{"Movies":{
        "Viewer":{"file":{"name":"alt.mkv","duration":8.}},
        "Owner":{"file":{"name":"other.mkv","duration":50.}}
    }}}));
    receive(
        json!({"State":{"playstate":{"position":18.,"paused":true,"sorotteTransportRevision":4}}}),
    );
    let seek =
        call(json!({"op":"transport","position":79.,"seek":true,"roomTime":true,"duration":8.}));
    assert_eq!(seek[0]["State"]["playstate"]["position"], 79.);
}

#[test]
fn alternate_eof_waits_for_the_room_boundary_on_last_and_intermediate_rows() {
    for last in [false, true] {
        for duration in [47., 48., 50.] {
            join_with_features(json!({"sharedPlaylists":true,"sorottePlaylistCompletion":true}));
            let files = if last {
                vec!["a.mkv"]
            } else {
                vec!["a.mkv", "b.mkv"]
            };
            receive(json!({"Set":{"playlistChange":{"files":files,"sorottePlaylistEpoch":2}}}));
            receive(json!({"Set":{"playlistIndex":{"index":0,"sorottePlaylistEpoch":3}}}));
            call(
                json!({"op":"attach","file":{"name":"alternate.mkv","size":42,"duration":duration},
                "streaming":false,"youtube":false,"initiate":false,"now":1.,"key":"a.mkv"}),
            );
            receive(json!({"List":{"Movies":{
                "Viewer":{"file":{"name":"alternate.mkv","duration":duration}},
                "Owner":{"file":{"name":"a.mkv","duration":50.}}
            }}}));
            receive(
                json!({"State":{"playstate":{"position":46.,"paused":false,"sorotteTransportRevision":7}}}),
            );
            let end = |now| call(json!({"op":"ended","position":duration,"now":now}));
            assert_eq!(end(4.99), json!([]));
            let result = end(5.);
            if last {
                assert_eq!(result[0]["State"]["playstate"]["position"], 50., "{result}");
                assert_eq!(result[0]["State"]["playstate"]["paused"], true);
            } else {
                assert_eq!(result[0]["Set"]["playlistIndex"]["index"], 1, "{result}");
            }
            assert_eq!(end(6.), json!([]));
        }
    }
}

#[test]
fn a_forced_readiness_clock_keeps_the_followup_until_replay_is_accepted() {
    for remote in [false, true] {
        call(json!({"op":"join","name":"Viewer","room":"Movies","remote":remote}));
        receive(
            json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},"version":"1.7.5",
            "features":{"sharedPlaylists":true,"sorottePlaylistCompletion":true}}}),
        );
        playlist();
        let mut clock = json!({"position":50.,"paused":true,"doSeek":false,
            "sorotteTransportRevision":7,"sorottePlaylistEnded":true});
        receive(json!({"State":{"playstate":clock}}));
        let play = call(json!({"op":"transport","position":0.,"seek":false,"now":1.}));
        let first = &play.as_array().unwrap().last().unwrap()["State"];
        assert_eq!(first["playstate"]["doSeek"], true);
        let client = &first["ignoringOnTheFly"]["client"];
        let interim = receive(json!({"State":{"playstate":clock,
            "ignoringOnTheFly":{"client":client,"server":1}}}));
        assert_eq!(
            interim["reply"][0]["State"]["ignoringOnTheFly"]["server"],
            1
        );
        assert_eq!(
            call(json!({"op":"transport","position":14.,"seek":true,
            "roomTime":true,"now":1.2})),
            json!([])
        );
        clock = json!({"position":0.05,"paused":false,"setBy":"Viewer","doSeek":true,
            "sorotteTransportRevision":8,"sorotteAcceptedTransportBase":7,"sorotteAcceptedSeek":0.});
        let accepted = json!({"State":{"playstate":clock,
            "ignoringOnTheFly":{"client":client,"server":2}}});
        for expected in [1, 0] {
            let reply = receive(accepted.clone());
            assert_eq!(
                reply["reply"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|m| m["State"]["playstate"]["position"] == 14.)
                    .count(),
                expected,
                "{reply}"
            );
        }
    }
}

#[test]
fn a_skip_at_a_confirmed_end_preserves_replay_and_undo() {
    for remote in [false, true] {
        call(json!({"op":"join","name":"Viewer","room":"Movies","remote":remote}));
        receive(
            json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},"version":"1.7.5",
            "features":{"sharedPlaylists":true,"sorottePlaylistCompletion":true}}}),
        );
        playlist();
        receive(json!({"State":{"playstate":{"position":50.,"paused":true,
            "sorotteTransportRevision":7,"sorottePlaylistEnded":true}}}));
        for (position, relative) in [(50., false), (900., false), (10., true)] {
            let skip = call(json!({"op":"transport","position":position,"seek":true,
                "relative":relative,"roomTime":true,"now":1.}));
            assert_eq!(skip, json!([]));
        }
        assert!(call(json!({"op":"undoSeek","now":1.}))["error"].is_string());
        let play = call(json!({"op":"transport","position":0.,"seek":false,"now":1.}));
        let sample = &play.as_array().unwrap().last().unwrap()["State"]["playstate"];
        assert_eq!(sample["position"], 0.);
        assert_eq!(sample["doSeek"], true);
        assert_eq!(sample["paused"], false);
    }
}

#[test]
fn a_rejected_seek_never_creates_or_replaces_undo_history() {
    for accepted in [false, true] {
        join();
        playlist();
        let seek = |position| {
            call(json!({"op":"transport","position":position,"seek":true,"roomTime":true,"now":1.}))
        };
        receive(
            json!({"State":{"playstate":{"position":11.,"paused":true,"sorotteTransportRevision":3}}}),
        );
        if accepted {
            seek(22.);
            receive(
                json!({"State":{"playstate":{"position":22.,"paused":true,"doSeek":true,
              "setBy":"Viewer","sorotteTransportRevision":4,"sorotteAcceptedTransportBase":3,"sorotteAcceptedSeek":22.},
              "ignoringOnTheFly":{"client":1,"server":2}}}),
            );
        }
        seek(41.);
        receive(
            json!({"State":{"playstate":{"position":35.,"paused":true,"doSeek":true,
            "setBy":"Peer","sorotteTransportRevision":5,"sorotteAcceptedSeek":null},
            "ignoringOnTheFly":{"server":3}}}),
        );
        let undo = call(json!({"op":"undoSeek","now":1.}));
        if accepted {
            assert_eq!(undo[0]["State"]["playstate"]["position"], 11.);
        } else {
            assert!(undo["error"].is_string());
        }
    }
}

#[test]
fn file_completion_rearms_only_after_an_accepted_rewind_even_with_a_parked_decoder() {
    for supported in [false, true] {
        join_with_features(json!({"sharedPlaylists":true, "sorotteFileCompletion":supported}));
        configure(12.);
        receive(json!({"List":{"Movies":{
            "Host":{"file":{"name":"One.webm","duration":50.}},
            "Viewer":{"file":{"name":"Alt.webm","duration":38.}}
        }}}));
        attach();
        let state = |paused, position, revision| {
            receive(json!({"State":{"playstate":{
            "position":position,"paused":paused,"sorotteTransportRevision":revision}}}))
        };
        let end = |now| call(json!({"op":"ended","position":38.,"now":now}));
        state(false, 48., 7);
        assert_eq!(end(2.), json!([]));
        let first = end(3.1);
        let sample = &first.as_array().unwrap().last().unwrap()["State"]["playstate"];
        assert_eq!(sample["position"], 50.);
        assert_eq!(sample["paused"], true);
        assert_eq!(sample["sorotteFileCompletion"].is_object(), supported);
        if supported {
            assert_eq!(sample["sorotteFileCompletion"]["transportRevision"], 7);
        }
        state(false, 48., 7);
        assert_eq!(end(5.), json!([]));
        // A legacy pause is a regular transport command. Its counter
        // must be acknowledged before the player will adopt later states.
        if supported {
            state(true, 50., 8);
        } else {
            let counter =
                &first.as_array().unwrap().last().unwrap()["State"]["ignoringOnTheFly"]["client"];
            receive(
                json!({"State":{"playstate":{"position":50.,"paused":true,"sorotteTransportRevision":8},
                "ignoringOnTheFly":{"client":counter,"server":3}}}),
            );
        }
        state(true, 48., 9);
        assert_eq!(end(6.), json!([]));
        state(false, 48., 10);
        assert_eq!(end(2.9), json!([]));
        let second = end(3.1);
        assert_eq!(
            second.as_array().unwrap().last().unwrap()["State"]["playstate"]["position"],
            50.
        );
        assert_eq!(end(5.), json!([]));
    }
}

#[test]
fn a_file_only_remote_replays_only_a_confirmed_end_on_the_current_revision() {
    for rewind in [false, true] {
        join_with_features(json!({"sharedPlaylists":true,"sorotteFileCompletion":true}));
        receive(json!({"State":{"playstate":{"position":50., "paused":true,
            "sorotteTransportRevision":8,"sorottePlaylistEnded":true}}}));
        if rewind {
            receive(
                json!({"State":{"playstate":{"position":48., "paused":true,"doSeek":true,
                "sorotteTransportRevision":9}}}),
            );
        }
        let play = call(json!({"op":"transport","position":0.,"seek":false,"now":1.}));
        let state = &play.as_array().unwrap().last().unwrap()["State"]["playstate"];
        assert_eq!(state["paused"], false);
        assert_eq!(state["doSeek"], !rewind);
        assert_eq!(state["position"], if rewind { 48. } else { 0. });
    }
}

#[test]
fn a_legacy_seek_still_has_undo_and_a_scoped_end_requires_a_revision() {
    join_with_features(json!({"sharedPlaylists":true,"sorotteFileCompletion":true}));
    attach();
    receive(json!({"State":{"playstate":{"position":15.,"paused":false}}}));
    assert_eq!(
        call(json!({"op":"ended","position":15.,"now":1.})),
        json!([])
    );
    let seek = call(json!({"op":"transport","position":21.,"seek":true,"roomTime":true,"now":1.}));
    assert_eq!(seek[0]["State"]["playstate"]["position"], 21.);
    let undo = call(json!({"op":"undoSeek","now":1.}));
    assert_eq!(undo[0]["State"]["playstate"]["position"], 15.);
}

#[test]
fn an_unconfirmed_file_boundary_needs_an_explicit_seek_or_legacy_decoder_end() {
    for supported in [false, true] {
        join_with_features(json!({"sharedPlaylists":true,"sorotteFileCompletion":supported}));
        receive(json!({"List":{"Movies":{"Host":{"file":{"name":"One.webm","duration":50.}}}}}));
        receive(
            json!({"State":{"playstate":{"position":50., "paused":true,"sorotteTransportRevision":7}}}),
        );
        let mut play = json!({"op":"transport","position":0.,"seek":false,"now":1.});
        assert!(
            call(play.clone())["error"]
                .as_str()
                .unwrap()
                .contains("/seek 0")
        );
        if supported {
            play["seek"] = true.into();
        } else {
            play["ended"] = 50.into();
        }
        let restart = call(play);
        let sample = &restart.as_array().unwrap().last().unwrap()["State"]["playstate"];
        assert_eq!(sample["doSeek"], true);
        assert_eq!(sample["position"], 0.);
        assert_eq!(sample["paused"], supported);
    }
}

#[test]
fn file_only_undo_and_pending_commands_follow_the_host_across_set_and_list() {
    for case in ["copy", "mask", "set", "list", "queued", "roundtrip"] {
        join();
        let roster = |name: &str, copy: &str| {
            receive(json!({"List":{"Movies":{
                "Host":{"file":{"name":name,"size":123,"duration":50}},
                "Viewer":{"file":{"name":copy,"duration":50}}
            }}}))
        };
        let announce = |name: &str| {
            receive(json!({"Set":{"user":{"Host":{"room":{"name":"Movies"},
            "file":{"name":name,"duration":50,"size":0}}}}}))
        };
        let seek = |position| {
            call(json!({"op":"transport","position":position,"seek":true,"roomTime":true,"now":1.}))
        };
        roster("One", "Local");
        receive(
            json!({"State":{"playstate":{"position":11.,"paused":true,"sorotteTransportRevision":3}}}),
        );
        seek(22.);
        if case == "queued" {
            seek(37.);
            assert_eq!(announce("Two")["fileChanged"], true);
        }
        let accepted = receive(
            json!({"State":{"playstate":{"position":22.,"paused":true,"doSeek":true,
            "setBy":"Viewer","sorotteTransportRevision":4,"sorotteAcceptedTransportBase":3,"sorotteAcceptedSeek":22.},
            "ignoringOnTheFly":{"client":1,"server":2}}}),
        );
        assert!(
            !accepted["reply"]
                .to_string()
                .contains("sorotteQueuedTransport")
        );
        match case {
            "copy" => assert!(roster("One", "Alternate")["fileChanged"].is_null()),
            "mask" => assert!(announce("**Hidden filename**")["fileChanged"].is_null()),
            "list" => assert_eq!(roster("Two", "Local")["fileChanged"], true),
            "set" | "roundtrip" => {
                announce("**Hidden filename**");
                assert_eq!(announce("Two")["fileChanged"], true);
                if case == "roundtrip" {
                    assert_eq!(announce("One")["fileChanged"], true);
                }
            }
            _ => {}
        }
        receive(
            json!({"State":{"playstate":{"position":4.,"paused":true,"doSeek":true,
            "setBy":"Host","sorotteTransportRevision":5}}}),
        );
        let undo = call(json!({"op":"undoSeek","now":1.}));
        if matches!(case, "copy" | "mask") {
            assert_eq!(undo[0]["State"]["playstate"]["position"], 11., "{case}");
        } else {
            assert_eq!(undo["error"], "There is no seek to undo.", "{case}");
        }
    }
}

#[test]
fn file_copy_reconnect_needs_consistent_evidence_from_an_original_host() {
    for (new_name, duration, expected) in [
        ("One", None, true),
        ("**Hidden filename**", Some(50), true),
        ("**Hidden filename**", None, false),
        ("Two", Some(50), false),
        ("One", Some(60), false),
    ] {
        join();
        receive(
            json!({"List":{"Movies":{"Host":{"file":{"name":"One","size":123,"duration":50}}}}}),
        );
        assert_eq!(
            call(json!({"op":"bindFile","hosts":["Departed","Host"]})),
            1
        );
        assert_eq!(call(json!({"op":"sameFileHost","reconnect":false})), true);
        call(json!({"op":"retry","attempt":1}));
        call(json!({"op":"join","name":"Viewer","room":"Movies","reconnect":true}));
        receive(json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},"version":"1.7.5"}}));
        receive(
            json!({"List":{"Movies":{"Other":{"file":{"name":"One","size":123,"duration":50}}}}}),
        );
        assert_eq!(call(json!({"op":"sameFileHost","reconnect":true})), false);
        receive(
            json!({"List":{"Movies":{"Host":{"file":{"name":new_name,"size":0,"duration":duration}}}}}),
        );
        assert_eq!(
            call(json!({"op":"sameFileHost","reconnect":true})),
            expected,
            "{new_name} {duration:?}"
        );
    }
}

#[test]
fn file_control_lifetime_depends_on_the_complete_roster_not_notification_shape() {
    for case in [
        "withdraw", "leave", "move", "replace", "list", "disjoint", "metadata", "held", "peer",
        "self",
    ] {
        join();
        let file = json!({"name":"One","duration":50});
        let mut users = json!({"Host":{"file":file}});
        if case == "peer" {
            users["Other"] = json!({"file":file});
        }
        if case == "self" {
            users["Viewer"] = json!({"file":{"name":"Personal","duration":50}});
        }
        receive(json!({"List":{"Movies":users}}));
        receive(json!({"State":{"playstate":{"position":11.,"paused":true}}}));
        call(json!({"op":"transport","position":22.,"seek":true,"roomTime":true,"now":1.}));
        let event = receive(match case {
            "leave" => json!({"Set":{"user":{"Host":{"event":{"left":true}}}}}),
            "move" => json!({"Set":{"user":{"Host":{"room":{"name":"Other"}}}}}),
            "replace" => json!({"Set":{"user":{"Host":{"event":{"joined":true}}}}}),
            "metadata" => json!({"Set":{"user":{"Host":{"controller":true}}}}),
            "list" => json!({"List":{"Movies":{"Host":{"file":{}}}}}),
            "disjoint" => json!({"List":{"Movies":{"Next":{"file":{"name":"Two","duration":50}}}}}),
            "held" => json!({"List":{"Movies":users}}),
            "self" => json!({"List":{"Movies":{"Viewer":users["Viewer"]}}}),
            _ => json!({"Set":{"user":{"Host":{"event":{"sorotteFileWithdrawn":true}}}}}),
        });
        let same = matches!(case, "metadata" | "held" | "peer" | "self");
        assert_eq!(event["fileChanged"] == true, !same, "{case}");
        let published = receive(
            json!({"Set":{"user":{"Host":{"room":{"name":"Movies"},"file":{"name":"Alternate","duration":50}}}}}),
        );
        assert_eq!(
            published["fileChanged"] == true,
            matches!(case, "metadata" | "held"),
            "{case}"
        );
        let undo = call(json!({"op":"undoSeek","now":1.}));
        assert_eq!(undo.is_array(), matches!(case, "peer" | "self"), "{case}");
    }
}

#[test]
fn a_live_copy_can_follow_new_hosts_but_a_reconnect_needs_a_previously_confirmed_peer() {
    for order in ["before", "after"] {
        join();
        let f = json!({"file":{"name":"One","size":234,"duration":50}});
        receive(json!({"List":{"Movies":{"First":f,"Viewer":f}}}));
        assert_eq!(call(json!({"op":"bindFile","hosts":["First"]})), 1);
        let same = |reconnect| call(json!({"op":"sameFileHost","reconnect":reconnect}));
        if order == "before" {
            receive(json!({"List":{"Movies":{"First":f,"Viewer":f,"Second":f}}}));
        } else {
            receive(json!({"List":{"Movies":{"Viewer":f}}}));
        }
        assert_eq!(same(false), true);
        assert!(
            receive(json!({"List":{"Movies":{"Viewer":f,"Second":f}}}))["fileChanged"].is_null()
        );
        assert_eq!(same(false), true);
        receive(json!({"List":{"Movies":{"Second":f}}}));
        assert_eq!(same(true), true);
        receive(json!({"List":{"Movies":{"Stranger":f}}}));
        assert_eq!(same(true), false);
    }
}

#[test]
fn file_end_corrections_require_a_changed_endpoint_on_the_same_playing_revision() {
    for case in [
        "withdraw",
        "list",
        "late-list",
        "pause",
        "rewind",
        "switch",
        "longer",
    ] {
        join_with_features(json!({"sharedPlaylists":true,"sorotteFileCompletion":true}));
        let roster = |length| {
            receive(json!({"List":{"Movies":{
                "Host":{"file":{"name":"Long","duration":length}},
                "Viewer":{"file":{"name":"One","duration":50}}
            }}}))
        };
        roster(54);
        attach();
        let clock = |position: f64, paused, revision| {
            receive(json!({"State":{"playstate":{
            "position":position,"paused":paused,"sorotteTransportRevision":revision}}}))
        };
        let finish = || call(json!({"op":"ended","position":50.,"now":1.}));
        clock(55., false, 7);
        assert_eq!(finish()[0]["State"]["playstate"]["position"], 54.);
        assert_eq!(finish(), json!([]));
        if case == "late-list" {
            clock(56., false, 7);
        }
        if matches!(case, "list" | "late-list") {
            receive(json!({"List":{"Movies":{"Viewer":{"file":{"name":"One","duration":50}}}}}));
        } else if case == "switch" {
            roster(52);
        } else {
            receive(json!({"Set":{"user":{"Host":{"event":{"sorotteFileWithdrawn":true}}}}}));
        }
        match case {
            "pause" => {
                clock(55., true, 8);
            }
            "rewind" => {
                clock(20., false, 8);
            }
            "longer" => {
                roster(58);
                assert_eq!(finish(), json!([]));
                clock(59., false, 7);
            }
            _ => {
                clock(56., false, 7);
            }
        }
        let retry = finish();
        if matches!(case, "pause" | "rewind" | "switch") {
            assert_eq!(retry, json!([]), "{case}");
        } else {
            let report = &retry[0]["State"]["playstate"];
            assert_eq!(
                report["position"],
                if case == "longer" { 58. } else { 50. },
                "{case}"
            );
            assert_eq!(report["sorotteFileCompletion"]["transportRevision"], 7);
            receive(json!({"Set":{"user":{"Host":{"event":{"sorotteFileWithdrawn":true}}}}}));
            for length in [57, 56, 61, 55, 54, 53, 52, 51, 50] {
                roster(length);
                clock(65., false, 7);
                assert_eq!(
                    finish()[0]["State"]["playstate"]["position"],
                    f64::from(length),
                    "{case}"
                );
                for _ in 0..3 {
                    roster(length);
                    assert_eq!(finish(), json!([]), "{case}");
                }
                receive(json!({"Set":{"user":{"Host":{"event":{"sorotteFileWithdrawn":true}}}}}));
            }
        }
    }
}

#[test]
fn a_late_withdrawal_echo_cannot_unload_the_last_viewers_new_copy() {
    for delayed_list in [true, false] {
        join();
        let previous = json!({"List":{"Movies":{"Viewer":{"file":{"name":"Old","duration":50}}}}});
        receive(previous.clone());
        receive(json!({"State":{"playstate":{"position":11.,"paused":true}}}));
        call(json!({"op":"transport","position":22.,"seek":true,"roomTime":true,"now":1.}));
        call(json!({"op":"publish"}));
        assert!(call(json!({"op":"undoSeek","now":1.}))["error"].is_string());
        attach();
        if delayed_list {
            receive(previous);
        }
        let echo =
            receive(json!({"Set":{"user":{"Viewer":{"event":{"sorotteFileWithdrawn":true}}}}}));
        assert!(echo["fileChanged"].is_null());
        receive(
            json!({"List":{"Movies":{"Viewer":{"file":{"name":"New","duration":50}},"Guest":{"file":{"name":"New","duration":50}}}}}),
        );
        assert_eq!(call(json!({"op":"sameFileHost","reconnect":false})), true);
    }
}

#[test]
fn a_parked_decoder_cannot_finish_over_a_pending_seek() {
    join_with_features(json!({"sharedPlaylists":true,"sorotteFileCompletion":true}));
    attach();
    receive(
        json!({"State":{"playstate":{"position":50.,"paused":false,"sorotteTransportRevision":7}}}),
    );
    let seek = call(json!({"op":"transport","position":3.,"seek":true,"roomTime":true,"now":1.}));
    assert_eq!(seek[0]["State"]["playstate"]["position"], 3.);
    assert_eq!(
        call(json!({"op":"ended","position":50.,"now":1.})),
        json!([])
    );
}

#[test]
fn only_explicit_appends_can_merge_even_when_insert_would_look_identical() {
    for next in [true, false] {
        join_with_features(json!({"sharedPlaylists":true,"sorottePlaylistEditBase":true}));
        receive(
            json!({"Set":{"playlistChange":{"files":["One.webm","Two.webm"],"sorottePlaylistEpoch":7}}}),
        );
        receive(json!({"Set":{"playlistIndex":{"index":1,"sorottePlaylistEpoch":7}}}));
        let result = call(json!({"op":"import","text":"Four.webm","m3u":false,"next":next}));
        let change = &result["message"][0]["Set"]["playlistChange"];
        assert_eq!(
            change["files"],
            json!(["One.webm", "Two.webm", "Four.webm"])
        );
        let base = &change["sorottePlaylistEditBase"];
        assert_eq!(base["index"], 1);
        assert_eq!(base["appendFrom"].as_u64(), (!next).then_some(2));
    }
}

#[test]
fn only_the_continuous_host_can_disprove_the_binding_live_or_on_reconnect() {
    for signal in [true, false] {
        for switched in ["Zebra", "Aardvark"] {
            join();
            let row = |name: &str, rank| json!({"file":{"name":name,"duration":50},"sorotteFileOrder":rank});
            let roster = |guest: &str, host: &str| {
                receive(json!({"List":{"Movies":{
                "Aardvark":row(guest,2),"Zebra":row(host,1)}}}))
            };
            roster("One", "One");
            assert_eq!(
                call(json!({"op":"bindFile","hosts":["Aardvark","Zebra"]})),
                2
            );
            let mut change = json!({"file":{"name":"Two","duration":50}});
            if signal {
                change["event"] = json!({"sorotteFileSwitch":switched=="Zebra"});
            }
            let event = receive(json!({"Set":{"user":{(switched):change}}}));
            assert_eq!(event["fileChanged"] == true, switched == "Zebra");
            call(json!({"op":"retry","attempt":1}));
            call(json!({"op":"join","name":"Viewer","room":"Movies","reconnect":true}));
            receive(
                json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},"version":"1.7.5"}}),
            );
            if switched == "Zebra" {
                roster("One", "Two");
            } else {
                roster("Two", "One");
            }
            assert_eq!(
                call(json!({"op":"sameFileHost","reconnect":true})),
                switched != "Zebra"
            );
        }
    }
}

#[test]
fn an_endpoint_can_change_and_return_between_decoder_polls() {
    join_with_features(json!({"sharedPlaylists":true,"sorotteFileCompletion":true}));
    let long = json!({"file":{"name":"Long","duration":52}});
    let roster = |peer: Value| {
        receive(json!({"List":{"Movies":{
        "Host":peer,"Viewer":{"file":{"name":"One","duration":50}}}}}))
    };
    roster(long.clone());
    attach();
    receive(
        json!({"State":{"playstate":{"position":55.,"paused":false,"sorotteTransportRevision":7}}}),
    );
    let finish = || call(json!({"op":"ended","position":50.,"now":1.}));
    for _ in 0..16 {
        assert_eq!(finish()[0]["State"]["playstate"]["position"], 52.);
        roster(long.clone());
        assert_eq!(finish(), json!([]));
        roster(json!({}));
        roster(long.clone());
    }
    receive(
        json!({"State":{"playstate":{"position":14.,"paused":false,"doSeek":true,"sorotteTransportRevision":8}}}),
    );
    assert_eq!(finish(), json!([]));
}

#[test]
fn an_ended_decoder_reports_once_per_playing_clock_even_without_a_rewind() {
    for rows in 0..=2 {
        join_with_features(json!({"sharedPlaylists":true, "sorotteFileCompletion":true,
            "sorottePlaylistCompletion":true}));
        if rows > 0 {
            let files = &["a.mkv", "b.mkv"][..rows];
            receive(json!({"Set":{"playlistChange":{"files":files,"sorottePlaylistEpoch":4}}}));
            receive(json!({"Set":{"playlistIndex":{"index":0,"sorottePlaylistEpoch":5}}}));
        }
        receive(json!({"List":{"Movies":{"Viewer":{"file":{"name":"a.mkv","duration":50}}}}}));
        attach();
        let clock = |revision, position, paused, seek| {
            receive(
                json!({"State":{"playstate":{"position":position,"paused":paused,
                "doSeek":seek,"sorotteTransportRevision":revision}}}),
            )
        };
        let finish = || call(json!({"op":"ended","position":50.,"now":1.}));
        let report = |revision| {
            let messages = finish();
            let scope = match rows {
                0 => &messages[0]["State"]["playstate"]["sorotteFileCompletion"],
                1 => &messages[0]["State"]["playstate"]["sorottePlaylistCompletion"],
                _ => &messages[0]["Set"]["playlistIndex"]["sorottePlaylistCompletion"],
            };
            assert_eq!(
                scope["transportRevision"], revision,
                "{rows} rows: {messages}"
            );
            for _ in 0..16 {
                assert_eq!(finish(), json!([]));
            }
        };
        clock(7, 50., false, false);
        report(7);
        clock(7, 51., false, true);
        assert_eq!(finish(), json!([]));
        clock(8, 50., false, true);
        report(8);
        clock(7, 52., false, true);
        assert_eq!(finish(), json!([]));
        clock(9, 50., true, true);
        assert_eq!(finish(), json!([]));
        clock(10, 51., false, false);
        report(10);
        clock(11, 14., false, true);
        assert_eq!(finish(), json!([]));
        clock(11, 50., false, false);
        report(11);
        if rows == 2 {
            receive(json!({"Set":{"playlistIndex":{"index":1,"sorottePlaylistEpoch":6}}}));
            clock(12, 50., false, true);
            assert_eq!(finish(), json!([]));
        }
    }
}

#[test]
fn only_the_outstanding_seek_owns_a_legacy_null_receipt() {
    for (seek, counter, rejected) in [(true, 1, true), (true, 2, false), (false, 1, false)] {
        join();
        playlist();
        receive(
            json!({"State":{"playstate":{"position":11.,"paused":true,"sorotteTransportRevision":3}}}),
        );
        let request = if seek {
            json!({"op":"transport","position":41.,"seek":true,"roomTime":true,"now":1.})
        } else {
            json!({"op":"transport","position":11.,"seek":false,"paused":false,"now":1.})
        };
        call(request);
        let correction = json!({"State":{"playstate":{"position":11.,"paused":true,"doSeek":true,
            "setBy":"Peer","sorotteTransportRevision":4,"sorotteAcceptedSeek":null},
            "ignoringOnTheFly":{"client":counter,"server":3}}});
        assert_eq!(
            receive(correction.clone())["transportRejected"] == true,
            rejected
        );
        assert!(receive(correction)["transportRejected"].is_null());
    }
}

#[test]
fn a_parked_short_player_rechecks_the_room_before_retrying_a_rejected_playlist_end() {
    for last in [false, true] {
        join_with_features(json!({"sharedPlaylists":true,"sorottePlaylistCompletion":true}));
        let files = if last {
            vec!["a.mkv"]
        } else {
            vec!["a.mkv", "b.mkv"]
        };
        let playlist = json!({"Set":{"playlistChange":{"files":files,"sorottePlaylistEpoch":4}}});
        receive(playlist.clone());
        receive(json!({"Set":{"playlistIndex":{"index":0,"sorottePlaylistEpoch":4}}}));
        attach();
        let clock = json!({"State":{"playstate":{"position":44.,"paused":false,"sorotteTransportRevision":7}}});
        receive(clock.clone());
        let end = |now| call(json!({"op":"ended","position":44.,"now":now}));
        let boundary = |v: Value| {
            if last {
                v[0]["State"]["playstate"]["position"].clone()
            } else {
                v[0]["Set"]["playlistIndex"]["sorottePlaylistCompletion"]["endPosition"].clone()
            }
        };
        assert_eq!(boundary(end(1.)), 44.);
        for duration in 45..=60 {
            receive(
                json!({"List":{"Movies":{"Long":{"file":{"name":"a.mkv","duration":duration}}}}}),
            );
            receive(playlist.clone());
            receive(
                json!({"Set":{"playlistIndex":{"index":0,"user":"Movies","sorottePlaylistEpoch":4,
                  "sorotteCompletionRetry":{"previousRevision":7,"transportRevision":7}}}}),
            );
            assert_eq!(end(99.), json!([]));
            receive(
                json!({"State":{"playstate":{"position":duration-1,"paused":false,"sorotteTransportRevision":7}}}),
            );
            let crossing = 2.;
            assert_eq!(end(crossing - 0.02), json!([]));
            assert_eq!(boundary(end(crossing)), f64::from(duration));
            assert_eq!(end(crossing + 1.), json!([]));
        }
    }
}

#[test]
fn forward_commands_cannot_turn_into_rewinds_after_a_duration_shrinks() {
    for playlist_room in [false, true] {
        for action in ["back", "play", "undo"] {
            join_with_features(
                json!({"sharedPlaylists":true,"sorottePlaylistCompletion":true,"sorotteFileCompletion":true}),
            );
            if playlist_room {
                playlist();
            }
            receive(
                json!({"State":{"playstate":{"position":11.,"paused":false,"sorotteTransportRevision":4}}}),
            );
            let seek =
                call(json!({"op":"transport","position":48.,"seek":true,"roomTime":true,"now":1.}));
            assert_eq!(seek[0]["State"]["playstate"]["position"], 48.);
            receive(
                json!({"State":{"playstate":{"position":48.,"paused":false,"setBy":"Viewer","doSeek":true,"sorotteTransportRevision":5,"sorotteAcceptedTransportBase":4,"sorotteAcceptedSeek":48.},"ignoringOnTheFly":{"client":1,"server":3}}}),
            );
            receive(
                json!({"State":{"playstate":{"position":50.,"paused":true,"sorotteTransportRevision":6,"sorottePlaylistEnded":true}}}),
            );
            let mut copies = json!({});
            for duration in [50, 49, 44, 30] {
                copies[format!("Viewer{duration}")] =
                    json!({"file":{"name":"a.mkv","duration":duration}});
            }
            receive(json!({"List":{"Movies":copies}}));
            for withdrawn in [50, 49, 44] {
                copies
                    .as_object_mut()
                    .unwrap()
                    .remove(&format!("Viewer{withdrawn}"));
                receive(json!({"List":{"Movies":copies}}));
                for (relative, position) in [(true, 10.), (true, 0.), (false, 50.), (false, 60.)] {
                    let skip = call(
                        json!({"op":"transport","position":position,"relative":relative,
                        "roomTime":true,"seek":true,"now":1.}),
                    );
                    assert_eq!(skip, json!([]));
                }
            }
            let (command, target) = match action {
                "back" => (
                    json!({"op":"transport","seek":true,"position":-28.,"relative":true,"now":1.}),
                    22.,
                ),
                "undo" => (json!({"op":"undoSeek","now":1.}), 11.),
                _ => (
                    json!({"op":"transport","position":0.,"seek":false,"now":1.}),
                    0.,
                ),
            };
            let response = call(command);
            let state = &response
                .as_array()
                .and_then(|v| v.last())
                .unwrap_or_else(|| panic!("{action} {response}"))["State"]["playstate"];
            assert_eq!(state["position"], target, "{action} {response}");
            assert_eq!(state["doSeek"], true);
        }
    }
}

#[test]
fn a_live_player_can_bridge_host_succession_but_never_an_offline_replacement() {
    for offline_change in [false, true] {
        for live in [false, true] {
            join();
            let row = |name: &str, order| json!({"file":{"name":name,"duration":44},"sorotteFileOrder":order});
            let mut users = json!({"First":row("One",1),"Other":row("One",2)});
            if live {
                users["Viewer"] = row("One", 3);
            }
            receive(json!({"List":{"Movies":users}}));
            call(json!({"op":"bindFile","hosts":["First","Other"]}));
            for name in ["Alt", "Different", "Alternate"] {
                users["Other"] = row(name, 2);
                receive(json!({"List":{"Movies":users}}));
                assert_eq!(call(json!({"op":"sameFileHost","reconnect":false})), true);
            }
            users.as_object_mut().unwrap().remove("First");
            receive(json!({"List":{"Movies":users}}));
            assert_eq!(call(json!({"op":"sameFileHost","reconnect":false})), live);
            call(json!({"op":"retry","attempt":1}));
            call(json!({"op":"join","name":"Viewer","room":"Movies","reconnect":true}));
            receive(
                json!({"Hello":{"username":"Viewer","room":{"name":"Movies"},"version":"1.7.5"}}),
            );
            let final_name = if offline_change { "Two" } else { "Alternate" };
            receive(json!({"List":{"Movies":{"Other":row(final_name,2)}}}));
            assert_eq!(
                call(json!({"op":"sameFileHost","reconnect":true})),
                live && !offline_change
            );
        }
    }
}

#[test]
fn a_file_published_again_after_clear_is_a_new_host_even_before_list() {
    for withdraw in [true, false] {
        join();
        let file = json!({"name":"Past.webm","duration":50});
        receive(json!({"Set":{"playlistChange":{"files":["Past.webm"]}}}));
        receive(json!({"Set":{"playlistIndex":{"index":0}}}));
        receive(json!({"List":{"Movies":{"Host":{"file":file}}}}));
        receive(json!({"Set":{"playlistChange":{"files":[]}}}));
        receive(json!({"Set":{"playlistIndex":{"index":null}}}));
        let bind = || call(json!({"op":"bindFile","hosts":["Host"]}));
        assert_eq!(bind(), 0);
        if withdraw {
            receive(json!({"Set":{"user":{"Host":{"event":{"sorotteFileWithdrawn":true}}}}}));
        }
        let update =
            receive(json!({"Set":{"user":{"Host":{"room":{"name":"Movies"},"file":file}}}}));
        assert_eq!(update["filePublished"], true);
        assert_eq!(bind(), 1);
        let snapshot =
            receive(json!({"List":{"Movies":{"Host":{"file":file,"sorotteFileOrder":1}}}}));
        assert_eq!(snapshot["users"]["Host"]["file"]["name"], "Past.webm");
        assert_eq!(bind(), 1);
    }
}
