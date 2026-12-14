//! Which cache folders a process is using (decision 0022): an open file, the working folder or the running program is
//! inside it. A memory map alone does not count, so maps are never read.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

/// One process of the user's: its name (`comm`) and the paths its open files, working folder and program point at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessView {
    pub name: String,
    pub targets: Vec<PathBuf>,
}

/// For each top-level folder of `cache_home` (by name) that is in use, the names of the processes using it.
/// `cache_home` must be the path as the kernel writes it (no links in it).
pub fn folders_in_use(
    cache_home: &Path,
    processes: &[ProcessView],
) -> BTreeMap<OsString, BTreeSet<String>> {
    let mut used: BTreeMap<OsString, BTreeSet<String>> = BTreeMap::new();
    for process in processes {
        for target in &process.targets {
            // The kernel adds " (deleted)" to what was removed; it is still where the process is. A name can end that
            // way by itself: then the path is there as written.
            let mut bytes = target.as_os_str().as_bytes();
            if let Some(stripped) = bytes.strip_suffix(b" (deleted)")
                && fs::symlink_metadata(target).is_err()
            {
                bytes = stripped;
            }
            let Ok(inside) = Path::new(OsStr::from_bytes(bytes)).strip_prefix(cache_home) else {
                continue;
            };
            if let Some(Component::Normal(folder)) = inside.components().next() {
                used.entry(folder.to_os_string())
                    .or_default()
                    .insert(process.name.clone());
            }
        }
    }
    used
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(name: &str, targets: &[&str]) -> ProcessView {
        ProcessView {
            name: name.to_string(),
            targets: targets.iter().map(PathBuf::from).collect(),
        }
    }

    fn used(processes: &[ProcessView]) -> Vec<(String, Vec<String>)> {
        folders_in_use(Path::new("/home/u/.cache"), processes)
            .into_iter()
            .map(|(folder, names)| {
                (
                    folder.to_string_lossy().into_owned(),
                    names.into_iter().collect(),
                )
            })
            .collect()
    }

    #[test]
    fn a_target_inside_a_folder_marks_it_with_the_process_name() {
        let processes = [
            process("browser", &["/home/u/.cache/mozilla/a/b", "/dev/null"]),
            process("browser", &["/home/u/.cache/mozilla/c"]),
            process("shell", &["/home/u/.cache/yay"]),
            process("tool", &["/home/u/.cache/mozilla/x (deleted)"]),
        ];
        assert_eq!(
            used(&processes),
            [
                (
                    "mozilla".to_string(),
                    vec!["browser".to_string(), "tool".to_string()]
                ),
                ("yay".to_string(), vec!["shell".to_string()]),
            ]
        );
    }

    #[test]
    fn the_folder_itself_deleted_and_marked_still_counts() {
        let processes = [process("p", &["/home/u/.cache/gone (deleted)"])];
        assert_eq!(
            used(&processes),
            [("gone".to_string(), vec!["p".to_string()])]
        );
    }

    #[test]
    fn what_is_outside_the_cache_marks_nothing() {
        let processes = [process(
            "p",
            &[
                "/home/u/.cache",
                "/home/u/.cachet/x",
                "/home/u/.local/share/x",
                "socket:[123]",
                "anon_inode:[eventfd]",
                "/",
            ],
        )];
        assert_eq!(used(&processes), []);
    }

    #[test]
    fn a_folder_really_named_with_the_kernels_mark_is_that_folder() {
        let cache = crate::testing::TempDir::new("marked");
        let folder = cache.path().join("x (deleted)");
        std::fs::create_dir(&folder).unwrap();
        let processes = [process("p", &[folder.to_str().unwrap()])];
        let used = folders_in_use(cache.path(), &processes);
        let names: Vec<_> = used.keys().collect();
        assert_eq!(names, ["x (deleted)"]);
    }
}
