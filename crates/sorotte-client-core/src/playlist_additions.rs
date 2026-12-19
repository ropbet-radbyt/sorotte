use crate::YoutubeVideo;
use std::collections::BTreeSet;

/// Read shared playlist entries without touching the filesystem. The caller
/// decides how to resolve local paths. An HLS manifest is a stream, not a list.
pub fn playlist_import_lines(contents: &str, m3u: bool, detect_hls: bool) -> Option<Vec<String>> {
    let mut entries = Vec::new();
    for raw in contents.trim_start_matches('\u{feff}').lines() {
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

/// Retain the original key and source slot for each newly attached copy.
/// Equivalent YouTube URLs share an identity. Never rewrite existing rows.
pub fn unique_playlist_additions(current: &[String], entries: Vec<String>) -> Vec<(String, usize)> {
    fn identity(key: &str) -> String {
        YoutubeVideo::from_playlist_url(key)
            .map_or_else(|| key.to_owned(), |video| video.watch_url())
    }
    let mut seen = BTreeSet::from_iter(current.iter().map(|key| identity(key)));
    let mut additions = Vec::new();
    for (slot, key) in entries.into_iter().enumerate() {
        if !key.is_empty() && seen.insert(identity(&key)) {
            additions.push((key, slot));
        }
    }
    additions
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skips_existing_and_batch_duplicates_without_losing_source_slots() {
        let current = ["https://youtu.be/abcDEF12_3-?t=30".to_owned()];
        let entries = [
            "https://www.youtube.com/watch?v=abcDEF12_3-",
            "a.mkv",
            "a.mkv",
            "b.mkv",
        ];
        assert_eq!(
            unique_playlist_additions(&current, entries.map(str::to_owned).to_vec()),
            [("a.mkv".into(), 1), ("b.mkv".into(), 3)]
        );
    }
}
