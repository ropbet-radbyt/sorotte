use super::*;
use sorotte_media_match::MediaMatchWireSignature;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ServerFileSize {
    Number(serde_json::Number),
    Text(String),
}

impl ServerFileSize {
    fn to_value(&self) -> Value {
        match self {
            Self::Number(number) => Value::Number(number.clone()),
            Self::Text(text) => Value::String(text.clone()),
        }
    }
}

#[derive(Clone, PartialEq, Default)]
pub(crate) struct ServerSharedFile {
    pub(crate) name: Option<String>,
    pub(crate) duration: Option<f64>,
    pub(crate) size: Option<ServerFileSize>,
    pub(crate) media_match: Option<MediaMatchWireSignature>,
    pub(crate) extra: BTreeMap<String, Value>,
}

impl std::fmt::Debug for ServerSharedFile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ServerSharedFile")
            .field(
                "name",
                &self.name.as_ref().map(|_| sorotte_secret::REDACTED_SECRET),
            )
            .field("duration", &self.duration)
            .field("has_size", &self.size.is_some())
            .field("media_match", &self.media_match)
            .field("extra_fields_count", &self.extra.len())
            .finish()
    }
}

impl ServerSharedFile {
    pub(crate) fn evidence(&self) -> sorotte_protocol::file_privacy::FileEvidence {
        sorotte_protocol::file_privacy::FileEvidence::new(
            self.name.as_deref(),
            self.size.as_ref().map(ServerFileSize::to_value),
            self.duration,
        )
    }

    pub(crate) fn to_wire_value(&self, include_media_match: bool) -> Value {
        let mut fields: serde_json::Map<String, Value> = self.extra.clone().into_iter().collect();
        if let Some(name) = &self.name {
            fields.insert("name".to_owned(), Value::String(name.clone()));
        }
        if let Some(duration) = self.duration {
            fields.insert("duration".to_owned(), Value::from(duration));
        }
        if let Some(size) = &self.size {
            fields.insert("size".to_owned(), size.to_value());
        }
        if include_media_match
            && let Some(signature) = &self.media_match
            && let Ok(value) = serde_json::to_value(signature)
        {
            fields.insert("mediaMatch".to_owned(), value);
        }
        Value::Object(fields)
    }

    fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.duration.is_none()
            && self.size.is_none()
            && self.media_match.is_none()
            && self.extra.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerClientCapabilities {
    pub shared_playlists: bool,
    pub chat: bool,
    pub feature_list: bool,
    pub readiness: bool,
    pub managed_rooms: bool,
    pub persistent_rooms: bool,
    pub media_match: bool,
    pub plex_playlist_uris: bool,
    pub remote_readiness: bool,
    pub playback_barrier_v1: bool,
    pub readiness_v2: bool,
    remote_only: bool,
    pub participant_status_v1: bool,
    pub ui_mode: Option<String>,
    pub ui_mode_advertised: bool,
    pub(crate) advertised_fields: BTreeSet<&'static str>,
    pub(crate) large_protocol_frames_v1: bool,
}

impl ServerClientCapabilities {
    pub(crate) fn to_wire_value(&self) -> Value {
        let mut features = serde_json::Map::new();
        for (name, enabled) in [
            ("sharedPlaylists", self.shared_playlists),
            ("chat", self.chat),
            ("featureList", self.feature_list),
            ("readiness", self.readiness),
            ("managedRooms", self.managed_rooms),
            ("persistentRooms", self.persistent_rooms),
            ("mediaMatch", self.media_match),
            (SOROTTE_PLEX_PLAYLIST_URIS_FEATURE, self.plex_playlist_uris),
            ("setOthersReadiness", self.remote_readiness),
            (SOROTTE_PLAYBACK_BARRIER_V1, self.playback_barrier_v1),
            (SOROTTE_READINESS_V2, self.readiness_v2),
            (sorotte_protocol::SOROTTE_REMOTE_ONLY, self.remote_only),
            (SOROTTE_PARTICIPANT_STATUS_V1, self.participant_status_v1),
            (
                SOROTTE_LARGE_PROTOCOL_FRAMES_V1,
                self.large_protocol_frames_v1,
            ),
        ] {
            if self.advertised_fields.contains(name) {
                features.insert(name.to_owned(), Value::Bool(enabled));
            }
        }
        if self.ui_mode_advertised
            && let Some(ui_mode) = &self.ui_mode
        {
            features.insert("uiMode".to_owned(), Value::String(ui_mode.clone()));
        }
        Value::Object(features)
    }

