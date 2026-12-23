//! Translate tab-local metadata into the shared resolver's inputs. Candidate
//! indices identify browser-owned files or authorized Plex media parts.
use serde::Deserialize;
use serde_json::{Value, json};
use sorotte_client_core::media_resolution::{
    LocalMediaSearchAliases, MediaResolutionPriority as Priority, SourceDecision, choose_source,
};
use sorotte_media_match::ExactMatches;
use sorotte_player_api::LocalFileUpdate;
use sorotte_plex::{
    FileSearchDecision, PlexMediaSearchResult, PlexMediaType, PlexPartSelectionHint,
    PlexPlayablePart, PlexPlaylistUri, file_search_decision, format_plex_playlist_uri,
    parse_plex_playlist_uri, seconds_to_millis, select_video_part, size_match_duration,
    unique_size_match,
};

pub fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .split('?')
        .next()
        .unwrap_or_default()
}

#[derive(Deserialize)]
pub struct Entry {
    #[serde(default)]
    name: String,
    key: String,
    file: Option<String>,
    plex: Option<String>,
}

#[derive(Deserialize)]
struct Reference {
    machine: String,
    key: String,
}

impl Reference {
    fn valid(&self) -> bool {
        !self.machine.is_empty()
            && self
                .machine
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            && (1..=20).contains(&self.key.len())
            && self.key.bytes().all(|b| b.is_ascii_digit())
    }
}

#[derive(Deserialize)]
pub struct Media {
    pub name: String,
    pub size: Option<u64>,
    pub duration: Option<f64>,
    plex: Option<Reference>,
}

impl Media {
    pub fn playlist_key(self, supports_plex: bool) -> Option<String> {
        let Some(reference) = self.plex else {
            return Some(self.name);
        };
        if !supports_plex || !reference.valid() {
            return None;
        }
        Some(format_plex_playlist_uri(&PlexPlaylistUri {
            machine_identifier: reference.machine,
            rating_key: reference.key,
            file_name: Some(self.name),
            size_bytes: self.size,
            duration_millis: self
                .duration
                .filter(|ms| *ms > 0.0)
                .map(|ms| ms.round() as u64),
            title: None,
            media_type: None,
        }))
    }
}

pub fn target(item: Option<Entry>, peers: Vec<Media>) -> Value {
    // Compare canonical spellings without rewriting the room key or local file name.
    let nfc = icu_normalizer::ComposingNormalizerBorrowed::new_nfc();
    let files = Vec::from_iter(
        peers
            .iter()
            .filter(|p| !p.name.contains("://") && !basename(&p.name).is_empty()),
    );
    let uri = item.as_ref().and_then(|e| e.plex.as_deref());
    let parsed = uri.and_then(|value| parse_plex_playlist_uri(value).ok());
    if uri.is_some() && parsed.is_none() {
        return Value::Null;
    }
    let aliases = uri.map(LocalMediaSearchAliases::for_target);
    let name = if let Some(entry) = &item {
        if uri.is_none() && entry.file.as_deref().is_some_and(|s| s.contains("://")) {
            return Value::Null;
        }
        aliases
            .as_ref()
            .and_then(|a| a.exact_file_name.as_deref())
            .unwrap_or(&entry.name)
    } else {
        let Some(first) = files.first() else {
            return Value::Null;
        };
        let name = basename(&first.name);
        let canonical = nfc.normalize(name);
        if files
            .iter()
            .any(|f| nfc.normalize(basename(&f.name)) != canonical)
        {
            return Value::Null;
        }
        name
    };
    let mut size = parsed.as_ref().and_then(|p| p.size_bytes).unwrap_or(0);
    let listed_duration = parsed
        .as_ref()
        .and_then(|p| p.duration_millis)
        .filter(|&ms| ms > 0);
    let mut shortest = listed_duration.unwrap_or(u64::MAX);
    let mut longest = listed_duration.unwrap_or(0);
    let mut conflict = false;
    // The folder resolver accepts Unicode case variants. Include their
    // size and duration evidence before it can select a conflicting copy.
    let folded = nfc.normalize(name).to_lowercase();
    for peer in files
        .into_iter()
        .filter(|p| nfc.normalize(basename(&p.name)).to_lowercase() == folded)
    {
        if let Some(bytes) = peer.size.filter(|v| *v > 0) {
            if size == 0 {
                size = bytes;
            } else if size != bytes {
                conflict = true;
            }
        }
        if let Some(ms) = peer.duration.and_then(seconds_to_millis).filter(|v| *v > 0) {
            shortest = shortest.min(ms);
            longest = longest.max(ms);
        }
    }
    // A middle value can agree with both extremes even when the two
    // extremes disagree. Check the entire range regardless of roster order.
    conflict |= longest > 0 && !size_match_duration(Some(shortest), longest);
    let duration = listed_duration.unwrap_or(longest);
    let reference = parsed.map(|p| Reference {
        machine: p.machine_identifier,
        key: p.rating_key,
    });
    if reference.as_ref().is_some_and(|r| !r.valid()) {
        return Value::Null;
    }
    let local_names = aliases
        .as_ref()
        .map_or_else(Default::default, |a| a.ordered_candidates());
    json!({
        "key": item.as_ref().map_or(name, |e| &e.key),
        "name": name,
        "aliases": local_names,
        "legacy": item.is_none(),
        "plex": uri,
        "reference": reference.map(|r| json!({"machine": r.machine, "key": r.key})),
        "size": size,
        "duration": duration,
        "conflict": conflict,
    })
}

