use super::*;
use sorotte_media_match::{ExactMatch, ExactMatches};
use std::collections::VecDeque;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StartupMediaSearchResolution {
    pub(crate) file: Option<String>,
    pub(crate) warning_lines: Vec<String>,
}

pub(crate) fn apply_stored_media_search_startup_file_fallback_if_missing(
    overrides: &mut SyncplayClientArgOverrides,
    settings: Option<&StoredClientSettings>,
) {
    let resolution =
        resolve_startup_file_with_media_search_fallback(overrides.file.as_deref(), settings);
    for line in resolution.warning_lines {
        eprintln!("{line}");
    }
    overrides.file = resolution.file;
}

pub(crate) fn resolve_startup_file_with_media_search_fallback(
    requested_file: Option<&str>,
    settings: Option<&StoredClientSettings>,
) -> StartupMediaSearchResolution {
    let Some(requested_file) = requested_file
        .map(str::trim)
        .filter(|file| !file.is_empty())
    else {
        return StartupMediaSearchResolution::default();
    };

    let requested_path = Path::new(requested_file);
    if requested_file.contains("://")
        || requested_file.starts_with("magnet:")
        || requested_path.is_file()
        || requested_path.is_absolute()
    {
        return StartupMediaSearchResolution {
            file: Some(requested_file.to_owned()),
            warning_lines: Vec::new(),
        };
    }

    let Some(settings) = settings else {
        return StartupMediaSearchResolution {
            file: Some(requested_file.to_owned()),
            warning_lines: Vec::new(),
        };
    };
    let playback = ClientConfig::resolve(settings).config.playback;
    if playback.media_search_directories.is_empty() {
        return StartupMediaSearchResolution {
            file: Some(requested_file.to_owned()),
            warning_lines: Vec::new(),
        };
    }

    let simple_file_name = requested_path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| *name == requested_file);

    let first_file_timeout_seconds = playback.first_file_timeout.get();
    let folder_timeout_seconds = playback.folder_search_timeout.get();
    let warning_threshold_seconds = playback.folder_search_warning_threshold.get();
    let warning_repeat_interval_seconds = playback.folder_search_double_check_interval.get();

    let mut warning_lines = Vec::new();
    for directory_path in &playback.media_search_directories {
        let directory = directory_path.display();
        if !directory_path.is_dir() {
            warning_lines.push(format!(
                "warning: mediaSearchDirectories ignored missing media directory '{directory}'",
            ));
            continue;
        }

        let direct_candidate = directory_path.join(requested_file);
        if direct_candidate.is_file() {
            return StartupMediaSearchResolution {
                file: Some(direct_candidate.to_string_lossy().into_owned()),
                warning_lines,
            };
        }

        let Some(simple_file_name) = simple_file_name else {
            continue;
        };

        if first_file_timeout_seconds <= 0.0 {
            warning_lines.push(format!(
                "warning: mediaSearchDirectories skipped recursive startup-file search in '{directory}' because folderSearchFirstFileTimeout is 0",
            ));
            continue;
        }

        let first_probe_started = Instant::now();
        if std::fs::read_dir(directory_path).is_err() {
            warning_lines.push(format!(
                "warning: mediaSearchDirectories could not access media directory '{directory}'",
            ));
            continue;
        }
        if first_probe_started.elapsed().as_secs_f64() > first_file_timeout_seconds {
            warning_lines.push(format!(
                "warning: mediaSearchDirectories skipped recursive startup-file search in '{directory}' because folderSearchFirstFileTimeout was exceeded",
            ));
            continue;
        }

        if folder_timeout_seconds <= 0.0 {
            warning_lines.push(format!(
                "warning: mediaSearchDirectories aborted recursive startup-file search in '{directory}' because folderSearchTimeout is 0",
            ));
            continue;
        }

        if let Some(found) = search_media_directories_for_startup_file_name(
            directory_path,
            simple_file_name,
            folder_timeout_seconds,
            warning_threshold_seconds,
            warning_repeat_interval_seconds,
            &mut warning_lines,
        ) {
            if found.count > 1 {
                warning_lines.push(format!(
                    "warning: ambiguous startup file '{simple_file_name}' in '{directory}' ({} equally ranked copies). Specify a path to choose one.",
                    found.count
                ));
                break;
            }
            return StartupMediaSearchResolution {
                file: Some(found.candidate.to_string_lossy().into_owned()),
                warning_lines,
            };
        }
    }

    StartupMediaSearchResolution {
        file: Some(requested_file.to_owned()),
        warning_lines,
    }
}

fn search_media_directories_for_startup_file_name(
    root_directory: &Path,
    target_file_name: &str,
    folder_timeout_seconds: f64,
    warning_threshold_seconds: f64,
    warning_repeat_interval_seconds: f64,
    warning_lines: &mut Vec<String>,
) -> Option<ExactMatch<PathBuf>> {
    let search_started = Instant::now();
    let mut last_warning_elapsed_seconds = None::<f64>;
    let mut scanned_file_count = 0usize;
    let mut pending_directories = VecDeque::from([(root_directory.to_path_buf(), 0)]);
    let mut matches = ExactMatches::new([target_file_name]);
    let mut exact_depth = usize::MAX;
    let warning_repeat_interval_seconds = warning_repeat_interval_seconds.max(1.0);

    // Finish scanning siblings for ties. No deeper file can beat an exact spelling.
    while let Some((directory, depth)) = pending_directories.pop_front() {
        if depth > exact_depth {
            break;
        }
        if search_started.elapsed().as_secs_f64() > folder_timeout_seconds {
            warning_lines.push(format!(
                "warning: mediaSearchDirectories aborted recursive startup-file search in '{}' after scanning {} file(s) because folderSearchTimeout was reached",
                root_directory.display(),
                scanned_file_count
            ));
            return None;
        }

        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries {
            let elapsed_seconds = search_started.elapsed().as_secs_f64();
            if elapsed_seconds > folder_timeout_seconds {
                warning_lines.push(format!(
                    "warning: mediaSearchDirectories aborted recursive startup-file search in '{}' after scanning {} file(s) because folderSearchTimeout was reached",
                    root_directory.display(),
                    scanned_file_count
                ));
                return None;
            }
            if elapsed_seconds > warning_threshold_seconds
                && last_warning_elapsed_seconds
                    .is_none_or(|last| elapsed_seconds - last >= warning_repeat_interval_seconds)
            {
                warning_lines.push(format!(
                    "warning: mediaSearchDirectories has scanned {} file(s) in '{}' for {} second(s) while resolving the startup file",
                    scanned_file_count,
                    root_directory.display(),
                    elapsed_seconds.floor() as u64
                ));
                last_warning_elapsed_seconds = Some(elapsed_seconds);
            }

            let Ok(entry) = entry else {
                continue;
            };
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                if depth < exact_depth {
                    pending_directories.push_back((entry.path(), depth + 1));
                }
                continue;
            }
            if !file_type.is_file() {
                continue;
            }

            scanned_file_count = scanned_file_count.saturating_add(1);
            let file_name = entry.file_name();
            if let Some(name) = file_name.to_str() {
                matches.consider(name, 0, depth, || Some(entry.path()));
                if name == target_file_name {
                    exact_depth = depth;
                }
            }
        }
    }

    matches.finish()
}
