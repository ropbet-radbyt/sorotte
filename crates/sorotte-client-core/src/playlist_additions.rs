/// New client additions share only the video. The server also uses the
/// lower-level deduplicator when merging edits from older clients, where
/// the exact spelling of an editor's row must survive a concurrent append.
pub fn unique_playlist_additions(current: &[String], entries: Vec<String>) -> Vec<(String, usize)> {
    sorotte_player_api::unique_playlist_additions(current, entries)
        .into_iter()
        .map(|(key, slot)| {
            (
                crate::YoutubeVideo::canonical_watch_url(&key).unwrap_or(key),
                slot,
            )
        })
        .collect()
}

/// A downloaded playlist may have a generic text extension.
pub fn has_extended_m3u_header(contents: &str) -> bool {
    contents
        .trim_start_matches('\u{feff}')
        .trim_start()
        .split(['\r', '\n'])
        .next()
        == Some("#EXTM3U")
}

/// Read shared playlist entries without touching the filesystem. The caller
/// decides how to resolve local paths. An HLS manifest is a stream, not a list.
pub fn playlist_import_lines(contents: &str, m3u: bool, detect_hls: bool) -> Option<Vec<String>> {
    let mut entries = Vec::new();
    // Accept CR, LF and CRLF. The empty half of CRLF is skipped with blank lines.
    for raw in contents.trim_start_matches('\u{feff}').split(['\r', '\n']) {
        let line = if m3u {
            raw.trim().trim_start_matches('\u{feff}').trim()
        } else {
            raw.trim()
        };
        if detect_hls && line.to_ascii_uppercase().starts_with("#EXT-X-") {
            return None;
        }
        if !line.is_empty() && line != "(unset)" && !(m3u && line.starts_with('#')) {
            entries.push(line.to_owned());
        }
    }
    Some(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_radio_queue_publishes_one_video_and_retains_source_slots() {
        let mixed = [
            "https://www.youtube.com/watch?v=EoqHORKKzxc&list=RDEoqHORKKzxc&start_radio=1",
            "https://youtu.be/EoqHORKKzxc?si=private",
            "https://m.youtube.com/shorts/eoqHORKKzxc",
            "https://example.test/video?list=private",
        ];
        assert_eq!(
            unique_playlist_additions(&[], mixed.map(str::to_owned).to_vec()),
            [
                ("https://www.youtube.com/watch?v=EoqHORKKzxc".into(), 0),
                ("https://www.youtube.com/watch?v=eoqHORKKzxc".into(), 2),
                (mixed[3].into(), 3),
            ]
        );
    }
}