    pub(crate) fn is_remote_only(&self) -> bool {
        self.remote_only && self.readiness_v2 && !self.playback_barrier_v1
    }

    pub(crate) fn follows_file_playback(&self) -> bool {
        self.playback_barrier_v1 || self.is_remote_only()
    }

    pub(crate) fn is_gui_user(&self) -> bool {
        matches!(
            self.ui_mode.as_deref(),
            None | Some(SYNCPLAY_UI_MODE_UNKNOWN) | Some(SYNCPLAY_UI_MODE_GRAPHICAL)
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ServerHelloCommand {
    pub(crate) username: String,
    pub(crate) room: String,
    pub(crate) version: String,
    pub(crate) capabilities: ServerClientCapabilities,
    pub(crate) password_token: Option<SecretValue>,
    pub(crate) readiness_reconnect_token: Option<SecretValue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ServerPlaylistIndexPrecondition {
    Unconditional,
    Expected { index: i64, epoch: u64 },
    Invalid,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ServerPlaylistIndexCommand {
    pub(crate) completion: Option<sorotte_protocol::PlaylistCompletion>,
    pub(crate) index: Option<i64>,
    pub(crate) precondition: ServerPlaylistIndexPrecondition,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlaylistEditGuard {
    Legacy,
    Expected(sorotte_protocol::PlaylistEditBase),
    Invalid,
}

impl PlaylistEditGuard {
    fn parse(value: Option<&Value>) -> Self {
        let Some(value) = value else {
            return Self::Legacy;
        };
        // A missing index must not silently become a match for a null index.
        if value.get("index").is_some()
            && let Ok(base) = serde_json::from_value(value.clone())
        {
            Self::Expected(base)
        } else {
            Self::Invalid
        }
    }
}

#[derive(Clone, PartialEq)]
pub(crate) enum ServerSetCommand {
    Room(String),
    File(Option<ServerSharedFile>),
    ControllerAuth {
        room: Option<String>,
        password: SecretValue,
    },
    Ready {
        ready: bool,
        manually_initiated: bool,
        username: Option<String>,
        set_by: Option<String>,
    },
    PlaylistChange(Vec<String>, Option<u64>, PlaylistEditGuard),
    PlaylistIndex(ServerPlaylistIndexCommand),
    Features(ServerClientCapabilities),
    PlaybackBarrier(Box<PlaybackBarrierSetExtension>),
    Readiness(Box<ReadinessSetExtension>),
}

impl std::fmt::Debug for ServerSetCommand {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Room(_) => formatter.write_str("Room(<redacted>)"),
            Self::File(file) => formatter.debug_tuple("File").field(file).finish(),
            Self::ControllerAuth { password, .. } => formatter
                .debug_struct("ControllerAuth")
                .field("room", &sorotte_secret::REDACTED_SECRET)
                .field("password", password)
                .finish(),
            Self::Ready {
                ready,
                manually_initiated,
                username,
                set_by,
            } => formatter
                .debug_struct("Ready")
                .field("ready", ready)
                .field("manually_initiated", manually_initiated)
                .field("has_username", &username.is_some())
                .field("has_set_by", &set_by.is_some())
                .finish(),
            Self::PlaylistChange(files, ..) => formatter
                .debug_struct("PlaylistChange")
                .field("files_count", &files.len())
                .finish(),
            Self::PlaylistIndex(command) => formatter
                .debug_tuple("PlaylistIndex")
                .field(&command.index)
                .field(&command.precondition)
                .finish(),
            Self::Features(capabilities) => formatter
                .debug_tuple("Features")
                .field(capabilities)
                .finish(),
            Self::PlaybackBarrier(extension) => formatter
                .debug_tuple("PlaybackBarrier")
                .field(extension)
                .finish(),
            Self::Readiness(extension) => {
                formatter.debug_tuple("Readiness").field(extension).finish()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TerminalPause {
    Playlist(sorotte_protocol::TerminalCompletion),
    File(sorotte_protocol::PlaybackScope),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct ServerPlaystateCommand {
    pub(crate) terminal: Option<TerminalPause>,
    pub(crate) followup: Option<sorotte_protocol::PlaybackScope>,
    pub(crate) position: Option<f64>,
    pub(crate) paused: Option<bool>,
    pub(crate) do_seek: Option<bool>,
    pub(crate) set_by: Option<String>,
    pub(crate) transport_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct ServerPingCommand {
    pub(crate) latency_calculation: Option<f64>,
    pub(crate) client_latency_calculation: Option<f64>,
    pub(crate) client_rtt: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct ServerStateCommand {
    pub(crate) playstate: Option<ServerPlaystateCommand>,
    pub(crate) ping: Option<ServerPingCommand>,
    pub(crate) server_ignoring: Option<u32>,
    pub(crate) client_ignoring: Option<u32>,
    pub(crate) playback_barrier: Option<PlaybackBarrierStateExtension>,
    pub(crate) readiness: Option<ReadinessStateExtension>,
    pub(crate) participant_status: Option<ParticipantStatusStateExtension>,
}

#[derive(Clone, PartialEq)]
pub(crate) enum ServerInboundCommand {
    Hello(ServerHelloCommand),
    Set(Vec<ServerSetCommand>),
    ListRequest,
    State(Box<ServerStateCommand>),
    Tls(String),
    Chat(String),
    Ignore,
}

impl std::fmt::Debug for ServerInboundCommand {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Hello(command) => formatter.debug_tuple("Hello").field(command).finish(),
            Self::Set(commands) => formatter.debug_tuple("Set").field(commands).finish(),
            Self::ListRequest => formatter.write_str("ListRequest"),
            Self::State(command) => formatter.debug_tuple("State").field(command).finish(),
            Self::Tls(_) => formatter.write_str("Tls(<redacted>)"),
            Self::Chat(message) => formatter
                .debug_struct("Chat")
                .field("message_bytes", &message.len())
                .finish(),
            Self::Ignore => formatter.write_str("Ignore"),
        }
    }
}

fn bool_feature(features: &serde_json::Map<String, Value>, name: &str) -> bool {
    features.get(name).and_then(Value::as_bool).unwrap_or(false)
}

fn syncplay_capabilities_for_version(version: &str) -> ServerClientCapabilities {
    ServerClientCapabilities {
        shared_playlists: client_version_meets_minimum(
            version,
            SYNCPLAY_SHARED_PLAYLIST_MIN_VERSION,
        ),
        chat: client_version_meets_minimum(version, SYNCPLAY_CHAT_MIN_VERSION),
        feature_list: false,
        readiness: client_version_meets_minimum(version, SYNCPLAY_USER_READY_MIN_VERSION),
        managed_rooms: client_version_meets_minimum(version, SYNCPLAY_CONTROLLED_ROOMS_MIN_VERSION),
        persistent_rooms: false,
        media_match: false,
        plex_playlist_uris: false,
        remote_readiness: false,
        playback_barrier_v1: false,
        readiness_v2: false,
        remote_only: false,
        participant_status_v1: false,
        large_protocol_frames_v1: false,
        ui_mode: Some(SYNCPLAY_UI_MODE_UNKNOWN.to_owned()),
        ui_mode_advertised: true,
        advertised_fields: BTreeSet::from([
            "sharedPlaylists",
            "chat",
            "featureList",
            "readiness",
            "managedRooms",
            "persistentRooms",
        ]),
    }
}

fn normalize_capabilities(value: Option<Value>, version: &str) -> ServerClientCapabilities {
    let Some(Value::Object(features)) = value else {
        return syncplay_capabilities_for_version(version);
    };
    if features.is_empty() {
        return syncplay_capabilities_for_version(version);
    }
    capabilities_from_object(features)
}

fn capabilities_from_object(features: serde_json::Map<String, Value>) -> ServerClientCapabilities {
    let ui_mode_advertised = features.contains_key("uiMode");
    let advertised_fields = [
        "sharedPlaylists",
        "chat",
        "featureList",
        "readiness",
        "managedRooms",
        "persistentRooms",
        "mediaMatch",
        SOROTTE_PLEX_PLAYLIST_URIS_FEATURE,
        "setOthersReadiness",
        SOROTTE_PLAYBACK_BARRIER_V1,
        SOROTTE_READINESS_V2,
        sorotte_protocol::SOROTTE_REMOTE_ONLY,
        SOROTTE_PARTICIPANT_STATUS_V1,
        SOROTTE_LARGE_PROTOCOL_FRAMES_V1,
    ]
    .into_iter()
    .filter(|name| features.contains_key(*name))
    .collect();
    ServerClientCapabilities {
        shared_playlists: bool_feature(&features, "sharedPlaylists"),
        chat: bool_feature(&features, "chat"),
        feature_list: bool_feature(&features, "featureList"),
        readiness: bool_feature(&features, "readiness"),
        managed_rooms: bool_feature(&features, "managedRooms"),
        persistent_rooms: bool_feature(&features, "persistentRooms"),
        media_match: bool_feature(&features, "mediaMatch"),
        plex_playlist_uris: bool_feature(&features, SOROTTE_PLEX_PLAYLIST_URIS_FEATURE),
        remote_readiness: bool_feature(&features, "setOthersReadiness"),
        playback_barrier_v1: bool_feature(&features, SOROTTE_PLAYBACK_BARRIER_V1),
        readiness_v2: bool_feature(&features, SOROTTE_READINESS_V2),
        remote_only: bool_feature(&features, sorotte_protocol::SOROTTE_REMOTE_ONLY),
        participant_status_v1: bool_feature(&features, SOROTTE_PARTICIPANT_STATUS_V1),
        large_protocol_frames_v1: bool_feature(&features, SOROTTE_LARGE_PROTOCOL_FRAMES_V1),
        ui_mode: features
            .get("uiMode")
            .and_then(Value::as_str)
            .map(str::to_owned),
        ui_mode_advertised,
        advertised_fields,
    }
}

fn normalize_file(file: FilePayload) -> Option<ServerSharedFile> {
    let size = match file.size {
        Some(Value::Number(number)) => Some(ServerFileSize::Number(number)),
        Some(Value::String(text)) => Some(ServerFileSize::Text(text)),
        _ => None,
    };
    let mut extra = file.extra;
    let media_match = extra
        .remove("mediaMatch")
        .and_then(|value| serde_json::from_value::<MediaMatchWireSignature>(value).ok());
    let file = ServerSharedFile {
        name: file
            .name
            .map(|name| truncate_text_to_max_chars(&name, DEFAULT_MAX_FILENAME_LENGTH)),
        duration: file.duration.filter(|value| value.is_finite()),
        size,
        media_match,
        extra,
    };
    (!file.is_empty()).then_some(file)
}

pub(crate) fn normalize_server_protocol_message(message: ProtocolMessage) -> ServerInboundCommand {
    match message {
        ProtocolMessage::Hello(message) => {
            let hello = message.hello;
            let version = hello.effective_version().to_owned();
            let capabilities = normalize_capabilities(hello.features, &version);
            let password_token = hello
                .extra
                .get("password")
                .and_then(Value::as_str)
                .map(SecretValue::from);
            let readiness_reconnect_token = hello
                .extra
                .get(SOROTTE_READINESS_RECONNECT_TOKEN)
                .and_then(Value::as_str)
                .filter(|token| !token.is_empty())
                .map(SecretValue::from);
            ServerInboundCommand::Hello(ServerHelloCommand {
                username: hello.username,
                room: hello.room.name,
                version,
                capabilities,
                password_token,
                readiness_reconnect_token,
            })
        }
        ProtocolMessage::Set(message) => {
            let mut set = message.set;
            let mut playback_barrier = set.playback_barrier_v1().ok().flatten();
            let mut readiness = set.readiness_v2().ok().flatten();
            let mut order = set.command_order.clone();
            for command in [
                "room",
                "file",
                "controllerAuth",
                "ready",
                "playlistChange",
                "playlistIndex",
                "features",
                SOROTTE_PLAYBACK_BARRIER_V1,
                SOROTTE_READINESS_V2,
            ] {
                if !order.iter().any(|candidate| candidate == command) {
                    order.push(command.to_owned());
                }
            }
            // Guarded changes and their selection are indivisible, even if a
            // JSON encoder orders the index first or separates the two keys.
            if set.playlist_change.as_ref().is_some_and(|change| {
                change
                    .extra
                    .contains_key(sorotte_protocol::SOROTTE_PLAYLIST_EDIT_BASE)
            }) {
                order.retain(|key| key != "playlistIndex");
                if let Some(at) = order.iter().position(|key| key == "playlistChange") {
                    order.insert(at + 1, "playlistIndex".into());
                }
            }
            let mut commands = Vec::new();
            for name in order {
                let command =
                    match name.as_str() {
                        "room" => set
                            .room
                            .take()
                            .map(|room| ServerSetCommand::Room(room.name)),
                        "file" => set
                            .file
                            .take()
                            .map(|file| ServerSetCommand::File(normalize_file(file))),
                        "controllerAuth" => set.controller_auth.take().map(|auth| {
                            ServerSetCommand::ControllerAuth {
                                room: auth.room,
                                password: auth.password.unwrap_or_default(),
                            }
                        }),
                        "ready" => set.ready.take().and_then(|ready| {
                            ready.is_ready.map(|is_ready| ServerSetCommand::Ready {
                                ready: is_ready,
                                manually_initiated: ready.manually_initiated.unwrap_or(false),
                                username: ready.username,
                                set_by: ready.set_by,
                            })
                        }),
                        "playlistChange" => set.playlist_change.take().map(|playlist| {
                            ServerSetCommand::PlaylistChange(
                                canonical_playlist_files_from_change(&playlist),
                                playlist
                                    .extra
                                    .get(sorotte_protocol::SOROTTE_PLAYLIST_EDIT_ID)
                                    .and_then(Value::as_u64),
                                PlaylistEditGuard::parse(
                                    playlist
                                        .extra
                                        .get(sorotte_protocol::SOROTTE_PLAYLIST_EDIT_BASE),
                                ),
                            )
                        }),
                        "playlistIndex" => set.playlist_index.take().map(|playlist| {
                            let marker = playlist
                                .extra
                                .get(sorotte_protocol::SOROTTE_PLAYLIST_COMPLETION);
                            let completion = marker.and_then(|value| {
                                serde_json::from_value::<sorotte_protocol::PlaylistCompletion>(
                                    value.clone(),
                                )
                                .ok()
                            });
                            let precondition = if marker.is_some()
                                && (completion.is_none() || !playlist.has_expected_playlist_state())
                            {
                                ServerPlaylistIndexPrecondition::Invalid
                            } else if !playlist.has_expected_playlist_state() {
                                ServerPlaylistIndexPrecondition::Unconditional
                            } else if let (Some(index), Some(epoch)) = (
                                playlist.expected_playlist_index(),
                                playlist.expected_playlist_epoch(),
                            ) {
                                ServerPlaylistIndexPrecondition::Expected { index, epoch }
                            } else {
                                ServerPlaylistIndexPrecondition::Invalid
                            };
                            ServerSetCommand::PlaylistIndex(ServerPlaylistIndexCommand {
                                completion,
                                index: playlist.index_value(),
                                precondition,
                            })
                        }),
                        "features" => set.features.take().and_then(|features| match features {
                            Value::Object(features) => Some(ServerSetCommand::Features(
                                capabilities_from_object(features),
                            )),
                            _ => None,
                        }),
                        SOROTTE_PLAYBACK_BARRIER_V1 => playback_barrier
                            .take()
                            .map(Box::new)
                            .map(ServerSetCommand::PlaybackBarrier),
                        SOROTTE_READINESS_V2 => readiness
                            .take()
                            .map(Box::new)
                            .map(ServerSetCommand::Readiness),
                        _ => None,
                    };
                if let Some(command) = command {
                    commands.push(command);
                }
            }
            ServerInboundCommand::Set(commands)
        }
        ProtocolMessage::List(message) => match message.list {
            ListPayload::Request(_) => ServerInboundCommand::ListRequest,
            ListPayload::Rooms(_) => ServerInboundCommand::Ignore,
        },
        ProtocolMessage::State(message) => {
            let state = message.state;
            let playback_barrier = state.playback_barrier_v1().ok().flatten();
            let readiness = state.readiness_v2().ok().flatten();
            let participant_status = state
                .participant_status_report_v1()
                .ok()
                .flatten()
                .map(|report| ParticipantStatusStateExtension::new().with_report(report));
            let ignoring = state.ignoring_on_the_fly.unwrap_or_default();
            ServerInboundCommand::State(Box::new(ServerStateCommand {
                playstate: state.playstate.and_then(|playstate| {
                    let transport_revision = playstate.transport_revision().unwrap_or(Some(0));
                    // A malformed scoped pause must never become a manual pause.
                    let terminal = match (
                        playstate
                            .extra
                            .get(sorotte_protocol::SOROTTE_PLAYLIST_COMPLETION),
                        playstate
                            .extra
                            .get(sorotte_protocol::SOROTTE_FILE_COMPLETION),
                    ) {
                        (Some(value), None) => {
                            let end = serde_json::from_value(value.clone()).ok()?;
                            Some(TerminalPause::Playlist(end))
                        }
                        (None, Some(value)) => {
                            let scope = serde_json::from_value(value.clone()).ok()?;
                            Some(TerminalPause::File(scope))
                        }
                        (None, None) => None,
                        _ => return None,
                    };
                    if let Some(end) = &terminal {
                        let scope = match end {
                            TerminalPause::File(scope) => scope,
                            TerminalPause::Playlist(end) => &end.playback,
                        };
                        if playstate.paused != Some(true)
                            || playstate.do_seek != Some(false)
                            || !playstate.position.is_some_and(|p| p.is_finite() && p >= 0.)
                            || transport_revision != Some(scope.transport_revision)
                        {
                            return None;
                        }
                    }
                    let followup = match playstate
                        .extra
                        .get(sorotte_protocol::SOROTTE_QUEUED_TRANSPORT)
                    {
                        Some(value) => Some(serde_json::from_value(value.clone()).ok()?),
                        None => None,
                    };
                    Some(ServerPlaystateCommand {
                        terminal,
                        followup,
                        position: playstate.position,
                        paused: playstate.paused,
                        do_seek: playstate.do_seek,
                        set_by: playstate.set_by,
                        transport_revision,
                    })
                }),
                ping: state.ping.map(|ping| ServerPingCommand {
                    latency_calculation: ping.latency_calculation,
                    client_latency_calculation: ping.client_latency_calculation,
                    client_rtt: ping.client_rtt,
                }),
                server_ignoring: ignoring.server,
                client_ignoring: ignoring.client,
                playback_barrier,
                readiness,
                participant_status,
            }))
        }
        ProtocolMessage::Tls(message) => ServerInboundCommand::Tls(message.tls.start_tls),
        ProtocolMessage::Chat(message) => ServerInboundCommand::Chat(match message.chat {
            ChatPayload::Text(message) => message,
            ChatPayload::Message(message) => message.message,
        }),
        ProtocolMessage::Error(_) => ServerInboundCommand::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_credentials_remain_redacted_in_debug_output() {
        let hello = sorotte_protocol::decode_message_line(
            r#"{"Hello":{"username":"alice","room":{"name":"room"},"version":"1.7.5","password":"normalized-token-secret"}}"#,
        )
        .expect("hello should decode");
        let controller_auth = sorotte_protocol::decode_message_line(
            r#"{"Set":{"controllerAuth":{"room":"room","password":"normalized-controller-secret"}}}"#,
        )
        .expect("controller auth should decode");

        let hello_debug = format!("{:?}", normalize_server_protocol_message(hello));
        let controller_debug = format!("{:?}", normalize_server_protocol_message(controller_auth));

        assert!(hello_debug.contains("<redacted>"));
        assert!(controller_debug.contains("<redacted>"));
        assert!(!hello_debug.contains("normalized-token-secret"));
        assert!(!controller_debug.contains("normalized-controller-secret"));
    }
}
