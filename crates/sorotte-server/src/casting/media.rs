//! UDP and passive TCP on the same port, one independent WebRTC connection per authorized participant.
//! All RTC mutations and pacing stay on this thread. Room revocation does not
//! have to wait for space in the signaling queue.
use super::tcp;
use std::{
    collections::BTreeMap,
    collections::VecDeque,
    io,
    net::SocketAddr,
    net::UdpSocket,
    sync::mpsc,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use str0m::{
    Candidate, Event, Input, Output, Rtc,
    bwe::Bitrate,
    change::SdpOffer,
    media::{KeyframeRequestKind, MediaTime, Mid, Rid},
    net::{Protocol, Receive, TcpType},
};
use str0m::{
    format::{Codec, FormatParams},
    media::Frequency,
};

const HIGH: &str = "h";
const LOW: &str = "l";
// Reserve headroom for Opus and packet overhead above the 3.8 Mbps video budget.
const UPGRADE_RATE: Bitrate = Bitrate::kbps(4200);
const RECOVERY_LOSS: f32 = 0.01;

// A downshift can lose its first keyframe behind the previous layer's
// in-flight packets. Retry after the initial burst and again after the
// retransmission backlog has had time to drain.
// On a low layer the sender can also be application-limited indefinitely.
struct Recovery {
    refresh_at: [Option<Instant>; 2],
    last_probe: Instant,
}

impl Recovery {
    const PROBE_INTERVAL: Duration = Duration::from_millis(2500);

    fn new(now: Instant) -> Self {
        Self {
            refresh_at: [550, 1450].map(|ms| Some(now + Duration::from_millis(ms))),
            last_probe: now,
        }
    }

    fn refresh_due(&mut self, now: Instant) -> bool {
        let mut due = false;
        for deadline in &mut self.refresh_at {
            if deadline.is_some_and(|t| now >= t) {
                *deadline = None;
                due = true;
            }
        }
        due
    }

    fn probe(&mut self, now: Instant, estimate: Bitrate, loss: Option<f32>) -> Option<Bitrate> {
        // A first probe from 360p can reveal some spare capacity without
        // reaching the high layer. Follow up sooner on that healthier path.
        let interval = if estimate >= Bitrate::kbps(1600) {
            Duration::from_millis(1100)
        } else {
            Self::PROBE_INTERVAL
        };
        if now.duration_since(self.last_probe) < interval
            || loss? >= RECOVERY_LOSS
            || estimate <= Bitrate::kbps(550)
            || estimate >= UPGRADE_RATE
        {
            return None;
        }
        self.last_probe = now;
        // Re-arm str0m's startup probes at or below the measured rate.
        // Only fresh feedback can meet the normal promotion threshold.
        Some(estimate.min(Bitrate::kbps(3200)))
    }
}

struct Peer {
    rtc: Rtc,
    split_video: bool,
    full_hd: bool,
    current: Option<Rid>,
    target: Rid,
    last_pli: Instant,
    threshold_since: Option<Instant>,
    recovery: Option<Recovery>,
    protect_audio_until: Option<Instant>,
    state: Arc<State>,
    last: Option<(Instant, u64)>,
    shift: u64,
}

// Carry the previous Opus frame on a lossy downlink. Avoid doubling
// audio traffic when there is little room even for the low video layer.
fn protect_audio(
    until: &mut Option<Instant>,
    now: Instant,
    rate: Bitrate,
    loss: Option<f32>,
) -> bool {
    if rate < Bitrate::kbps(750) {
        *until = None;
    } else if loss.is_some_and(|fraction| fraction >= 0.01) {
        *until = Some(now + Duration::from_secs(3));
    }
    until.is_some_and(|deadline| deadline > now)
}

// Avoid oscillation when a viewer's available bandwidth changes.
fn select_layer(
    target: Rid,
    threshold_since: &mut Option<Instant>,
    rate: Bitrate,
    loss: Option<f32>,
    now: Instant,
) -> Rid {
    if loss.is_some_and(|fraction| fraction > 0.03) {
        *threshold_since = None;
        return LOW.into();
    }
    // Short, lossless dips can coincide with keyframe bursts for other
    // viewers. Wait for sustained pressure before switching this peer.
    let (next, dwell) = if target == Rid::from(HIGH) && rate < Bitrate::kbps(1400) {
        let dwell_ms = if loss == Some(0.0) { 1500 } else { 600 };
        (LOW, Duration::from_millis(dwell_ms))
    } else if target == Rid::from(LOW)
        && rate >= UPGRADE_RATE
        && loss.is_some_and(|fraction| fraction < RECOVERY_LOSS)
    {
        (HIGH, Duration::from_secs(1))
    } else {
        *threshold_since = None;
        return target;
    };
    if now.duration_since(*threshold_since.get_or_insert(now)) >= dwell {
        *threshold_since = None;
        return next.into();
    }
    target
}

#[derive(Debug)]
pub(super) struct State {
    up: AtomicBool,
    created: Instant,
    renewed: AtomicU64,
}
impl State {
    pub(super) fn valid(&self) -> bool {
        self.up.load(Ordering::Acquire)
            && self
                .created
                .elapsed()
                .as_secs()
                .saturating_sub(self.renewed.load(Ordering::Acquire))
                < super::LEASE.as_secs()
    }
}
#[derive(Debug)]
pub(super) struct Link {
    state: Arc<State>,
    reply: tokio::sync::oneshot::Receiver<String>,
}
impl Link {
    pub(super) fn renew(&self) {
        self.state
            .renewed
            .store(self.state.created.elapsed().as_secs(), Ordering::Release);
    }
    pub(super) fn alive(&self) -> bool {
        self.state.valid() && Arc::strong_count(&self.state) > 1
    }
    pub(super) fn answer(&mut self) -> Option<String> {
        self.reply.try_recv().ok()
    }
}
impl Drop for Link {
    fn drop(&mut self) {
        self.state.up.store(false, Ordering::Release);
    }
}

struct Job {
    cast: u64,
    publish: bool,
    full_hd: bool,
    codec: sorotte_protocol::cast::VideoCodec,
    sdp: String,
    state: Arc<State>,
    reply: tokio::sync::oneshot::Sender<String>,
}
#[derive(Debug)]
pub(super) struct Worker(mpsc::SyncSender<Job>);
impl Worker {
    pub(super) fn bind(bind: SocketAddr, advertised: Option<SocketAddr>) -> io::Result<Self> {
        let (socket, tcp) = tcp::Listener::bind_media(bind)?;
        let addr = advertised.unwrap_or(socket.local_addr()?);
        if addr.ip().is_unspecified()
            || addr.port() == 0
            || addr.is_ipv4() != bind.is_ipv4()
            || Candidate::host(addr, "udp").is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "set SOROTTE_CAST_ADVERTISE to a reachable address and UDP port",
            ));
        }
        let (tx, rx) = mpsc::sync_channel(16);
        thread::Builder::new()
            .name("cast-media".into())
            .spawn(move || run(socket, tcp, addr, rx))?;
        Ok(Self(tx))
    }
    pub(super) fn connect(
        &self,
        cast: u64,
        publish: bool,
        full_hd: bool,
        codec: sorotte_protocol::cast::VideoCodec,
        sdp: String,
    ) -> Result<Link, &'static str> {
        let state = Arc::new(State {
            up: AtomicBool::new(true),
            created: Instant::now(),
            renewed: AtomicU64::new(0),
        });
        let (tx, reply) = tokio::sync::oneshot::channel();
        self.0
            .try_send(Job {
                cast,
                publish,
                full_hd,
                codec,
                sdp,
                state: state.clone(),
                reply: tx,
            })
            .map_err(|_| "Casting relay unavailable.")?;
        Ok(Link { state, reply })
    }
}
impl Peer {
    fn live(&self) -> bool {
        self.state.valid()
            && self.rtc.is_alive()
            && (self.rtc.is_connected() || self.state.created.elapsed() < Duration::from_secs(15))
    }
    fn new(job: Job, addr: SocketAddr, tcp: bool) -> Option<Self> {
        if !job.state.valid() {
            return None;
        }
        let sections: Vec<_> = job.sdp.split("\nm=").collect();
        let direction = if job.publish {
            "a=sendonly"
        } else {
            "a=recvonly"
        };
        let split_video = job.publish
            && sections.len() == 4
            && sections[3].starts_with("video ")
            && sections[3].lines().any(|l| l == "a=mid:2");
        if (sections.len() != 3 && !split_video)
            || !sections[1].starts_with("video ")
            || !sections[2].starts_with("audio ")
            || !sections[1].lines().any(|l| l == "a=mid:0")
            || !sections[2].lines().any(|l| l == "a=mid:1")
            || !sections[1..]
                .iter()
                .all(|s| s.lines().any(|l| l == direction))
        {
            return None;
        }
        // ICE-lite only needs the browser's authenticated checks, not remote addresses in SDP.
        let mut sdp = String::with_capacity(job.sdp.len());
        for line in job.sdp.lines() {
            if !line.starts_with("a=candidate:") {
                sdp.push_str(line);
                sdp.push_str("\r\n");
            }
        }
        let offer = SdpOffer::from_sdp_string(&sdp).ok()?;
        use sorotte_protocol::cast::VideoCodec;
        // Relay encoded frames without transcoding. Negotiate only the
        // room codec, even if the browser supplied additional payload types.
        let mut config = Rtc::builder()
            .clear_codecs()
            .enable_h264(job.codec == VideoCodec::H264)
            .enable_h265(job.codec == VideoCodec::H265)
            .enable_av1(job.codec == VideoCodec::Av1)
            .set_ice_lite(true)
            // A missing publisher packet must not hold back 15 subsequent
            // Opus frames for every viewer while the relay waits for reordering.
            .set_reordering_size_audio(2)
            .set_reordering_timeout_audio(Some(Duration::from_millis(40)))
            .set_stats_interval(Some(Duration::from_millis(75)))
            .enable_bwe((!job.publish).then_some(Bitrate::kbps(3000)))
            .enable_opus(!job.publish, !job.publish);
        if job.publish {
            config.codec_config().add_config(
                111.into(),
                None,
                Codec::Opus,
                Frequency::FORTY_EIGHT_KHZ,
                Some(2),
                FormatParams {
                    min_p_time: Some(10),
                    use_inband_fec: Some(true),
                    stereo: Some(true),
                    sprop_stereo: Some(true),
                    ..Default::default()
                },
            );
        }
        let mut rtc = config.build(Instant::now());
        rtc.add_local_candidate(Candidate::host(addr, "udp").ok()?)?;
        if tcp {
            rtc.add_local_candidate(
                Candidate::builder()
                    .tcp()
                    .host(addr)
                    .tcptype(TcpType::Passive)
                    .build()
                    .ok()?,
            )?;
        }
        let answer = rtc.sdp_api().accept_offer(offer).ok()?;
        // str0m can accept an offer while rejecting individual m-lines. Do
        // not pause the playlist or admit a viewer on an audio-only answer.
        if rtc.media(Mid::from("0"))?.disabled()
            || rtc.media(Mid::from("1"))?.disabled()
            || (split_video && rtc.media(Mid::from("2"))?.disabled())
        {
            return None;
        }
        if !job.publish {
            rtc.direct_api().set_red_send(Mid::from("1"), false);
            rtc.bwe()
                .set_bitrate(Bitrate::kbps(100), Bitrate::kbps(13000));
        }

        job.reply.send(answer.to_sdp_string()).ok()?;
        Some(Self {
            rtc,
            split_video,
            full_hd: job.full_hd,
            state: job.state,
            current: None,
            target: HIGH.into(),
            last_pli: Instant::now() - Duration::from_secs(1),
            threshold_since: None,
            recovery: None,
            protect_audio_until: None,
            last: None,
            shift: 0,
        })
    }
}

