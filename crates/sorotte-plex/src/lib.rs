//! Platform-independent Plex identities, metadata and selection rules.
use serde::{Deserialize, Serialize};
use sorotte_player_api::LocalFileUpdate;
use std::fmt;

#[cfg(not(target_arch = "wasm32"))]
pub mod auth;
#[cfg(not(target_arch = "wasm32"))]
pub mod cache;
#[cfg(not(target_arch = "wasm32"))]
pub mod discovery;
#[cfg(not(target_arch = "wasm32"))]
pub mod http;
#[cfg(not(target_arch = "wasm32"))]
pub mod library;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub mod resolver;
#[cfg(not(target_arch = "wasm32"))]
pub mod timeline;
#[cfg(not(target_arch = "wasm32"))]
pub use native::*;

#[cfg(not(target_arch = "wasm32"))]
const PLEX_METADATA_NOT_FOUND_RESPONSE: &str = "Plex metadata was not found";
const PLEX_AMBIGUOUS_PLAYABLE_PARTS_RESPONSE_PREFIX: &str =
    "ambiguous playable parts for Plex metadata ";
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PlexTimelineState {
    Playing,
    Paused,
    Stopped,
}

impl PlexTimelineState {
    pub fn as_plex_value(self) -> &'static str {
        match self {
            Self::Playing => "playing",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlexTimelineReport {
    pub rating_key: String,
    pub state: PlexTimelineState,
    pub time_millis: u64,
    pub duration_millis: Option<u64>,
}

const DEFAULT_TIMELINE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// A successful delivery, scoped by the host to a Plex account and server.
/// Never replace this receipt on a failed request. Native and Wasm callers
/// use different clocks, but use the same report and retry policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlexTimelineReceipt {
    key: String,
    state: PlexTimelineState,
    position: u64,
    at: std::time::Duration,
}

impl PlexTimelineReport {
    pub fn pending_receipt(
        &self,
        previous: Option<&PlexTimelineReceipt>,
        now: std::time::Duration,
    ) -> Option<PlexTimelineReceipt> {
        if let Some(last) = previous
            && !self.state.should_report(
                last.state,
                self.rating_key != last.key,
                self.time_millis.abs_diff(last.position),
                now.checked_sub(last.at),
            )
        {
            return None;
        }
        Some(PlexTimelineReceipt {
            key: self.rating_key.clone(),
            state: self.state,
            position: self.time_millis,
            at: now,
        })
    }

    pub fn stopped(&self) -> Self {
        Self {
            state: PlexTimelineState::Stopped,
            ..self.clone()
        }
    }

    pub fn retry_interval(&self) -> std::time::Duration {
        if self.state == PlexTimelineState::Stopped {
            DEFAULT_TIMELINE_INTERVAL
        } else {
            std::time::Duration::from_secs(1)
        }
    }
}

impl PlexTimelineState {
    pub fn should_report(
        self,
        previous: Self,
        item_changed: bool,
        delta_ms: u64,
        elapsed: Option<std::time::Duration>,
    ) -> bool {
        item_changed
            || self != previous
            || delta_ms >= 15_000
            || elapsed.is_none_or(|age| age >= DEFAULT_TIMELINE_INTERVAL)
    }
}

impl PlexTimelineReport {
    pub fn query(&self) -> Vec<(String, String)> {
        vec![
            ("ratingKey".into(), self.rating_key.clone()),
            ("state".into(), self.state.as_plex_value().into()),
            ("time".into(), self.time_millis.to_string()),
            (
                "duration".into(),
                self.duration_millis.unwrap_or(0).to_string(),
            ),
        ]
    }
}

pub type PlexResult<T> = Result<T, PlexError>;

pub enum PlexError {
    Http(String),
    Json(serde_json::Error),
    Io(std::io::Error),
    InvalidResponse(String),
    MissingServer,
    MissingToken,
}

impl PlexError {
    pub fn is_ambiguous_playable_parts(&self) -> bool {
        matches!(
            self,
            Self::InvalidResponse(message)
                if message.starts_with(PLEX_AMBIGUOUS_PLAYABLE_PARTS_RESPONSE_PREFIX)
        )
    }
}

impl fmt::Debug for PlexError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "PlexError({self})")
    }
}

