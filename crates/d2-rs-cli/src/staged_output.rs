// SPDX-License-Identifier: MPL-2.0
//! d2cli/staged_output.go plus the unix destination opener: publish an
//! already-rendered PNG without replacing a symlink, FIFO, or device, and
//! without widening a new file past 0600.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use super::board_output::{go_errno_text, go_mkdir_all};

#[derive(Debug)]
pub(crate) struct StagedWriteError {
    pub written: bool,
    pub message: String,
}

struct StagedOutputFile {
    file: Option<File>,
    path: Option<PathBuf>,
    atomic: bool,
}

impl Drop for StagedOutputFile {
    fn drop(&mut self) {
        self.cleanup();
    }
}

impl StagedOutputFile {
    fn path(&self) -> &Path {
        self.path.as_deref().unwrap_or(Path::new(""))
    }

    fn close(&mut self) {
        self.file.take();
    }

    fn cleanup(&mut self) {
        self.file.take();
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// d2cli writePNGWithStatus, after the encoder has produced `bytes`.
pub(crate) fn write_png_file(path: &Path, bytes: &[u8]) -> Result<(), StagedWriteError> {
    let mut staged = stage_output_file(path)?;
    if let Err(error) = staged
        .file
        .as_mut()
        .expect("staged file is open")
        .write_all(bytes)
    {
        let message = path_error("write", staged.path(), &error);
        return Err(untouched(message));
    }
    staged.close();
    staged.publish(path)
}

fn stage_output_file(output: &Path) -> Result<StagedOutputFile, StagedWriteError> {
    let output_text = output.to_string_lossy();
    if output.as_os_str().is_empty() {
        return Err(untouched("open : file does not exist"));
    }
    if output_text.ends_with('/') || (cfg!(windows) && output_text.ends_with('\\')) {
        return Err(untouched(directory_error(output)));
    }
    match std::fs::symlink_metadata(output) {
        Ok(info) => {
            if info.is_dir() {
                return Err(untouched(directory_error(output)));
            }
            if is_symlink(&info) {
                match std::fs::metadata(output) {
                    Ok(target) if target.is_dir() => {
                        return Err(untouched(directory_error(output)));
                    }
                    Ok(_) => {}
                    Err(error) if is_not_exist(&error) => {}
                    Err(error) => return Err(untouched(path_error("stat", output, &error))),
                }
            }
            if !info.is_file() {
                return stage_temp_output_file();
            }
            match create_temp(parent_dir(output), "d2-png-") {
                Ok((file, path)) => Ok(StagedOutputFile {
                    file: Some(file),
                    path: Some(path),
                    atomic: true,
                }),
                // A writable file can live in a directory that rejects sibling
                // creates. Spool in the system temp directory and copy.
                Err(_) => stage_temp_output_file(),
            }
        }
        Err(error) if is_not_exist(&error) => {
            let directory = parent_dir(output);
            go_mkdir_all(directory).map_err(untouched)?;
            let (file, path) = create_temp(directory, "d2-png-").map_err(|error| {
                untouched(path_error("open", &directory.join("d2-png-"), &error))
            })?;
            Ok(StagedOutputFile {
                file: Some(file),
                path: Some(path),
                atomic: true,
            })
        }
        Err(error) => Err(untouched(path_error("lstat", output, &error))),
    }
}

fn stage_temp_output_file() -> Result<StagedOutputFile, StagedWriteError> {
    let (file, path) = create_temp(&std::env::temp_dir(), "d2-png-").map_err(|error| {
        untouched(path_error(
            "open",
            &std::env::temp_dir().join("d2-png-"),
            &error,
        ))
    })?;
    Ok(StagedOutputFile {
        file: Some(file),
        path: Some(path),
        atomic: false,
    })
}

impl StagedOutputFile {
    fn publish(&mut self, output: &Path) -> Result<(), StagedWriteError> {
        if let Some(message) = cancellation_message() {
            return Err(untouched(message));
        }
        if self.atomic {
            match std::fs::symlink_metadata(output) {
                Ok(info) => {
                    if info.is_dir() {
                        return Err(untouched(directory_error(output)));
                    }
                    if info.is_file() {
                        let perm = unix_perm(&info);
                        if perm != 0o600 && perm & 0o600 == 0o600 {
                            let _ = set_mode(self.path(), perm);
                        }
                        if std::fs::rename(self.path(), output).is_ok() {
                            self.path = None;
                            return Ok(());
                        }
                    }
                }
                Err(error) if is_not_exist(&error) => {
                    if std::fs::rename(self.path(), output).is_ok() {
                        self.path = None;
                        return Ok(());
                    }
                }
                Err(error) => return Err(untouched(path_error("lstat", output, &error))),
            }
        }
        copy_staged_file(self.path(), output)
    }
}

fn copy_staged_file(source_path: &Path, destination: &Path) -> Result<(), StagedWriteError> {
    let mut source = File::open(source_path)
        .map_err(|error| untouched(path_error("open", source_path, &error)))?;
    let opened = match open_staged_destination(destination) {
        Ok(opened) => opened,
        Err(message) => return Err(untouched(message)),
    };
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if let Some(message) = cancellation_message() {
            return Err(touched(message));
        }
        let read = match source.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(touched(path_error("read", source_path, &error))),
        };
        if let Err(error) = write_destination(&opened, &buffer[..read], destination) {
            return Err(touched(error));
        }
    }
}

