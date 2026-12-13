//! Bounded SFTP v3 requests over an OpenSSH subsystem. No shell/listing parsing.
use super::sftp::{RemotePath, SftpEntry, SftpOperation, TransferDecision};
use anyhow::{Result, bail, ensure};
use std::{
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

#[path = "sftp_tree.rs"]
mod tree;

const MAX_PACKET: usize = 1024 * 1024;
const CHUNK: usize = 32 * 1024;

struct Packet {
    bytes: Vec<u8>,
    offset: usize,
}
impl Packet {
    fn take(&mut self, count: usize) -> Result<&[u8]> {
        let end = self
            .offset
            .checked_add(count)
            .ok_or_else(|| anyhow::anyhow!("SFTP length overflow"))?;
        ensure!(end <= self.bytes.len(), "truncated SFTP packet");
        let start = self.offset;
        self.offset = end;
        Ok(&self.bytes[start..end])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into()?))
    }
    fn string(&mut self) -> Result<Vec<u8>> {
        let len = self.u32()? as usize;
        Ok(self.take(len)?.to_vec())
    }
    fn text(&mut self) -> Result<String> {
        Ok(String::from_utf8(self.string()?)?)
    }
    fn status(&mut self) -> Result<u32> {
        let code = self.u32()?;
        if code > 1 {
            bail!("SFTP error {code}: {}", self.text()?);
        }
        Ok(code)
    }
}
fn string(bytes: &[u8]) -> Vec<u8> {
    let mut out = (bytes.len() as u32).to_be_bytes().to_vec();
    out.extend(bytes);
    out
}
fn paths(path: &RemotePath) -> Vec<u8> {
    string(path.as_str().as_bytes())
}

pub struct Client<R, W> {
    reader: R,
    writer: W,
    id: u32,
    posix_rename: bool,
    cancellation: std::sync::Arc<std::sync::atomic::AtomicBool>,
    directory_progress: Option<std::sync::Arc<super::sftp::DirectoryProgress>>,
    progress_base: u64,
    progress: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
}
impl<R: Read, W: Write> Client<R, W> {
    pub fn new(reader: R, writer: W) -> Result<Self> {
        let mut client = Self {
            reader,
            writer,
            id: 0,
            posix_rename: false,
            cancellation: Default::default(),
            directory_progress: None,
            progress_base: 0,
            progress: None,
        };
        client.send(1, &3u32.to_be_bytes())?;
        let (kind, mut packet) = client.receive()?;
        ensure!(
            kind == 2 && packet.u32()? == 3,
            "server does not support SFTP v3"
        );
        while packet.offset < packet.bytes.len() {
            let name = packet.text()?;
            let value = packet.text()?;
            client.posix_rename |= name == "posix-rename@openssh.com" && value == "1";
        }
        Ok(client)
    }
    pub fn set_progress(&mut self, progress: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>) {
        self.progress = progress;
    }
    pub fn set_cancellation(
        &mut self,
        cancellation: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        self.cancellation = cancellation;
    }
    pub fn set_directory_progress(
        &mut self,
        progress: Option<std::sync::Arc<super::sftp::DirectoryProgress>>,
    ) {
        self.directory_progress = progress;
    }
    fn check_cancelled(&self) -> Result<()> {
        ensure!(
            !self.cancellation.load(std::sync::atomic::Ordering::Acquire),
            "SFTP transfer cancelled"
        );
        Ok(())
    }
    fn report_progress(&self, bytes: u64) {
        if let Some(progress) = &self.progress {
            progress.store(
                self.progress_base.saturating_add(bytes),
                std::sync::atomic::Ordering::Release,
            );
        }
    }