impl fmt::Display for PlexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http(message) => write!(
                f,
                "failed Plex HTTP request: {}",
                redact_plex_token(message)
            ),
            Self::Json(error) => write!(f, "failed to parse Plex response: {error}"),
            Self::Io(error) => write!(f, "failed to read or write Plex cache: {error}"),
            Self::InvalidResponse(message) => write!(
                f,
                "Plex returned an invalid response: {}",
                redact_plex_token(message)
            ),
            Self::MissingServer => write!(f, "Plex server is not configured"),
            Self::MissingToken => write!(f, "Plex token is not configured"),
        }
    }
}

impl std::error::Error for PlexError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Json(error) => Some(error),
            Self::Io(error) => Some(error),
            Self::Http(_) | Self::InvalidResponse(_) | Self::MissingServer | Self::MissingToken => {
                None
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn metadata_not_found_error() -> PlexError {
    PlexError::InvalidResponse(PLEX_METADATA_NOT_FOUND_RESPONSE.to_owned())
}

#[cfg(not(target_arch = "wasm32"))]
fn is_metadata_not_found_error(error: &PlexError) -> bool {
    matches!(error, PlexError::InvalidResponse(message) if message == PLEX_METADATA_NOT_FOUND_RESPONSE)
}

fn ambiguous_playable_parts_error(rating_key: &str, candidate_count: usize) -> PlexError {
    PlexError::InvalidResponse(format!(
        "{PLEX_AMBIGUOUS_PLAYABLE_PARTS_RESPONSE_PREFIX}{rating_key}; candidates={candidate_count}"
    ))
}

impl From<serde_json::Error> for PlexError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

impl From<std::io::Error> for PlexError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlexMediaType {
    Movie,
    Episode,
    Other,
}

impl PlexMediaType {
    pub fn from_plex_type(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "movie" => Self::Movie,
            "episode" => Self::Episode,
            _ => Self::Other,
        }
    }

    pub fn is_video_watch_type(self) -> bool {
        matches!(self, Self::Movie | Self::Episode)
    }

    fn as_playlist_uri_type(self) -> Option<&'static str> {
        match self {
            Self::Movie => Some("movie"),
            Self::Episode => Some("episode"),
            Self::Other => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct PlexPlaylistUri {
    pub machine_identifier: String,
    pub rating_key: String,
    pub title: Option<String>,
    pub file_name: Option<String>,
    pub duration_millis: Option<u64>,
    pub size_bytes: Option<u64>,
    pub media_type: Option<PlexMediaType>,
}

impl fmt::Debug for PlexPlaylistUri {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PlexPlaylistUri")
            .field("machine_identifier", &self.machine_identifier)
            .field("rating_key", &self.rating_key)
            .field("title", &self.title)
            .field(
                "file_name",
                &self
                    .file_name
                    .as_ref()
                    .map(|_| sorotte_secret::REDACTED_SECRET),
            )
            .field("duration_millis", &self.duration_millis)
            .field("size_bytes", &self.size_bytes)
            .field("media_type", &self.media_type)
            .finish()
    }
}

impl fmt::Display for PlexPlaylistUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_plex_playlist_uri(self))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlexMatchedItem {
    pub rating_key: String,
    pub title: String,
    pub media_type: PlexMediaType,
    pub duration_millis: Option<u64>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct PlexMediaSearchResult {
    pub rating_key: String,
    pub title: String,
    pub parent_title: Option<String>,
    pub grandparent_title: Option<String>,
    pub media_type: PlexMediaType,
    pub duration_millis: Option<u64>,
    pub file_paths: Vec<String>,
}

impl fmt::Debug for PlexMediaSearchResult {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PlexMediaSearchResult")
            .field("rating_key", &self.rating_key)
            .field("title", &self.title)
            .field("parent_title", &self.parent_title)
            .field("grandparent_title", &self.grandparent_title)
            .field("media_type", &self.media_type)
            .field("duration_millis", &self.duration_millis)
            .field("file_paths_count", &self.file_paths.len())
            .finish()
    }
}

