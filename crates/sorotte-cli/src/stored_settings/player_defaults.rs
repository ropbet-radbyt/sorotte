use super::*;

pub(crate) fn apply_stored_startup_player_defaults_if_arg_absent(
    overrides: &mut SyncplayClientArgOverrides,
    settings: &StoredClientSettings,
) {
    if overrides.player_path.is_none()
        && let Some(player_path) = settings.player_path.as_deref()
        && !player_path.is_empty()
    {
        overrides.player_path = Some(player_path.to_owned());
    }
    if let Some(player_path) = overrides.player_path.as_deref()
        && let Some(args) = settings.player_arguments_for_path(player_path)
    {
        // Repeating the exact persisted argument list must apply it once.
        // Compare complete argv lists: individual repeated tokens may be
        // option values, positional arguments, or deliberate repetitions.
        if overrides.player_args != args {
            overrides.player_args.extend_from_slice(args);
        }
    }
}