fn advance(
    peers: &mut [Peer],
    socket: &UdpSocket,
    tcp: &mut Option<tcp::Listener>,
    next: &mut Instant,
) {
    let owner = peers[0].state.clone();
    let vid = Mid::from("0");
    let split = peers[0].split_video;
    let full_hd = peers[0].full_hd;
    let mut queue = VecDeque::new();
    for (id, p) in peers.iter_mut().enumerate().skip(1) {
        if p.current != Some(p.target) && p.last_pli.elapsed() > Duration::from_millis(650) {
            queue.push_back((id, None));
        }
    }

    for _ in 0..512 {
        for (id, p) in peers.iter_mut().enumerate() {
            loop {
                let Ok(out) = p.rtc.poll_output() else {
                    p.rtc.disconnect();
                    break;
                };
                match out {
                    Output::Timeout(t) => {
                        *next = (*next).min(t);
                        break;
                    }
                    Output::Transmit(t) => {
                        if p.live() && owner.valid() {
                            if t.proto == Protocol::Udp {
                                let _ = socket.send_to(&t.contents, t.destination);
                            } else if let Some(tcp) = tcp {
                                tcp.send(t.destination, &t.contents);
                            }
                        }
                    }
                    Output::Event(e) => match e {
                        Event::Connected if id != 0 => queue.push_back((id, None)),
                        Event::KeyframeRequest(_) if id != 0 => queue.push_back((id, None)),
                        Event::MediaData(d) if id == 0 => queue.push_back((id, Some(d))),
                        Event::PeerStats(stats) => {
                            if id > 0
                                && let Some(estimate) = stats.bwe_tx
                            {
                                let now = stats.timestamp;
                                let loss = stats.egress_loss_fraction;
                                let protect =
                                    protect_audio(&mut p.protect_audio_until, now, estimate, loss);
                                p.rtc.direct_api().set_red_send(Mid::from("1"), protect);
                                if full_hd && !p.full_hd {
                                    continue;
                                }
                                let target = select_layer(
                                    p.target,
                                    &mut p.threshold_since,
                                    estimate,
                                    loss,
                                    now,
                                );
                                if target != p.target {
                                    p.target = target;
                                    // Keep low video live during promotion. When dropping
                                    // quality stop queuing high frames immediately. A
                                    // cancelled switch must also restart on a keyframe.
                                    if target == Rid::from(LOW) && p.current != Some(target) {
                                        p.current = None;
                                    }
                                    p.recovery =
                                        (target == Rid::from(LOW)).then(|| Recovery::new(now));
                                    queue.push_back((id, None));
                                } else if let Some(recovery) = &mut p.recovery {
                                    if recovery.refresh_due(now) {
                                        queue.push_back((id, None));
                                    }
                                    if p.current == Some(target)
                                        && let Some(seed) = recovery.probe(now, estimate, loss)
                                    {
                                        p.rtc.bwe().reset(seed);
                                    }
                                }
                            }
                        }
                        _ => {}
                    },
                }
            }
        }
        let Some((id, frame)) = queue.pop_front() else {
            break;
        };
        if let Some(d) = frame {
            let (out_mid, layer) = if split && d.mid == Mid::from("2") {
                (vid, Some(LOW.into()))
            } else if split && d.mid == vid {
                (vid, Some(HIGH.into()))
            } else {
                (d.mid, d.rid)
            };
            for p in peers.iter_mut().skip(1) {
                let mut timestamp = d.time;
                if out_mid == vid {
                    let fallback = p.current.is_none() && layer == Some(LOW.into());
                    if (fallback || layer == Some(p.target))
                        && p.current != layer
                        && d.is_keyframe()
                    {
                        // Resume on a complete keyframe, preserving the viewer's RTP clock.
                        p.current = layer;

                        if let Some((arrival, output)) = p.last {
                            let dt = (d
                                .network_time
                                .saturating_duration_since(arrival)
                                .as_secs_f64()
                                * 90000.) as u64;
                            p.shift = (output + dt.max(1)).wrapping_sub(d.time.numer());
                        }
                    }
                    if p.current.is_none() || layer != p.current {
                        continue;
                    }
                    let out = d.time.numer().wrapping_add(p.shift);
                    p.last = Some((d.network_time, out));
                    timestamp = MediaTime::from_90khz(out);
                }
                let Some(w) = p.rtc.writer(out_mid) else {
                    continue;
                };
                let Some(pt) = w.match_params(d.params) else {
                    continue;
                };
                if w.write(pt, d.network_time, timestamp, d.data.clone())
                    .is_err()
                {
                    p.rtc.disconnect();
                }
            }
        } else {
            if peers[id].last_pli.elapsed() < Duration::from_millis(200) {
                continue;
            }
            let rid = Some(peers[id].target);
            let bootstrap = peers[id].current.is_none() && rid != Some(LOW.into());
            peers[id].last_pli = Instant::now();
            for layer in [bootstrap.then_some(LOW.into()), rid].into_iter().flatten() {
                let mid = if split && layer == Rid::from(LOW) {
                    Mid::from("2")
                } else {
                    vid
                };
                if let Some(mut w) = peers[0].rtc.writer(mid) {
                    let _ = w.request_keyframe((!split).then_some(layer), KeyframeRequestKind::Pli);
                }
            }
        }
    }
}