impl PlexMediaSearchResult {
    pub fn into_matched_item(self) -> PlexMatchedItem {
        PlexMatchedItem {
            rating_key: self.rating_key,
            title: self.title,
            media_type: self.media_type,
            duration_millis: self.duration_millis,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct PlexPlayablePart {
    pub id: String,
    pub key: String,
    pub file_name: Option<String>,
    pub duration_millis: Option<u64>,
    pub size_bytes: Option<u64>,
    pub container: Option<String>,
}

impl fmt::Debug for PlexPlayablePart {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PlexPlayablePart")
            .field("id", &self.id)
            .field("key", &sorotte_secret::REDACTED_SECRET)
            .field(
                "file_name",
                &self
                    .file_name
                    .as_ref()
                    .map(|_| sorotte_secret::REDACTED_SECRET),
            )
            .field("duration_millis", &self.duration_millis)
            .field("size_bytes", &self.size_bytes)
            .field("container", &self.container)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlexMediaMetadata {
    pub rating_key: String,
    pub title: String,
    pub media_type: PlexMediaType,
    pub duration_millis: Option<u64>,
    pub parts: Vec<PlexPlayablePart>,
}

pub fn is_plex_playlist_uri(value: &str) -> bool {
    value
        .trim_start()
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("plex://"))
}

pub fn parse_plex_playlist_uri(value: &str) -> PlexResult<PlexPlaylistUri> {
    let value = value.trim();
    if !is_plex_playlist_uri(value) {
        return Err(PlexError::InvalidResponse(
            "Plex playlist URI must use the plex:// scheme".to_owned(),
        ));
    }
    if redact_plex_token(value) != value {
        return Err(PlexError::InvalidResponse(
            "Plex playlist URI must not include a token".to_owned(),
        ));
    }

    let rest = &value[7..];
    let (authority_and_path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (machine_identifier, path) = authority_and_path
        .split_once('/')
        .unwrap_or((authority_and_path, ""));
    let machine_identifier = percent_decode_lossy(machine_identifier).trim().to_owned();
    if machine_identifier.is_empty() {
        return Err(PlexError::InvalidResponse(
            "Plex playlist URI is missing a machine identifier".to_owned(),
        ));
    }
    let path = path.trim_matches('/');
    if path.eq_ignore_ascii_case("metadata") {
        return Err(PlexError::InvalidResponse(
            "Plex playlist URI is missing a rating key".to_owned(),
        ));
    }
    let Some(rating_key) = path.strip_prefix("metadata/") else {
        return Err(PlexError::InvalidResponse(
            "Plex playlist URI must contain /metadata/{ratingKey}".to_owned(),
        ));
    };
    let rating_key = percent_decode_lossy(rating_key.trim_matches('/'))
        .trim()
        .to_owned();
    if rating_key.is_empty() {
        return Err(PlexError::InvalidResponse(
            "Plex playlist URI is missing a rating key".to_owned(),
        ));
    }

    let mut parsed = PlexPlaylistUri {
        machine_identifier,
        rating_key,
        title: None,
        file_name: None,
        duration_millis: None,
        size_bytes: None,
        media_type: None,
    };
    for (key, raw_value) in parse_query_pairs_lossy(query) {
        let key = key.trim().to_ascii_lowercase();
        if key.contains("token") {
            return Err(PlexError::InvalidResponse(
                "Plex playlist URI must not include a token".to_owned(),
            ));
        }
        match key.as_str() {
            "title" => {
                parsed.title = non_empty_string(raw_value);
            }
            "file" => {
                parsed.file_name = non_empty_string(
                    raw_value.and_then(|value| path_file_name(&value).or(Some(value))),
                );
            }
            "duration" => {
                parsed.duration_millis = raw_value
                    .as_deref()
                    .and_then(|value| value.trim().parse::<u64>().ok());
            }
            "size" => {
                parsed.size_bytes = raw_value
                    .as_deref()
                    .and_then(|value| value.trim().parse::<u64>().ok());
            }
            "type" => {
                parsed.media_type = raw_value
                    .as_deref()
                    .and_then(plex_playlist_media_type_from_value);
            }
            _ => {}
        }
    }
    Ok(parsed)
}

pub fn format_plex_playlist_uri(value: &PlexPlaylistUri) -> String {
    let mut output = format!(
        "plex://{}/metadata/{}",
        percent_encode_path_segment(&value.machine_identifier),
        percent_encode_path_segment(&value.rating_key)
    );
    let mut query: Vec<(&str, String)> = Vec::new();
    if let Some(title) = value
        .title
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        query.push(("title", title.to_owned()));
    }
    if let Some(file_name) = value
        .file_name
        .as_deref()
        .and_then(path_file_name)
        .filter(|value| !value.trim().is_empty())
    {
        query.push(("file", file_name));
    } else if let Some(file_name) = value
        .file_name
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        query.push(("file", file_name.to_owned()));
    }
    let duration = value.duration_millis.map(|value| value.to_string());
    if let Some(duration) = duration.as_deref() {
        query.push(("duration", duration.to_owned()));
    }
    let size = value.size_bytes.map(|value| value.to_string());
    if let Some(size) = size.as_deref() {
        query.push(("size", size.to_owned()));
    }
    if let Some(media_type) = value
        .media_type
        .and_then(PlexMediaType::as_playlist_uri_type)
    {
        query.push(("type", media_type.to_owned()));
    }
    if !query.is_empty() {
        output.push('?');
        output.push_str(
            &query
                .into_iter()
                .map(|(key, item)| format!("{key}={}", percent_encode_query_value(&item)))
                .collect::<Vec<_>>()
                .join("&"),
        );
    }
    output
}

pub fn playlist_uri_for_metadata(
    machine_identifier: &str,
    metadata: &PlexMediaMetadata,
    duration_hint_millis: Option<u64>,
) -> PlexResult<PlexPlaylistUri> {
    playlist_uri_for_metadata_with_hint(
        machine_identifier,
        metadata,
        PlexPartSelectionHint {
            duration_millis: duration_hint_millis,
            ..PlexPartSelectionHint::default()
        },
    )
}

fn playlist_uri_for_metadata_with_hint(
    machine_identifier: &str,
    metadata: &PlexMediaMetadata,
    hint: PlexPartSelectionHint<'_>,
) -> PlexResult<PlexPlaylistUri> {
    let preferred_part = choose_playable_part(metadata, hint)?;
    Ok(PlexPlaylistUri {
        machine_identifier: machine_identifier.to_owned(),
        rating_key: metadata.rating_key.clone(),
        title: Some(metadata.title.clone()),
        file_name: preferred_part.file_name.clone(),
        duration_millis: preferred_part.duration_millis.or(metadata.duration_millis),
        size_bytes: preferred_part.size_bytes,
        media_type: Some(metadata.media_type),
    })
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PlexPartSelectionHint<'a> {
    pub file_name: Option<&'a str>,
    pub size_bytes: Option<u64>,
    pub duration_millis: Option<u64>,
}

pub fn choose_playable_part(
    metadata: &PlexMediaMetadata,
    hint: PlexPartSelectionHint<'_>,
) -> PlexResult<PlexPlayablePart> {
    if !metadata.media_type.is_video_watch_type() {
        return Err(PlexError::InvalidResponse(format!(
            "Plex metadata {} is not playable video media",
            metadata.rating_key
        )));
    }
    select_video_part(&metadata.rating_key, &metadata.parts, hint).cloned()
}

/// Rank the available versions of a single video after the caller has
/// filtered out unsupported parts and validated access to the item.
pub fn select_video_part<'a>(
    rating_key: &str,
    parts: &'a [PlexPlayablePart],
    hint: PlexPartSelectionHint<'_>,
) -> PlexResult<&'a PlexPlayablePart> {
    let mut candidates = parts
        .iter()
        .filter(|part| !part.key.trim().is_empty())
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return Err(PlexError::InvalidResponse(format!(
            "Plex metadata {} did not include a playable part",
            rating_key
        )));
    }

    if let Some(file_name) = hint.file_name.and_then(part_selection_basename) {
        let exact = candidates
            .iter()
            .copied()
            .filter(|part| {
                part.file_name.as_deref().and_then(part_selection_basename) == Some(file_name)
            })
            .collect::<Vec<_>>();
        if exact.is_empty() {
            let folded_file_name = file_name.to_ascii_lowercase();
            let folded = candidates
                .iter()
                .copied()
                .filter(|part| {
                    part.file_name
                        .as_deref()
                        .and_then(part_selection_basename)
                        .is_some_and(|name| name.to_ascii_lowercase() == folded_file_name)
                })
                .collect::<Vec<_>>();
            if !folded.is_empty() {
                candidates = folded;
            }
        } else {
            candidates = exact;
        }
    }

    if let Some(size_bytes) = hint.size_bytes {
        let exact = candidates
            .iter()
            .copied()
            .filter(|part| part.size_bytes == Some(size_bytes))
            .collect::<Vec<_>>();
        if !exact.is_empty() {
            candidates = exact;
        }
    }

    if let Some(duration_millis) = hint.duration_millis
        && let Some(best_difference) = candidates
            .iter()
            .filter_map(|part| {
                part.duration_millis
                    .map(|part_duration| part_duration.abs_diff(duration_millis))
            })
            .min()
    {
        candidates.retain(|part| {
            part.duration_millis.is_some_and(|part_duration| {
                part_duration.abs_diff(duration_millis) == best_difference
            })
        });
    }

    if let [part] = candidates.as_slice() {
        return Ok(*part);
    }
    Err(ambiguous_playable_parts_error(rating_key, candidates.len()))
}

