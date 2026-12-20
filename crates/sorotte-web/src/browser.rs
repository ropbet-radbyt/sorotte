//! Convert browser events into desktop session commands and project the
//! accepted session state back to the UI. Never echo a raw peer frame.
#[path = "commands.rs"]
mod commands;
#[cfg(test)]
#[path = "browser_tests.rs"]
mod tests;
use crate::matching::{self, Media, Target};
use serde::Deserialize;
use serde_json::{Value, json};
use sorotte_client_core::{
    ClientRuntime, ClientSession, DesyncCorrectionConfig, DirectPlayback,
    PlaybackBarrierStartConfig, QueuedRuntimeControl, SYNCPLAY_COMPAT_VERSION,
    SYNCPLAY_WIRE_VERSION, YoutubeVideo,
};
use sorotte_protocol::{
    HelloPayload, ProtocolMessage as Message, decode_message_line_items,
    is_sorotte_plex_playlist_uri, syncplay_playlist_file_name,
};
use std::cell::RefCell;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Request {
    Join {
        name: String,
        room: String,
        #[serde(default)]
        reconnect: bool,
        #[serde(default)]
        remote: bool,
    },
    Receive {
        line: String,
        now: f64,
    },
    Publish {
        file: Option<Media>,
    },
    BindFile {
        hosts: Vec<String>,
    },
    SameFileHost {
        reconnect: bool,
    },
    Ready,
    InlinePassword {
        room: String,
    },
    BeginSwitch {
        room: String,
    },
    SwitchRoom {
        room: String,
    },
    UserReady {
        name: String,
        ready: bool,
    },
    InitialReady,
    UndoSeek {
        now: Option<f64>,
    },
    Ended {
        position: f64,
        now: f64,
    },
    Shuffle {
        all: bool,
    },
    Import {
        text: String,
        m3u: bool,
        next: bool,
    },
    Defaults,
    Timeline {
        key: String,
        state: sorotte_plex::PlexTimelineState,
        time: f64,
        duration: f64,
        now: f64,
        previous: Option<sorotte_plex::PlexTimelineReceipt>,
    },
    Control {
        password: String,
    },
    Retry {
        attempt: u32,
    },
    Poll {
        now: f64,
    },
    Configure {
        rewind: bool,
        forward: bool,
        slow: bool,
        threshold: f64,
        rewind_at: Option<f64>,
        forward_at: Option<f64>,
        start: Option<sorotte_protocol::PlaybackBarrierPolicy>,
        buffering: sorotte_protocol::RoomBufferingPolicy,
        #[serde(flatten)]
        options: Options,
    },
    Attach {
        key: Option<String>,
        file: Media,
        streaming: bool,
        youtube: bool,
        initiate: bool,
        now: f64,
    },
    Detach,
    Delete {
        index: i64,
    },
    Move {
        index: usize,
        to: usize,
    },
    Undo,
    Clear,
    Command {
        #[serde(default)]
        editing: bool,
        text: String,
        now: f64,
    },
    SeekDecision {
        choice: String,
        now: f64,
    },
    Chat {
        text: String,
    },
    List,
    Transport {
        now: Option<f64>,
        paused: Option<bool>,
        position: f64,
        seek: bool,
        #[serde(default)]
        relative: bool,
        #[serde(default, rename = "roomTime")]
        room_time: bool,
        ended: Option<f64>,
    },
    AddYoutube {
        url: String,
    },
    Append {
        files: Vec<Media>,
    },
    Select {
        index: i64,
    },
    Target {
        item: Option<matching::Entry>,
        peers: Vec<Media>,
    },
    Local {
        target: Target,
        files: Vec<matching::Local>,
    },
    Source {
        scanning: bool,
        local: bool,
        plex: bool,
    },
    Parts {
        target: Target,
        parts: Vec<matching::Part>,
        mode: matching::Search,
    },
    Sections {
        types: Vec<String>,
    },
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Options {
    quorum: Option<u32>,
    timeout: Option<f64>,
    timeout_action: Option<sorotte_protocol::PlaybackBarrierTimeoutAction>,
    max_pause: Option<f64>,
    loop_list: bool,
    loop_one: bool,
    name_privacy: String,
    size_privacy: String,
    offset: f64,
    min_users: Option<usize>,
    countdown: Option<f64>,
    same_names: bool,
    recovery: String,
}

pub(crate) struct Browser {
    options: Options,
    pub(crate) recovery: Option<sorotte_client_core::RecoveryPolicy>,
    pub runtime: ClientRuntime<DirectPlayback, QueuedRuntimeControl>,
    pub viewer: crate::Viewer,
    controller_destination: Option<String>,
    switching_to: Option<String>,
    switch_clock: Option<Message>,
    // The user's private copy can survive the socket, unlike the roster.
    bound_hosts: Vec<(String, sorotte_protocol::file_privacy::FileEvidence)>,
    forward_delay: f64,
    last_heartbeat: f64,
}

impl Default for Browser {
    fn default() -> Self {
        Self {
            options: Options::default(),
            recovery: None,
            runtime: ClientRuntime::new(
                ClientSession::default(),
                DirectPlayback::default(),
                QueuedRuntimeControl::default(),
            ),
            viewer: crate::Viewer::default(),
            controller_destination: None,
            switching_to: None,
            switch_clock: None,
            bound_hosts: Vec::new(),
            forward_delay: 0.0,
            last_heartbeat: 0.0,
        }
    }
}

thread_local! {
    pub(crate) static BROWSER: RefCell<Browser> = RefCell::default();
    static BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

// The host fills one bounded allocation then reads the serialized result.
// Neither side may retain a view across calls that can grow Wasm memory.
#[unsafe(no_mangle)]
pub extern "C" fn request_buffer(len: usize) -> *mut u8 {
    if len > 8 * 1024 * 1024 {
        return std::ptr::null_mut();
    }
    BUFFER.with_borrow_mut(|bytes| {
        bytes.resize(len, 0);
        bytes.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn process_request() -> usize {
    BUFFER.with_borrow_mut(|bytes| {
        let Ok(request) = serde_json::from_slice::<Request>(bytes) else {
            return 0;
        };
        let Some(reply) = BROWSER.with_borrow_mut(|app| app.run(request)) else {
            return 0;
        };
        bytes.clear();
        if serde_json::to_writer(&mut *bytes, &reply).is_err() {
            return 0;
        }
        bytes.len()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn response_buffer() -> *const u8 {
    BUFFER.with_borrow(|bytes| bytes.as_ptr())
}

/// Project the accepted session clock while a browser loads or seeks.
#[unsafe(no_mangle)]
pub extern "C" fn room_position(now: f64) -> f64 {
    BROWSER.with_borrow(|app| {
        app.runtime
            .player_position_for_room(app.canonical_position(now))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn canonical_position(now: f64) -> f64 {
    BROWSER.with_borrow(|app| app.canonical_position(now))
}

impl Browser {
    fn canonical_position(&self, now: f64) -> f64 {
        self.runtime
            .session()
            .current_room_playstate_at(now)
            .and_then(|state| state.position)
            .map_or(0., |position| position + self.forward_delay)
    }

    fn run(&mut self, request: Request) -> Option<Value> {
        let session = self.runtime.session();
        Some(match request {
            Request::Join {
                name,
                room,
                reconnect,
                remote,
            } => {
                let mut features = ClientSession::room_features("Web", true, !remote);
                features.insert("sorottePlexPlaylistUris".into(), Value::Bool(true));
                let features = Value::Object(features);
                let mut hello = HelloPayload::new(&name, &room, SYNCPLAY_WIRE_VERSION)
                    .with_realversion(SYNCPLAY_COMPAT_VERSION)
                    .with_features(features);
                if reconnect
                    && session.username() == Some(name.as_str())
                    && session.room() == Some(room.as_str())
                {
                    hello.set_readiness_reconnect_token(
                        session.readiness_reconnect_token_for_room(&room),
                    );
                } else {
                    *self = Self::default();
                    self.runtime.begin_protocol_connection_generation();
                    self.runtime
                        .session_mut()
                        .initialize_local_identity(name, room);
                }
                self.runtime.session_mut().mark_awaiting_hello();
                json!(Message::hello(hello))
            }
            Request::Retry { attempt } => {
                self.runtime.run_reconnect_retry(attempt).ok()?;
                let delay = self.runtime.drain_reconnect_requests().first().copied();
                // Preserve the desktop session's pending readiness intent and
                // reconnect token. A new socket owns a fresh command ledger.
                let previous = std::mem::take(self);
                self.bound_hosts = previous.bound_hosts;
                let (session, _, _) = previous.runtime.into_parts();
                self.runtime = ClientRuntime::new(
                    session,
                    DirectPlayback::default(),
                    QueuedRuntimeControl::default(),
                );
                self.runtime.begin_protocol_connection_generation();
                json!(delay.map(|d| d.clamp(0.5, 10.)))
            }
            Request::Defaults => {
                let sync = DesyncCorrectionConfig::default();
                let start = PlaybackBarrierStartConfig::default();
                let buffer = sorotte_client_core::PlaybackBarrierRoomBufferingConfig::default();
                let autoplay = sorotte_client_core::ReadinessAutoplayConfig::default();
                let behavior = sorotte_client_core::SessionBehaviorConfig::default();
                json!({"loopList":behavior.loop_at_end_of_playlist, "loopOne":behavior.loop_single_files,
                    "sameNames":autoplay.autoplay_require_same_filenames, "quorum": start.quorum_percent, "timeout": start.timeout_seconds, "timeoutAction": start.timeout_action,
                    "maxPause": buffer.maximum_pause_seconds, "countdown":autoplay.autoplay_delay_seconds,
                    "rewind":sync.rewind_on_desync, "slow":sync.slow_on_desync, "forward":sync.fastforward_on_desync,
                    "threshold":sync.slowdown_threshold_seconds,"rewindAt":sync.rewind_threshold_seconds, "forwardAt":sync.fastforward_threshold_seconds})
            }
            Request::Configure {
                rewind,
                forward,
                slow,
                threshold,
                rewind_at,
                forward_at,
                start,
                buffering,
                options,
            } => {
                use sorotte_client_core::RecoveryPolicy;
                self.recovery = match options.recovery.as_str() {
                    "preserve" => Some(RecoveryPolicy::PreserveContent),
                    "closest" => Some(RecoveryPolicy::StayClosest),
                    "balanced" => Some(RecoveryPolicy::Balanced),
                    _ => None,
                };
                self.runtime
                    .set_direct_offset(options.offset.clamp(-600., 600.));
                {
                    let mut session = self.runtime.session_mut();
                    session.set_behavior_config(sorotte_client_core::SessionBehaviorConfig {
                        loop_at_end_of_playlist: options.loop_list,
                        loop_single_files: options.loop_one,
                        ..Default::default()
                    });
                    session.set_readiness_autoplay_config(
                        sorotte_client_core::ReadinessAutoplayConfig {
                            auto_play_threshold: options.min_users.filter(|n| *n > 0),
                            autoplay_require_same_filenames: options.same_names,
                            autoplay_delay_seconds: options
                                .countdown
                                .unwrap_or_default()
                                .clamp(1., 60.),
                            ..Default::default()
                        },
                    );
                    session.set_autoplay_enabled(options.min_users.is_some_and(|n| n > 0));
                }
                self.runtime
                    .session_mut()
                    .set_desync_config(DesyncCorrectionConfig {
                        rewind_on_desync: rewind,
                        fastforward_on_desync: forward,
                        slow_on_desync: slow,
                        slowdown_threshold_seconds: threshold.clamp(0.2, 5.),
                        rewind_threshold_seconds: rewind_at
                            .unwrap_or(DesyncCorrectionConfig::default().rewind_threshold_seconds)
                            .clamp(0.5, 60.),
                        fastforward_threshold_seconds: forward_at
                            .unwrap_or(
                                DesyncCorrectionConfig::default().fastforward_threshold_seconds,
                            )
                            .clamp(0.5, 60.),
                        ..Default::default()
                    });
                self.runtime
                    .set_playback_barrier_start_config(PlaybackBarrierStartConfig {
                        policy: start,
                        quorum_percent: options
                            .quorum
                            .unwrap_or(PlaybackBarrierStartConfig::default().quorum_percent),
                        timeout_seconds: options.timeout.unwrap_or_default(),
                        timeout_action: options.timeout_action.unwrap_or_default(),
                    });
                self.runtime.set_playback_barrier_room_buffering_config(
                    sorotte_client_core::PlaybackBarrierRoomBufferingConfig {
                        policy: buffering,
                        quorum_percent: options.quorum.unwrap_or(
                            sorotte_client_core::PlaybackBarrierRoomBufferingConfig::default()
                                .quorum_percent,
                        ),
                        maximum_pause_seconds: options.max_pause.unwrap_or_default(),
                        ..Default::default()
                    },
                );
                self.options = options;
                json!(true)
            }
            Request::Attach {
                key,
                file,
                streaming,
                youtube,
                initiate,
                now,
            } => {
                self.attach(
                    file,
                    streaming,
                    youtube,
                    !session
                        .server_capabilities()
                        .is_some_and(|caps| caps.playlist_start)
                        && initiate,
                    now,
                );
                if let Some((_, file)) = &mut self.viewer.binding {
                    file.path = key;
                }
                json!(self.runtime.drain_direct_messages())
            }
            Request::Detach => {
                self.viewer = crate::Viewer::default();
                let _ = self.runtime.retire_playback_media();
                json!(self.runtime.drain_direct_messages())
            }
            Request::Poll { now } => {
                let mut autoplay = Vec::new();
                if now - self.last_heartbeat >= sorotte_client_core::AUTOPLAY_TICK_INTERVAL_SECONDS
                {
                    if self.viewer.attached {
                        autoplay = self.runtime.direct_autoplay_tick(now);
                    }
                    self.last_heartbeat = now;
                    self.runtime.run_participant_status_heartbeat(now);
                }
                let _ = self.runtime.run_pending_playback_barrier_retry_at(now);
                let mut replies = self.runtime.drain_direct_messages();
                replies.extend(autoplay);
                let session = self.runtime.session();
                let mut people = serde_json::Map::new();
                for name in session.usernames_in_room(session.room()?) {
                    let status = session.user_participant_status_at(&name, now);
                    let phase = status
                        .as_ref()
                        .filter(|s| {
                            s.freshness
                                == sorotte_client_core::ClientParticipantStatusFreshness::Fresh
                        })
                        .and_then(|s| s.status.phase);
                    let ready = session
                        .displayed_user_readiness_intent(&name)
                        .map(|intent| intent == sorotte_protocol::UserReadinessIntent::Ready);
                    people.insert(name, json!({"phase":phase, "ready":ready}));
                }
                let status = self.runtime.playback_coordination_snapshot();
                let seek = status.seek_preparation.map(|s|json!({"wait":s.can_keep_waiting,"join":s.can_join_nearest_buffered,"cancel":s.can_cancel_and_remain,"target":s.requested_target_seconds}));
                json!({
                    "seek":seek,
                    "reply":replies,
                    "people":people,
                    "countdown":session.autoplay_timer_is_running().then(||session.autoplay_time_left_seconds().ceil()),
                    "gate":self.runtime.player().barrier_phase(session)
                })
            }
            Request::BindFile { hosts } => {
                self.bound_hosts.clear();
                for name in hosts {
                    if let Some(evidence) = session.file_host(&name) {
                        self.bound_hosts.push((name, evidence.clone()));
                    }
                }
                json!(self.bound_hosts.len())
            }
            Request::SameFileHost { reconnect } => {
                let local = session.file_host(session.username()?);
                if reconnect {
                    // A disconnected decoder cannot vouch for continuity.
                    let mut found = false;
                    for (name, before) in &self.bound_hosts {
                        if let Some(current) = session.file_host(name) {
                            if before.conflicts(current) {
                                return Some(json!(false));
                            }
                            found |= before.confirms(current);
                        }
                    }
                    return Some(json!(found));
                }
                // Direct host switches already retired this binding on receipt.
                // A continuously published local copy may bridge a handoff.
                let mut hosts = Vec::new();
                for name in session.usernames_in_room(session.room()?) {
                    if Some(name.as_str()) != session.username()
                        && let Some(current) = session.file_host(&name)
                        && (local.is_some_and(|ours| ours.confirms(current))
                            || self.bound_hosts.iter().any(|(peer, old)| {
                                old.confirms(current) || (*peer == name && !old.conflicts(current))
                            }))
                    {
                        hosts.push((name, current.clone()));
                    }
                }
                let same = local.is_some() || !hosts.is_empty();
                self.bound_hosts = hosts;
                json!(same)
            }
            Request::InlinePassword { room } => {
                json!(ClientSession::room_has_inline_password(&room))
            }
            Request::BeginSwitch { room } => {
                // Retire the old player and its outstanding control receipts
                // before the wire can address a different membership.
                self.bound_hosts.clear();
                self.switching_to = Some(room);
                self.switch_clock = None;
                self.viewer = crate::Viewer::default();
                self.runtime.retire_direct_player();
                json!(true)
            }
            Request::SwitchRoom { room } => {
                self.runtime.run_set_room(room).ok()?;
                json!(self.runtime.drain_direct_messages())
            }
            Request::UserReady { name, ready } => {
                self.runtime
                    .run_set_ready_for_user(name, ready, true)
                    .ok()?;
                json!(self.runtime.drain_direct_messages())
            }
            Request::InitialReady => {
                self.runtime.run_initial_readiness_intent(true).ok()?;
                json!(self.runtime.drain_direct_messages())
            }
            Request::UndoSeek { now } => match self
                .runtime
                .direct_undo_seek(self.canonical_position(now.unwrap_or(self.viewer.now)))
            {
                Some(messages) if messages.is_empty() => json!({"queued": true}),
                Some(messages) => json!(messages),
                None => json!({"error":"There is no seek to undo."}),
            },
            Request::Ended { position, now } => {
                let Some((generation, file)) = self.viewer.binding.as_ref() else {
                    return Some(json!([]));
                };
                let terminal = session.selection_end_position(position);
                if self.viewer.completed_at.is_some()
                    || *generation != session.playlist_playback_reset_generation()
                    || self.canonical_position(now) < terminal
                    || session.local_can_control() != Some(true)
                    || session.current_room_playstate().and_then(|s| s.paused) != Some(false)
                {
                    return Some(json!([]));
                }
                // Give the player that installed this selection's start
                // policy two polling intervals to advance first. Others
                // still take over if it disconnected or cannot advance.
                let elapsed = now - *self.viewer.ended_at.get_or_insert(now);
                if !self.viewer.initiated
                    && session
                        .current_room_playlist()
                        .is_some_and(|p| p.set_by.is_some())
                    && elapsed < 0.4
                {
                    return Some(json!([]));
                }
                let revision = session.current_room_transport_revision();
                if session
                    .current_room_playlist()
                    .is_none_or(|p| p.files.is_empty())
                {
                    let scoped = session
                        .server_capabilities()
                        .is_some_and(|caps| caps.file_completion);
                    let messages = self.runtime.request_direct_file_completion(terminal);
                    if !scoped && !messages.is_empty() {
                        self.viewer.completed_at = Some(terminal);
                        self.viewer.completion_revision = revision;
                    }
                    return Some(json!(messages));
                }
                let receipts = session
                    .server_capabilities()
                    .is_some_and(|caps| caps.playlist_completion);
                self.runtime
                    .observe_external_player_end_of_file(file.clone(), Some(terminal), now)
                    .ok()?;
                if !self
                    .runtime
                    .request_direct_advance_after_completion()
                    .unwrap_or(false)
                {
                    return Some(json!([]));
                }
                let messages = self.runtime.drain_direct_messages();
                self.viewer.completed_at = Some(terminal);
                // Advances and terminal pauses share one conditional receipt.
                self.viewer.completion_revision = revision.filter(|_| receipts);
                json!(messages)
            }
            Request::Shuffle { all } => json!(self.runtime.direct_shuffle(all)),
            Request::Import { text, m3u, next } => {
                let Some(lines) = sorotte_client_core::playlist_import_lines(&text, m3u, m3u)
                else {
                    return Some(json!({"error":"Streaming manifests cannot be imported."}));
                };
                let mut keys = Vec::new();
                for line in lines {
                    if let Some(video) = YoutubeVideo::from_playlist_url(&line) {
                        keys.push(video.watch_url());
                    } else if line.contains("://") || line.starts_with("//") {
                        return Some(
                            json!({"error":"Use file names or single YouTube links. Other URLs are unsupported."}),
                        );
                    } else {
                        let name = matching::basename(&line);
                        if !name.is_empty() {
                            keys.push(name.to_owned());
                        }
                    }
                }
                self.add_items(keys, next)
            }
            Request::Delete { index } => json!(self.runtime.direct_delete(index)),
            Request::Move { index, to } => {
                let mut files = session.current_room_playlist()?.files.clone();
                if index >= files.len() || to >= files.len() {
                    return Some(json!([]));
                }
                let item = files.remove(index);
                files.insert(to, item);
                json!(self.runtime.direct_playlist_edit(files))
            }
            Request::Undo => json!(self.runtime.direct_undo()),
            Request::Clear => json!(self.runtime.direct_playlist_edit(Vec::new())),
            Request::Receive { line, now } => {
                let mut events = Vec::new();
                for item in decode_message_line_items(&line).ok()? {
                    let frame = item.message.ok()?;
                    if let Some(destination) = &self.switching_to {
                        // Sorotte sends a forced clock just before the local
                        // room echo. Apply it in the new membership, where
                        // transport revisions have their own sequence.
                        match &frame {
                            Message::State(msg) if msg.state.playstate.is_some() => {
                                self.switch_clock = Some(frame);
                                continue;
                            }
                            Message::Set(msg)
                                if msg
                                    .set
                                    .room
                                    .as_ref()
                                    .or_else(|| {
                                        let name = self.runtime.session().username()?;
                                        let user = msg.set.user.as_ref()?.get(name)?;
                                        user.room.as_ref()
                                    })
                                    .is_some_and(|room| room.name == *destination) => {}
                            Message::Error(_) => {
                                events.push(json!(frame));
                                continue;
                            }
                            _ => continue,
                        }
                        let mut echo = self.receive(frame, now)?;
                        self.switching_to = None;
                        echo["membership"] = json!(true);
                        events.push(echo);
                        if let Some(clock) = self.switch_clock.take() {
                            events.push(self.receive(clock, now)?);
                        }
                    } else {
                        events.push(self.receive(frame, now)?);
                    }
                }
                Value::Array(events)
            }
            Request::Timeline {
                key,
                state,
                time,
                duration,
                now,
                previous,
            } => {
                let time_millis = sorotte_plex::seconds_to_millis(time)?;
                let report = sorotte_plex::PlexTimelineReport {
                    rating_key: key,
                    state,
                    time_millis,
                    duration_millis: sorotte_plex::seconds_to_millis(duration),
                };
                let now = std::time::Duration::try_from_secs_f64(now).ok()?;
                let Some(receipt) = report.pending_receipt(previous.as_ref(), now) else {
                    return Some(Value::Null);
                };
                json!({"query":report.query(), "previous":receipt, "retryMs":report.retry_interval().as_millis() as u64})
            }
            Request::Control { password } => {
                let room = session.room()?.to_owned();
                if !ClientSession::is_controlled_room_name(&room) {
                    let limit = session.controlled_room_base_limit();
                    if room.chars().count() > limit {
                        return Some(
                            json!({"error":format!("Use a room name of {limit} characters or fewer to create a controlled room.")}),
                        );
                    }
                }
                self.runtime
                    .run_request_controller_auth(room, password)
                    .ok()?;
                json!(self.runtime.drain_direct_messages())
            }
            Request::List => {
                json!(
                    session
                        .direct_commands(&session.runtime_actions_for_local_user_list_request())
                        .first()
                )
            }
            Request::Publish { file } => {
                let payload = file.map_or_else(
                    || json!({}),
                    |f| json!({"name": f.name, "size": f.size, "duration": f.duration}),
                );
                use sorotte_client_core::PrivacyMode;
                let privacy = |value: &str| {
                    if value.is_empty() {
                        PrivacyMode::SendRaw
                    } else {
                        PrivacyMode::from_syncplay_name(value).unwrap_or(PrivacyMode::DoNotSend)
                    }
                };
                json!(self.runtime.direct_file_publication_with_privacy(
                    &payload,
                    privacy(&self.options.name_privacy),
                    privacy(&self.options.size_privacy)
                ))
            }
            Request::Ready => {
                self.runtime.run_toggle_ready(true).ok()?;
                json!(self.runtime.drain_direct_messages())
            }
            Request::Command { text, now, editing } => self.command(&text, now, editing)?,
            Request::SeekDecision { choice, now } => {
                let actions = match choice.as_str() {
                    "wait" => self.runtime.keep_waiting_for_external_seek_preparation(now),
                    "join" => self
                        .runtime
                        .join_nearest_buffered_external_seek_preparation(now),
                    "cancel" => self.runtime.cancel_external_seek_preparation(now),
                    _ => return None,
                };
                self.viewer.outbox.extend(actions);
                json!(true)
            }
            Request::Chat { text } => {
                let actions = session.runtime_actions_for_outbound_chat_message(text);
                json!(session.direct_commands(&actions).first())
            }
            Request::Transport {
                now,
                paused,
                position,
                seek,
                relative,
                room_time,
                ended,
            } => {
                let clock = self.canonical_position(now.unwrap_or(self.viewer.now));
                if !seek {
                    return Some(
                        match self.runtime.request_direct_pause(paused, ended, clock) {
                            Some(messages) => json!(messages),
                            None => {
                                json!({"error":"The room is at the end of the video. Use /seek 0 to restart, then press Play."})
                            }
                        },
                    );
                }
                let position = if relative || room_time {
                    let target = if relative {
                        self.runtime.player().seek_anchor(session, clock) + position
                    } else {
                        position
                    };
                    session.room_seek_target(target)
                } else {
                    // Only the physical scrubber is expressed in player time.
                    self.runtime.room_position_for_player(position)
                };
                json!(
                    self.runtime
                        .request_direct_transport(position, true, None, clock)
                )
            }
            Request::Select { index } => {
                let actions = session.runtime_actions_for_local_playlist_index_set(index);
                json!(session.direct_commands(&actions).first())
            }
            Request::AddYoutube { url } => {
                let Some(video) = YoutubeVideo::from_playlist_url(&url) else {
                    return Some(
                        json!({"error": "Paste a link to one YouTube video. Live links and playlist imports are unsupported."}),
                    );
                };
                self.append(vec![video.watch_url()])
            }
            Request::Append { files } => {
                let supports_plex = session
                    .server_capabilities()
                    .is_some_and(|c| c.plex_playlist_uris);
                let keys = files.into_iter().map(|f| f.playlist_key(supports_plex));
                let Some(keys) = Option::<Vec<_>>::from_iter(keys) else {
                    return Some(json!({"error": "This server cannot share that item."}));
                };
                self.append(keys)
            }
            Request::Target { item, peers } => matching::target(item, peers),
            Request::Local { target, files } => matching::local(target, files),
            Request::Parts {
                target,
                parts,
                mode,
            } => matching::parts(target, parts, mode),
            Request::Source {
                scanning,
                local,
                plex,
            } => matching::source(scanning, local, plex),
            Request::Sections { types } => json!(Vec::from_iter(
                types
                    .iter()
                    .map(|t| sorotte_plex::library_section_media_type_filters(t))
            )),
        })
    }

    fn append(&mut self, files: Vec<String>) -> Value {
        self.add_items(files, false)
    }

    fn add_items(&mut self, files: Vec<String>, insert: bool) -> Value {
        let playlist = self.runtime.session().current_room_playlist();
        let mut next = playlist.map_or_else(Vec::new, |p| p.files.clone());
        let added = sorotte_client_core::unique_playlist_additions(&next, files);
        let at = if insert {
            playlist
                .and_then(|p| p.index)
                .and_then(|i| usize::try_from(i).ok())
                .filter(|&i| i < next.len())
                .map_or(next.len(), |i| i + 1)
        } else {
            next.len()
        };
        next.splice(at..at, added.iter().map(|(key, _)| key.clone()));
        if added.is_empty() {
            return json!({"error": "Those videos are already in the room playlist."});
        }
        if !sorotte_protocol::playlist_fits_limits(&next) {
            return json!({"error": "The room playlist is too long. Try adding fewer videos."});
        }
        let messages = self.runtime.direct_playlist_edit(next);
        if messages.is_empty() {
            return json!({"error": "This room does not allow playlist edits."});
        }
        json!({"added": added, "message": messages})
    }

    fn receive(&mut self, frame: Message, now: f64) -> Option<Value> {
        if matches!(frame, Message::Error(_)) {
            return Some(json!(frame));
        }
        let old_room = self.runtime.session().room().map(str::to_owned);
        if let Message::Set(msg) = &frame
            && let Some(created) = &msg.set.new_controlled_room
        {
            let name = created.room_name.as_deref().unwrap_or_default();
            let session = self.runtime.session();
            if !ClientSession::is_controlled_room_name(name)
                || name
                    .rsplit_once(':')
                    .and_then(|(base, _)| base.strip_prefix('+'))
                    != session.room()
                || name.chars().count() > session.room_name_limit()
            {
                return Some(
                    json!({"Error":{"message":"The server returned an invalid controlled room. You have not switched rooms."}}),
                );
            }
            self.controller_destination = Some(name.to_owned());
        }
        let reset = self.runtime.session().playlist_playback_reset_generation();
        let before = self
            .runtime
            .session()
            .current_room_playstate_receipt_sequence();
        // The server broadcasts list and index separately. Keep the
        // retained occurrence attached between the two frames.
        let previous_index = self
            .runtime
            .session()
            .current_room_playlist()
            .and_then(|p| p.index);
        let previous = match &frame {
            Message::Set(msg)
                if msg.set.playlist_change.is_some() && msg.set.playlist_index.is_none() =>
            {
                self.runtime.session().current_room_playlist().cloned()
            }
            _ => None,
        };
        let mut event = json!({});
        // A periodic server refresh can adopt mpv's clock without doSeek.
        // Compare accepted room clocks at the same instant, never the local
        // player's lag. A new target must supersede an old embed recovery.
        let mut previous_position = None;
        if let Message::State(msg) = &frame {
            if self.viewer.youtube {
                previous_position = self
                    .runtime
                    .session()
                    .current_room_playstate_at(now)
                    .filter(|state| state.paused == Some(false))
                    .and_then(|state| state.position);
            }
            if msg.state.playstate.as_ref().is_some_and(|p| {
                p.extra.get(sorotte_protocol::SOROTTE_TRANSPORT_REJECTED)
                    == Some(&Value::Bool(true))
            }) {
                event["transportRejected"] = json!(true);
            }
            let reply = self.runtime.receive_direct_state(msg.state.clone(), now);
            if !reply.is_empty() {
                event["reply"] = json!(reply);
            }
        } else {
            self.runtime
                .session_mut()
                .apply_protocol_message_at(frame.clone(), now)
                .ok()?;
        }
        let session = self.runtime.session();
        if reset != session.playlist_playback_reset_generation()
            && (matches!(&frame, Message::List(_))
                || matches!(&frame, Message::Set(m) if m.set.user.is_some() && m.set.playlist_index.is_none() && m.set.playlist_change.is_none()))
        {
            event["fileChanged"] = json!(true);
        }
        if self.switching_to.is_some()
            || matches!(frame, Message::Hello(_))
            || old_room.as_deref() != session.room()
        {
            if self
                .controller_destination
                .as_deref()
                .is_some_and(|room| Some(room) != session.room())
            {
                return Some(json!({"unsafeRoom":true}));
            }
            event["switched"] = json!(!matches!(frame, Message::Hello(_)));

            let caps = session.server_capabilities()?;
            event["Hello"] = json!({
                "username": session.username(),
                "room": {"name": session.room()},
                "features": {
                    "managedRooms": session.server_managed_rooms_supported(),
                    "maxRoomNameLength": session.room_name_limit(),
                    "setOthers": session.server_set_others_readiness_supported(),
                    "playlistEditIds": caps.playlist_edit_ids,
                    "playlistEcho": caps.playback_barrier_v1 || caps.readiness_v2,
                    "controlled": session.room().is_some_and(ClientSession::is_controlled_room_name),
                    "chat": caps.chat,
                    "sharedPlaylists": caps.shared_playlists,
                    "scopedStarts": caps.playlist_start,
                    "sorottePlexPlaylistUris": caps.plex_playlist_uris,
                    "readiness": session.server_readiness_supported(),
                    "maxChatMessageLength": session.chat_config().max_chat_message_length,
                }
            });
        }
        match frame {
            Message::Set(msg) => {
                let set = msg.set;
                if let Some(auth) = &set.controller_auth
                    && auth.user.as_deref() == session.username()
                    && auth.room.as_deref() == session.room()
                {
                    self.controller_destination = None;
                    event["authorized"] = json!(auth.success);
                }
                if set.user.is_some() || set.ready.is_some() || set.controller_auth.is_some() {
                    event["refresh"] = json!(true);
                }
                if set.playlist_change.is_some() || set.playlist_index.is_some() {
                    if let Some(change) = &set.playlist_change {
                        event["editId"] =
                            json!(change.extra.get(sorotte_protocol::SOROTTE_PLAYLIST_EDIT_ID));
                        event["editRejected"] = json!(
                            change
                                .extra
                                .get(sorotte_protocol::SOROTTE_PLAYLIST_REJECTED)
                        );
                        event["editSnapshot"] = json!(
                            change.user.is_some() && change.user.as_deref() == session.room()
                        );
                        event["editAck"] = json!(
                            change.user.is_some() && change.user.as_deref() == session.username()
                        );
                    }
                    let list = session.current_room_playlist();
                    let rows =
                        Vec::from_iter(list.into_iter().flat_map(|p| p.files.iter()).map(|key| {
                            if let Some(video) = YoutubeVideo::from_playlist_url(key)
                                && session.playlist_target_switch_allowed(&video.watch_url())
                            {
                                return json!({
                                    "key": key,
                                    "file": video.watch_url(),
                                    "name": format!("YouTube · {}",video.id()),
                                    "youtube": video.id(),
                                });
                            }
                            let file = syncplay_playlist_file_name(key);
                            json!({
                                "key": key,
                                "file": file,
                                "name": matching::basename(&file),
                                "plex": is_sorotte_plex_playlist_uri(key).then_some(key),
                            })
                        }));
                    let index = list.and_then(|p| {
                        if p.files.is_empty() {
                            return None;
                        }
                        if let Some(old) = &previous
                            && let Some(i) = old.index.and_then(|i| usize::try_from(i).ok())
                        {
                            let retained =
                                ClientSession::local_playlist_target_index_from_changed_playlist(
                                    &old.files,
                                    Some(i),
                                    &p.files,
                                );
                            if p.files.get(retained) == old.files.get(i) {
                                return Some(retained as i64);
                            }
                        }
                        p.index
                    });
                    let reset = reset != session.playlist_playback_reset_generation();
                    // Legacy servers lack selection grants. The adapter must
                    // also correlate the echo with a pending local request.
                    let legacy_echo = !session
                        .server_capabilities()
                        .is_some_and(|caps| caps.playlist_start)
                        && set.playlist_index.as_ref().is_some_and(|update| {
                            update.user.is_some()
                                && update.user.as_deref() == session.username()
                                && update.index_value() == index
                                && index.is_some()
                                && (reset || index != previous_index)
                        });
                    // Wait for the matching clock after a rejected end. A
                    // filename cannot distinguish replay or duplicate rows.
                    if self.viewer.completed_at.is_some()
                        && !reset
                        && let Some(retry) = set
                            .playlist_index
                            .as_ref()
                            .and_then(|i| i.extra.get(sorotte_protocol::SOROTTE_COMPLETION_RETRY))
                            .and_then(|v| {
                                serde_json::from_value::<sorotte_protocol::CompletionRetry>(
                                    v.clone(),
                                )
                                .ok()
                            })
                        && self.viewer.completion_revision == Some(retry.previous_revision)
                    {
                        self.viewer.retry_revision = Some(retry.transport_revision);
                    }
                    // A legacy server has no conditional retry receipt.
                    if !reset
                        && self.viewer.completion_revision.is_none()
                        && index == previous_index
                        && let Some((old, new)) = previous.as_ref().zip(list)
                        && new.files.len() > old.files.len()
                        && new.files.starts_with(&old.files)
                    {
                        self.viewer.completed_at = None;
                    }
                    event["indexSnapshot"] = json!(set.playlist_index.is_some());
                    event["listSnapshot"] = json!(set.playlist_change.is_some());
                    event["playlist"] = json!({"items": rows, "index": index, "canUndo": session.can_undo_playlist_change(), "reset":reset, "legacyEcho":legacy_echo});
                }
            }
            Message::List(_) => {
                event["rooms"] = Value::from_iter(session.room_names().into_iter().map(|name| {
                    json!({"name": name, "count": session.usernames_in_room(&name).len(),
                           "controlled": ClientSession::is_controlled_room_name(&name)})
                }));
                event["canControl"] = json!(session.local_can_control());
                let mut users = serde_json::Map::new();
                for name in session.usernames_in_room(session.room()?) {
                    let file = (session.user_has_file(&name) == Some(true)).then(|| {
                        json!({
                            "name": session.user_file_name(&name).unwrap_or_default(),
                            "size": session.user_file_size(&name).and_then(|s| s.as_u64()),
                            "duration": session.user_file_duration(&name),
                        })
                    });
                    users.insert(
                        name.clone(),
                        json!({"isReady": session.user_ready(&name), "file": file, "controller":session.user_controller(&name)}),
                    );
                }
                event["users"] = Value::Object(users);
                event["duration"] = json!(session.current_room_media_duration());
            }
            Message::Chat(msg) => {
                event = json!(Message::Chat(msg));
                let _ = self.runtime.run_chat_notifications_if_needed();
                self.runtime.drain_chat_notifications();
            }
            Message::State(_) => {
                if session.current_room_playstate_receipt_sequence() != before
                    && let Some(p) = session.current_room_playstate()
                    && let (Some(position), Some(paused)) = (p.position, p.paused)
                {
                    let revision = session.current_room_transport_revision();
                    let retry = self
                        .viewer
                        .retry_revision
                        .take()
                        .is_some_and(|r| Some(r) == revision && !paused);
                    // A positive offset can leave the decoder parked at EOF
                    // throughout a rewind. A new room boundary crossing must
                    // still be observed before the next end can be sent.
                    let rewound = self.viewer.completed_at.is_some_and(|end| position < end)
                        && revision
                            .zip(self.viewer.completion_revision)
                            .is_some_and(|(new, old)| new > old);
                    if retry || rewound {
                        self.viewer.completed_at = None;
                        self.viewer.completion_revision = None;
                        if rewound {
                            self.viewer.ended_at = None;
                        }
                    }
                    self.forward_delay = if paused {
                        0.0
                    } else {
                        self.runtime.player().forward_delay_seconds()
                    };
                    let jump = !paused
                        && previous_position.is_some_and(|previous| {
                            (position - previous).abs()
                                >= sorotte_client_core::PlaybackCoordinatorConfig::default()
                                    .hard_seek_threshold_seconds
                        });
                    event["playback"] = json!({
                        "paused": paused,
                        "position": position + self.forward_delay,
                        "doSeek": p.do_seek == Some(true) || jump,
                    });
                }
            }
            _ => {}
        }
        if event.get("Hello").is_some() {
            self.runtime.run_controller_reidentify_if_needed().ok()?;
            event["reidentify"] = json!(self.runtime.drain_direct_messages());
        }
        if self.runtime.session().is_active() {
            let _ = self.runtime.run_reconnect_playlist_restore_if_needed();
            self.runtime.drain_reconnect_notifications();
        }
        let _ = self.runtime.run_controller_auth_notifications_if_needed();
        self.runtime.drain_controller_auth_notifications();
        let _ = self
            .runtime
            .run_controlled_room_creation_notifications_if_needed();
        self.runtime.drain_controlled_room_creation_notifications();
        let _ = self.runtime.run_user_change_notifications_if_needed();
        self.runtime.drain_user_change_notifications();
        Some(event)
    }
}