fn deliver(
    rooms: &mut BTreeMap<u64, Vec<Peer>>,
    proto: Protocol,
    source: SocketAddr,
    destination: SocketAddr,
    packet: &[u8],
    bound: Option<&Weak<State>>,
) -> Option<Weak<State>> {
    let contents = packet.try_into().ok()?;
    let input = Input::Receive(
        Instant::now(),
        Receive {
            proto,
            source,
            destination,
            contents,
        },
    );
    let p = rooms.values_mut().flatten().find(|p| {
        bound.is_none_or(|b| std::ptr::eq(b.as_ptr(), Arc::as_ptr(&p.state)))
            && p.rtc.accepts(&input)
    })?;
    if p.rtc.handle_input(input).is_err() {
        p.rtc.disconnect();
        return None;
    }
    Some(Arc::downgrade(&p.state))
}

fn run(
    socket: UdpSocket,
    mut tcp: Option<tcp::Listener>,
    addr: SocketAddr,
    rx: mpsc::Receiver<Job>,
) {
    let mut rooms = BTreeMap::<u64, Vec<Peer>>::new();
    let mut buf = [0; 4096];
    let mut nonblocking = false;
    loop {
        rooms.retain(|_, peers| {
            if !peers[0].live() {
                return false;
            }
            let mut first = true;
            peers.retain(|p| std::mem::take(&mut first) || p.live());
            true
        });
        match rx.try_recv() {
            Ok(job) => {
                let (cast, publish) = (job.cast, job.publish);
                if let Some(mut p) = Peer::new(job, addr, tcp.is_some()) {
                    if publish {
                        rooms.insert(cast, vec![p]);
                    } else if let Some(peers) = rooms.get_mut(&cast)
                        && peers.len() <= super::MAX_VIEWERS
                    {
                        // The 0.2.29 desktop overlay only has a 720p buffer.
                        if peers[0].full_hd && !p.full_hd {
                            p.target = LOW.into();
                        }
                        peers.push(p);
                    }
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => break,
            _ => {}
        }
        let mut next = Instant::now() + Duration::from_millis(20);
        for peers in rooms.values_mut() {
            advance(peers, &socket, &mut tcp, &mut next);
        }
        // A busy TCP publisher must not starve UDP, and vice versa.
        // Drain one packet per stream per turn, blocking only when idle.
        let received = tcp.as_mut().is_some_and(|listener| {
            listener.poll(&mut next, |source, packet, bound| {
                deliver(&mut rooms, Protocol::Tcp, source, addr, packet, bound)
            })
        });
        let immediate = received || next <= Instant::now();
        if immediate != nonblocking {
            if socket.set_nonblocking(immediate).is_err() {
                return;
            }
            nonblocking = immediate;
        }
        if !immediate
            && socket
                .set_read_timeout(Some(
                    next.saturating_duration_since(Instant::now())
                        .max(Duration::from_millis(1)),
                ))
                .is_err()
        {
            return;
        }
        if let Ok((n, source)) = socket.recv_from(&mut buf)
            && deliver(&mut rooms, Protocol::Udp, source, addr, &buf[..n], None).is_some()
        {
            continue;
        }
        if received {
            continue;
        }
        let now = Instant::now();
        for p in rooms.values_mut().flatten() {
            if p.rtc.handle_input(Input::Timeout(now)).is_err() {
                p.rtc.disconnect()
            }
        }
    }
}
#[test]
fn audio_redundancy_expires_and_yields_to_low_capacity() {
    let start = Instant::now();
    let mut until = None;
    let mut step = |sec, kbps, loss| {
        protect_audio(
            &mut until,
            start + Duration::from_secs(sec),
            Bitrate::kbps(kbps),
            loss,
        )
    };
    assert!(!step(0, 2500, Some(0.0)));
    assert!(step(1, 900, Some(0.06)));
    assert!(step(3, 900, None));
    assert!(!step(4, 900, Some(0.0)));
    assert!(step(5, 900, Some(0.01)));
    assert!(!step(6, 600, Some(0.04)));
    assert!(!step(7, 900, None));
}

#[test]
fn downshift_bounds_keyframe_retries_and_probes_only_a_healthy_low_layer() {
    let t = Instant::now();
    let mut recovery = Recovery::new(t);
    assert!(!recovery.refresh_due(t + Duration::from_millis(549)));
    assert!(recovery.refresh_due(t + Duration::from_millis(550)));
    assert!(!recovery.refresh_due(t + Duration::from_secs(1)));
    assert!(recovery.refresh_due(t + Duration::from_millis(1450)));
    assert!(!recovery.refresh_due(t + Duration::from_secs(3)));
    let mut late = Recovery::new(t);
    assert!(late.refresh_due(t + Duration::from_secs(2)));
    assert!(!late.refresh_due(t + Duration::from_millis(2100)));

    let rate = Bitrate::kbps(900);
    let eligible = t + Recovery::PROBE_INTERVAL;
    assert_eq!(recovery.probe(t, rate, Some(0.0)), None);
    assert_eq!(recovery.probe(eligible, rate, None), None);
    assert_eq!(recovery.probe(eligible, rate, Some(0.01)), None);
    assert_eq!(
        recovery.probe(eligible, Bitrate::kbps(500), Some(0.0)),
        None
    );
    assert_eq!(recovery.probe(eligible, UPGRADE_RATE, Some(0.0)), None);
    assert_eq!(recovery.probe(eligible, rate, Some(0.0)), Some(rate));
    assert_eq!(
        recovery.probe(eligible + Duration::from_secs(1), rate, Some(0.0)),
        None
    );
    assert_eq!(
        recovery.probe(
            eligible + Duration::from_millis(1100),
            Bitrate::kbps(3800),
            Some(0.0)
        ),
        Some(Bitrate::kbps(3200))
    );
}

#[test]
fn recovery_requires_an_uninterrupted_low_loss_window() {
    let t = Instant::now();
    let mut since = None;
    let low = Rid::from(LOW);
    let mut step = |ms, loss| {
        select_layer(
            low,
            &mut since,
            UPGRADE_RATE,
            loss,
            t + Duration::from_millis(ms),
        )
    };
    assert_eq!(step(0, Some(0.0)), low);
    assert_eq!(step(900, Some(0.02)), low);
    assert_eq!(step(1100, Some(0.0)), low);
    assert_eq!(step(1700, None), low);
    assert_eq!(step(2200, Some(0.005)), low);
    assert_eq!(step(3150, Some(0.0)), low);
    assert_eq!(step(3200, Some(0.0)), Rid::from(HIGH));
}

#[test]
fn mild_loss_keeps_the_short_downgrade_delay() {
    let t = Instant::now();
    let mut since = None;
    let high = Rid::from(HIGH);
    let mut step = |ms| {
        select_layer(
            high,
            &mut since,
            Bitrate::kbps(950),
            Some(0.02),
            t + Duration::from_millis(ms),
        )
    };
    assert_eq!(step(0), high);
    assert_eq!(step(599), high);
    assert_eq!(step(600), Rid::from(LOW));
}

#[test]
fn lossless_switches_require_sustained_estimates_in_both_directions() {
    let t = Instant::now();
    let mut h = None;
    let high = Rid::from(HIGH);
    let low = Rid::from(LOW);
    let mut step = |layer, kbps, ms| {
        select_layer(
            layer,
            &mut h,
            Bitrate::kbps(kbps),
            Some(0.0),
            t + Duration::from_millis(ms),
        )
    };
    assert_eq!(step(high, 1140, 0), high);
    assert_eq!(step(high, 1287, 154), high);
    assert_eq!(step(high, 1401, 304), high);
    assert_eq!(step(high, 1300, 610), high);
    assert_eq!(step(high, 1300, 1210), high);
    assert_eq!(step(high, 1300, 2109), high);
    assert_eq!(step(high, 1300, 2110), low);
    assert_eq!(step(low, 4400, 2210), low);
    assert_eq!(step(low, 1800, 2750), low);
    assert_eq!(step(low, 4300, 3150), low);
    assert_eq!(step(low, 4300, 4050), low);
    assert_eq!(step(low, 4300, 4150), high);
    assert_eq!(step(high, 1600, 4400), high);
    assert_eq!(
        select_layer(high, &mut h, Bitrate::kbps(2600), Some(0.08), t),
        low
    );
}
