//! Ordered exact matches for a native inventory or a browser folder scan.
use crate::normalize_media_path;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
struct ExactTarget {
    key: String,
    folded_key: String,
    file_name: String,
    folded_file_name: String,
    has_path_context: bool,
}

fn media_match_inventory_exact_target(target: &str) -> Option<ExactTarget> {
    let target = target.trim();
    if target.is_empty() {
        return None;
    }
    let target_path = Path::new(target);
    let file_name = target_path
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())?;
    let file_name = if cfg!(windows) {
        file_name.to_ascii_lowercase()
    } else {
        file_name.to_owned()
    };
    let key = normalize_media_path(target_path);
    let has_path_context = target.contains('/')
        || target.contains('\\')
        || target_path.is_absolute()
        || target_path.components().count() > 1;
    Some(ExactTarget {
        folded_key: key.to_lowercase(),
        folded_file_name: file_name.to_lowercase(),
        key,
        file_name,
        has_path_context,
    })
}

fn media_match_inventory_path_target_rank(path: &str, target: &str) -> Option<usize> {
    if path == target {
        return Some(0);
    }
    let prefix = path
        .strip_suffix(target)
        .filter(|prefix| prefix.ends_with('/'));
    prefix.map(|_| 1)
}

fn media_match_inventory_exact_target_rank(
    normalized_path: &str,
    folded_path: &str,
    file_name: &str,
    folded_file_name: &str,
    target: &ExactTarget,
) -> Option<(usize, usize)> {
    if target.has_path_context {
        if let Some(target_rank) =
            media_match_inventory_path_target_rank(normalized_path, &target.key)
        {
            return Some((0, target_rank));
        }
        return media_match_inventory_path_target_rank(folded_path, &target.folded_key)
            .map(|target_rank| (1, target_rank));
    }
    if file_name == target.file_name {
        return Some((0, 2));
    }
    (folded_file_name == target.folded_file_name).then_some((1, 2))
}

type Rank = (usize, usize, usize, usize, usize);

/// Caller supplies the candidates within authorized roots. An equal rank
/// means the user must resolve the tie, regardless of enumeration order.
pub struct ExactMatches<T> {
    targets: Vec<ExactTarget>,
    best: Option<(Rank, T)>,
    count: usize,
}

pub struct ExactMatch<T> {
    pub candidate: T,
    pub exact_case: bool,
    pub count: usize,
}

impl<T> ExactMatches<T> {
    pub fn new<'a>(aliases: impl IntoIterator<Item = &'a str>) -> Self {
        Self {
            targets: aliases
                .into_iter()
                .filter_map(media_match_inventory_exact_target)
                .collect(),
            best: None,
            count: 0,
        }
    }

    pub fn consider(
        &mut self,
        path: &str,
        root_order: usize,
        depth: usize,
        open: impl FnOnce() -> Option<T>,
    ) {
        let Some(name) = Path::new(path).file_name().and_then(|n| n.to_str()) else {
            return;
        };
        let file_name = if cfg!(windows) {
            name.to_ascii_lowercase()
        } else {
            name.to_owned()
        };
        let folded_path = path.to_lowercase();
        let folded_file_name = file_name.to_lowercase();
        let ranks = self
            .targets
            .iter()
            .enumerate()
            .filter_map(|(alias, target)| {
                media_match_inventory_exact_target_rank(
                    path,
                    &folded_path,
                    &file_name,
                    &folded_file_name,
                    target,
                )
                .map(|(case, kind)| (alias, case, kind, root_order, depth))
            });
        let Some(rank) = ranks.min() else {
            return;
        };
        let Some(candidate) = open() else { return };
        match &self.best {
            Some((best, _)) if *best < rank => {}
            Some((best, _)) if *best == rank => self.count += 1,
            _ => {
                self.best = Some((rank, candidate));
                self.count = 1;
            }
        }
    }

    pub fn finish(self) -> Option<ExactMatch<T>> {
        let (rank, candidate) = self.best?;
        Some(ExactMatch {
            candidate,
            exact_case: rank.1 == 0,
            count: self.count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_readable_path_suffix_beats_an_earlier_roots_fallback_name() {
        let mut hits = ExactMatches::new(["season/show.mkv", "fallback.mkv"]);
        hits.consider("other/show.mkv", 0, 1, || panic!("unrelated path"));
        hits.consider("fallback.mkv", 0, 1, || Some(1));
        hits.consider("season/show.mkv", 1, 2, || None);
        hits.consider("tv/season/show.mkv", 2, 3, || Some(2));
        let hit = hits.finish().unwrap();
        assert_eq!((hit.candidate, hit.count), (2, 1));
    }

    #[test]
    fn unicode_case_variants_are_fallbacks_for_names_and_relative_paths() {
        for alias in ["été.mkv", "série/été.mkv"] {
            let mut hits = ExactMatches::new([alias]);
            hits.consider("media/SÉRIE/ÉTÉ.mkv", 0, 2, || Some(1));
            let hit = hits.finish().expect("case variant should be a fallback");
            assert!(!hit.exact_case);

            let mut hits = ExactMatches::new([alias]);
            hits.consider("media/SÉRIE/ÉTÉ.mkv", 0, 2, || Some(1));
            hits.consider("media/série/été.mkv", 1, 2, || Some(2));
            let hit = hits.finish().unwrap();
            assert!(hit.exact_case);
            assert_eq!(hit.candidate, 2);
        }
    }

    #[test]
    fn folder_order_then_depth_break_ties_but_enumeration_order_does_not() {
        let mut hits = ExactMatches::new(["show.mkv"]);
        hits.consider("show.mkv", 1, 1, || Some(1));
        hits.consider("a/b/show.mkv", 0, 3, || Some(2));
        hits.consider("a/show.mkv", 0, 2, || Some(3));
        hits.consider("b/show.mkv", 0, 2, || Some(4));
        let hit = hits.finish().unwrap();
        assert_eq!(hit.count, 2);
    }
}
