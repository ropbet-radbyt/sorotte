//! Source ordering and filename aliases shared by native and browser clients.
use sorotte_plex::{is_plex_playlist_uri, parse_plex_playlist_uri};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MediaResolutionPriority {
    CurrentPlayer,
    LocalExact,
    IndexedLocal,
    AlternateMatch,
    StreamFallback,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalMediaSearchAliases {
    pub exact_file_name: Option<String>,
    pub fallback_title: Option<String>,
    pub direct_target: Option<String>,
}

impl LocalMediaSearchAliases {
    pub fn for_target(target: &str) -> Self {
        if !is_plex_playlist_uri(target) {
            return Self {
                direct_target: Some(target.to_owned()),
                ..Self::default()
            };
        }

        let Ok(uri) = parse_plex_playlist_uri(target) else {
            return Self::default();
        };
        let exact_file_name = uri.file_name.and_then(|file_name| {
            Path::new(&file_name)
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        });
        let fallback_title = uri
            .title
            .map(|title| title.trim().to_owned())
            .filter(|title| !title.is_empty())
            .filter(|title| exact_file_name.as_deref() != Some(title.as_str()));

        Self {
            exact_file_name,
            fallback_title,
            direct_target: None,
        }
    }

    pub fn ordered_candidates(&self) -> Vec<&str> {
        self.exact_file_name
            .iter()
            .chain(self.fallback_title.iter())
            .chain(self.direct_target.iter())
            .map(String::as_str)
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceDecision {
    Wait,
    Ready(MediaResolutionPriority),
    Exhausted,
}

pub fn choose_source(
    available: impl IntoIterator<Item = MediaResolutionPriority>,
    pending: impl IntoIterator<Item = MediaResolutionPriority>,
    wait_for_higher_priority: bool,
) -> SourceDecision {
    let best = available.into_iter().min();
    let waiting = pending.into_iter().min();
    match (best, waiting) {
        (None, None) => SourceDecision::Exhausted,
        (None, Some(_)) => SourceDecision::Wait,
        (Some(found), Some(next)) if wait_for_higher_priority && next < found => {
            SourceDecision::Wait
        }
        (Some(found), _) => SourceDecision::Ready(found),
    }
}

#[cfg(test)]
mod tests {
    use super::MediaResolutionPriority::{CurrentPlayer, LocalExact, StreamFallback};
    use super::SourceDecision::{Exhausted, Ready, Wait};
    use super::*;

    #[test]
    fn only_pending_sources_that_can_improve_the_result_block_a_choice() {
        assert_eq!(choose_source([StreamFallback], [LocalExact], true), Wait);
        assert_eq!(
            choose_source([StreamFallback], [LocalExact], false),
            Ready(StreamFallback)
        );
        assert_eq!(
            choose_source([StreamFallback, LocalExact], [LocalExact], true),
            Ready(LocalExact)
        );
        assert_eq!(
            choose_source([CurrentPlayer], [LocalExact], true),
            Ready(CurrentPlayer)
        );
        assert_eq!(choose_source([], [LocalExact], false), Wait);
        assert_eq!(choose_source([], [], true), Exhausted);
    }

    #[test]
    fn plex_search_uses_the_original_basename_then_the_title() {
        let aliases = LocalMediaSearchAliases::for_target(
            "plex://home/metadata/42?title=Episode.mkv&file=C%3A%5CShows%5COriginal.mkv",
        );
        assert_eq!(
            aliases.ordered_candidates(),
            ["Original.mkv", "Episode.mkv"]
        );
    }
}
