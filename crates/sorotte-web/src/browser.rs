//! Convert browser events into desktop session commands and project the
//! accepted session state back to the UI. Never echo a raw peer frame.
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
    Ready,
    Timeline {
        key: String,
        state: sorotte_plex::PlexTimelineState,
        time: f64,
        duration: f64,
        now: f64,
        previous: Option<(sorotte_plex::PlexTimelineState, u64, f64)>,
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
    },
    Attach {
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
    Chat {
        text: String,
    },
    List,
    Transport {
        paused: bool,
        position: f64,
        seek: bool,
        #[serde(default)]
        replay: bool,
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

pub(crate) struct Browser {
    pub runtime: ClientRuntime<DirectPlayback, QueuedRuntimeControl>,
    pub viewer: crate::Viewer,
    forward_delay: f64,
    last_heartbeat: f64,
}

impl Default for Browser {
    fn default() -> Self {
        Self {
            runtime: ClientRuntime::new(
                ClientSession::default(),
                DirectPlayback::default(),
                QueuedRuntimeControl::default(),
            ),
            viewer: crate::Viewer::default(),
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
            .session()
            .current_room_playstate_at(now)
            .and_then(|state| state.position)
            .map_or(0.0, |position| position + app.forward_delay)
    })
}

impl Browser {
    fn run(&mut self, request: Request) -> Option<Value> {
        let session = self.runtime.session();
        Some(match request {
            Request::Join {
                name,
                room,
                reconnect,
                remote,
            } => {
                let mut features = json!({
                    "chat": true, "readiness": true, "sharedPlaylists": true,
                    "uiMode": "Web", "sorottePlexPlaylistUris": true,
                    "sorotteLargeProtocolFramesV1": true,
                });
                let offered = features.as_object_mut()?;
                ClientSession::advertise_readiness_v2(offered);
                // A control-only tab has no player to prepare. The server
                // excludes clients without this capability from the barrier.
                if !remote {
                    ClientSession::advertise_playback_barrier_v1(offered);
                }
                ClientSession::advertise_participant_status_v1(offered);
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
                let (session, _, _) = std::mem::take(self).runtime.into_parts();
                self.runtime = ClientRuntime::new(
                    session,
                    DirectPlayback::default(),
                    QueuedRuntimeControl::default(),
                );
                self.runtime.begin_protocol_connection_generation();
                json!(delay.map(|d| d.clamp(0.5, 10.)))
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
            } => {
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
                        ..Default::default()
                    });
                self.runtime.set_playback_barrier_room_buffering_config(
                    sorotte_client_core::PlaybackBarrierRoomBufferingConfig {
                        policy: buffering,
                        ..Default::default()
                    },
                );
                json!(true)
            }
            Request::Attach {
                file,
                streaming,
                youtube,
                initiate,
                now,
            } => {
                self.attach(file, streaming, youtube, initiate, now);
                json!(self.runtime.drain_direct_messages())
            }
            Request::Detach => {
                self.viewer = crate::Viewer::default();
                let _ = self.runtime.retire_playback_media();
                json!(self.runtime.drain_direct_messages())
            }
            Request::Poll { now } => {
                if now - self.last_heartbeat >= 1. {
                    self.last_heartbeat = now;
                    self.runtime.run_participant_status_heartbeat(now);
                }
                let _ = self.runtime.run_pending_playback_barrier_retry_at(now);
                let replies = self.runtime.drain_direct_messages();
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
                json!({"reply":replies,"people":people,"gate":session.playback_barrier_status().map(|s|s.phase)})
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
                    events.push(self.receive(frame, now)?);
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
                // Each browser reporter is scoped to one verified Plex item.
                if let Some((last, at, when)) = previous
                    && !state.should_report(
                        last,
                        false,
                        time_millis.abs_diff(at),
                        std::time::Duration::try_from_secs_f64(now - when).ok(),
                    )
                {
                    return Some(Value::Null);
                }
                let report = sorotte_plex::PlexTimelineReport {
                    rating_key: key,
                    state,
                    time_millis,
                    duration_millis: sorotte_plex::seconds_to_millis(duration),
                };
                json!({"query":report.query(), "previous": [state, time_millis, now]})
            }
            Request::Control { password } => {
                let room = session.room()?.to_owned();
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
                json!(self.runtime.direct_file_publication(&payload))
            }
            Request::Ready => {
                self.runtime.run_toggle_ready(true).ok()?;
                json!(self.runtime.drain_direct_messages())
            }
            Request::Chat { text } => {
                let actions = session.runtime_actions_for_outbound_chat_message(text);
                json!(session.direct_commands(&actions).first())
            }
            Request::Transport {
                paused,
                position,
                seek,
                replay,
            } => {
                let change = if replay {
                    Some(false)
                } else {
                    (!seek).then_some(paused)
                };
                json!(
                    self.runtime
                        .request_direct_transport(position, seek, change)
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
                let Some(keys) = files
                    .into_iter()
                    .map(|f| f.playlist_key(supports_plex))
                    .collect::<Option<Vec<_>>>()
                else {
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
            Request::Sections { types } => json!(
                types
                    .iter()
                    .map(|t| sorotte_plex::library_section_media_type_filters(t))
                    .collect::<Vec<_>>()
            ),
        })
    }

    fn append(&mut self, files: Vec<String>) -> Value {
        let mut next = self
            .runtime
            .session()
            .current_room_playlist()
            .map(|p| p.files.clone())
            .unwrap_or_default();
        let added = sorotte_client_core::unique_playlist_additions(&next, files);
        next.extend(added.iter().map(|(key, _)| key.clone()));
        if added.is_empty() {
            return json!({"error": "Those videos are already in the room playlist."});
        }
        if !sorotte_protocol::playlist_fits_limits(&next) {
            return json!({"error": "The room playlist is too long. Try adding fewer videos."});
        }
        json!({"added": added, "message": self.runtime.direct_playlist_edit(next).first()})
    }

    fn receive(&mut self, frame: Message, now: f64) -> Option<Value> {
        if matches!(frame, Message::Error(_)) {
            return Some(json!(frame));
        }
        let before = self
            .runtime
            .session()
            .current_room_playstate_receipt_sequence();
        // The server broadcasts list and index separately. Keep the
        // retained occurrence attached between the two frames.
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
        match frame {
            Message::Hello(_) => {
                let caps = session.server_capabilities()?;
                event["Hello"] = json!({
                    "username": session.username(),
                    "room": {"name": session.room()},
                    "features": {
                        "managedRooms": session.server_managed_rooms_supported(),
                        "controlled": session.room().is_some_and(ClientSession::is_controlled_room_name),
                        "chat": caps.chat,
                        "sharedPlaylists": caps.shared_playlists,
                        "sorottePlexPlaylistUris": caps.plex_playlist_uris,
                        "readiness": session.server_readiness_supported(),
                        "maxChatMessageLength": session.chat_config().max_chat_message_length,
                    }
                });
            }
            Message::Set(msg) => {
                let set = msg.set;
                if let Some(created) = &set.new_controlled_room {
                    event["createdRoom"] = json!(created.room_name);
                }
                if let Some(auth) = &set.controller_auth
                    && auth.user.as_deref() == session.username()
                    && auth.room.as_deref() == session.room()
                {
                    event["authorized"] = json!(auth.success);
                }
                if set.user.is_some() || set.ready.is_some() || set.controller_auth.is_some() {
                    event["refresh"] = json!(true);
                }
                if set.playlist_change.is_some() || set.playlist_index.is_some() {
                    let list = session.current_room_playlist();
                    let rows = list
                        .into_iter()
                        .flat_map(|p| p.files.iter())
                        .map(|key| {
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
                        })
                        .collect::<Vec<_>>();
                    let index = list.and_then(|p| {
                        if p.files.is_empty() {
                            return None;
                        }
                        if let Some(old) = previous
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
                    event["playlist"] = json!({"items": rows, "index": index});
                }
            }
            Message::List(_) => {
                event["rooms"] = Value::Array(
                    session
                        .room_names()
                        .into_iter()
                        .map(|name| {
                            json!({"name": name, "count": session.usernames_in_room(&name).len(),
                           "controlled": ClientSession::is_controlled_room_name(&name)})
                        })
                        .collect(),
                );
                event["canControl"] = json!(session.local_can_control());
                let mut users = serde_json::Map::new();
                for name in session.usernames_in_room(session.room()?) {
                    let file = session.user_file_name(&name).map(|filename| {
                        json!({
                            "name": filename,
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
