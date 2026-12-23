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
