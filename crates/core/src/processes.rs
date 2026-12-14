//! Reads what the user's processes point at, from `/proc` (decision 0022). Read-only. Memory maps are never read.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::fs;
use std::io;
use std::path::Path;

use crate::in_use::ProcessView;
use crate::proc_status::parse_uids;

/// The processes that could be read, and how many could not or are not the user's alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Processes {
    pub views: Vec<ProcessView>,
    /// Not the user's alone, so not looked into (also those whose owner can't be told). Never shown.
    pub other_users_or_setuid: u64,
    /// The user's own, but closed to us (not dumpable): the only count the screen may show, under technical details.
    pub own_unreadable: u64,
}

/// This process's user id, from `<proc>/self/status`. `None` if it can't be read, or is a setuid program.
pub fn own_uid(proc_root: &Path) -> Option<u32> {
    let status = fs::read_to_string(proc_root.join("self/status")).ok()?;
    let uids = parse_uids(&status)?;
    uids.are_only(uids.real).then_some(uids.real)
}

/// Every process under `proc_root` whose real and effective ids are both `uid`. An error if they can't be listed:
/// an empty answer would say that nothing is in use.
pub fn read_processes(proc_root: &Path, uid: u32) -> io::Result<Processes> {
    let mut found = Processes::default();
    for entry in fs::read_dir(proc_root)? {
        let entry = entry?;
        let name = entry.file_name();
        if !name.as_encoded_bytes().iter().all(u8::is_ascii_digit) {
            continue;
        }
        match read_process(&entry.path(), uid) {
            Ok(view) => found.views.push(view),
            // It exited while we looked.
            Err(NotRead::Gone) => {}
            Err(NotRead::NotOurs) => found.other_users_or_setuid += 1,
            Err(NotRead::Closed) => found.own_unreadable += 1,
        }
    }
    Ok(found)
}

enum NotRead {
    Gone,
    /// Not ours alone, or nothing says whose it is.
    NotOurs,
    /// Ours, and closed to us.
    Closed,
}

impl From<io::Error> for NotRead {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::NotFound {
            Self::Gone
        } else {
            Self::Closed
        }
    }
}

