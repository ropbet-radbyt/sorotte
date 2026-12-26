use super::*;
use crate::inbound_order::ordered_set_commands;
use serde_json::Number;
use sorotte_media_match::{MediaMatchWireSignature, media_match_wire_signature_from_value};
use sorotte_protocol::{
    PlaybackBarrierSetExtension, ReadinessSetExtension, SOROTTE_PARTICIPANT_STATUS_V1,
    SOROTTE_PLAYBACK_BARRIER_V1, SOROTTE_READINESS_V2,
};

#[derive(Debug, Clone, PartialEq)]
pub enum FileSize {
    Number(Number),
    Text(String),
}

impl FileSize {
    pub fn to_json_value(&self) -> Value {
        match self {
            Self::Number(number) => Value::Number(number.clone()),
            Self::Text(text) => Value::String(text.clone()),
        }
    }

    pub fn display_value(&self) -> String {
        match self {
            Self::Number(number) => number.to_string(),
            Self::Text(text) => text.clone(),
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(number) => number.as_f64(),
            Self::Text(_) => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Number(number) => number.as_u64(),
            Self::Text(_) => None,
        }
    }
}

impl PartialEq<Value> for FileSize {
    fn eq(&self, other: &Value) -> bool {
        self.to_json_value() == *other
    }
}

impl PartialEq<FileSize> for Value {
    fn eq(&self, other: &FileSize) -> bool {
        *self == other.to_json_value()
    }
}

#[derive(Clone, Copy, Debug)]
pub enum FileDuration {
    Signed(i64),
    Unsigned(u64),
    Float(f64),
}

impl FileDuration {
    fn from_number(number: &serde_json::Number) -> Option<Self> {
        if number.is_i64() {
            number.as_i64().map(Self::Signed)
        } else if number.is_u64() {
            number.as_u64().map(Self::Unsigned)
        } else {
            number
                .as_f64()
                .filter(|value| value.is_finite())
                .map(Self::Float)
        }
    }

    pub fn as_seconds(self) -> f64 {
        match self {
            Self::Signed(value) => value as f64,
            Self::Unsigned(value) => value as f64,
            Self::Float(value) => value,
        }
    }

    pub fn to_json_value(self) -> Value {
        match self {
            Self::Signed(value) => Value::from(value),
            Self::Unsigned(value) => Value::from(value),
            Self::Float(value) => Value::from(value),
        }
    }
}

impl PartialEq for FileDuration {
    fn eq(&self, other: &Self) -> bool {
        self.to_json_value() == other.to_json_value()
    }
}

impl PartialEq<f64> for FileDuration {
    fn eq(&self, other: &f64) -> bool {
        self.as_seconds() == *other
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct SharedFile {
    pub name: Option<String>,
    pub duration: Option<FileDuration>,
    pub size: Option<FileSize>,
    pub media_match: Option<MediaMatchWireSignature>,
    /// Wire fields unknown to this version of the client.
    ///
    /// Retaining these fields keeps a non-empty forward-compatible payload
    /// distinct from the Syncplay no-file values (`null` and `{}`).
    pub extra: BTreeMap<String, Value>,
}

impl std::fmt::Debug for SharedFile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SharedFile")
            .field(
                "name",
                &self.name.as_ref().map(|_| sorotte_secret::REDACTED_SECRET),
            )
            .field("duration", &self.duration)
            .field("size", &self.size)
            .field("media_match", &self.media_match)
            .field("extra_fields_count", &self.extra.len())
            .finish()
    }
}