fn part_selection_basename(path: &str) -> Option<&str> {
    path.rsplit(['/', '\\'])
        .next()
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

pub fn media_search_query_for_file(file: &LocalFileUpdate) -> String {
    normalized_title_stem(&file.name)
}

pub fn choose_best_media_match(
    file: &LocalFileUpdate,
    results: &[PlexMediaSearchResult],
) -> Option<PlexMatchedItem> {
    let query = media_search_query_for_file(file);
    let file_duration_millis = file.duration_seconds.and_then(seconds_to_millis);
    let mut scored = results
        .iter()
        .filter(|result| result.media_type.is_video_watch_type())
        .map(|result| {
            let title = normalized_title_stem(&result.title);
            let mut score = 30_i64;
            if title == query {
                score += 50;
            } else if !query.is_empty() && title.contains(&query) {
                score += 30;
            } else if !title.is_empty() && query.contains(&title) {
                score += 20;
            }
            if let (Some(file_duration), Some(result_duration)) =
                (file_duration_millis, result.duration_millis)
            {
                let delta = result_duration.abs_diff(file_duration);
                if delta <= 30_000 {
                    score += 35;
                } else if delta <= 90_000 {
                    score += 20;
                } else if delta > 10 * 60_000 {
                    score -= 30;
                }
            }
            (score, result)
        })
        .collect::<Vec<_>>();
    scored.sort_by(|(left_score, left), (right_score, right)| {
        right_score
            .cmp(left_score)
            .then_with(|| left.title.cmp(&right.title))
            .then_with(|| left.rating_key.cmp(&right.rating_key))
    });
    let (best_score, best) = scored.first()?;
    if *best_score < 50 {
        return None;
    }
    if let Some((second_score, _)) = scored.get(1)
        && best_score - second_score < 10
    {
        return None;
    }
    Some((*best).clone().into_matched_item())
}

/// A file search may identify one item, justify looking for a renamed copy,
/// or leave no safe automatic choice. Never break a filename tie by size.
pub enum FileSearchDecision {
    Matched(PlexMatchedItem),
    SearchSize { bytes: u64, duration_millis: u64 },
    Ambiguous,
    Missing,
}

pub fn file_search_decision(
    file: &LocalFileUpdate,
    results: &[PlexMediaSearchResult],
    size: Option<u64>,
    duration_millis: Option<u64>,
) -> FileSearchDecision {
    if let Some(item) = choose_file_path_media_match(file, results) {
        return FileSearchDecision::Matched(item);
    }
    if let Some(name) = media_file_name_for_file(file)
        && results.iter().any(|item| {
            item.media_type.is_video_watch_type()
                && item.file_paths.iter().any(|path| {
                    path_file_name(path).is_some_and(|part| part.eq_ignore_ascii_case(&name))
                })
        })
    {
        return FileSearchDecision::Ambiguous;
    }
    match (size, duration_millis) {
        (Some(bytes), Some(duration_millis)) if bytes > 0 && duration_millis > 0 => {
            FileSearchDecision::SearchSize {
                bytes,
                duration_millis,
            }
        }
        _ => FileSearchDecision::Missing,
    }
}

pub const PART_SEARCH_PAGE_SIZE: usize = 16;

/// A full page with no total could hide another matching part.
pub fn complete_part_search_page(rows: usize, total: Option<u64>, size: Option<u64>) -> bool {
    rows <= PART_SEARCH_PAGE_SIZE
        && (total.is_some() || rows < PART_SEARCH_PAGE_SIZE)
        && total.or(size) == Some(rows as u64)
}

pub fn choose_file_path_media_match(
    file: &LocalFileUpdate,
    results: &[PlexMediaSearchResult],
) -> Option<PlexMatchedItem> {
    let mut path_matches = results
        .iter()
        .filter(|result| {
            result.media_type.is_video_watch_type()
                && result
                    .file_paths
                    .iter()
                    .any(|plex_path| local_file_path_matches_plex_path(file, plex_path))
        })
        .collect::<Vec<_>>();
    path_matches.sort_by(|left, right| left.rating_key.cmp(&right.rating_key));
    path_matches.dedup_by(|left, right| left.rating_key == right.rating_key);
    if path_matches.len() == 1 {
        return Some(path_matches[0].clone().into_matched_item());
    }

    let local_file_name = media_file_name_for_file(file).map(|name| normalize_file_name(&name))?;
    let mut basename_matches = results
        .iter()
        .filter(|result| {
            result.media_type.is_video_watch_type()
                && result.file_paths.iter().any(|plex_path| {
                    path_file_name(plex_path)
                        .as_deref()
                        .map(normalize_file_name)
                        .is_some_and(|name| name == local_file_name)
                })
        })
        .collect::<Vec<_>>();
    basename_matches.sort_by(|left, right| left.rating_key.cmp(&right.rating_key));
    basename_matches.dedup_by(|left, right| left.rating_key == right.rating_key);
    if basename_matches.len() == 1 {
        return Some(basename_matches[0].clone().into_matched_item());
    }
    None
}

pub fn library_section_media_type_filters(library_type: &str) -> Vec<&'static str> {
    match library_type.trim().to_ascii_lowercase().as_str() {
        "movie" => vec!["1"],
        "show" => vec!["4"],
        "artist" | "photo" => Vec::new(),
        _ => vec!["1", "4"],
    }
}

