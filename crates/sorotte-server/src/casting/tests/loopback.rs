//! Exercise negotiation and the actual UDP relay with in-process str0m peers.
use super::*;
use std::{net::UdpSocket, thread};
use str0m::{
    Candidate, Event, Input, Output, Rtc,
    change::SdpAnswer,
    format::Codec,
    media::{Direction, MediaKind, MediaTime, Mid},
    net::{Protocol, Receive},
};

struct Endpoint {
    rtc: Rtc,
    socket: UdpSocket,
    mids: Vec<Mid>,
    audio: bool,
    video: bool,
    codec: Codec,
}

// Browser offers use numeric mids. Translate only SDP media identifiers,
// leaving fingerprints, candidates and codec parameters intact.
fn rename_mids(sdp: &str, mids: &[Mid], to_numeric: bool) -> String {
    let names: Vec<_> = mids.iter().map(ToString::to_string).collect();
    let numbers: Vec<_> = (0..mids.len()).map(|i| i.to_string()).collect();
    let (from, to) = if to_numeric {
        (names, numbers)
    } else {
        (numbers, names)
    };
    let mut output = sdp.replace(
        &format!("a=group:BUNDLE {}", from.join(" ")),
        &format!("a=group:BUNDLE {}", to.join(" ")),
    );
    for (a, b) in from.iter().zip(to) {
        output = output.replace(&format!("a=mid:{a}\r\n"), &format!("a=mid:{b}\r\n"));
    }
    output
}

impl Endpoint {
    fn negotiate(runtime: &mut ServerRuntime, client: &str, publish: bool, codec: Codec) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let mut rtc = Rtc::builder()
            .clear_codecs()
            .enable_opus(true, false)
            .enable_h264(codec == Codec::H264)
            .enable_h265(codec == Codec::H265)
            .enable_av1(codec == Codec::Av1)
            .build(Instant::now());
        rtc.add_local_candidate(Candidate::host(socket.local_addr().unwrap(), "udp").unwrap())
            .unwrap();
        let mut api = rtc.sdp_api();
        let direction = if publish {
            Direction::SendOnly
        } else {
            Direction::RecvOnly
        };
        let mut mids = vec![
            api.add_media(MediaKind::Video, direction, None, None, None),
            api.add_media(MediaKind::Audio, direction, None, None, None),
        ];
        if publish {
            mids.push(api.add_media(MediaKind::Video, direction, None, None, None));
        }
        let (offer, pending) = api.apply().unwrap();
        let sdp = rename_mids(&offer.to_sdp_string(), &mids, true);
        let mut command = if publish {
            json!({"op":"start","room":"one","offer":sdp})
        } else {
            json!({"op":"join","id":1,"offer":sdp})
        };
        if codec != Codec::H264 {
            command["codec"] = json!(if codec == Codec::H265 { "H265" } else { "AV1" });
        }
        let mut reply = request(runtime, client, command);
        let start = Instant::now();
        while !reply["answer"].is_string() {
            assert!(
                reply["role"].is_string() && reply["error"].is_null(),
                "negotiation failed for {client}"
            );
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(5));
            reply = request(runtime, client, json!({"op":"poll"}));
        }
        let sdp = rename_mids(reply["answer"].as_str().unwrap(), &mids, false);
        let passive = sdp
            .lines()
            .find(|line| line.contains("tcptype passive"))
            .expect("TCP fallback");
        let udp = sdp
            .lines()
            .find(|line| line.starts_with("a=candidate:") && line.contains(" udp "))
            .unwrap();
        assert_eq!(
            passive.split_whitespace().nth(5),
            udp.split_whitespace().nth(5)
        );
        let answer = SdpAnswer::from_sdp_string(&sdp).unwrap();
        rtc.sdp_api().accept_answer(pending, answer).unwrap();
        assert!(request(runtime, client, json!({"op":"poll"}))["answer"].is_null());
        Self {
            rtc,
            socket,
            mids,
            audio: false,
            video: false,
            codec,
        }
    }

    fn pump(&mut self) {
        let mut buf = [0; 4096];
        loop {
            match self.rtc.poll_output().unwrap() {
                Output::Timeout(t) => {
                    let now = Instant::now();
                    if let Ok((n, source)) = self.socket.recv_from(&mut buf) {
                        let packet = Receive {
                            proto: Protocol::Udp,
                            source,
                            destination: self.socket.local_addr().unwrap(),
                            contents: buf[..n].try_into().unwrap(),
                        };
                        self.rtc.handle_input(Input::Receive(now, packet)).unwrap();
                    } else if t <= now {
                        self.rtc.handle_input(Input::Timeout(now)).unwrap();
                    } else {
                        break;
                    }
                }
                Output::Transmit(tx) => {
                    self.socket.send_to(&tx.contents, tx.destination).unwrap();
                }
                Output::Event(Event::MediaData(d)) => {
                    if d.mid == self.mids[0] && d.is_keyframe() {
                        assert_eq!(d.params.spec().codec, self.codec);
                        self.video = true;
                    } else if d.mid == self.mids[1] && d.data.as_ref() == [0xf8, 0xff, 0xfe] {
                        self.audio = true;
                    }
                }
                _ => {}
            }
        }
    }

    fn publish(&mut self, seq: u64) {
        for (i, mid) in self.mids.iter().enumerate() {
            let w = self.rtc.writer(*mid).unwrap();
            let (codec, time, bytes) = if i == 1 {
                (
                    Codec::Opus,
                    MediaTime::from_90khz(seq * 1800),
                    vec![0xf8, 0xff, 0xfe],
                )
            } else {
                // Packetizer fixtures only. Browser tests cover actual decoding.
                let bytes = match self.codec {
                    Codec::H264 => vec![0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21, 0xa0],
                    Codec::H265 => vec![0, 0, 0, 1, 0x26, 1, 0xac, 0x42, 0x80],
                    Codec::Av1 => vec![0x0a, 2, 0x11, 0x12, 0x32, 2, 0x23, 0x24],
                    _ => unreachable!(),
                };
                (self.codec, MediaTime::from_90khz(seq * 1800), bytes)
            };
            let pt = w
                .payload_params()
                .find(|p| p.spec().codec == codec)
                .unwrap()
                .pt();
            w.write(pt, Instant::now(), time, bytes).unwrap();
        }
    }
}