#[derive(Deserialize)]
pub struct Target {
    name: String,
    #[serde(default)]
    aliases: Vec<String>,
    reference: Option<Reference>,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    duration: u64,
    #[serde(default)]
    conflict: bool,
}

#[derive(Deserialize)]
pub struct Local {
    name: String,
    size: u64,
    root: usize,
    depth: usize,
    duration: Option<u64>,
}

pub fn local(target: Target, files: Vec<Local>) -> Value {
    if target.conflict {
        return json!({});
    }
    let names = if target.aliases.is_empty() {
        vec![target.name]
    } else {
        target.aliases
    };
    let mut hits = ExactMatches::new(names.iter().map(String::as_str));
    for (i, file) in files.iter().enumerate() {
        if target.size == 0 || file.size == target.size {
            hits.consider(&file.name, file.root, file.depth, || Some(i));
        }
    }
    match hits.finish() {
        Some(hit) if hit.count == 1 => json!({"index":hit.candidate}),
        Some(_) => json!({"ambiguous":true}),
        None if target.reference.is_some_and(|r| r.valid())
            && target.size > 0
            && target.duration > 0 =>
        {
            let candidates = Vec::from_iter(
                files
                    .iter()
                    .enumerate()
                    .filter(|(_, file)| file.size == target.size),
            );
            let hit = unique_size_match(&candidates, target.duration, |(_, file)| file.duration);
            json!({"index": hit.map(|(index, _)| index), "trySize": candidates.is_empty(),
                "ambiguous": candidates.len() > 1})
        }
        None => json!({"ambiguous":false}),
    }
}

pub fn source(scanning: bool, local: bool, plex: bool) -> Value {
    let ready = [
        local.then_some(Priority::LocalExact),
        plex.then_some(Priority::StreamFallback),
    ];
    json!(match choose_source(
        ready.into_iter().flatten(),
        scanning.then_some(Priority::LocalExact),
        true
    ) {
        SourceDecision::Wait => "wait",
        SourceDecision::Ready(Priority::StreamFallback) => "plex",
        SourceDecision::Ready(_) => "local",
        SourceDecision::Exhausted => "missing",
    })
}

#[derive(Deserialize)]
pub struct Part {
    kind: Option<String>,
    id: String,
    name: String,
    size: u64,
    duration: u64,
    key: String,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Search {
    Item,
    File,
    MediaSize,
}

impl Part {
    fn media_type(&self) -> PlexMediaType {
        PlexMediaType::from_plex_type(self.kind.as_deref().unwrap_or_default())
    }
}

pub fn parts(target: Target, parts: Vec<Part>, mode: Search) -> Value {
    // The adapter supplies only complete search results. Account access and
    // the Direct Play URL never cross this boundary.
    if target.conflict
        || parts
            .iter()
            .any(|p| p.kind.is_some() && !p.media_type().is_video_watch_type())
    {
        return json!({});
    }
    if mode == Search::MediaSize {
        let duration = |part: &Part| (part.size == target.size).then_some(part.duration);
        let unique =
            target.size != 0 && unique_size_match(&parts, target.duration, duration).is_some();
        return json!({"index": unique.then_some(0)});
    }
    let mut candidates = Vec::from_iter(parts.iter().enumerate().filter(|(_, p)| {
        (target.size == 0 || p.size == 0 || target.size == p.size)
            && (target.duration == 0
                || p.duration == 0
                || size_match_duration(Some(p.duration), target.duration))
    }));
    if mode == Search::File {
        let results = Vec::from_iter(candidates.iter().map(|(_, p)| PlexMediaSearchResult {
            rating_key: p.key.clone(),
            title: String::new(),
            parent_title: None,
            grandparent_title: None,
            media_type: p.media_type(),
            duration_millis: Some(p.duration),
            file_paths: vec![p.name.clone()],
        }));
        match file_search_decision(
            &LocalFileUpdate::new(&target.name),
            &results,
            Some(target.size),
            Some(target.duration),
        ) {
            FileSearchDecision::Matched(item) => {
                candidates.retain(|(_, p)| p.key == item.rating_key)
            }
            FileSearchDecision::SearchSize { .. } => return json!({"trySize": true}),
            FileSearchDecision::Missing | FileSearchDecision::Ambiguous => return json!({}),
        }
    }
    let Some((_, first)) = candidates.first() else {
        return json!({});
    };
    let versions = Vec::from_iter(candidates.iter().map(|(_, p)| PlexPlayablePart {
        id: p.id.clone(),
        key: p.id.clone(),
        file_name: Some(p.name.clone()),
        duration_millis: (p.duration > 0).then_some(p.duration),
        size_bytes: (p.size > 0).then_some(p.size),
        container: None,
    }));
    let hint = PlexPartSelectionHint {
        file_name: Some(&target.name),
        size_bytes: (target.size > 0).then_some(target.size),
        duration_millis: (target.duration > 0).then_some(target.duration),
    };
    let selected = select_video_part(&first.key, &versions, hint).ok();
    // The browser owns the URLs. Return the exact input slot even if two
    // versions in the server response have the same part identifier.
    let index = selected
        .and_then(|part| versions.iter().position(|v| v == part))
        .map(|slot| candidates[slot].0);
    json!({"index": index})
}