impl SharedFile {
    // Keep this normalization constructor out of unrelated status mutation expressions while
    // still deriving every other file field from the canonical default.
    #[allow(clippy::field_reassign_with_default)]
    fn with_name(name: String) -> Self {
        let mut file = Self::default();
        file.name = Some(name);
        file
    }

    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.duration.is_none()
            && self.size.is_none()
            && self.media_match.is_none()
            && self.extra.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PeerCapabilities {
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
    pub ui_mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClientHello {
    pub(crate) username: String,
    pub(crate) room: String,
    pub(crate) capabilities: ServerCapabilities,
    pub(crate) participant_status_v1: bool,
    pub(crate) max_chat_message_length: usize,
    pub(crate) readiness_reconnect_token: Option<SecretValue>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClientUserUpdate {
    pub(crate) username: String,
    pub(crate) room: Option<String>,
    pub(crate) file: Option<SharedFile>,
    pub(crate) file_withdrawn: bool,
    pub(crate) file_switch: Option<bool>,
    pub(crate) left: bool,
    pub(crate) joined: bool,
    pub(crate) capabilities: Option<PeerCapabilities>,
    pub(crate) participant_status_v1: Option<bool>,
    pub(crate) controller: Option<bool>,
    pub(crate) ready: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClientListUser {
    pub(crate) file_order: Option<u64>,
    pub(crate) position: Option<f64>,
    pub(crate) file: Option<SharedFile>,
    pub(crate) capabilities: Option<PeerCapabilities>,
    pub(crate) participant_status_v1: Option<bool>,
    pub(crate) controller: bool,
    pub(crate) ready: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClientControllerAuth {
    pub(crate) room: Option<String>,
    pub(crate) user: Option<String>,
    pub(crate) success: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClientNewControlledRoom {
    pub(crate) room_name: Option<String>,
    pub(crate) password: Option<SecretValue>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClientReadyUpdate {
    pub(crate) ready: Option<bool>,
    pub(crate) username: Option<String>,
}

#[derive(Clone, PartialEq)]
pub(crate) enum ClientSetCommand {
    Room(String),
    Users(Vec<ClientUserUpdate>),
    ControllerAuth(ClientControllerAuth),
    NewControlledRoom(ClientNewControlledRoom),
    Ready(ClientReadyUpdate),
    PlaylistChange {
        renewal: Option<sorotte_protocol::PlaylistStart>,
        files: Vec<String>,
        user: Option<String>,
        canonical_epoch: Option<u64>,
    },
    PlaylistIndex {
        retry: Option<sorotte_protocol::CompletionRetry>,
        start: Option<sorotte_protocol::PlaylistStart>,
        index: Option<i64>,
        user: Option<String>,
        canonical_epoch: Option<u64>,
    },
    Features {
        username: Option<String>,
        capabilities: PeerCapabilities,
        participant_status_v1: bool,
    },
    PlaybackBarrier(Box<PlaybackBarrierSetExtension>),
    ReadinessV2(Box<ReadinessSetExtension>),
}

impl std::fmt::Debug for ClientSetCommand {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Room(_) => formatter.write_str("Room(<redacted>)"),
            Self::Users(users) => formatter
                .debug_struct("Users")
                .field("users_count", &users.len())
                .finish(),
            Self::ControllerAuth(command) => formatter
                .debug_tuple("ControllerAuth")
                .field(command)
                .finish(),
            Self::NewControlledRoom(command) => formatter
                .debug_tuple("NewControlledRoom")
                .field(command)
                .finish(),
            Self::Ready(command) => formatter.debug_tuple("Ready").field(command).finish(),
            Self::PlaylistChange {
                files,
                user,
                canonical_epoch,
                ..
            } => formatter
                .debug_struct("PlaylistChange")
                .field("files_count", &files.len())
                .field("has_user", &user.is_some())
                .field("has_canonical_epoch", &canonical_epoch.is_some())
                .finish(),
            Self::PlaylistIndex {
                index,
                user,
                canonical_epoch,
                ..
            } => formatter
                .debug_struct("PlaylistIndex")
                .field("index", index)
                .field("has_user", &user.is_some())
                .field("has_canonical_epoch", &canonical_epoch.is_some())
                .finish(),
            Self::Features {
                username,
                capabilities,
                participant_status_v1,
            } => formatter
                .debug_struct("Features")
                .field("has_username", &username.is_some())
                .field("capabilities", capabilities)
                .field("participant_status_v1", participant_status_v1)
                .finish(),
            Self::PlaybackBarrier(extension) => formatter
                .debug_tuple("PlaybackBarrier")
                .field(extension)
                .finish(),
            Self::ReadinessV2(extension) => formatter
                .debug_tuple("ReadinessV2")
                .field(extension)
                .finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClientPlaystate {
    // Absent on older servers. A present null denotes a rejected seek.
    accepted_seek: Option<Option<f64>>,
    accepted_transport_base: Option<u64>,
    transport_rejected: bool,
    pub(crate) waiting_for_media: bool,
    pub(crate) ended: bool,
    pub(crate) position: Option<f64>,
    pub(crate) paused: Option<bool>,
    pub(crate) do_seek: Option<bool>,
    pub(crate) set_by: Option<String>,
    pub(crate) transport_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct ClientPing {
    pub(crate) latency_calculation: Option<f64>,
    pub(crate) client_latency_calculation: Option<f64>,
    pub(crate) client_rtt: Option<f64>,
    pub(crate) server_rtt: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct ClientIgnoringOnTheFly {
    pub(crate) server: Option<u32>,
    pub(crate) client: Option<u32>,
    pub(crate) interim_clock: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct ClientStateUpdate {
    pub(crate) playstate: Option<ClientPlaystate>,
    pub(crate) ping: Option<ClientPing>,
    pub(crate) ignoring_on_the_fly: Option<ClientIgnoringOnTheFly>,
    pub(crate) participant_status_snapshot: Option<ParticipantStatusSnapshot>,
    pub(crate) participant_status_scope: Option<ParticipantPlaybackScope>,
    pub(crate) participant_status_scope_invalid: bool,
}

#[derive(Clone, PartialEq)]
pub(crate) enum ClientInboundCommand {
    Hello(ClientHello),
    Set(Vec<ClientSetCommand>),
    List(BTreeMap<String, BTreeMap<String, ClientListUser>>),
    State(ClientStateUpdate),
    Chat(ChatNotification),
    ServerError(String),
    UnexpectedTls(String),
    Ignore,
}

impl std::fmt::Debug for ClientInboundCommand {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Hello(value) => formatter.debug_tuple("Hello").field(value).finish(),
            Self::Set(value) => formatter.debug_tuple("Set").field(value).finish(),
            Self::List(value) => formatter.debug_tuple("List").field(value).finish(),
            Self::State(value) => formatter.debug_tuple("State").field(value).finish(),
            Self::Chat(value) => formatter.debug_tuple("Chat").field(value).finish(),
            Self::ServerError(_) => formatter
                .debug_tuple("ServerError")
                .field(&sorotte_secret::REDACTED_SECRET)
                .finish(),
            Self::UnexpectedTls(value) => {
                formatter.debug_tuple("UnexpectedTls").field(value).finish()
            }
            Self::Ignore => formatter.write_str("Ignore"),
        }
    }
}

fn feature_bool(features: Option<&Value>, name: &str) -> Option<bool> {
    features
        .and_then(Value::as_object)
        .and_then(|features| features.get(name))
        .and_then(Value::as_bool)
}

fn feature_usize(features: Option<&Value>, name: &str) -> Option<usize> {
    features
        .and_then(Value::as_object)
        .and_then(|features| features.get(name))
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
}

fn peer_capabilities(value: &Value) -> Option<PeerCapabilities> {
    let features = value.as_object()?;
    Some(PeerCapabilities {
        shared_playlists: features
            .get("sharedPlaylists")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        chat: features
            .get("chat")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        feature_list: features
            .get("featureList")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        readiness: features
            .get("readiness")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        managed_rooms: features
            .get("managedRooms")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        persistent_rooms: features
            .get("persistentRooms")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        media_match: features
            .get("mediaMatch")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        plex_playlist_uris: features
            .get(SOROTTE_PLEX_PLAYLIST_URIS_FEATURE)
            .and_then(Value::as_bool)
            .unwrap_or(false),
        remote_readiness: features
            .get("setOthersReadiness")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        playback_barrier_v1: features
            .get(SOROTTE_PLAYBACK_BARRIER_V1)
            .and_then(Value::as_bool)
            .unwrap_or(false),
        readiness_v2: features
            .get(SOROTTE_READINESS_V2)
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ui_mode: features
            .get("uiMode")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

fn participant_status_capability(value: &Value) -> Option<bool> {
    let features = value.as_object()?;
    Some(
        features
            .get(SOROTTE_PARTICIPANT_STATUS_V1)
            .and_then(Value::as_bool)
            .unwrap_or(false),
    )
}

fn normalize_size(value: Option<Value>) -> Option<FileSize> {
    match value {
        Some(Value::Number(number)) => Some(FileSize::Number(number)),
        Some(Value::String(text)) => Some(FileSize::Text(text)),
        _ => None,
    }
}

fn normalize_media_match(value: Option<Value>) -> Option<MediaMatchWireSignature> {
    let value = value?;
    media_match_wire_signature_from_value(&value).ok()
}

fn normalize_file_value(value: Value) -> Option<SharedFile> {
    match value {
        Value::Null => None,
        Value::String(name) if !name.is_empty() => Some(SharedFile::with_name(name)),
        Value::Object(mut fields) => {
            let was_nonempty = !fields.is_empty();
            let file = SharedFile {
                name: fields
                    .remove("name")
                    .and_then(|value| value.as_str().map(str::to_owned)),
                duration: fields.remove("duration").and_then(|value| match value {
                    Value::Number(number) => FileDuration::from_number(&number),
                    _ => None,
                }),
                size: normalize_size(fields.remove("size")),
                media_match: normalize_media_match(fields.remove(MEDIA_MATCH_FILE_PAYLOAD_KEY)),
                extra: fields.into_iter().collect(),
            };
            // Syncplay uses the raw object's truthiness for presence.
            // Keep that decision separate from whether this version could
            // normalize any of the object's metadata.
            was_nonempty.then_some(file)
        }
        _ => None,
    }
}

pub(crate) fn normalize_client_protocol_message(message: ProtocolMessage) -> ClientInboundCommand {
    match message {
        ProtocolMessage::Hello(message) => {
            let hello = message.hello;
            let readiness_reconnect_token = hello
                .extra
                .get(SOROTTE_READINESS_RECONNECT_TOKEN)
                .and_then(Value::as_str)
                .filter(|token| !token.is_empty())
                .map(SecretValue::from);
            let server_version = hello.effective_version().to_owned();
            let participant_status_v1 =
                feature_bool(hello.features.as_ref(), SOROTTE_PARTICIPANT_STATUS_V1)
                    .unwrap_or(false);
            let playlist_completion = feature_bool(
                hello.features.as_ref(),
                sorotte_protocol::SOROTTE_PLAYLIST_COMPLETION,
            )
            .unwrap_or(false);
            let capabilities = ServerCapabilities {
                // Servers that first advertised conditional completion already
                // correlated playlist edits, including with readiness disabled.
                playlist_edit_ids: feature_bool(
                    hello.features.as_ref(),
                    sorotte_protocol::SOROTTE_PLAYLIST_EDIT_ID,
                )
                .unwrap_or(playlist_completion),
                playlist_edit_base: feature_bool(
                    hello.features.as_ref(),
                    sorotte_protocol::SOROTTE_PLAYLIST_EDIT_BASE,
                )
                .unwrap_or(false),
                playlist_completion,
                file_completion: feature_bool(
                    hello.features.as_ref(),
                    sorotte_protocol::SOROTTE_FILE_COMPLETION,
                )
                .unwrap_or(false),
                playlist_start: feature_bool(
                    hello.features.as_ref(),
                    sorotte_protocol::SOROTTE_PLAYLIST_START,
                )
                .unwrap_or(false),
                readiness: feature_bool(hello.features.as_ref(), "readiness").unwrap_or_else(
                    || {
                        ClientSession::meets_min_version(
                            &server_version,
                            SYNCPLAY_USER_READY_MIN_VERSION,
                        )
                    },
                ),
                remote_readiness: feature_bool(hello.features.as_ref(), "setOthersReadiness")
                    .unwrap_or_else(|| {
                        ClientSession::meets_min_version(
                            &server_version,
                            SYNCPLAY_SET_OTHERS_READINESS_MIN_VERSION,
                        )
                    }),
                managed_rooms: feature_bool(hello.features.as_ref(), "managedRooms")
                    .unwrap_or_else(|| {
                        ClientSession::meets_min_version(
                            &server_version,
                            SYNCPLAY_MANAGED_ROOMS_MIN_VERSION,
                        )
                    }),
                shared_playlists: feature_bool(hello.features.as_ref(), "sharedPlaylists")
                    .unwrap_or_else(|| {
                        ClientSession::meets_min_version(
                            &server_version,
                            SYNCPLAY_SHARED_PLAYLIST_MIN_VERSION,
                        )
                    }),
                media_match: feature_bool(hello.features.as_ref(), "mediaMatch").unwrap_or(false),
                chat: feature_bool(hello.features.as_ref(), "chat").unwrap_or_else(|| {
                    ClientSession::meets_min_version(&server_version, SYNCPLAY_CHAT_MIN_VERSION)
                }),
                plex_playlist_uris: feature_bool(
                    hello.features.as_ref(),
                    SOROTTE_PLEX_PLAYLIST_URIS_FEATURE,
                )
                .unwrap_or(false),
                playback_barrier_v1: feature_bool(
                    hello.features.as_ref(),
                    SOROTTE_PLAYBACK_BARRIER_V1,
                )
                .unwrap_or(false),
                readiness_v2: feature_bool(hello.features.as_ref(), SOROTTE_READINESS_V2)
                    .unwrap_or(false),
                persistent_rooms: feature_bool(hello.features.as_ref(), "persistentRooms")
                    .unwrap_or(false),
                max_username_length: feature_usize(hello.features.as_ref(), "maxUsernameLength")
                    .unwrap_or(SYNCPLAY_FALLBACK_MAX_USERNAME_LENGTH),
                max_room_name_length: feature_usize(hello.features.as_ref(), "maxRoomNameLength")
                    .unwrap_or(SYNCPLAY_FALLBACK_MAX_ROOM_NAME_LENGTH),
                max_filename_length: feature_usize(hello.features.as_ref(), "maxFilenameLength")
                    .unwrap_or(SYNCPLAY_FALLBACK_MAX_FILENAME_LENGTH),
            };
            ClientInboundCommand::Hello(ClientHello {
                username: hello.username,
                room: hello.room.name,
                capabilities,
                participant_status_v1,
                max_chat_message_length: feature_usize(
                    hello.features.as_ref(),
                    "maxChatMessageLength",
                )
                .unwrap_or(SYNCPLAY_FALLBACK_MAX_CHAT_MESSAGE_LENGTH),
                readiness_reconnect_token,
            })
        }
        ProtocolMessage::Set(message) => {
            let mut playback_barrier = message.set.playback_barrier_v1().ok().flatten();
            let mut readiness_v2 = message.set.readiness_v2().ok().flatten();
            let mut commands = Vec::new();
            for (name, mut set) in ordered_set_commands(message.set) {
                let command = match name.as_str() {
                    "room" => set
                        .room
                        .take()
                        .map(|room| ClientSetCommand::Room(room.name)),
                    "user" => set.user.take().map(|users| {
                        let updates = users
                            .into_iter()
                            .map(|(username, user)| {
                                let file = user.file.and_then(normalize_file_value);
                                let file_withdrawn = user.event.as_ref().and_then(|event| {
                                    event.get(sorotte_protocol::SOROTTE_FILE_WITHDRAWN)
                                }) == Some(&Value::Bool(true));
                                let joined = user
                                    .event
                                    .as_ref()
                                    .and_then(|event| event.get("joined"))
                                    .and_then(Value::as_bool)
                                    == Some(true);
                                let event_features = user
                                    .event
                                    .as_ref()
                                    .and_then(|event| event.get("features"))
                                    .filter(|features| !features.is_null())
                                    .cloned();
                                let features = user
                                    .features
                                    .filter(|features| !features.is_null())
                                    .or(event_features);
                                let participant_status_v1 =
                                    features.as_ref().and_then(participant_status_capability);
                                let capabilities = features.as_ref().and_then(peer_capabilities);
                                ClientUserUpdate {
                                    username,
                                    room: user.room.map(|room| room.name),
                                    file,
                                    file_withdrawn,
                                    file_switch: user
                                        .event
                                        .as_ref()
                                        .and_then(|event| {
                                            event.get(sorotte_protocol::SOROTTE_FILE_SWITCH)
                                        })
                                        .and_then(Value::as_bool),
                                    left: user
                                        .event
                                        .as_ref()
                                        .and_then(|event| event.get("left"))
                                        .and_then(Value::as_bool)
                                        == Some(true),
                                    joined,
                                    capabilities,
                                    participant_status_v1,
                                    controller: user.controller,
                                    ready: user.is_ready,
                                }
                            })
                            .collect();
                        ClientSetCommand::Users(updates)
                    }),
                    "controllerAuth" => set.controller_auth.take().map(|auth| {
                        ClientSetCommand::ControllerAuth(ClientControllerAuth {
                            room: auth.room,
                            user: auth.user,
                            success: auth.success,
                        })
                    }),
                    "newControlledRoom" => set.new_controlled_room.take().map(|room| {
                        ClientSetCommand::NewControlledRoom(ClientNewControlledRoom {
                            room_name: room.room_name,
                            password: room.password,
                        })
                    }),
                    "ready" => set.ready.take().map(|ready| {
                        ClientSetCommand::Ready(ClientReadyUpdate {
                            ready: ready.is_ready,
                            username: ready.username,
                        })
                    }),
                    "playlistChange" => set.playlist_change.take().map(|playlist| {
                        let canonical_epoch = playlist.playlist_epoch();
                        ClientSetCommand::PlaylistChange {
                            renewal: playlist
                                .extra
                                .get(sorotte_protocol::SOROTTE_PLAYLIST_START)
                                .and_then(|value| serde_json::from_value(value.clone()).ok()),
                            files: canonical_playlist_files_from_change(&playlist),
                            user: playlist.user,
                            canonical_epoch,
                        }
                    }),
                    "playlistIndex" => set.playlist_index.take().map(|playlist| {
                        let canonical_epoch = playlist.playlist_epoch();
                        ClientSetCommand::PlaylistIndex {
                            retry: playlist
                                .extra
                                .get(sorotte_protocol::SOROTTE_COMPLETION_RETRY)
                                .and_then(|value| serde_json::from_value(value.clone()).ok()),
                            start: playlist
                                .extra
                                .get(sorotte_protocol::SOROTTE_PLAYLIST_START)
                                .and_then(|value| serde_json::from_value(value.clone()).ok()),
                            index: playlist.index_value(),
                            user: playlist.user,
                            canonical_epoch,
                        }
                    }),
                    "features" => set.features.take().and_then(|features| {
                        let username = features
                            .get("username")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        let feature_value = features.get("features").unwrap_or(&features);
                        peer_capabilities(feature_value)
                            .zip(participant_status_capability(feature_value))
                            .map(|(capabilities, participant_status_v1)| {
                                ClientSetCommand::Features {
                                    username,
                                    capabilities,
                                    participant_status_v1,
                                }
                            })
                    }),
                    SOROTTE_PLAYBACK_BARRIER_V1 => playback_barrier
                        .take()
                        .map(Box::new)
                        .map(ClientSetCommand::PlaybackBarrier),
                    SOROTTE_READINESS_V2 => readiness_v2
                        .take()
                        .map(Box::new)
                        .map(ClientSetCommand::ReadinessV2),
                    _ => None,
                };
                if let Some(command) = command {
                    commands.push(command);
                }
            }
            ClientInboundCommand::Set(commands)
        }
        ProtocolMessage::List(message) => match message.list {
            ListPayload::Request(_) => ClientInboundCommand::Ignore,
            ListPayload::Rooms(rooms) => {
                let rooms = rooms
                    .into_iter()
                    .map(|(room, users)| {
                        let users = users
                            .into_iter()
                            .map(|(username, user)| {
                                let file = user.file.and_then(normalize_file_value);
                                let participant_status_v1 = user
                                    .features
                                    .as_ref()
                                    .and_then(participant_status_capability);
                                let capabilities =
                                    user.features.as_ref().and_then(peer_capabilities);
                                (
                                    username,
                                    ClientListUser {
                                        file_order: user
                                            .extra
                                            .get(sorotte_protocol::SOROTTE_FILE_ORDER)
                                            .and_then(Value::as_u64),
                                        position: user.position.filter(|position| {
                                            position.is_finite() && *position >= 0.0
                                        }),
                                        file,
                                        capabilities,
                                        participant_status_v1,
                                        controller: user.controller.unwrap_or(false),
                                        ready: user.is_ready,
                                    },
                                )
                            })
                            .collect();
                        (room, users)
                    })
                    .collect();
                ClientInboundCommand::List(rooms)
            }
        },
        ProtocolMessage::State(message) => {
            let decoded_participant_status = decode_client_participant_status_state(&message.state);
            ClientInboundCommand::State(normalize_client_state_payload_with_participant_status(
                message.state,
                decoded_participant_status,
            ))
        }
        ProtocolMessage::Chat(message) => ClientInboundCommand::Chat(match message.chat {
            ChatPayload::Text(message) => ChatNotification::Message {
                username: None,
                message,
            },
            ChatPayload::Message(message) => ChatNotification::Message {
                username: Some(message.username),
                message: message.message,
            },
        }),
        ProtocolMessage::Error(message) => ClientInboundCommand::ServerError(message.error.message),
        ProtocolMessage::Tls(message) => ClientInboundCommand::UnexpectedTls(message.tls.start_tls),
    }
}

#[derive(Default)]
struct DecodedClientParticipantStatusState {
    scope: Option<ParticipantPlaybackScope>,
    snapshot: Option<ParticipantStatusSnapshot>,
    scope_invalid: bool,
}

fn decode_client_participant_status_state(
    state: &StatePayload,
) -> DecodedClientParticipantStatusState {
    let Some(value) = state.extra.get(SOROTTE_PARTICIPANT_STATUS_V1) else {
        return DecodedClientParticipantStatusState::default();
    };
    let Some(object) = value.as_object() else {
        return DecodedClientParticipantStatusState::default();
    };
    let mut decoded = DecodedClientParticipantStatusState::default();
    if let Some(scope) = object.get("scope").filter(|value| !value.is_null()) {
        match serde_json::from_value(scope.clone()) {
            Ok(scope) => decoded.scope = Some(scope),
            Err(_) => {
                decoded.scope_invalid = true;
            }
        }
    }
    if let Some(snapshot) = object.get("snapshot").filter(|value| !value.is_null()) {
        decoded.snapshot = serde_json::from_value(snapshot.clone()).ok();
    }
    decoded
}

pub(crate) fn normalize_client_state_payload(state: StatePayload) -> ClientStateUpdate {
    let decoded_participant_status = decode_client_participant_status_state(&state);
    normalize_client_state_payload_with_participant_status(state, decoded_participant_status)
}

fn normalize_client_state_payload_with_participant_status(
    state: StatePayload,
    participant_status: DecodedClientParticipantStatusState,
) -> ClientStateUpdate {
    ClientStateUpdate {
        playstate: state.playstate.map(|playstate| {
            let transport_revision = playstate.transport_revision().unwrap_or(Some(0));
            ClientPlaystate {
                ended: playstate
                    .extra
                    .get(sorotte_protocol::SOROTTE_PLAYLIST_ENDED)
                    .and_then(Value::as_bool)
                    == Some(true),
                waiting_for_media: playstate
                    .extra
                    .get(sorotte_protocol::SOROTTE_WAITING_FOR_MEDIA)
                    == Some(&Value::Bool(true)),
                transport_rejected: playstate
                    .extra
                    .get(sorotte_protocol::SOROTTE_TRANSPORT_REJECTED)
                    .and_then(Value::as_bool)
                    == Some(true),
                accepted_transport_base: playstate
                    .extra
                    .get(sorotte_protocol::SOROTTE_ACCEPTED_TRANSPORT_BASE)
                    .map(|v| v.as_u64().unwrap_or(0)),
                accepted_seek: playstate
                    .extra
                    .get(sorotte_protocol::SOROTTE_ACCEPTED_SEEK)
                    .map(|value| value.as_f64()),
                position: playstate.position,
                paused: playstate.paused,
                do_seek: playstate.do_seek,
                set_by: playstate.set_by,
                transport_revision,
            }
        }),
        ping: state.ping.map(|ping| ClientPing {
            latency_calculation: ping.latency_calculation,
            client_latency_calculation: ping.client_latency_calculation,
            client_rtt: ping.client_rtt,
            server_rtt: ping.server_rtt,
        }),
        ignoring_on_the_fly: state
            .ignoring_on_the_fly
            .map(|ignoring| ClientIgnoringOnTheFly {
                server: ignoring.server,
                client: ignoring.client,
                interim_clock: false,
            }),
        participant_status_snapshot: participant_status.snapshot,
        participant_status_scope: participant_status.scope,
        participant_status_scope_invalid: participant_status.scope_invalid,
    }
}

impl ClientStateUpdate {
    /// A periodic State may still echo the previous command's counter.
    /// A counter can restart at one after an acknowledgement. A clock
    /// on the base revision or older cannot release a newer command.
    /// Acknowledge a forced readiness clock without retiring a seek that
    /// is still waiting for its matching Play/Pause intent. Otherwise the
    /// next heartbeat can resend the replay and its rejection can collide
    /// with a newer command using the same counter.
    pub(crate) fn protect_pending_transport(
        &mut self,
        pending: Option<&crate::session::PendingTransport>,
    ) {
        if let Some(command) = pending
            && command.receipt.matches_counter(self)
            && let Some(ignore) = &mut self.ignoring_on_the_fly
            && let Some(clock) = &self.playstate
            && clock
                .transport_revision
                .is_some_and(|rev| rev <= command.receipt.base_revision)
            && clock.do_seek != Some(true)
            && clock.accepted_seek.is_none()
            && clock.accepted_transport_base.is_none()
            && !clock.transport_rejected
        {
            if ignore.server.is_none() {
                self.ignoring_on_the_fly = None;
            } else {
                ignore.interim_clock = ignore.server.is_some_and(|counter| counter > 0)
                    && command.receipt.is_seek
                    && clock.transport_revision == Some(command.receipt.base_revision)
                    && clock.do_seek == Some(false)
                    && clock.paused == Some(!command.receipt.paused);
            }
        }
    }

    /// Match the input and validate the projected position separately. Callers
    /// still check wire identity, authority, scope and the admitted revision.
    pub(crate) fn transport_receipt(
        &self,
        session: &ClientSession,
        mut receipt: crate::session::TransportReceipt,
    ) -> Option<crate::session::TransportReceipt> {
        let sample = self.playstate.as_ref()?;
        if sample.transport_rejected
            || sample
                .accepted_transport_base
                .is_some_and(|base| base != receipt.base_revision)
        {
            return None;
        }
        // Changing pause ownership and the clock is one atomic server
        // operation with two revisions. Old servers omit the accepted base.
        // Permit that second step only on a forced reply to a real transition.
        if receipt.base_revision.checked_add(2) == Some(sample.transport_revision?)
            && session.current_room_playstate()?.paused == Some(!receipt.paused)
            && self.ignoring_on_the_fly.as_ref()?.server? > 0
            && (sample.accepted_transport_base.is_some()
                || self.ping.as_ref()?.server_rtt.is_some())
        {
            receipt.base_revision += 1;
        }
        if !receipt.is_seek {
            return Some(receipt);
        }
        let position = sample.position?;
        let advance = position - receipt.target_position;
        match sample.accepted_seek {
            Some(target) if target != Some(receipt.target_position) => return None,
            _ if advance == 0. => return Some(receipt),
            _ if receipt.paused || !(0.0..=90.).contains(&advance) => return None,
            Some(_) => {}
            // Legacy servers do not identify the unprojected target. Only
            // their forced, timed acknowledgement of a playing seek can
            // include a forward delay. Reject ordinary clocks and corrections.
            None => {
                let rtt = self.ping.as_ref()?.server_rtt?;
                if self.ignoring_on_the_fly.as_ref()?.server? == 0
                    || !rtt.is_finite()
                    || rtt < 0.
                    || advance > (rtt * 2.).clamp(0.25, 1.)
                {
                    return None;
                }
            }
        }
        receipt.target_position = position;
        Some(receipt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_new_controlled_room_debug_redacts_password() {
        let message = ProtocolMessage::set(
            SetPayload::new().with_new_controlled_room(
                sorotte_protocol::NewControlledRoomPayload::new()
                    .with_room_name("+room:ABCDEF123456")
                    .with_password("normalized-client-secret"),
            ),
        );

        let debug = format!("{:?}", normalize_client_protocol_message(message));

        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("normalized-client-secret"));
    }

    #[test]
    fn normalized_server_error_debug_redacts_whitespace_reflected_password() {
        const MARKER: &str = "normalized-reflected-password-canary";
        let message =
            ProtocolMessage::error_message(format!(r#"Not JSON: {{"password" : "{MARKER}"}}"#));

        let debug = format!("{:?}", normalize_client_protocol_message(message));

        assert!(debug.contains(sorotte_secret::REDACTED_SECRET));
        assert!(!debug.contains(MARKER));
    }
}
