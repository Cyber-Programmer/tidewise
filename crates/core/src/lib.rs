//! Shared logic for Tidewise: no UI, no root.

pub mod age;
pub mod app_caches;
pub mod block_device;
pub mod cache_home;
pub mod cache_tiers;
pub mod contrast;
pub mod delete;
pub mod drive_check;
pub mod drive_groups;
pub mod drive_scan;
pub mod drives;
pub mod folder_entries;
pub mod folder_known;
pub mod folder_places;
pub mod folder_read;
pub mod free_space;
pub mod in_use;
pub mod largest_files;
pub mod mountinfo;
pub mod proc_locks;
pub mod proc_stat;
pub mod proc_status;
pub mod processes;
pub mod scan_plan;
pub mod shown_text;
#[cfg(test)]
mod testing;
pub mod trash;
pub mod trash_check;
pub mod trash_move;
mod trash_place;
pub mod trash_refusal;
pub mod trash_report;
pub mod trash_rules;
pub mod trash_start;
pub mod trash_task;
pub mod trashinfo;
pub mod user_dirs;
pub mod walk;
pub mod within;

/// The scanner's types (`Scan`, `Progress`, `Refused`, ...), so that the app can show a drive scan's result without a
/// dependency of its own on the scanner crate.
pub use tidewise_scan as disk_scan;

/// The app's name as shown to users.
pub fn app_name() -> &'static str {
    "Tidewise"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_name_is_tidewise() {
        assert_eq!(app_name(), "Tidewise");
    }
}