fn read_process(folder: &Path, uid: u32) -> Result<ProcessView, NotRead> {
    let status = fs::read(folder.join("status")).map_err(|error| match NotRead::from(error) {
        NotRead::Gone => NotRead::Gone,
        _ => NotRead::NotOurs,
    })?;
    if !parse_uids(&String::from_utf8_lossy(&status)).is_some_and(|uids| uids.are_only(uid)) {
        return Err(NotRead::NotOurs);
    }
    let name = fs::read(folder.join("comm"))?;
    // A process chooses its own name: keep control characters out of what may be shown.
    let name = String::from_utf8_lossy(&name)
        .trim_end_matches('\n')
        .replace(char::is_control, "\u{fffd}");

    let mut targets = Vec::new();
    for descriptor in fs::read_dir(folder.join("fd"))? {
        // A file closed since the listing has no link any more.
        if let Ok(target) = fs::read_link(descriptor?.path()) {
            targets.push(target);
        }
    }
    for link in ["cwd", "exe"] {
        if let Ok(target) = fs::read_link(folder.join(link)) {
            targets.push(target);
        }
    }
    Ok(ProcessView { name, targets })
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;

    use super::*;
    use crate::in_use::folders_in_use;
    use crate::testing::TempDir;

    fn process(proc_root: &Path, pid: &str, name: &str, uids: (u32, u32)) -> PathBuf {
        let folder = proc_root.join(pid);
        fs::create_dir_all(folder.join("fd")).unwrap();
        let (real, effective) = uids;
        fs::write(
            folder.join("status"),
            format!("Name:\t{name}\nUid:\t{real}\t{effective}\t{real}\t{real}\n"),
        )
        .unwrap();
        fs::write(folder.join("comm"), format!("{name}\n")).unwrap();
        folder
    }

    #[test]
    fn open_files_the_working_folder_and_the_program_are_collected() {
        let proc_root = TempDir::new("proc");
        let folder = process(proc_root.path(), "12", "tool", (1000, 1000));
        symlink("/c/a/file", folder.join("fd/3")).unwrap();
        symlink("/c/b", folder.join("cwd")).unwrap();
        symlink("/c/d/bin", folder.join("exe")).unwrap();
        fs::write(folder.join("maps"), "0-1 r--p 0 0:0 1 /c/mapped\n").unwrap();
        // Not a process.
        fs::create_dir(proc_root.path().join("sys")).unwrap();

        let found = read_processes(proc_root.path(), 1000).unwrap();
        assert_eq!((found.other_users_or_setuid, found.own_unreadable), (0, 0));
        assert_eq!(found.views.len(), 1);
        assert_eq!(found.views[0].name, "tool");
        let mut targets = found.views[0].targets.clone();
        targets.sort();
        assert_eq!(
            targets,
            ["/c/a/file", "/c/b", "/c/d/bin"].map(PathBuf::from)
        );
    }

    #[test]
    fn only_processes_with_both_ids_mine_are_read_the_rest_are_counted() {
        let proc_root = TempDir::new("uids");
        for (pid, uids) in [
            ("1", (1000, 1000)),
            // A setuid program the user started.
            ("2", (1000, 0)),
            ("3", (0, 1000)),
            ("4", (0, 0)),
            ("5", (1001, 1001)),
        ] {
            let folder = process(proc_root.path(), pid, "p", uids);
            symlink("/c/a", folder.join("cwd")).unwrap();
        }
        // No status that can be understood.
        let broken = process(proc_root.path(), "6", "p", (1000, 1000));
        fs::write(broken.join("status"), "Name:\tp\n").unwrap();

        let found = read_processes(proc_root.path(), 1000).unwrap();
        assert_eq!(
            (
                found.views.len(),
                found.other_users_or_setuid,
                found.own_unreadable
            ),
            (1, 5, 0)
        );
    }

    #[test]
    fn a_process_of_mine_that_is_closed_is_counted_and_a_gone_one_is_not() {
        let proc_root = TempDir::new("closed-proc");
        let closed = process(proc_root.path(), "7", "agent", (1000, 1000));
        fs::set_permissions(closed.join("fd"), fs::Permissions::from_mode(0o000)).unwrap();
        // It exited: its folder has nothing left.
        fs::create_dir(proc_root.path().join("8")).unwrap();
        let found = read_processes(proc_root.path(), 1000).unwrap();
        fs::set_permissions(closed.join("fd"), fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            (
                found.views.len(),
                found.other_users_or_setuid,
                found.own_unreadable
            ),
            (0, 0, 1)
        );
    }

    #[test]
    fn a_process_name_loses_its_control_characters() {
        let proc_root = TempDir::new("comm");
        let folder = process(proc_root.path(), "9", "p", (1000, 1000));
        fs::write(folder.join("comm"), b"a\x1b[31mb\n").unwrap();
        let found = read_processes(proc_root.path(), 1000).unwrap();
        assert_eq!(found.views[0].name, "a\u{fffd}[31mb");
    }

    #[test]
    fn a_file_this_test_holds_open_marks_its_folder() {
        let cache = TempDir::new("live");
        let cache_home = fs::canonicalize(cache.path()).unwrap();
        fs::create_dir(cache_home.join("app")).unwrap();
        let held = File::create(cache_home.join("app/file")).unwrap();
        let uid = own_uid(Path::new("/proc")).unwrap();
        let found = read_processes(Path::new("/proc"), uid).unwrap();
        let used = folders_in_use(&cache_home, &found.views);
        drop(held);
        let names = used.get(std::ffi::OsStr::new("app")).unwrap();
        assert!(!names.is_empty());
    }
}
