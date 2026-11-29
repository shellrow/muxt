//! Bounded, content-checked operation history. Undo never overwrites an existing path.
use super::local_files::Progress;
use anyhow::{Context as _, ensure};
use sha2::{Digest as _, Sha256};
use std::{
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub digest: Option<[u8; 32]>,
    modified: Option<SystemTime>,
    len: u64,
    file_type: fs::FileType,
    created: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64),
}
#[derive(Clone, Debug)]
pub enum UndoStep {
    /// Recreated items go to Trash instead of being permanently deleted.
    Trash { path: PathBuf, stamp: Stamp },
    Move {
        from: PathBuf,
        to: PathBuf,
        stamp: Stamp,
    },
}
impl UndoStep {
    pub fn verify(&self, progress: &Progress) -> anyhow::Result<()> {
        let (path, expected) = match self {
            Self::Trash { path, stamp } => (path, stamp),
            Self::Move { from, stamp, .. } => (from, stamp),
        };
        let actual = if expected.digest.is_some() {
            capture(path, progress)?
        } else {
            identity(path)?
        };
        ensure!(
            &actual == expected,
            "{} changed since the operation. Undo stopped to preserve your changes",
            path.display()
        );
        if let Self::Move { to, .. } = self {
            ensure!(
                fs::symlink_metadata(to).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
                "Cannot undo: {} already exists or cannot be inspected",
                to.display()
            );
        }
        Ok(())
    }
}

pub fn capture(path: &Path, progress: &Progress) -> anyhow::Result<Stamp> {
    let before = identity(path)?;
    let mut hash = Sha256::new();
    let mut count = 0;
    digest_tree(path, &mut hash, &mut count, 0, progress)
        .with_context(|| format!("Cannot verify {}", path.display()))?;
    let mut stamp = identity(path)?;
    ensure!(before == stamp, "Source changed during verification");
    stamp.digest = Some(hash.finalize().into());
    Ok(stamp)
}
/// Identity-only guards keep same-filesystem moves and rename independent of file size.
pub fn identity(path: &Path) -> anyhow::Result<Stamp> {
    let metadata = fs::symlink_metadata(path)?;
    Ok(Stamp {
        digest: None,
        modified: metadata.modified().ok(),
        len: metadata.len(),
        file_type: metadata.file_type(),
        created: metadata.created().ok(),
        #[cfg(unix)]
        identity: {
            use std::os::unix::fs::MetadataExt;
            (metadata.dev(), metadata.ino())
        },
    })
}

fn bytes(hash: &mut Sha256, value: &[u8]) {
    hash.update((value.len() as u64).to_le_bytes());
    hash.update(value);
}
fn digest_tree(
    path: &Path,
    hash: &mut Sha256,
    count: &mut usize,
    depth: usize,
    progress: &Progress,
) -> anyhow::Result<()> {
    progress.check()?;
    *count += 1;
    ensure!(
        *count <= 100_000 && depth <= 64,
        "Verification exceeds traversal limits"
    );
    let meta = fs::symlink_metadata(path)?;
    if meta.is_symlink() {
        hash.update(b"L");
        bytes(hash, fs::read_link(path)?.as_os_str().as_encoded_bytes());
    } else if meta.is_dir() {
        hash.update(b"D");
        let mut children = Vec::new();
        for child in fs::read_dir(path)? {
            ensure!(
                children.len() < 100_000,
                "Directory exceeds verification limits"
            );
            children.push(child?);
        }
        children.sort_by_key(|child| child.file_name());
        hash.update((children.len() as u64).to_le_bytes());
        for child in children {
            bytes(hash, child.file_name().as_encoded_bytes());
            digest_tree(&child.path(), hash, count, depth + 1, progress)?;
        }
    } else {
        ensure!(meta.is_file(), "Special files cannot be verified");
        hash.update(b"F");
        hash.update(meta.len().to_le_bytes());
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x00200000);
        }
        let mut input = options.open(path)?;
        let before = input.metadata()?;
        ensure!(
            before.is_file() && !before.is_symlink(),
            "Source changed during verification"
        );
        let mut buffer = vec![0; 256 * 1024];
        loop {
            progress.check()?;
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
        }
        let after = input.metadata()?;
        ensure!(
            before.len() == after.len() && before.modified().ok() == after.modified().ok(),
            "File changed during verification"
        );
    }
    Ok(())
}
