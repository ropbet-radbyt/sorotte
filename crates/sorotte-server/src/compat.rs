use super::*;

pub(crate) fn stats_snapshot_start_delay_seconds_for_port(port: u16) -> f64 {
    SERVER_STATS_DELAY_STEP_SECONDS * (f64::from(port % 10) + 1.0)
}

pub(crate) fn parse_numeric_version_components(version: &str) -> Option<Vec<u32>> {
    let trimmed = version.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut components = Vec::new();
    for part in trimmed.split('.') {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        components.push(part.parse().ok()?);
    }

    Some(components)
}

pub(crate) fn is_client_version_outdated(client_version: &str, server_version: &str) -> bool {
    let Some(mut client_components) = parse_numeric_version_components(client_version) else {
        return false;
    };
    let Some(mut server_components) = parse_numeric_version_components(server_version) else {
        return false;
    };

    let width = client_components.len().max(server_components.len());
    client_components.resize(width, 0);
    server_components.resize(width, 0);
    client_components < server_components
}

pub(crate) fn client_version_meets_minimum(client_version: &str, minimum_version: &str) -> bool {
    let Some(mut client_components) = parse_numeric_version_components(client_version) else {
        return false;
    };
    let Some(mut minimum_components) = parse_numeric_version_components(minimum_version) else {
        return false;
    };

    let width = client_components.len().max(minimum_components.len());
    client_components.resize(width, 0);
    minimum_components.resize(width, 0);
    client_components >= minimum_components
}

pub(crate) fn render_motd_template(template: &str, client_version: &str) -> String {
    template
        .replace("{client_version}", client_version)
        .replace("{latest_version}", SYNCPLAY_COMPAT_VERSION)
        .replace("{upgrade_url}", SYNCPLAY_COMPAT_UPGRADE_URL)
}

fn render_custom_motd_template(
    template: &str,
    client_version: &str,
    user_ip: &str,
    username: &str,
    room_name: &str,
) -> Result<String, ()> {
    let aliases = [
        ("{client_version}", client_version),
        ("{latest_version}", SYNCPLAY_COMPAT_VERSION),
        ("{upgrade_url}", SYNCPLAY_COMPAT_UPGRADE_URL),
        ("{version}", SYNCPLAY_COMPAT_VERSION),
        ("{userIp}", user_ip),
        ("{username}", username),
        ("{room}", room_name),
    ];
    // Consume both syntaxes from the original template only. Room and
    // participant names may themselves contain literal placeholders.
    let mut rendered = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(offset) = rest.find(['$', '{']) {
        rendered.push_str(&rest[..offset]);
        rest = &rest[offset..];
        if let Some(tail) = rest.strip_prefix("$${") {
            rendered.push_str("${");
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix("$$") {
            rendered.push('$');
            rest = tail;
        } else if let Some(variable) = rest.strip_prefix('$') {
            let (name, tail) = if let Some(braced) = variable.strip_prefix('{') {
                braced.split_once('}').ok_or(())?
            } else {
                let end = variable
                    .find(|ch: char| ch != '_' && !ch.is_ascii_alphanumeric())
                    .unwrap_or(variable.len());
                variable.split_at(end)
            };
            rendered.push_str(motd_template_variable(name, user_ip, username, room_name)?);
            rest = tail;
        } else if let Some((token, value)) =
            aliases.iter().find(|(token, _)| rest.starts_with(token))
        {
            rendered.push_str(value);
            rest = &rest[token.len()..];
        } else {
            rendered.push('{');
            rest = &rest[1..];
        }
    }
    rendered.push_str(rest);
    Ok(rendered)
}

fn motd_template_variable<'a>(
    name: &str,
    user_ip: &'a str,
    username: &'a str,
    room_name: &'a str,
) -> Result<&'a str, ()> {
    match name {
        "version" => Ok(SYNCPLAY_COMPAT_VERSION),
        "userIp" => Ok(user_ip),
        "username" => Ok(username),
        "room" => Ok(room_name),
        _ => Err(()),
    }
}

