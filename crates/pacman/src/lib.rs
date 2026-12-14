//! Reads pacman data (installed packages, search, details, dry-runs). No UI, no root.
//!
//! The parsers are pure functions on `&str`: they never run pacman and never touch the file system.
//! The `run` module is the only place that starts a process (no root, no shell). All of it only reads, except
//! `private_lists`, which has pacman refresh the app's own private copy of the package lists.
//! Library code must not panic, so clippy forbids `unwrap`, `expect`, indexing and `panic!` here
//! (tests may still use them).
//!
//! No `unsafe`: the root helper links this crate, and the other crates it links already forbid it (review 5.8).
#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic
    )
)]

mod ask;
mod cache_read;
mod check;
mod clean_rules;
mod downgrade;
mod error;
mod failure;
mod keep_plan;
mod local_db;
mod partial;
mod print;
mod private_lists;
mod protected_facts;
mod qi;
mod qq;
mod qu;
mod record;
mod removal;
mod removal_parse;
mod replaces;
mod resolve;
mod run;
mod sg;
mod si;
mod size;
mod ss;
mod sync;
#[cfg(test)]
mod testing;
mod update;
mod vercmp;

pub use cache_read::{CacheRefusal, EntryKind, holds_repository, parse_cache_dirs, read_cache_dir};
pub use check::{
    Check, CheckVerdict, Listed, ListedRow, ProviderQuestion, UnrecognisedLine, is_lock_failure,
    is_standard_database_path, judge_check, parse_check,
};
pub use clean_rules::{parse_clean_method, parse_sl, versions_to_keep};
pub use downgrade::{VersionChange, installed_is_newer, version_change};
pub use error::{PacmanError, ParseError};
pub use failure::{Failure, FailureKind, judge_failure};
pub use keep_plan::{
    CacheEntry, CacheFile, CachedFile, CleanPlan, FolderPlan, KeepCount, KeepPlan, LeftAlone,
    LeftBecause, Ticked, plan_clean, plan_clean_within, plan_keep,
};
pub use local_db::{DbStamp, db_stamp, local_db_dir};
pub use partial::{InstallDecision, install_decision};
pub use print::{
    PrintFailure, PrintedPackage, UnsatisfiedDependency, parse_print, parse_print_failure,
};
pub use private_lists::{Lists, NotFresh, REFRESH_LIMIT, RefreshWhy, refresh_private_lists};
pub use protected_facts::{
    MachinePaths, RemovalError, Runner, judge_display_manager, judge_owner, machine_facts,
    machine_facts_with, parse_hold_pkg,
};
pub use qi::{InstallReason, InstalledPackage, parse_qi};
pub use qq::parse_qq;
pub use qu::{PendingUpdate, parse_qu};
pub use removal::{
    Orphan, ProtectedInstall, RemovalCheck, RemovalItem, RemovalPlan, orphans, orphans_with,
    protection, protection_with, removal_dry_run, removal_dry_run_with, removal_list_with,
};
pub use removal_parse::{
    Need, Refusal, RemovalLine, parse_optional_for, parse_removal_print, parse_removal_refusal,
};
pub use replaces::{dependency_text, listed_replacements};
pub use resolve::{
    Blocker, Candidate, GroupAnswer, GroupChoice, InstallPlan, MAX_ROUNDS, PlanItem,
    ProviderAnswer, Question, Resolution, ResolveInput, Role,
};
pub use run::{
    UpdateLookup, cache_dirs, installed_names, installed_packages, moved_database, package_details,
    package_groups, pending_updates, pending_updates_in, resolve, resolve_watched, search,
    sync_lists, update_lookup, update_lookup_watched,
};
pub use sg::{GroupMember, PackageGroup, group_up, parse_group_names, parse_sg};
pub use si::{
    Comparison, Dependency, DetailsLookup, OptionalDependency, PackageDetails, PackageRef,
    VersionRule, parse_si,
};
pub use ss::{SearchResult, parse_ss};
pub use sync::SyncLists;
pub use tidewise_names::{CacheName, Compression, NotAPackage, parse_cache_name};
pub use tidewise_names::{MachineFacts, Protected, ProtectedFamily, is_firmware};
pub use update::{Conflict, HeldBlock, Replacement, UpdatePlan, held_block, update_plan};
pub use vercmp::vercmp;