fn percent_encode_fragment_value(value: &str) -> String {
    let mut output = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            output.push(byte as char);
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

fn percent_encode_path_segment(value: &str) -> String {
    percent_encode_fragment_value(value)
}

fn percent_encode_query_value(value: &str) -> String {
    percent_encode_fragment_value(value)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
        {
            decoded.push((high << 4) | low);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn parse_query_pairs_lossy(query: &str) -> Vec<(String, Option<String>)> {
    query
        .split('&')
        .filter(|part| !part.trim().is_empty())
        .map(|part| {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            (
                percent_decode_lossy(key),
                (!value.is_empty()).then(|| percent_decode_lossy(value)),
            )
        })
        .collect()
}

fn non_empty_string(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn plex_playlist_media_type_from_value(value: &str) -> Option<PlexMediaType> {
    match value.trim().to_ascii_lowercase().as_str() {
        "movie" => Some(PlexMediaType::Movie),
        "episode" => Some(PlexMediaType::Episode),
        _ => None,
    }
}

pub fn redact_plex_token(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut remaining = value;
    loop {
        let Some((match_start, pattern_len, header_style)) = find_plex_token_pattern(remaining)
        else {
            output.push_str(remaining);
            break;
        };
        output.push_str(&remaining[..match_start + pattern_len]);
        let mut value_start = match_start + pattern_len;
        if header_style {
            while remaining
                .as_bytes()
                .get(value_start)
                .is_some_and(u8::is_ascii_whitespace)
            {
                output.push(remaining.as_bytes()[value_start] as char);
                value_start += 1;
            }
        }
        output.push_str("<redacted>");
        let value_end = plex_token_value_end(&remaining[value_start..]) + value_start;
        remaining = &remaining[value_end..];
    }
    output
}

fn find_plex_token_pattern(value: &str) -> Option<(usize, usize, bool)> {
    let lower = value.to_ascii_lowercase();
    [
        ("x-plex-token=", false),
        ("x-plex-token%3d", false),
        ("x%2dplex%2dtoken=", false),
        ("x%2dplex%2dtoken%3d", false),
        ("x-plex-token:", true),
        ("x-plex-token%3a", true),
        ("x%2dplex%2dtoken:", true),
        ("x%2dplex%2dtoken%3a", true),
    ]
    .into_iter()
    .filter_map(|(pattern, header_style)| {
        lower
            .find(pattern)
            .map(|index| (index, pattern.len(), header_style))
    })
    .min_by_key(|(index, _, _)| *index)
}

fn plex_token_value_end(value: &str) -> usize {
    value
        .char_indices()
        .find_map(|(index, ch)| {
            matches!(
                ch,
                '&' | '"' | '\'' | ')' | '(' | '[' | ']' | '{' | '}' | '\r' | '\n' | ' ' | '\t'
            )
            .then_some(index)
        })
        .unwrap_or(value.len())
}

fn normalize_path_key(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("/")
        .to_ascii_lowercase()
}

fn media_file_name_for_file(file: &LocalFileUpdate) -> Option<String> {
    file.path
        .as_deref()
        .and_then(path_file_name)
        .or_else(|| path_file_name(&file.name))
        .filter(|value| !value.trim().is_empty())
}

fn path_file_name(path: &str) -> Option<String> {
    path.replace('\\', "/")
        .rsplit('/')
        .next()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

fn normalize_file_name(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

fn local_file_path_matches_plex_path(file: &LocalFileUpdate, plex_path: &str) -> bool {
    let Some(local_path) = file
        .path
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    else {
        return false;
    };
    let local = normalize_path_key(local_path);
    let plex = normalize_path_key(plex_path);
    if local.is_empty() || plex.is_empty() {
        return false;
    }
    if local == plex {
        return true;
    }

    let local_suffixes = normalized_path_suffixes(&local);
    let plex_suffixes = normalized_path_suffixes(&plex);
    local_suffixes.iter().any(|local_suffix| {
        local_suffix.contains('/')
            && plex_suffixes
                .iter()
                .any(|plex_suffix| plex_suffix == local_suffix)
    })
}

fn normalized_path_suffixes(normalized_path: &str) -> Vec<String> {
    let mut output = vec![normalized_path.to_owned()];
    if normalized_path.as_bytes().get(1) == Some(&b':')
        && normalized_path.as_bytes().get(2) == Some(&b'/')
    {
        output.push(normalized_path[3..].to_owned());
    }
    let parts = normalized_path
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    for index in 1..parts.len() {
        output.push(parts[index..].join("/"));
    }
    output.sort();
    output.dedup();
    output
}

fn normalized_title_stem(name: &str) -> String {
    let file_name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(name);
    let mut output = String::new();
    let mut bracket_depth = 0_usize;
    for ch in file_name.chars() {
        match ch {
            '[' | '(' | '{' => bracket_depth = bracket_depth.saturating_add(1),
            ']' | ')' | '}' => bracket_depth = bracket_depth.saturating_sub(1),
            _ if bracket_depth > 0 => {}
            _ if ch.is_ascii_alphanumeric() => output.push(ch.to_ascii_lowercase()),
            _ => output.push(' '),
        }
    }
    output.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn seconds_to_millis(seconds: f64) -> Option<u64> {
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    Some((seconds * 1000.0).round() as u64)
}

/// The caller supplies the complete set of equal-size candidates. A matching
/// duration can corroborate a unique result, never break a tie.
pub fn unique_size_match<T>(
    candidates: &[T],
    duration: u64,
    candidate_duration: impl FnOnce(&T) -> Option<u64>,
) -> Option<&T> {
    let [only] = candidates else { return None };
    size_match_duration(candidate_duration(only), duration).then_some(only)
}

/// Size alone cannot identify a renamed video. Require corroborating duration.
pub fn size_match_duration(candidate: Option<u64>, duration: u64) -> bool {
    duration > 0 && candidate.is_some_and(|ms| ms > 0 && ms.abs_diff(duration) <= 1000)
}