struct OpenedDestination {
    file: File,
    nonblocking: bool,
}

fn open_staged_destination(path: &Path) -> Result<OpenedDestination, String> {
    if let Some(message) = cancellation_message() {
        return Err(message);
    }
    if destination_is_fifo(path) {
        return open_named_pipe_writer(path);
    }
    open_truncating(path).map(|file| OpenedDestination {
        file,
        nonblocking: false,
    })
}

fn open_truncating(path: &Path) -> Result<File, String> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o644);
    }
    options
        .open(path)
        .map_err(|error| path_error("open", path, &error))
}

fn write_destination(opened: &OpenedDestination, bytes: &[u8], path: &Path) -> Result<(), String> {
    if opened.nonblocking {
        poll_write(&opened.file, bytes, path)
    } else {
        (&opened.file)
            .write_all(bytes)
            .map_err(|error| path_error("write", path, &error))
    }
}

fn destination_is_fifo(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        std::fs::metadata(path).is_ok_and(|info| info.file_type().is_fifo())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

#[cfg(unix)]
fn open_named_pipe_writer(path: &Path) -> Result<OpenedDestination, String> {
    use std::os::fd::FromRawFd;
    let mut delay = std::time::Duration::from_millis(2);
    let max_delay = std::time::Duration::from_millis(25);
    let c_path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes().to_vec())
        .map_err(|_| format!("open {}: invalid path", path.display()))?;
    loop {
        if let Some(message) = cancellation_message() {
            return Err(message);
        }
        let fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_WRONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
                0,
            )
        };
        if fd >= 0 {
            let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
            let stat_rc = loop {
                let rc = unsafe { libc::fstat(fd, stat.as_mut_ptr()) };
                if rc == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                    break rc;
                }
            };
            if stat_rc != 0 {
                let error = std::io::Error::last_os_error();
                unsafe { libc::close(fd) };
                return Err(path_error("stat", path, &error));
            }
            let mode = unsafe { stat.assume_init().st_mode };
            if mode & libc::S_IFMT != libc::S_IFIFO {
                unsafe { libc::close(fd) };
                return open_truncating(path).map(|file| OpenedDestination {
                    file,
                    nonblocking: false,
                });
            }
            let file = unsafe { File::from_raw_fd(fd) };
            return Ok(OpenedDestination {
                file,
                nonblocking: true,
            });
        }
        let error = std::io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::ENOENT) => {
                return open_truncating(path).map(|file| OpenedDestination {
                    file,
                    nonblocking: false,
                });
            }
            Some(libc::ENXIO) => {
                std::thread::sleep(delay);
                if delay < max_delay {
                    delay = (delay * 2).min(max_delay);
                }
            }
            _ => return Err(path_error("open", path, &error)),
        }
    }
}