    fn send(&mut self, kind: u8, bytes: &[u8]) -> Result<()> {
        self.check_cancelled()?;
        ensure!(bytes.len() < MAX_PACKET, "SFTP request too large");
        self.writer
            .write_all(&((bytes.len() + 1) as u32).to_be_bytes())?;
        self.writer.write_all(&[kind])?;
        self.writer.write_all(bytes)?;
        self.writer.flush()?;
        Ok(())
    }
    fn receive(&mut self) -> Result<(u8, Packet)> {
        let mut length = [0; 4];
        self.reader.read_exact(&mut length)?;
        let len = u32::from_be_bytes(length) as usize;
        ensure!(
            (1..=MAX_PACKET).contains(&len),
            "SFTP packet exceeds memory limit"
        );
        let mut bytes = vec![0; len];
        self.reader.read_exact(&mut bytes)?;
        Ok((bytes[0], Packet { bytes, offset: 1 }))
    }
    fn request(&mut self, kind: u8, bytes: &[u8], expected: u8) -> Result<Packet> {
        self.id = self.id.wrapping_add(1);
        let mut body = self.id.to_be_bytes().to_vec();
        body.extend(bytes);
        self.send(kind, &body)?;
        let (reply, mut packet) = self.receive()?;
        ensure!(packet.u32()? == self.id, "SFTP response id mismatch");
        if reply == 101 {
            let code = packet.status()?;
            ensure!(expected == 101 && code == 0, "unexpected SFTP end of file");
        } else {
            ensure!(reply == expected, "unexpected SFTP packet {reply}");
        }
        Ok(packet)
    }
    fn handle(&mut self, kind: u8, body: &[u8]) -> Result<Vec<u8>> {
        self.request(kind, body, 102)?.string()
    }
    fn close(&mut self, handle: &[u8]) -> Result<()> {
        self.request(4, &string(handle), 101)?;
        Ok(())
    }
    fn open(&mut self, path: &RemotePath, flags: u32) -> Result<Vec<u8>> {
        let mut body = paths(path);
        body.extend(flags.to_be_bytes());
        if flags & 8 != 0 {
            // SSH_FILEXFER_ATTR_PERMISSIONS for newly created upload payloads.
            body.extend(4u32.to_be_bytes());
            body.extend(0o600u32.to_be_bytes());
        } else {
            body.extend(0u32.to_be_bytes());
        }
        self.handle(3, &body)
    }
    fn file_size(&mut self, handle: &[u8]) -> Result<Option<u64>> {
        // Check the opened handle, not a potentially stale directory entry.
        self.id = self.id.wrapping_add(1);
        let mut body = self.id.to_be_bytes().to_vec();
        body.extend(string(handle));
        self.send(8, &body)?; // SSH_FXP_FSTAT
        let (kind, mut packet) = self.receive()?;
        ensure!(packet.u32()? == self.id, "SFTP response id mismatch");
        if kind == 101 {
            let code = packet.u32()?;
            if code == 8 {
                // SSH_FX_OP_UNSUPPORTED
                return Ok(None);
            }
            bail!("SFTP file status failed with code {code}");
        }
        ensure!(kind == 105, "invalid SFTP file attributes");
        let flags = packet.u32()?;
        if flags & 1 == 0 {
            return Ok(None);
        }
        Ok(Some(packet.u64()?))
    }

    fn read(&mut self, handle: &[u8], offset: u64) -> Result<Vec<u8>> {
        self.id = self.id.wrapping_add(1);
        let mut body = self.id.to_be_bytes().to_vec();
        body.extend(string(handle));
        body.extend(offset.to_be_bytes());
        body.extend((CHUNK as u32).to_be_bytes());
        self.send(5, &body)?;
        let (kind, mut reply) = self.receive()?;
        ensure!(reply.u32()? == self.id, "SFTP response id mismatch");
        if kind == 101 {
            ensure!(reply.status()? == 1, "unexpected SFTP read status");
            return Ok(Vec::new());
        }
        ensure!(kind == 103, "unexpected SFTP read reply");
        let data = reply.string()?;
        ensure!(
            !data.is_empty() && data.len() <= CHUNK,
            "invalid SFTP data length"
        );
        Ok(data)
    }
    fn write(&mut self, handle: &[u8], offset: u64, data: &[u8]) -> Result<()> {
        let mut body = string(handle);
        body.extend(offset.to_be_bytes());
        body.extend(string(data));
        self.request(6, &body, 101)?;
        Ok(())
    }
    fn home_path(&mut self) -> Result<RemotePath> {
        let mut reply = self.request(16, &string(b"."), 104)?;
        ensure!(reply.u32()? == 1, "invalid home path reply");
        let path = RemotePath::parse(&reply.text()?)?;
        let _long_name = reply.string()?;
        attributes(&mut reply)?;
        Ok(path)
    }

