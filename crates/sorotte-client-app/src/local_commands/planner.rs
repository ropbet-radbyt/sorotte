use sorotte_client_core::ClientSession;

use super::controlled_rooms::generate_room_password;
use super::display::{local_input_error_output_line, localized_current_offset_message};
use super::playlist::playlist_index_in_bounds;
use super::types::{
    LocalInputCommand, LocalInputCommandErrorKind, LocalInputCommandPlanningContext,
    LocalOffsetCommand, PlannedLocalInputDispatch, PlannedLocalRuntimeAction,
    PlannedLocalRuntimeDispatch,
};

pub use sorotte_client_core::local_commands::resolved_local_user_offset_seconds;

pub fn plan_local_input_dispatch(
    command: LocalInputCommand,
    context: &LocalInputCommandPlanningContext<'_>,
    shared_playlists_enabled: bool,
) -> PlannedLocalInputDispatch {
    sorotte_client_core::local_commands::plan_local_input_dispatch(
        command,
        context,
        shared_playlists_enabled,
        generate_room_password,
    )
}

pub fn plan_local_offset_runtime_dispatch(
    current_user_offset_seconds: f64,
    global_position_seconds: f64,
    command: &LocalOffsetCommand,
    language: Option<&str>,
) -> PlannedLocalRuntimeDispatch {
    let updated_user_offset_seconds = resolved_local_user_offset_seconds(
        current_user_offset_seconds,
        global_position_seconds,
        command,
    );
    PlannedLocalRuntimeDispatch {
        line_to_emit: Some(localized_current_offset_message(
            updated_user_offset_seconds,
            language,
        )),
        action: Some(PlannedLocalRuntimeAction::SeekToPosition(
            global_position_seconds + updated_user_offset_seconds,
        )),
        updated_user_offset_seconds: Some(updated_user_offset_seconds),
    }
}

fn plan_local_playlist_runtime_dispatch(
    session: &ClientSession,
    index: i64,
    language: Option<&str>,
    action: PlannedLocalRuntimeAction,
) -> PlannedLocalRuntimeDispatch {
    if !playlist_index_in_bounds(session, index) {
        return PlannedLocalRuntimeDispatch {
            line_to_emit: Some(local_input_error_output_line(
                LocalInputCommandErrorKind::PlaylistInvalidIndex,
                language,
            )),
            action: None,
            updated_user_offset_seconds: None,
        };
    }

    PlannedLocalRuntimeDispatch {
        line_to_emit: None,
        action: Some(action),
        updated_user_offset_seconds: None,
    }
}

pub fn plan_local_playlist_select_runtime_dispatch(
    session: &ClientSession,
    index: i64,
    language: Option<&str>,
) -> PlannedLocalRuntimeDispatch {
    plan_local_playlist_runtime_dispatch(
        session,
        index,
        language,
        PlannedLocalRuntimeAction::SetPlaylistIndex(index),
    )
}

pub fn plan_local_playlist_delete_runtime_dispatch(
    session: &ClientSession,
    index: i64,
    language: Option<&str>,
) -> PlannedLocalRuntimeDispatch {
    plan_local_playlist_runtime_dispatch(
        session,
        index,
        language,
        PlannedLocalRuntimeAction::DeletePlaylistIndex(index),
    )
}

pub fn plan_local_runtime_dispatch(
    session: &ClientSession,
    current_user_offset_seconds: f64,
    action: PlannedLocalRuntimeAction,
    language: Option<&str>,
) -> PlannedLocalRuntimeDispatch {
    match action {
        PlannedLocalRuntimeAction::SetUserOffset(command) => {
            let global_position_seconds = session
                .current_room_playstate()
                .and_then(|playstate| playstate.position)
                .unwrap_or(0.0);
            plan_local_offset_runtime_dispatch(
                current_user_offset_seconds,
                global_position_seconds,
                &command,
                language,
            )
        }
        PlannedLocalRuntimeAction::SetPlaylistIndex(index) => {
            plan_local_playlist_select_runtime_dispatch(session, index, language)
        }
        PlannedLocalRuntimeAction::DeletePlaylistIndex(index) => {
            plan_local_playlist_delete_runtime_dispatch(session, index, language)
        }
        action => PlannedLocalRuntimeDispatch {
            line_to_emit: None,
            action: Some(action),
            updated_user_offset_seconds: None,
        },
    }
}
