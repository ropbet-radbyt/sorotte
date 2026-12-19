//! Convert browser events into desktop session commands and project the
//! accepted session state back to the UI. Never echo a raw peer frame.
use crate::matching::{self, Media, Target};
use serde::Deserialize;
use serde_json::{Value, json};
use sorotte_client_core::{
    ClientSession, DirectPlayback, PrivacyMode, SYNCPLAY_COMPAT_VERSION, SYNCPLAY_WIRE_VERSION,
    YoutubeVideo,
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
    },
    Receive {
        line: String,
        now: f64,
    },
    Publish {
        file: Option<Media>,
    },
    Ready,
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

#[derive(Default)]
pub(crate) struct Browser {
    pub session: ClientSession,
    playback: DirectPlayback,
    forward_delay: f64,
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
        app.session
            .current_room_playstate_at(now)
            .and_then(|state| state.position)
            .map_or(0.0, |position| position + app.forward_delay)
    })
}

impl Browser {
    fn run(&mut self, request: Request) -> Option<Value> {
        let session = &mut self.session;
        Some(match request {
            Request::Join { name, room } => {
                *self = Self::default();
                self.session
                    .initialize_local_identity(name.clone(), room.clone());
                self.session.mark_awaiting_hello();
                json!(Message::hello(
                    HelloPayload::new(name, room, SYNCPLAY_WIRE_VERSION)
                        .with_realversion(SYNCPLAY_COMPAT_VERSION)
                        .with_features(json!({
                            "chat": true,
                            "readiness": true,
                            "sharedPlaylists": true,
                            "uiMode": "Web",
                            "sorottePlexPlaylistUris": true,
                            "sorotteLargeProtocolFramesV1": true,
                        }))
                ))
            }
            Request::Receive { line, now } => {
                let mut events = Vec::new();
                for item in decode_message_line_items(&line).ok()? {
                    let frame = item.message.ok()?;
                    events.push(self.receive(frame, now)?);
                }
                Value::Array(events)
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
                let actions = session.runtime_actions_for_local_file_publish(
                    &payload,
                    PrivacyMode::SendRaw,
                    PrivacyMode::SendRaw,
                );
                json!(session.direct_commands(&actions))
            }
            Request::Ready => {
                let actions = session.runtime_actions_for_local_ready_toggle(true);
                json!(session.direct_commands(&actions).first())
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
                json!(self.playback.request(session, position, seek, change))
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
            .session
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
        let actions = self
            .session
            .runtime_actions_for_local_playlist_replace(next, None);
        json!({"added": added, "message": self.session.direct_commands(&actions).first()})
    }

    fn receive(&mut self, mut frame: Message, now: f64) -> Option<Value> {
        if matches!(frame, Message::Error(_)) {
            return Some(json!(frame));
        }
        // Hello advertises server capabilities, including extensions this
        // guest didn't offer. Do not select a protocol we cannot acknowledge.
        if let Message::Hello(hello) = &mut frame
            && let Some(Value::Object(features)) = &mut hello.hello.features
        {
            for key in [
                sorotte_protocol::SOROTTE_READINESS_V2,
                sorotte_protocol::SOROTTE_PLAYBACK_BARRIER_V1,
                sorotte_protocol::SOROTTE_PARTICIPANT_STATUS_V1,
            ] {
                features.remove(key);
            }
        }
        let before = self.session.current_room_playstate_receipt_sequence();
        if !matches!(frame, Message::State(_)) {
            self.session
                .apply_protocol_message_at(frame.clone(), now)
                .ok()?;
        }
        let session = &mut self.session;
        let mut event = json!({});
        match frame {
            Message::Hello(_) => {
                let caps = session.server_capabilities()?;
                event["Hello"] = json!({
                    "username": session.username(),
                    "room": {"name": session.room()},
                    "features": {
                        "chat": caps.chat,
                        "sharedPlaylists": caps.shared_playlists,
                        "sorottePlexPlaylistUris": caps.plex_playlist_uris,
                        "readiness": caps.readiness,
                        "maxChatMessageLength": session.chat_config().max_chat_message_length,
                    }
                });
            }
            Message::Set(msg) => {
                let set = msg.set;
                if set.user.is_some() || set.ready.is_some() {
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
                    event["playlist"] = json!({"items": rows, "index": list.and_then(|p| p.index)});
                }
            }
            Message::List(_) => {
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
                        json!({"isReady": session.user_ready(&name), "file": file}),
                    );
                }
                event["users"] = Value::Object(users);
            }
            Message::Chat(msg) => {
                event = json!(Message::Chat(msg));
                session.runtime_actions_for_chat_notifications_if_needed();
            }
            Message::State(msg) => {
                let reply = self.playback.receive(session, msg.state, now);
                if !reply.is_empty() {
                    event["reply"] = json!(reply);
                }
                if session.current_room_playstate_receipt_sequence() != before
                    && let Some(p) = session.current_room_playstate()
                    && let (Some(position), Some(paused)) = (p.position, p.paused)
                {
                    self.forward_delay = if paused {
                        0.0
                    } else {
                        self.playback.forward_delay_seconds()
                    };
                    event["playback"] = json!({
                        "paused": paused,
                        "position": position + self.forward_delay,
                        "doSeek": p.do_seek,
                    });
                }
            }
            _ => {}
        }
        session.runtime_actions_for_user_change_notifications_if_needed();
        Some(event)
    }
}