#[cfg(not(unix))]
fn open_named_pipe_writer(path: &Path) -> Result<OpenedDestination, String> {
    open_truncating(path).map(|file| OpenedDestination {
        file,
        nonblocking: false,
    })
}

#[cfg(unix)]
fn poll_write(file: &File, bytes: &[u8], path: &Path) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    let fd = file.as_raw_fd();
    let mut offset = 0;
    while offset < bytes.len() {
        if let Some(message) = cancellation_message() {
            return Err(message);
        }
        let n = unsafe { libc::write(fd, bytes[offset..].as_ptr().cast(), bytes.len() - offset) };
        if n > 0 {
            offset += n as usize;
            continue;
        }
        if n == 0 {
            return Err(format!("write {}: short write", path.display()));
        }
        let error = std::io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::EAGAIN) => {
                let mut fds = [libc::pollfd {
                    fd,
                    events: libc::POLLOUT,
                    revents: 0,
                }];
                let rc = unsafe { libc::poll(fds.as_mut_ptr(), 1, 25) };
                if rc < 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                    return Err(path_error("write", path, &std::io::Error::last_os_error()));
                }
            }
            _ => return Err(path_error("write", path, &error)),
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn poll_write(mut file: &File, bytes: &[u8], path: &Path) -> Result<(), String> {
    file.write_all(bytes)
        .map_err(|error| path_error("write", path, &error))
}

fn create_temp(dir: &Path, prefix: &str) -> std::io::Result<(File, PathBuf)> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut last = std::io::Error::other("too many temp files");
    for _ in 0..10_000 {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = dir.join(format!("{prefix}{}-{n}", std::process::id()));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => last = error,
            Err(error) => return Err(error),
        }
    }
    Err(last)
}

fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn is_symlink(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

fn is_not_exist(error: &std::io::Error) -> bool {
    let not_found = error.kind() == std::io::ErrorKind::NotFound;
    #[cfg(unix)]
    let not_found = not_found || error.raw_os_error() == Some(libc::ENOENT);
    not_found
}

fn unix_perm(metadata: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o777
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        0o600
    }
}

fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

fn cancellation_message() -> Option<String> {
    super::watch::active_cancellation_token().and_then(|token| {
        token
            .is_cancelled()
            .then(|| token.error().map(|error| error.to_string()))
            .flatten()
    })
}

fn directory_error(path: &Path) -> String {
    format!("output path {} is a directory", path.display())
}

fn path_error(op: &str, path: &Path, error: &std::io::Error) -> String {
    format!("{op} {}: {}", path.display(), go_errno_text(error))
}

fn untouched(message: impl Into<String>) -> StagedWriteError {
    StagedWriteError {
        written: false,
        message: message.into(),
    }
}

