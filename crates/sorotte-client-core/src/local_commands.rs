//! Shared chat command grammar and dispatch planning. The host supplies
//! password generation and decides which player capabilities are available.
mod parser;
mod types;
pub use parser::{
    parse_local_input_chat_message, parse_local_input_command, parse_seek_time_seconds,
};
pub use types::*;

const CONTROL_ROOM_HASH_LEN: usize = 12;
pub fn controlled_room_base_name(room: &str) -> String {
    if !room.starts_with('+') {
        return room.to_owned();
    }

    let Some(room_without_prefix) = room.strip_prefix('+') else {
        return room.to_owned();
    };
    let Some((room_base, hash_suffix)) = room_without_prefix.rsplit_once(':') else {
        return room.to_owned();
    };
    if room_base.is_empty()
        || hash_suffix.len() != CONTROL_ROOM_HASH_LEN
        || !hash_suffix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return room.to_owned();
    }
    room_base.to_owned()
}

impl LocalInputCommand {
    fn uses_shared_playlists(&self) -> bool {
        matches!(
            self,
            Self::ShowPlaylist
                | Self::SelectPlaylistIndex(_)
                | Self::NextPlaylistItem
                | Self::QueuePlaylistItem { .. }
                | Self::DeletePlaylistIndex(_)
                | Self::UndoPlaylistChange
                | Self::ShuffleRemainingPlaylist
                | Self::ShuffleEntirePlaylist
        )
    }
}

pub fn plan_local_input_dispatch(
    command: LocalInputCommand,
    context: &LocalInputCommandPlanningContext<'_>,
    shared_playlists_enabled: bool,
    generate_room_password: impl FnOnce() -> String,
) -> PlannedLocalInputDispatch {
    if !shared_playlists_enabled && command.uses_shared_playlists() {
        return PlannedLocalInputDispatch::Suppressed;
    }

    match command {
        LocalInputCommand::Chat(chat_message) => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::SendChat(chat_message))
        }
        LocalInputCommand::RequestUserList => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::RequestUserList)
        }
        LocalInputCommand::ShowUnknownCommandHelp => {
            PlannedLocalInputDispatch::EmitUnknownCommandHelp
        }
        LocalInputCommand::ShowHelp => PlannedLocalInputDispatch::EmitHelp,
        LocalInputCommand::ShowPlaylistInvalidIndexError => {
            PlannedLocalInputDispatch::EmitError(LocalInputCommandErrorKind::PlaylistInvalidIndex)
        }
        LocalInputCommand::ShowQueueMissingFileError => {
            PlannedLocalInputDispatch::EmitError(LocalInputCommandErrorKind::QueueMissingFile)
        }
        LocalInputCommand::ShowPlaylist => PlannedLocalInputDispatch::EmitPlaylist,
        LocalInputCommand::SelectPlaylistIndex(index) => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::SetPlaylistIndex(index))
        }
        LocalInputCommand::NextPlaylistItem => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::AdvancePlaylistIndex)
        }
        LocalInputCommand::QueuePlaylistItem {
            file_name,
            select_after_queue,
        } => PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::QueuePlaylistItem {
            file_name,
            select_after_queue,
        }),
        LocalInputCommand::DeletePlaylistIndex(index) => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::DeletePlaylistIndex(index))
        }
        LocalInputCommand::UndoPlaylistChange => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::UndoPlaylistChange)
        }
        LocalInputCommand::ShuffleRemainingPlaylist => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::ShuffleRemainingPlaylist)
        }
        LocalInputCommand::ShuffleEntirePlaylist => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::ShuffleEntirePlaylist)
        }
        LocalInputCommand::UndoSeek => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::UndoSeek)
        }
        LocalInputCommand::KeepWaitingForSeekPreparation => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::KeepWaitingForSeekPreparation)
        }
        LocalInputCommand::JoinNearestBufferedSeekPreparation => PlannedLocalInputDispatch::Run(
            PlannedLocalRuntimeAction::JoinNearestBufferedSeekPreparation,
        ),
        LocalInputCommand::CancelSeekPreparation => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::CancelSeekPreparation)
        }
        LocalInputCommand::SetUserOffset(command) => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::SetUserOffset(command))
        }
        LocalInputCommand::SeekAbsolute(position_seconds) => PlannedLocalInputDispatch::Run(
            PlannedLocalRuntimeAction::SeekToPosition(position_seconds),
        ),
        LocalInputCommand::SeekRelative(offset_seconds) => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::SeekByOffset(offset_seconds))
        }
        LocalInputCommand::Play => PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::Play),
        LocalInputCommand::Pause => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::Pause)
        }
        LocalInputCommand::TogglePause => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::TogglePause)
        }
        LocalInputCommand::ToggleReady => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::ToggleReady)
        }
        LocalInputCommand::SetUserReady { username, ready } => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::SetUserReady {
                username,
                ready,
            })
        }
        LocalInputCommand::CreateControlledRoom(room_name) => {
            let room = room_name.unwrap_or_else(|| {
                context
                    .current_room
                    .unwrap_or(context.configured_room)
                    .to_owned()
            });
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::RequestControllerAuth {
                room: controlled_room_base_name(&room),
                password: generate_room_password().into(),
            })
        }
        LocalInputCommand::AuthController(password) => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::RequestControllerAuth {
                room: context
                    .current_room
                    .unwrap_or(context.configured_room)
                    .to_owned(),
                password,
            })
        }
        LocalInputCommand::SetRoomWithDefaultFallback => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::SetRoomWithDefaultFallback(
                context.configured_room.to_owned(),
            ))
        }
        LocalInputCommand::SetRoom(room) => {
            PlannedLocalInputDispatch::Run(PlannedLocalRuntimeAction::SetRoom(room))
        }
    }
}

pub fn resolved_local_user_offset_seconds(
    current_user_offset_seconds: f64,
    global_position_seconds: f64,
    command: &LocalOffsetCommand,
) -> f64 {
    let current_local_position = global_position_seconds + current_user_offset_seconds;
    match command {
        LocalOffsetCommand::Absolute(offset_seconds) => *offset_seconds,
        LocalOffsetCommand::Relative(offset_delta_seconds) => {
            current_user_offset_seconds + offset_delta_seconds
        }
        LocalOffsetCommand::RelativeFromCurrentPositionMinus(offset_seconds) => {
            current_local_position - offset_seconds
        }
    }
}
