//! Handle-relative deletion. Never resolve a symlink while removing a tree.

use std::ffi::{CStr, CString, OsString};
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    dev: u64,
    ino: u64,
    /// Resolve system aliases (such as macOS /var) once, at scan time.
    parent: PathBuf,
}

impl Identity {
    pub fn capture(path: &Path, meta: &fs::Metadata) -> io::Result<Self> {
        Ok(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            parent: path.parent().unwrap_or(Path::new(".")).canonicalize()?,
        })
    }
}

fn name(value: &std::ffi::OsStr) -> io::Result<CString> {
    CString::new(value.as_bytes()).map_err(|_| io::Error::other("path contains NUL"))
}

fn open_dir(parent: &File, name: &CStr) -> io::Result<File> {
    // SAFETY: name is NUL terminated and parent owns a valid fd. A successful
    // openat returns a new owned fd, transferred exactly once into File.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

fn open_absolute(path: &Path) -> io::Result<File> {
    if !path.is_absolute() {
        return Err(io::Error::other("deletion parent must be absolute"));
    }
    let mut dir = File::open("/")?;
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(part) => dir = open_dir(&dir, &name(part)?)?,
            _ => return Err(io::Error::other("non-normal deletion path")),
        }
    }
    Ok(dir)
}

fn stat(parent: &File, name: &CStr) -> io::Result<libc::stat> {
    let mut out = std::mem::MaybeUninit::uninit();
    // SAFETY: out is writable stat storage, and the fd and C string are valid.
    if unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            out.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } < 0
    {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { out.assume_init() })
    }
}

fn unlink(parent: &File, name: &CStr, flags: i32) -> io::Result<()> {
    // SAFETY: both arguments remain valid for the duration of the syscall.
    if unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), flags) } < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

struct Directory(*mut libc::DIR);
impl Drop for Directory {
    fn drop(&mut self) {
        // SAFETY: Directory exclusively owns this stream.
        unsafe {
            libc::closedir(self.0);
        }
    }
}

fn children(dir: &File) -> io::Result<Vec<OsString>> {
    // SAFETY: duplicate the borrowed descriptor so fdopendir can own it.
    let fd = unsafe { libc::dup(dir.as_raw_fd()) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        unsafe {
            libc::close(fd);
        }
        return Err(error);
    }
    let stream = Directory(stream);
    let mut entries = Vec::new();
    loop {
        // SAFETY: errno is thread-local; the stream is live and exclusively used.
        #[cfg(target_os = "macos")]
        unsafe {
            *libc::__error() = 0;
        }
        #[cfg(not(target_os = "macos"))]
        unsafe {
            *libc::__errno_location() = 0;
        }
        let entry = unsafe { libc::readdir(stream.0) };
        if entry.is_null() {
            let error = io::Error::last_os_error();
            if error.raw_os_error().unwrap_or(0) != 0 {
                return Err(error);
            }
            break;
        }
        // SAFETY: readdir returned a live dirent with a NUL-terminated name.
        let bytes = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
        if bytes != b"." && bytes != b".." {
            entries.push(OsString::from_vec(bytes.to_vec()));
        }
    }
    Ok(entries)
}

// MetadataExt::dev uses this same widening representation on macOS.
#[allow(clippy::cast_sign_loss)]
fn remove_at(
    parent: &File,
    name: &CStr,
    expected: Option<(u64, u64)>,
    writable_cache: bool,
) -> io::Result<()> {
    let before = stat(parent, name)?;
    let identity = (before.st_dev as u64, before.st_ino);
    if expected.is_some_and(|value| value != identity) {
        return Err(io::Error::other(
            "target changed since scan; rescan before deleting",
        ));
    }
    if before.st_mode & libc::S_IFMT != libc::S_IFDIR {
        return unlink(parent, name, 0);
    }
    let dir = open_dir(parent, name)?;
    let meta = dir.metadata()?;
    if (meta.dev(), meta.ino()) != identity {
        return Err(io::Error::other("directory changed during deletion"));
    }
    if writable_cache && meta.mode() & 0o700 != 0o700 {
        use std::os::unix::fs::PermissionsExt;
        dir.set_permissions(fs::Permissions::from_mode(meta.mode() | 0o700))?;
    }
    for child in children(&dir)? {
        remove_at(&dir, &name_from_os(&child)?, None, writable_cache)?;
    }
    let after = stat(parent, name)?;
    if (after.st_dev as u64, after.st_ino) != identity {
        return Err(io::Error::other("directory replaced during deletion"));
    }
    unlink(parent, name, libc::AT_REMOVEDIR)
}

fn name_from_os(value: &std::ffi::OsStr) -> io::Result<CString> {
    name(value)
}

pub fn remove(path: &Path, identity: &Identity, writable_cache: bool) -> io::Result<()> {
    // Reject changed aliases as well as changed final entries. Actual traversal
    // below uses the scan-time canonical parent with O_NOFOLLOW at every step.
    if path.parent().unwrap_or(Path::new(".")).canonicalize()? != identity.parent {
        return Err(io::Error::other("target parent changed since scan"));
    }
    let parent = open_absolute(&identity.parent)?;
    let leaf = name(
        path.file_name()
            .ok_or_else(|| io::Error::other("cannot delete filesystem root"))?,
    )?;
    remove_at(
        &parent,
        &leaf,
        Some((identity.dev, identity.ino)),
        writable_cache,
    )
}

#[cfg(test)]
#[path = "fs_safe_tests.rs"]
mod tests;