fn touched(message: impl Into<String>) -> StagedWriteError {
    StagedWriteError {
        written: true,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::{FileTypeExt, PermissionsExt, symlink};

    fn scratch() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "d2-staged-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        path
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    }

    #[cfg(unix)]
    fn followed_mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn new_png_is_private_and_existing_owner_writable_mode_is_kept() {
        let dir = scratch();
        let fresh = dir.join("new.png");
        write_png_file(&fresh, b"new-bytes").unwrap();
        assert_eq!(std::fs::read(&fresh).unwrap(), b"new-bytes");
        assert_eq!(mode(&fresh), 0o600);
        assert!(!fresh.is_symlink());

        for (bits, kept) in [
            (0o640, 0o640),
            (0o755, 0o755),
            (0o644, 0o644),
            (0o400, 0o600),
            (0o200, 0o600),
            (0o600, 0o600),
        ] {
            let path = dir.join(format!("{bits:o}.png"));
            std::fs::write(&path, b"old").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(bits)).unwrap();
            write_png_file(&path, b"png").unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"png", "{bits:o}");
            assert_eq!(mode(&path), kept, "{bits:o}");
        }
        assert!(std::fs::read_dir(&dir).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("d2-png-")
        }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_is_preserved_and_directory_targets_are_rejected() {
        let dir = scratch();
        let target = dir.join("target.png");
        std::fs::write(&target, b"sentinel").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
        let link = dir.join("link.png");
        symlink(&target, &link).unwrap();
        write_png_file(&link, b"replaced").unwrap();
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&target).unwrap(), b"replaced");
        assert_eq!(followed_mode(&target), 0o640);

        let dangling = dir.join("dangling.png");
        let dangling_target = dir.join("created.png");
        symlink(&dangling_target, &dangling).unwrap();
        write_png_file(&dangling, b"created").unwrap();
        assert!(
            dangling
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read(&dangling_target).unwrap(), b"created");

        let as_dir = dir.join("dir.png");
        std::fs::create_dir(&as_dir).unwrap();
        let error = write_png_file(&as_dir, b"nope").unwrap_err();
        assert!(!error.written);
        assert_eq!(error.message, directory_error(&as_dir));
        assert!(as_dir.is_dir());

        let linked_dir = dir.join("linked-dir");
        std::fs::create_dir(&linked_dir).unwrap();
        let dir_link = dir.join("dir-link.png");
        symlink(&linked_dir, &dir_link).unwrap();
        let error = write_png_file(&dir_link, b"nope").unwrap_err();
        assert_eq!(error.message, directory_error(&dir_link));
        assert!(
            dir_link
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink()
        );

        let loop_a = dir.join("a.png");
        let loop_b = dir.join("b.png");
        symlink("b.png", &loop_a).unwrap();
        symlink("a.png", &loop_b).unwrap();
        let error = write_png_file(&loop_a, b"nope").unwrap_err();
        assert!(!error.written);
        assert_eq!(
            error.message,
            format!(
                "stat {}: too many levels of symbolic links",
                loop_a.display()
            )
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn fifo_and_devnull_are_not_replaced() {
        let dir = scratch();
        let fifo = dir.join("pipe.png");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes().to_vec()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let reader = std::thread::spawn({
            let fifo = fifo.clone();
            move || std::fs::read(fifo)
        });
        write_png_file(&fifo, b"fifo-bytes").unwrap();
        assert_eq!(reader.join().unwrap().unwrap(), b"fifo-bytes");
        assert!(fifo.metadata().unwrap().file_type().is_fifo());

        let null = Path::new("/dev/null");
        write_png_file(null, b"discarded").unwrap();
        assert!(null.metadata().unwrap().file_type().is_char_device());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_parent_is_created_and_cancellation_leaves_the_destination() {
        let dir = scratch();
        let nested = dir.join("nested/new.png");
        write_png_file(&nested, b"nested").unwrap();
        assert_eq!(std::fs::read(&nested).unwrap(), b"nested");
        #[cfg(unix)]
        assert_eq!(mode(&nested), 0o600);

        let existing = dir.join("kept.png");
        std::fs::write(&existing, b"old").unwrap();
        let token = d2_rs_core::CancellationToken::new();
        token.cancel();
        let _guard = super::super::watch::track_cancellation(token);
        let error = write_png_file(&existing, b"new").unwrap_err();
        assert!(!error.written);
        assert_eq!(error.message, "context canceled");
        assert_eq!(std::fs::read(&existing).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_path_uses_go_not_exist_text() {
        let error = write_png_file(Path::new(""), b"x").unwrap_err();
        assert_eq!(error.message, "open : file does not exist");
        assert!(!error.written);
    }
}