#[test]
fn room_member_receives_audio_and_video_through_the_room_relay() {
    relay_codec(Codec::H264);
}

#[test]
fn room_relay_forwards_h265_keyframes_and_opus() {
    relay_codec(Codec::H265);
}

#[test]
fn room_relay_forwards_av1_keyframes_and_opus() {
    relay_codec(Codec::Av1);
}

fn relay_codec(codec: Codec) {
    let mut runtime = enabled();
    login(&mut runtime, "viewer", "one");
    let mut publisher = Endpoint::negotiate(&mut runtime, "owner", true, codec);
    let mut viewer = Endpoint::negotiate(&mut runtime, "viewer", false, codec);
    let start = Instant::now();
    let mut next = start;
    let mut seq = 1;
    while !(viewer.audio && viewer.video) {
        publisher.pump();
        viewer.pump();
        if publisher.rtc.is_connected() && viewer.rtc.is_connected() && Instant::now() >= next {
            publisher.publish(seq);
            seq += 1;
            next = Instant::now() + Duration::from_millis(20);
        }
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "connected={}/{} audio={} video={}",
            publisher.rtc.is_connected(),
            viewer.rtc.is_connected(),
            viewer.audio,
            viewer.video
        );
        thread::sleep(Duration::from_millis(2));
    }
    request(&mut runtime, "viewer", json!({"op":"leave","id":1}));
    assert!(request(&mut runtime, "viewer", json!({"op":"poll"}))["role"].is_null());
    request(&mut runtime, "owner", json!({"op":"leave","id":1}));
    assert!(runtime.casting.unwrap().rooms.is_empty());
}

#[test]
fn accepted_offer_pauses_the_current_clock_and_preserves_selection_until_explicit_resume() {
    for paused in [true, false] {
        let mut r = enabled();
        login(&mut r, "viewer", "one");
        login(&mut r, "outsider", "two");
        r.set_time_now_override_seconds(Some(100.0));
        let list = r.room_playlists.entry("one".into()).or_default();
        list.files = vec!["A".into(), "B".into()];
        list.index = Some(1);
        list.epoch = 7;
        let before = list.clone();
        let clock = r.room_playback_state_mut("one");
        clock.updated_at_seconds = 95.0;
        clock.position = 41.0;
        clock.paused = paused;
        let expected = if paused { 41.0 } else { 46.0 };
        let _publisher = Endpoint::negotiate(&mut r, "owner", true, Codec::H264);
        assert!(r.room_playback_state("one").paused);
        assert_eq!(r.room_playback_state("one").position, expected);
        assert!(r.room_playlists["one"] == before);
        assert_eq!(
            request(&mut r, "viewer", json!({"op":"status"}))["presenter"],
            "owner"
        );
        assert!(request(&mut r, "outsider", json!({"op":"status"}))["presenter"].is_null());
        r.set_time_now_override_seconds(Some(112.0));
        request(&mut r, "owner", json!({"op":"leave","id":1}));
        assert!(r.room_playlists["one"] == before);
        assert_eq!(r.room_playback_state_at("one", 112.0).position, expected);
        assert!(r.room_playback_state("one").paused);
    }
}
