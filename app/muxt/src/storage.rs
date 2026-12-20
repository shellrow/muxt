use std::{fs, io::Read as _, path::Path};

pub const MAX_STATE_BYTES: u64 = 8 * 1024 * 1024;

/// Detect device aliases, which remain reserved even with a file extension.
pub fn windows_reserved_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

/// Staged data may contain private files even in a shared destination directory.
pub fn staging_directory(parent: &Path, prefix: &str) -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.prefix(prefix).tempdir_in(parent)
}

#[cfg(all(test, unix))]
#[test]
fn transfer_staging_is_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = tempfile::tempdir().expect("fixture");
    let stage = staging_directory(root.path(), ".muxt-transfer-").expect("staging directory");
    assert_eq!(
        stage
            .path()
            .metadata()
            .expect("metadata")
            .permissions()
            .mode()
            & 0o077,
        0
    );
}

/// Bound allocation before parsing files that may have been edited or imported.
pub fn read_bounded(path: &Path) -> anyhow::Result<Vec<u8>> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        // Opening a FIFO must not block before we can reject its file type.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    anyhow::ensure!(
        file.metadata()?.is_file(),
        "state path is not a regular file"
    );
    let mut bytes = Vec::new();
    file.take(MAX_STATE_BYTES + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_STATE_BYTES,
        "state file exceeds the 8 MiB limit"
    );
    Ok(bytes)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn state_fifo_is_rejected_without_waiting_for_a_writer() {
        use std::{sync::mpsc, time::Duration};
        let fixture = tempfile::tempdir().expect("fixture");
        let path = fixture.path().join("settings.json");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .expect("mkfifo")
                .success()
        );
        let input = path.clone();
        let (send, receive) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            send.send(read_bounded(&input)).expect("send result");
        });
        let result = receive.recv_timeout(Duration::from_secs(1));
        if result.is_err() {
            // Unblock the old implementation before failing the regression.
            drop(
                fs::OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .expect("release FIFO reader"),
            );
        }
        reader.join().expect("reader thread");
        let error = result
            .expect("state reads must not wait for FIFO writers")
            .expect_err("reject FIFO");
        assert!(error.to_string().contains("not a regular file"));
    }

    #[test]
    fn oversized_state_is_rejected_before_json_parsing() {
        let file = tempfile::NamedTempFile::new().expect("temporary file");
        file.as_file()
            .set_len(MAX_STATE_BYTES + 1)
            .expect("sparse oversized file");
        assert!(
            read_bounded(file.path())
                .expect_err("size limit")
                .to_string()
                .contains("8 MiB")
        );
    }
}
