use std::path::Path;

use anyhow::anyhow;
use sorotte_client_app::app_boundary::application::ClientApplication;
use sorotte_player_api::PlayerAdapter;
use sorotte_protocol::{
    PlaylistChangePayload, PlaylistIndexPayload, ProtocolMessage, SetPayload, encode_message_line,
};
use tokio::io::AsyncWrite;
pub(super) fn protocol_lines_for_startup_playlist_load_from_file(
    path: &Path,
) -> anyhow::Result<Vec<String>> {
    if !path.is_file() {
        eprintln!(
            "warning: --load-playlist-from-file skipped because file was not found: {}",
            path.display()
        );
        return Ok(Vec::new());
    }
    let contents = std::fs::read_to_string(path)
        .map_err(|error| anyhow!("failed reading playlist file {}: {error}", path.display()))?;
    let m3u = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("m3u") || ext.eq_ignore_ascii_case("m3u8"))
        || contents
            .trim_start_matches('\u{feff}')
            .trim_start()
            .lines()
            .next()
            == Some("#EXTM3U");
    let Some(mut files) = sorotte_client_core::playlist_import_lines(&contents, m3u, m3u) else {
        eprintln!(
            "warning: --load-playlist-from-file skipped a streaming manifest: {}",
            path.display()
        );
        return Ok(Vec::new());
    };
    if m3u {
        // The desktop M3U writer escapes a leading # so it survives comment parsing.
        for file in &mut files {
            if file.starts_with("./#") {
                file.drain(..2);
            }
        }
    }
    if files.is_empty() {
        return Ok(Vec::new());
    }
    // A server that rejects the replacement can still apply the separate
    // index command to the room's previous playlist.
    if !sorotte_protocol::playlist_fits_limits(&files) {
        eprintln!(
            "warning: --load-playlist-from-file skipped because the playlist exceeds the item or character limit: {}",
            path.display()
        );
        return Ok(Vec::new());
    }

    let playlist_change_message = ProtocolMessage::set(
        SetPayload::new().with_playlist_change(PlaylistChangePayload::new(files)),
    );
    let playlist_index_message =
        ProtocolMessage::set(SetPayload::new().with_playlist_index(PlaylistIndexPayload::new(0)));
    Ok(vec![
        encode_message_line(&playlist_change_message)?,
        encode_message_line(&playlist_index_message)?,
    ])
}

pub(super) async fn emit_startup_playlist_load_from_file<P>(
    runtime: &mut ClientApplication<P>,
    writer: &mut (impl AsyncWrite + Unpin),
    playlist_path: &str,
) -> anyhow::Result<bool>
where
    P: PlayerAdapter,
{
    let lines = protocol_lines_for_startup_playlist_load_from_file(Path::new(playlist_path))?;
    if lines.is_empty() {
        return Ok(false);
    }
    for line in &lines {
        crate::session_runner::await_with_player_integration_maintenance(
            runtime,
            crate::protocol_io::write_protocol_line(writer, line),
        )
        .await?;
    }
    Ok(true)
}