fn motd_too_long_message(actual_chars: usize) -> String {
    format!(
        "{SYNCPLAY_SERVER_MOTD_TOO_LONG_PREFIX} {SYNCPLAY_SERVER_MAX_TEMPLATE_LENGTH} chars, {actual_chars} given."
    )
}

pub(crate) fn default_motd_for_client_version(client_version: &str) -> String {
    if is_client_version_outdated(client_version, SYNCPLAY_COMPAT_VERSION) {
        return render_motd_template(DEFAULT_OUTDATED_MOTD_TEMPLATE, client_version);
    }
    String::new()
}

#[cfg(test)]
pub(crate) fn motd_for_client_version(
    client_version: &str,
    motd_template_override: Option<&str>,
) -> String {
    motd_for_client_context(client_version, motd_template_override, "", "", "")
}

pub(crate) fn motd_for_client_context(
    client_version: &str,
    motd_template_override: Option<&str>,
    user_ip: &str,
    username: &str,
    room_name: &str,
) -> String {
    let is_outdated = is_client_version_outdated(client_version, SYNCPLAY_COMPAT_VERSION);
    if let Some(template) = motd_template_override {
        if template.trim().is_empty() {
            return String::new();
        }
        let custom_motd = match render_custom_motd_template(
            template,
            client_version,
            user_ip,
            username,
            room_name,
        ) {
            Ok(custom_motd) => custom_motd,
            Err(()) => return SYNCPLAY_SERVER_MOTD_UNESCAPED_PLACEHOLDERS.to_owned(),
        };
        let motd = if is_outdated {
            let warning_motd = render_motd_template(DEFAULT_OUTDATED_MOTD_TEMPLATE, client_version);
            format!("{warning_motd}\n{custom_motd}")
        } else {
            custom_motd
        };
        if motd.chars().count() <= SYNCPLAY_SERVER_MAX_TEMPLATE_LENGTH {
            return motd;
        }
        return motd_too_long_message(motd.chars().count());
    }
    default_motd_for_client_version(client_version)
}

pub(crate) fn truncate_text_to_max_chars(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

pub(crate) fn playlist_is_valid(files: &[String]) -> bool {
    sorotte_protocol::playlist_fits_limits(files)
}

pub(crate) fn syncplay_server_password_token_md5_hex(token: &str) -> String {
    lowercase_hex(Md5::digest(token.as_bytes()))
}

pub(crate) fn server_password_token_matches(presented_token: &str, configured_token: &str) -> bool {
    // Accept raw tokens for Rust-Rust interoperability and Python Syncplay MD5 tokens for parity.
    presented_token == configured_token
        || presented_token == syncplay_server_password_token_md5_hex(configured_token)
}

pub(crate) fn persistent_rooms_notice_motd(
    base_motd: String,
    persistent_rooms_enabled: bool,
    client_supports_persistent_rooms: bool,
) -> String {
    if !persistent_rooms_enabled || client_supports_persistent_rooms {
        return base_motd;
    }
    if base_motd.is_empty() {
        return SYNCPLAY_PERSISTENT_ROOMS_NOTICE.to_owned();
    }
    format!("{SYNCPLAY_PERSISTENT_ROOMS_NOTICE}\n\n{base_motd}")
}

pub(crate) fn room_name_is_marked_temporary(room_name: &str) -> bool {
    let room_name = room_name.to_ascii_lowercase();
    room_name.ends_with("-temp") || room_name.contains("-temp:")
}

pub(crate) fn playlist_as_multiline(files: &[String]) -> String {
    files.join("\n")
}

pub(crate) fn multiline_as_playlist(multiline: &str) -> Vec<String> {
    if multiline.is_empty() {
        return Vec::new();
    }
    multiline.split('\n').map(str::to_owned).collect()
}

pub(crate) fn parse_permanent_rooms_file(contents: &str) -> BTreeSet<String> {
    contents
        .strip_prefix('\u{feff}')
        .unwrap_or(contents)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

pub(crate) fn empty_persistent_room_list_entry() -> ListUserEntry {
    ListUserEntry::new()
        .with_position(0.0)
        .with_file(json!({}))
        .with_controller(false)
        .with_is_ready(true)
        .with_features(json!([]))
}
