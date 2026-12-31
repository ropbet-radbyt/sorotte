use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sorotte_secret::SecretValue;

pub mod cast;
mod chat;
mod codec;
mod envelope;
pub mod file_privacy;
mod hello;
mod list;
mod message;
mod participant_status;
mod playback_barrier;
mod readiness;
mod redacted_debug;
mod room;
mod set;
mod state;

pub use chat::{ChatMessagePayload, ChatPayload, ErrorPayload, TlsPayload};
pub use codec::{
    DEFAULT_MAX_PROTOCOL_LINE_BYTES, DecodedMessageLineItem, ProtocolError,
    SOROTTE_LARGE_PROTOCOL_FRAMES_V1, SOROTTE_MAX_PROTOCOL_LINE_BYTES,
    SYNCPLAY_MAX_PROTOCOL_LINE_BYTES, decode_line, decode_message_line, decode_message_line_items,
    decode_message_lines, encode_line, encode_message_line, extract_hello,
    extract_hello_from_message, message_fits_line_limit,
};
pub use envelope::{
    ChatMessage, ErrorMessage, HelloMessage, ListMessage, SetMessage, StateMessage, TlsMessage,
};
pub use hello::HelloPayload;
pub use list::{ListPayload, ListUserEntry};
pub use message::ProtocolMessage;
pub use participant_status::{
    PARTICIPANT_STATUS_MAX_BUFFERED_AHEAD_SECONDS, PARTICIPANT_STATUS_MAX_PLAYBACK_RATE,
    PARTICIPANT_STATUS_MAX_POSITION_SECONDS, PARTICIPANT_STATUS_MAX_SAMPLE_AGE_MILLIS,
    PARTICIPANT_STATUS_MIN_PLAYBACK_RATE, ParticipantPlaybackPhase, ParticipantPlaybackScope,
    ParticipantPlayerConnection, ParticipantStatusAvailability, ParticipantStatusCorrelation,
    ParticipantStatusReport, ParticipantStatusSnapshot, ParticipantStatusSnapshotMode,
    ParticipantStatusStateExtension, ParticipantStatusView, ParticipantTimelineKind,
    SOROTTE_PARTICIPANT_STATUS_V1, participant_status_buffer_evidence_is_eligible,
    participant_status_position_evidence_is_eligible,
};
pub use playback_barrier::{
    CommitStartPayload, MediaLoadIntent, MediaReadyPayload, PlaybackBarrierDegradedReason,
    PlaybackBarrierParticipantPhase, PlaybackBarrierParticipantStatus, PlaybackBarrierPhase,
    PlaybackBarrierPolicy, PlaybackBarrierRecoveryDisposition, PlaybackBarrierRecoveryPayload,
    PlaybackBarrierRequestResultPayload, PlaybackBarrierRequestResultStatus,
    PlaybackBarrierSetExtension, PlaybackBarrierStateExtension, PlaybackBarrierStatusPayload,
    PlaybackBarrierTimeoutAction, PrepareMediaPayload, RoomBufferingPhase, RoomBufferingPolicy,
    RoomBufferingPolicyPayload, RoomBufferingStatusPayload, SOROTTE_PLAYBACK_BARRIER_V1,
    StartedAckPayload, TransportBufferingReportPayload,
};
pub use readiness::{
    DirectReadinessSurface, MixedReadinessPolicy, ParticipantReadiness, ParticipantReadinessUpdate,
    PlayerInteractionSurface, PlayerReadinessAction, ReadinessIntentRequest,
    ReadinessMembershipIdentity, ReadinessMutationMetadata, ReadinessMutationSource,
    ReadinessRequestResultPayload, ReadinessRequestResultStatus, ReadinessSetExtension,
    ReadinessStateExtension, RecoveryStage, RoomPauseOwner, RoomReadinessSnapshot,
    RoomStartGatePhase, SOROTTE_READINESS_RECONNECT_TOKEN, SOROTTE_READINESS_V2,
    StartGateDegradedReason, StartParticipationRole, TechnicalBlockCause, TechnicalPlayability,
    TechnicalPlayabilityPhase, TechnicalPlayabilitySummary, TechnicalReadinessBlock,
    TechnicalReadinessReport, UserReadinessIntent, UserReadinessMutationSource,
};
pub use room::RoomRef;
pub use set::{
    ControllerAuthPayload, DEFAULT_PLAYLIST_MAX_ITEMS, FilePayload, NewControlledRoomPayload,
    PlaylistChangePayload, PlaylistIndexPayload, ReadyPayload, SOROTTE_EXPECTED_PLAYLIST_EPOCH_KEY,
    SOROTTE_EXPECTED_PLAYLIST_INDEX_KEY, SOROTTE_PLAYLIST_EPOCH_KEY,
    SOROTTE_PLEX_PLAYLIST_URIS_FEATURE, SOROTTE_PLEX_PLAYLIST_URIS_KEY, SetPayload, UserSetPayload,
    canonical_playlist_files_from_change, is_sorotte_plex_playlist_uri,
    playlist_change_with_plex_sidecar, playlist_fits_limits, split_playlist_files_for_syncplay,
    syncplay_playlist_file_name,
};
pub use state::{
    IgnoringOnTheFlyPayload, PingPayload, PlaystatePayload, SEEK_THRESHOLD_SECONDS, StatePayload,
    resume_position,
};

