//! Starting a check of Move to Trash without the screen touching a disk (WBS 9.6, decision 0023). The home folder is
//! resolved, the mount table read, and the request built on the check's own thread, as `start_drive_scan_with` does for a
//! scan: a drive that does not answer holds up that thread, never the window.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::drive_check::Machine;
use crate::drive_scan::resolve_home;
use crate::mountinfo::parse_mount_details;
use crate::trash::home_trash;
use crate::trash_check::{CheckRequest, Checking, Shown, start_check_with};
use crate::trash_task::Task;

/// What the person's session says, read where the screen is (no disk is touched to read it).
#[derive(Debug, Clone, Default)]
pub struct Surroundings {
    pub home: Option<OsString>,
    pub xdg_data_home: Option<OsString>,
    pub xdg_config_home: Option<OsString>,
    pub uid: u32,
}

/// Builds the request: the home folder with its links followed, the Trash that `$XDG_DATA_HOME` or the home folder gives,
/// `user-dirs.dirs` where `$XDG_CONFIG_HOME` puts it, the mount table. Looks at the disk, so it runs on the worker.
pub fn build_request(
    item: PathBuf,
    shown: Shown,
    around: &Surroundings,
    read_table: &dyn Fn() -> io::Result<Vec<u8>>,
    machine: Arc<dyn Machine>,
) -> Result<CheckRequest, io::ErrorKind> {
    let home = resolve_home(around.home.as_deref()).ok_or(io::ErrorKind::NotFound)?;
    let absolute = |value: &Option<OsString>| {
        value
            .as_deref()
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .map(Path::to_path_buf)
    };
    let config = absolute(&around.xdg_config_home).unwrap_or_else(|| home.join(".config"));
    let table = parse_mount_details(&read_table().map_err(|error| error.kind())?);
    Ok(CheckRequest {
        item,
        shown,
        home_trash: home_trash(around.xdg_data_home.as_deref(), Some(home.as_os_str())),
        user_dirs: config.join("user-dirs.dirs"),
        home,
        uid: around.uid,
        table,
        machine,
    })
}

/// Starts the check of `item`: everything is built on the thread of the check.
pub fn start_check_for(
    item: PathBuf,
    shown: Shown,
    around: Surroundings,
    read_table: Box<dyn Fn() -> io::Result<Vec<u8>> + Send>,
    machine: Arc<dyn Machine>,
) -> Task<Checking> {
    let own = item.clone();
    start_check_with(
        own,
        Box::new(move || build_request(item, shown, &around, &*read_table, machine)),
    )
}

#[cfg(test)]
mod tests;