    fn listing(&mut self, path: &RemotePath) -> Result<String> {
        let handle = self.handle(11, &paths(path))?;
        let mut entries = Vec::new();
        let mut retained = 0;
        loop {
            self.id = self.id.wrapping_add(1);
            let mut body = self.id.to_be_bytes().to_vec();
            body.extend(string(&handle));
            self.send(12, &body)?;
            let (kind, mut packet) = self.receive()?;
            ensure!(packet.u32()? == self.id, "SFTP response id mismatch");
            if kind == 101 {
                ensure!(packet.status()? == 1, "invalid directory status");
                break;
            }
            ensure!(kind == 104, "invalid directory reply");
            let count = packet.u32()?;
            ensure!(
                (1..=32768).contains(&count),
                "invalid SFTP directory entry count"
            );
            for _ in 0..count {
                let name = packet.text()?;
                let _long_name = packet.string()?;
                let (size, mode, modified) = attributes(&mut packet)?;
                retained += name.len() + 128;
                ensure!(
                    retained <= 8 * 1024 * 1024 && entries.len() < 32768,
                    "directory exceeds memory limit"
                );
                if name == "." || name == ".." {
                    continue;
                }
                entries.push(SftpEntry {
                    name,
                    size,
                    permissions: format!("{:04o}", mode & 0o7777),
                    modified: format!("{modified:010}"),
                    directory: mode & 0o170000 == 0o040000,
                    symlink: mode & 0o170000 == 0o120000,
                });
            }
        }
        self.close(&handle)?;
        let listing = serde_json::to_string(&entries)?;
        ensure!(
            listing.len() <= 8 * 1024 * 1024,
            "encoded directory exceeds memory limit"
        );
        Ok(listing)
    }
    pub fn operation(
        &mut self,
        operation: &SftpOperation,
        decision: TransferDecision,
    ) -> Result<String> {
        match operation {
            SftpOperation::UploadDirectory { local, remote } => {
                self.upload_tree(local, remote, decision)?
            }
            SftpOperation::DownloadDirectory { remote, local } => {
                self.download_tree(remote, local, decision)?
            }
            SftpOperation::ListHome => {
                let path = self.home_path()?;
                let listing = self.listing(&path)?;
                return Ok(serde_json::to_string(&(path.as_str(), listing))?);
            }
            SftpOperation::List(path) => return self.listing(path),
            SftpOperation::CreateDirectory(path) => {
                let mut body = paths(path);
                body.extend(0u32.to_be_bytes());
                self.request(14, &body, 101)?;
            }
            SftpOperation::DeleteItems(paths) => self.delete_trees(paths)?,
            SftpOperation::Rename { from, to } => {
                let mut body = paths(from);
                body.extend(paths(to));
                self.request(18, &body, 101)?;
            }
            SftpOperation::Download { remote, local } => self.download(remote, local, decision)?,
            SftpOperation::Upload { local, remote } => self.upload(local, remote, decision)?,
        }
        Ok(String::new())
    }
    fn download(
        &mut self,
        remote: &RemotePath,
        local: &Path,
        decision: TransferDecision,
    ) -> Result<()> {
        let handle = self.open(remote, 1)?;
        let expected = self.file_size(&handle)?;
        let mut file = super::sftp::open_download_file(local)?;
        let existing = if decision == TransferDecision::Resume {
            file.metadata()?.len()
        } else {
            0
        };
        if existing == 0 {
            file.set_len(0)?;
        }
        let mut offset = 0;
        loop {
            let data = self.read(&handle, offset)?;
            if data.is_empty() {
                break;
            }
            ensure!(
                expected.is_none_or(|size| offset.saturating_add(data.len() as u64) <= size),
                "download source grew beyond its reported size"
            );
            let verify = (existing.saturating_sub(offset) as usize).min(data.len());
            if verify > 0 {
                let mut prefix = vec![0; verify];
                file.read_exact(&mut prefix)?;
                ensure!(
                    prefix == data[..verify],
                    "resume rejected: local prefix differs from remote file"
                );
            }
            file.write_all(&data[verify..])?;
            offset += data.len() as u64;
            self.report_progress(offset);
        }
        ensure!(
            expected.is_none_or(|size| offset == size),
            "download ended before the reported file size"
        );
        ensure!(
            offset >= existing,
            "resume rejected: local partial is longer than remote file"
        );
        self.close(&handle)?;
        file.sync_all()?;
        Ok(())
    }
    fn upload(
        &mut self,
        local: &Path,
        remote: &RemotePath,
        decision: TransferDecision,
    ) -> Result<()> {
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
        let mut source = options.open(local)?;
        let before = source.metadata()?;
        ensure!(before.is_file(), "upload source is not a regular file");
        if decision == TransferDecision::Resume {
            let existing = self.open(remote, 1)?;
            let mut offset = 0;
            loop {
                let data = self.read(&existing, offset)?;
                if data.is_empty() {
                    break;
                }
                let mut prefix = vec![0; data.len()];
                source.read_exact(&mut prefix)?;
                ensure!(
                    prefix == data,
                    "resume rejected: remote prefix differs from local file"
                );
                offset += data.len() as u64;
            }
            self.close(&existing)?;
            source.seek(SeekFrom::Start(0))?;
        }
        ensure!(
            decision == TransferDecision::Rename || self.posix_rename,
            "server lacks atomic overwrite support"
        );
        // A random, exclusively created remote temporary preserves old contents until commit.
        let unique = tempfile::Builder::new().prefix("muxt-").tempfile()?;
        let name = unique
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| anyhow::anyhow!("invalid temporary name"))?;
        let temporary = remote.parent().join(&format!(".{name}.part"))?;
        let handle = self.open(&temporary, 2 | 8 | 32)?;
        let result = (|| -> Result<()> {
            let mut buffer = vec![0; CHUNK];
            let mut offset = 0;
            loop {
                let read = source.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                self.write(&handle, offset, &buffer[..read])?;
                offset += read as u64;
                self.report_progress(offset);
            }
            self.close(&handle)?;
            let after = source.metadata()?;
            ensure!(
                offset == before.len()
                    && after.len() == before.len()
                    && before.modified().ok() == after.modified().ok(),
                "upload source changed during transfer"
            );
            if decision == TransferDecision::Rename {
                let mut body = paths(&temporary);
                body.extend(paths(remote));
                self.request(18, &body, 101)?;
            } else {
                let mut body = string(b"posix-rename@openssh.com");
                body.extend(paths(&temporary));
                body.extend(paths(remote));
                self.request(200, &body, 101)?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = self.request(13, &paths(&temporary), 101);
        }
        result
    }
}
fn attributes(packet: &mut Packet) -> Result<(u64, u32, u32)> {
    let flags = packet.u32()?;
    ensure!(flags & !0x8000000f == 0, "unknown SFTP attribute flags");
    let size = if flags & 1 != 0 { packet.u64()? } else { 0 };
    if flags & 2 != 0 {
        packet.u32()?;
        packet.u32()?;
    }
    let mode = if flags & 4 != 0 { packet.u32()? } else { 0 };
    let modified = if flags & 8 != 0 {
        packet.u32()?;
        packet.u32()?
    } else {
        0
    };
    if flags & 0x80000000 != 0 {
        let count = packet.u32()?;
        ensure!(count <= 1024, "too many SFTP attributes");
        for _ in 0..count {
            packet.string()?;
            packet.string()?;
        }
    }
    Ok((size, mode, modified))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[cfg(unix)]
    #[test]
    fn upload_fifo_is_rejected_without_waiting_for_a_writer() {
        use std::{sync::mpsc, time::Duration};
        let fixture = tempfile::tempdir().expect("fixture");
        let path = fixture.path().join("source");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .expect("mkfifo")
                .success()
        );
        let source = path.clone();
        let (send, receive) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut client = Client::new(Cursor::new(vec![0, 0, 0, 5, 2, 0, 0, 0, 3]), Vec::new())
                .expect("version negotiation");
            send.send(client.upload(
                &source,
                &RemotePath::parse("/target").expect("path"),
                TransferDecision::Overwrite,
            ))
            .expect("result");
        });
        let result = receive.recv_timeout(Duration::from_secs(1));
        if result.is_err() {
            drop(
                fs::OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .expect("release reader"),
            );
        }
        worker.join().expect("worker");
        assert!(
            result
                .expect("upload must not block opening a FIFO")
                .is_err()
        );
    }

    #[test]
    fn home_path_uses_realpath_dot_and_validates_absolute_reply() {
        for (path, valid) in [
            ("/home/user with spaces", true),
            ("/", true),
            ("relative", false),
        ] {
            let mut bytes = vec![0, 0, 0, 5, 2, 0, 0, 0, 3];
            let mut reply = vec![104];
            reply.extend(1u32.to_be_bytes());
            reply.extend(1u32.to_be_bytes());
            reply.extend(string(path.as_bytes()));
            reply.extend(string(b""));
            reply.extend(0u32.to_be_bytes());
            bytes.extend((reply.len() as u32).to_be_bytes());
            bytes.extend(reply);
            let mut client =
                Client::new(Cursor::new(bytes), Vec::new()).expect("version negotiation");
            let result = client.home_path();
            assert_eq!(result.is_ok(), valid);
            if let Ok(resolved) = result {
                assert_eq!(resolved.as_str(), path);
            }
        }
    }

    #[test]
    fn download_rejects_early_eof_and_excess_data() {
        for size in [0_u64, 2] {
            let mut bytes = vec![0, 0, 0, 5, 2, 0, 0, 0, 3];
            let mut attrs = 1u32.to_be_bytes().to_vec();
            attrs.extend(size.to_be_bytes());
            for (id, (kind, body)) in [
                (102, string(b"handle")),
                (105, attrs),
                (103, string(b"x")),
                (101, 1u32.to_be_bytes().to_vec()),
                (101, 0u32.to_be_bytes().to_vec()),
            ]
            .into_iter()
            .enumerate()
            {
                bytes.extend((5 + body.len() as u32).to_be_bytes());
                bytes.push(kind);
                bytes.extend((id as u32 + 1).to_be_bytes());
                bytes.extend(body);
            }
            let mut client = Client::new(Cursor::new(bytes), Vec::new()).expect("negotiation");
            let root = tempfile::tempdir().expect("fixture");
            let error = client
                .download(
                    &RemotePath::parse("/file").expect("path"),
                    &root.path().join("partial"),
                    TransferDecision::Rename,
                )
                .expect_err("size mismatch");
            assert!(error.to_string().contains("size"), "{error}");
        }
    }

    #[test]
    fn protocol_rejects_unbounded_and_truncated_packets() {
        for bytes in [u32::MAX.to_be_bytes().to_vec(), vec![0, 0, 0, 8, 2, 0]] {
            assert!(Client::new(Cursor::new(bytes), Vec::new()).is_err());
        }
        let mut packet = Packet {
            bytes: vec![0, 0, 0, 255],
            offset: 0,
        };
        assert!(packet.string().is_err());
    }

    #[test]
    fn protocol_rejects_mismatched_response_ids() {
        let mut bytes = vec![0, 0, 0, 5, 2, 0, 0, 0, 3];
        bytes.extend([0, 0, 0, 9, 101, 0, 0, 0, 99, 0, 0, 0, 0]);
        let mut client = Client::new(Cursor::new(bytes), Vec::new()).expect("version negotiation");
        assert!(
            client
                .close(b"handle")
                .expect_err("mismatched id")
                .to_string()
                .contains("id mismatch")
        );
    }
}