/// Leading plus, separator and the twelve-character controller suffix.
pub const CONTROLLED_ROOM_OVERHEAD: usize = 14;
/// A non-playing participant that cannot take part in media preparation.
pub const SOROTTE_REMOTE_ONLY: &str = "sorotteRemoteOnly";
/// Revision the server accepted before changing pause ownership and the clock.
pub const SOROTTE_ACCEPTED_TRANSPORT_BASE: &str = "sorotteAcceptedTransportBase";
/// Original seek input before projection, or null on rejection.
pub const SOROTTE_ACCEPTED_SEEK: &str = "sorotteAcceptedSeek";
/// Follow-up to an admitted command. The server may carry it across
/// edits that preserved this membership, selection and transport.
pub const SOROTTE_QUEUED_TRANSPORT: &str = "sorotteQueuedTransport";
pub const SOROTTE_TRANSPORT_REJECTED: &str = "sorotteTransportRejected";
/// Private rejection of a start before the room's players have loaded the video.
pub const SOROTTE_WAITING_FOR_MEDIA: &str = "sorotteWaitingForMedia";
/// Per-connection correlation for a playlist edit and the resulting snapshot.
pub const SOROTTE_PLAYLIST_EDIT_ID: &str = "sorottePlaylistEditId";
/// The editor's canonical snapshot. A replay is part of this transaction,
/// never a second unconditional command that could survive its rejection.
pub const SOROTTE_PLAYLIST_EDIT_BASE: &str = "sorottePlaylistEditBase";

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistEditBase {
    pub epoch: u64,
    pub index: Option<i64>,
    pub replay: bool,
    pub append_from: Option<usize>,
}

pub const SOROTTE_PLAYLIST_REJECTED: &str = "sorottePlaylistRejected";
/// Present only on a natural completion, alongside the selected index and epoch.
pub const SOROTTE_PLAYLIST_COMPLETION: &str = "sorottePlaylistCompletion";
/// Explicit Set.user event. Syncplay treats an empty user file as omitted.
pub const SOROTTE_FILE_WITHDRAWN: &str = "sorotteFileWithdrawn";
/// Server decision on Set.user, including false for a guest changing copies.
/// A late joiner's alphabetically sorted List cannot supply publication order.
pub const SOROTTE_FILE_SWITCH: &str = "sorotteFileSwitch";
/// Relative publication order for file-only participants in the viewer's room.
pub const SOROTTE_FILE_ORDER: &str = "sorotteFileOrder";
/// A natural pause in a room without a playlist carries a PlaybackScope.
pub const SOROTTE_FILE_COMPLETION: &str = "sorotteFileCompletion";
/// A remote can show a coordinated start without joining the cohort.
pub const SOROTTE_PREPARING: &str = "sorottePreparing";
/// A spectator may answer a controller decision without joining the gate.
pub const SOROTTE_AWAITING_DECISION: &str = "sorotteAwaitingDecision";
/// The server accepted a natural terminal pause at this clock revision.
pub const SOROTTE_PLAYLIST_ENDED: &str = "sorottePlaylistEnded";
/// A rejected completion may be reconsidered only after this snapshot's clock.
pub const SOROTTE_COMPLETION_RETRY: &str = "sorotteCompletionRetry";
/// Only the player chosen by the server gets this on an accepted index.
/// A historical index on join or a corrective snapshot never carries it.
pub const SOROTTE_PLAYLIST_START: &str = "sorottePlaylistStart";

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistStart {
    pub membership: u64,
    pub playlist_epoch: u64,
    pub transport_revision: u64,
}

/// Compatibility hint for clients predating scoped playlist starts.
pub const SOROTTE_DELEGATED_START: &str = "sorotteDelegatedStart";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackScope {
    pub room: String,
    pub membership_epoch: Option<u64>,
    pub transport_revision: u64,
}

/// Natural Next carries the observed boundary alongside the expected row.
/// Older clients sent the flattened scope alone.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistCompletion {
    #[serde(flatten)]
    pub playback: PlaybackScope,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_position: Option<f64>,
}

/// A terminal State has no playlist index envelope, so it carries the
/// same expected occurrence alongside the automatic completion guard.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalCompletion {
    #[serde(flatten)]
    pub playback: PlaybackScope,
    pub index: i64,
    pub playlist_epoch: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionRetry {
    pub previous_revision: u64,
    pub transport_revision: u64,
}

#[cfg(test)]
mod adversarial_input_tests;
#[cfg(test)]
mod property_tests;
#[cfg(test)]
mod tests;
