//! The room on a disk.

use std::path::Path;

/// The bytes that this user can still write on the disk that holds `path` (a file or a folder;
/// one that is not there yet counts as its nearest folder). `None` when the system does not
/// tell it.
pub fn free_space(path: &Path) -> Option<u64> {
    let there = path.ancestors().find(|p| p.exists())?;
    free(there)
}

/// Both paths are on one disk, as far as the system tells it.
pub fn same_disk(a: &Path, b: &Path) -> bool {
    let there = |p: &Path| p.ancestors().find(|p| p.exists()).map(Path::to_owned);
    match (there(a), there(b)) {
        (Some(a), Some(b)) => same(&a, &b),
        _ => false,
    }
}

#[cfg(unix)]
fn same(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let disk = |p: &Path| p.metadata().ok().map(|m| m.dev());
    disk(a).is_some() && disk(a) == disk(b)
}

#[cfg(windows)]
fn same(a: &Path, b: &Path) -> bool {
    a.components().next() == b.components().next()
}

#[cfg(unix)]
fn free(path: &Path) -> Option<u64> {
    let disk = rustix::fs::statvfs(path).ok()?;
    Some(disk.f_bavail.saturating_mul(disk.f_frsize))
}

#[cfg(windows)]
fn free(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let folder = if path.is_dir() { path } else { path.parent()? };
    let wide: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut bytes = 0u64;
    // SAFETY: a NUL-terminated path and one out value; the others may be null.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut bytes,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_has_room_also_for_a_file_that_is_not_there_yet() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a/b.hyperbox");
        assert!(free_space(&file).unwrap() > 0);
        assert!(same_disk(&file, dir.path()));
    }
}
