//! SSH destination parsing and profile identity.
use crate::settings::{self, SshProfile};

pub(super) fn assign_unique_profile_id(profile: &mut SshProfile, existing: &[SshProfile]) {
    let base = profile.id.clone();
    let mut suffix = 2;
    while existing.iter().any(|p| p.id == profile.id) {
        profile.id = format!("{base}-{suffix}");
        suffix += 1;
    }
}

pub(super) fn quick_connect_profile(destination: &str) -> anyhow::Result<SshProfile> {
    let destination = destination.trim();
    anyhow::ensure!(
        !destination.is_empty() && destination.len() <= 512,
        "enter a destination up to 512 characters"
    );
    anyhow::ensure!(
        !destination.chars().any(char::is_control) && !destination.chars().any(char::is_whitespace),
        "whitespace and control characters are not allowed"
    );
    let (user, host_port) = destination
        .split_once('@')
        .map_or((None, destination), |(user, host)| (Some(user), host));
    if let Some(user) = user {
        anyhow::ensure!(
            !user.is_empty()
                && user
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || "._-".contains(character)),
            "user name contains unsupported characters"
        );
    }
    let (host, port, explicit_port) = if let Some(bracketed) = host_port.strip_prefix('[') {
        let (host, suffix) = bracketed
            .split_once(']')
            .ok_or_else(|| anyhow::anyhow!("IPv6 addresses must close with `]`"))?;
        anyhow::ensure!(
            suffix.is_empty() || suffix.starts_with(':'),
            "unexpected text after IPv6 address"
        );
        let port = suffix
            .strip_prefix(':')
            .map(str::parse::<u16>)
            .transpose()?
            .unwrap_or(22);
        (host, port, !suffix.is_empty())
    } else if host_port.matches(':').count() == 1 {
        let (host, port) = host_port.rsplit_once(':').unwrap_or((host_port, "22"));
        (host, port.parse::<u16>()?, true)
    } else {
        (host_port, 22, false)
    };
    anyhow::ensure!(
        !host.is_empty()
            && !host.starts_with('-')
            && host.chars().all(|character| {
                character.is_ascii_alphanumeric() || ".-_:%".contains(character)
            }),
        "host contains unsupported characters"
    );
    anyhow::ensure!(port > 0, "port must be between 1 and 65535");
    let label = user.map_or_else(|| host.to_string(), |user| format!("{user}@{host}"));
    let id_fragment = label
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-') {
                character
            } else {
                '-'
            }
        })
        .take(160)
        .collect::<String>();
    Ok(SshProfile {
        id: if explicit_port {
            format!("quick-{id_fragment}-{port}")
        } else {
            format!("quick-{id_fragment}-config")
        },
        label,
        host: host.to_string(),
        user: user.map(str::to_string),
        port,
        identity_file: None,
        use_ssh_config: false,
        inherit_ssh_port: !explicit_port,
        icon: None,
        color: None,
        notifications: false,
        reconnect_policy: settings::ReconnectPolicy::Never,
        reconnect_delay_ms: 1_500,
        reconnect_max_attempts: 5,
        keepalive_seconds: 0,
        connect_on_startup: false,
        remote_working_directory: None,
        port_forwards: Vec::new(),
    })
}
