//! Validation: the allow-list a request must pass. Pure, no I/O.
//!
//! We refuse, we never clean: the first thing wrong makes the whole request fail, and the error says which
//! list and which position, never the offending text (threat model T-06, T-15).

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use tidewise_names::{
    JournalName, is_helper_repo_name, is_valid_package_name, parse_cache_name, parse_journal_name,
};

use crate::{
    Action, CleanPackageCache, Install, InstalledItem, Remove, Request, TransactionItem,
    TrimJournal,
};

/// Most packages the user can ask for in one request.
pub const MAX_TARGETS: usize = 100;
/// Most provider answers in one request.
pub const MAX_PROVIDERS: usize = 100;
/// Most lines in the confirmed list. A long-delayed full update can be a couple of thousand packages.
pub const MAX_TRANSACTION: usize = 5_000;
/// Most packages the user can pick in one removal ("up to 100 at once").
pub const MAX_REMOVE_TARGETS: usize = 100;
/// Most lines in the confirmed list of a removal: what was picked and what pacman pulls in.
pub const MAX_REMOVE_TRANSACTION: usize = 2_000;
/// Longest package or dependency name, in bytes.
pub const MAX_NAME_BYTES: usize = 128;
/// Longest version text, in bytes.
pub const MAX_VERSION_BYTES: usize = 64;
/// Most package files in one clean of the cache, both groups together.
pub const MAX_CLEAN_FILES: usize = tidewise_names::MAX_CLEAN_FILES;
/// Longest cache file name, in bytes: the longest a Linux file name can be.
pub const MAX_CACHE_FILE_NAME_BYTES: usize = 255;
/// Most files of one journal trim. journald keeps at most 100 files of each journal by default, and a machine has one
/// system journal and one for each user who has logged in.
pub const MAX_JOURNAL_FILES: usize = tidewise_names::MAX_JOURNAL_FILES;
/// Longest journal file name, in bytes: the longest a file name can be.
pub const MAX_JOURNAL_FILE_NAME_BYTES: usize = 255;

/// Which list of the request is wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Targets,
    Providers,
    Transaction,
    Keep,
    OldVersions,
    RemovedApps,
    Files,
}

/// What is wrong with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The list is empty but must have something in it.
    Empty,
    /// The list is longer than its limit.
    TooMany,
    /// Not a legal package (or dependency) name, or longer than `MAX_NAME_BYTES`.
    BadPackageName,
    /// Not a repository name the helper accepts.
    BadRepoName,
    /// Not a legal version text, or longer than `MAX_VERSION_BYTES`.
    BadVersion,
    /// The same package (or dependency) appears twice.
    Duplicate,
    /// A target or a chosen provider is missing from the confirmed list (or is there under another repository).
    NotInTransaction,
    /// The number of versions to keep is not 1, 2 or 3.
    BadKeep,
    /// Not the name of a package file, or in a journal trim of an archived journal file (or too long).
    BadFileName,
}

/// The first problem found: where it is, never what was written there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvalidRequest {
    pub field: Field,
    /// Position in that list, counting from 0 (0 for whole-list problems).
    pub index: usize,
    pub reason: Reason,
}

/// Checks a parsed request against the allow-list. `Ok` means every check passed.
///
/// Order: list sizes first (so a huge list is never walked), then targets, provider answers, the confirmed
/// list, and last that every target and chosen provider is in the confirmed list from the same repository.
/// The protocol version is not judged here; `parse_request` does that before it gets this far.
pub fn validate(request: &Request) -> Result<(), InvalidRequest> {
    match &request.action {
        Action::Install(install) | Action::UpdateSystemAndInstall(install) => {
            validate_install(install)
        }
        Action::UpdateSystem(update) => {
            check_size(
                Field::Transaction,
                update.transaction.len(),
                MAX_TRANSACTION,
            )?;
            check_transaction(&update.transaction)
        }
        Action::Remove(remove) => validate_remove(remove),
        Action::CleanPackageCache(clean) => validate_clean(clean),
        Action::TrimJournal(trim) => validate_trim(trim),
    }
}

fn validate_install(install: &Install) -> Result<(), InvalidRequest> {
    check_size(Field::Targets, install.targets.len(), MAX_TARGETS)?;
    if install.providers.len() > MAX_PROVIDERS {
        return fail(Field::Providers, 0, Reason::TooMany);
    }
    check_size(
        Field::Transaction,
        install.transaction.len(),
        MAX_TRANSACTION,
    )?;

    // Targets: what the user asked for. One entry per package name, whatever the repository.
    let mut target_names = HashSet::new();
    for (index, target) in install.targets.iter().enumerate() {
        check_ref(Field::Targets, index, &target.repo, &target.name)?;
        if !target_names.insert(target.name.as_str()) {
            return fail(Field::Targets, index, Reason::Duplicate);
        }
    }

    // Provider answers: each dependency answered once, each package chosen once, never a target again.
    let mut dependencies = HashSet::new();
    let mut chosen_names = HashSet::new();
    for (index, answer) in install.providers.iter().enumerate() {
        if !is_package_name(&answer.dependency) {
            return fail(Field::Providers, index, Reason::BadPackageName);
        }
        if !dependencies.insert(answer.dependency.as_str()) {
            return fail(Field::Providers, index, Reason::Duplicate);
        }
        check_ref(
            Field::Providers,
            index,
            &answer.chosen.repo,
            &answer.chosen.name,
        )?;
        if target_names.contains(answer.chosen.name.as_str())
            || !chosen_names.insert(answer.chosen.name.as_str())
        {
            return fail(Field::Providers, index, Reason::Duplicate);
        }
    }

    check_transaction(&install.transaction)?;

    // The confirmed list must contain everything the user asked for, from the repository they saw.
    let repo_of: HashMap<&str, &str> = install
        .transaction
        .iter()
        .map(|line| (line.name.as_str(), line.repo.as_str()))
        .collect();
    for (index, target) in install.targets.iter().enumerate() {
        if repo_of.get(target.name.as_str()) != Some(&target.repo.as_str()) {
            return fail(Field::Targets, index, Reason::NotInTransaction);
        }
    }
    for (index, answer) in install.providers.iter().enumerate() {
        if repo_of.get(answer.chosen.name.as_str()) != Some(&answer.chosen.repo.as_str()) {
            return fail(Field::Providers, index, Reason::NotInTransaction);
        }
    }
    Ok(())
}

fn validate_remove(remove: &Remove) -> Result<(), InvalidRequest> {
    check_size(Field::Targets, remove.targets.len(), MAX_REMOVE_TARGETS)?;
    check_size(
        Field::Transaction,
        remove.transaction.len(),
        MAX_REMOVE_TRANSACTION,
    )?;

    let mut target_names = HashSet::new();
    for (index, name) in remove.targets.iter().enumerate() {
        if !is_package_name(name) {
            return fail(Field::Targets, index, Reason::BadPackageName);
        }
        if !target_names.insert(name.as_str()) {
            return fail(Field::Targets, index, Reason::Duplicate);
        }
    }

    check_installed_lines(&remove.transaction)?;

    // Everything picked must be in the list that was confirmed.
    let listed: HashSet<&str> = remove
        .transaction
        .iter()
        .map(|line| line.name.as_str())
        .collect();
    for (index, name) in remove.targets.iter().enumerate() {
        if !listed.contains(name.as_str()) {
            return fail(Field::Targets, index, Reason::NotInTransaction);
        }
    }
    Ok(())
}

/// Sizes first, then each name, both groups together: a file is named once.
fn validate_clean(clean: &CleanPackageCache) -> Result<(), InvalidRequest> {
    if !(1..=3).contains(&clean.keep) {
        return fail(Field::Keep, 0, Reason::BadKeep);
    }
    let old = clean.old_versions.len();
    let total = old.saturating_add(clean.removed_apps.len());
    if total == 0 {
        return fail(Field::OldVersions, 0, Reason::Empty);
    }
    if old > MAX_CLEAN_FILES {
        return fail(Field::OldVersions, 0, Reason::TooMany);
    }
    if total > MAX_CLEAN_FILES {
        return fail(Field::RemovedApps, 0, Reason::TooMany);
    }

    let mut names = HashSet::new();
    let groups = [
        (Field::OldVersions, &clean.old_versions),
        (Field::RemovedApps, &clean.removed_apps),
    ];
    for (field, group) in groups {
        for (index, name) in group.iter().enumerate() {
            if !is_package_file_name(name) {
                return fail(field, index, Reason::BadFileName);
            }
            if !names.insert(name.as_str()) {
                return fail(field, index, Reason::Duplicate);
            }
        }
    }
    Ok(())
}

/// Sizes first, then each name: an archived journal file, named once. The age is a fixed choice, so serde has judged it.
fn validate_trim(trim: &TrimJournal) -> Result<(), InvalidRequest> {
    if trim.files.is_empty() {
        return fail(Field::Files, 0, Reason::Empty);
    }
    check_size(Field::Files, trim.files.len(), MAX_JOURNAL_FILES)?;
    let mut names = HashSet::new();
    for (index, name) in trim.files.iter().enumerate() {
        if !is_archived_journal_name(name) {
            return fail(Field::Files, index, Reason::BadFileName);
        }
        if !names.insert(name.as_str()) {
            return fail(Field::Files, index, Reason::Duplicate);
        }
    }
    Ok(())
}

/// The name journald gives an archived file, by the same rule the read side uses: never an active file, a `~` file or
/// anything with a `/`.
pub(crate) fn is_archived_journal_name(name: &str) -> bool {
    name.len() <= MAX_JOURNAL_FILE_NAME_BYTES
        && matches!(parse_journal_name(name), Some(JournalName::Archived { .. }))
}

/// The name of a package file in the cache, never of its signature: by the same rule the read side uses, so no `/`, no
/// `..`, no `.part` and no download folder can be named.
fn is_package_file_name(name: &str) -> bool {
    name.len() <= MAX_CACHE_FILE_NAME_BYTES
        && parse_cache_name(name).is_ok_and(|parsed| !parsed.signature)
}

fn check_installed_lines(lines: &[InstalledItem]) -> Result<(), InvalidRequest> {
    let mut names = HashSet::new();
    for (index, line) in lines.iter().enumerate() {
        if !is_package_name(&line.name) {
            return fail(Field::Transaction, index, Reason::BadPackageName);
        }
        if !is_version(&line.version) {
            return fail(Field::Transaction, index, Reason::BadVersion);
        }
        if !names.insert(line.name.as_str()) {
            return fail(Field::Transaction, index, Reason::Duplicate);
        }
    }
    Ok(())
}

/// True if `item` would pass the allow-list as one line of a confirmed transaction: repository, name and version.
/// For code that reads the same kind of line from pacman's own output (`--print-format '%r/%n %v'`), so there is one
/// copy of the rule.
pub fn is_valid_transaction_item(item: &TransactionItem) -> bool {
    is_helper_repo_name(&item.repo) && is_package_name(&item.name) && is_version(&item.version)
}

fn check_transaction(lines: &[TransactionItem]) -> Result<(), InvalidRequest> {
    let mut names = HashSet::new();
    for (index, line) in lines.iter().enumerate() {
        check_ref(Field::Transaction, index, &line.repo, &line.name)?;
        if !is_version(&line.version) {
            return fail(Field::Transaction, index, Reason::BadVersion);
        }
        if !names.insert(line.name.as_str()) {
            return fail(Field::Transaction, index, Reason::Duplicate);
        }
    }
    Ok(())
}

fn fail<T>(field: Field, index: usize, reason: Reason) -> Result<T, InvalidRequest> {
    Err(InvalidRequest {
        field,
        index,
        reason,
    })
}

/// A list that must not be empty and must not be too long.
fn check_size(field: Field, len: usize, max: usize) -> Result<(), InvalidRequest> {
    if len == 0 {
        fail(field, 0, Reason::Empty)
    } else if len > max {
        fail(field, 0, Reason::TooMany)
    } else {
        Ok(())
    }
}

fn check_ref(field: Field, index: usize, repo: &str, name: &str) -> Result<(), InvalidRequest> {
    if !is_helper_repo_name(repo) {
        return fail(field, index, Reason::BadRepoName);
    }
    if !is_package_name(name) {
        return fail(field, index, Reason::BadPackageName);
    }
    Ok(())
}

fn is_package_name(name: &str) -> bool {
    name.len() <= MAX_NAME_BYTES && is_valid_package_name(name)
}

/// pacman versions look like `1:2.0-1`: an optional epoch, the upstream version and a release number.
/// Allow-list: ASCII letters and digits and `. _ + : ~ -`, not empty, not starting with `-`, at most 64 bytes.
fn is_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= MAX_VERSION_BYTES
        && !version.starts_with('-')
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | ':' | '~' | '-'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Action, Install, InstalledItem, PROTOCOL_VERSION, PackageRef, ProviderChoice, Remove,
        TransactionItem, UpdateSystem,
    };

    const INSTALL: &str = include_str!("../../../tests/fixtures/helper-protocol/install.json");
    const UPDATE: &str = include_str!("../../../tests/fixtures/helper-protocol/update-system.json");
    const BOTH: &str =
        include_str!("../../../tests/fixtures/helper-protocol/update-system-and-install.json");

    const REMOVE: &str = include_str!("../../../tests/fixtures/helper-protocol/remove.json");

    fn pkg(repo: &str, name: &str) -> PackageRef {
        PackageRef {
            repo: repo.to_string(),
            name: name.to_string(),
        }
    }

    fn item(repo: &str, name: &str, version: &str) -> TransactionItem {
        TransactionItem {
            repo: repo.to_string(),
            name: name.to_string(),
            version: version.to_string(),
        }
    }

    fn choice(dependency: &str, repo: &str, name: &str) -> ProviderChoice {
        ProviderChoice {
            dependency: dependency.to_string(),
            chosen: pkg(repo, name),
        }
    }

    fn request(action: Action) -> Request {
        Request {
            protocol_version: PROTOCOL_VERSION,
            action,
        }
    }

    /// A good install of `extra/dbeaver` with provider `java-runtime` -> `extra/jre-openjdk`.
    fn good_install() -> Install {
        Install {
            targets: vec![pkg("extra", "dbeaver")],
            providers: vec![choice("java-runtime", "extra", "jre-openjdk")],
            transaction: vec![
                item("extra", "jre-openjdk", "25.0.1.u8-1"),
                item("extra", "dbeaver", "25.2.1-1"),
            ],
        }
    }

    fn good_update() -> UpdateSystem {
        UpdateSystem {
            transaction: vec![item("core", "glibc", "2.42-2")],
        }
    }

    fn err(request: &Request) -> InvalidRequest {
        validate(request).expect_err("should be refused")
    }

    fn bad(field: Field, index: usize, reason: Reason) -> InvalidRequest {
        InvalidRequest {
            field,
            index,
            reason,
        }
    }

    /// Names the hostile-input table of ENGINEERING.md section 2 puts in front of the helper.
    fn hostile_names() -> Vec<String> {
        let mut names: Vec<String> = [
            "",
            "--force",
            "-dd",
            "--root=/x",
            "--",
            "-x",
            ".x",
            "../x",
            "a/b",
            "*",
            "/tmp/a.pkg.tar.zst",
            "file:///x",
            "http://x",
            "a\0b",
            "a b",
            "a;b",
            "$(x)",
            "a\n",
            "\u{1b}[31mx",
            "\u{202e}x",
            "\u{430}pp",
            "\u{ff41}\u{ff50}\u{ff50}",
            "caf\u{e9}",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        names.push("a".repeat(MAX_NAME_BYTES + 1));
        names.push("a".repeat(1_000_000));
        names
    }

    fn installed(name: &str, version: &str) -> InstalledItem {
        InstalledItem {
            name: name.to_string(),
            version: version.to_string(),
        }
    }

    /// A good removal of `firefox` that takes `mailcap` with it.
    fn good_remove() -> Remove {
        Remove {
            targets: vec!["firefox".to_string()],
            transaction: vec![
                installed("mailcap", "2.1.54-2"),
                installed("firefox", "145.0-1"),
            ],
        }
    }

    fn remove_err(remove: Remove) -> InvalidRequest {
        err(&request(Action::Remove(remove)))
    }

    #[test]
    fn a_good_removal_is_valid() {
        assert_eq!(validate(&request(Action::Remove(good_remove()))), Ok(()));
    }

    #[test]
    fn a_removal_takes_as_many_targets_as_an_install_and_more_lines() {
        assert_eq!(MAX_REMOVE_TARGETS, MAX_TARGETS);
        assert_eq!(MAX_REMOVE_TARGETS, 100);
        assert_eq!(MAX_REMOVE_TRANSACTION, 2_000);

        // The names p0..pN as targets, all of them in a list of `lines` lines.
        let sized = |targets: usize, lines: usize| Remove {
            targets: (0..targets).map(|n| format!("p{n}")).collect(),
            transaction: (0..lines)
                .map(|n| installed(&format!("p{n}"), "1-1"))
                .collect(),
        };
        let ok = sized(MAX_REMOVE_TARGETS, MAX_REMOVE_TRANSACTION);
        assert_eq!(validate(&request(Action::Remove(ok))), Ok(()));
        assert_eq!(
            remove_err(sized(MAX_REMOVE_TARGETS + 1, MAX_REMOVE_TARGETS + 1)),
            bad(Field::Targets, 0, Reason::TooMany)
        );
        assert_eq!(
            remove_err(sized(1, MAX_REMOVE_TRANSACTION + 1)),
            bad(Field::Transaction, 0, Reason::TooMany)
        );
        assert_eq!(
            remove_err(sized(0, 1)),
            bad(Field::Targets, 0, Reason::Empty)
        );
        assert_eq!(
            remove_err(Remove {
                transaction: vec![],
                ..good_remove()
            }),
            bad(Field::Transaction, 0, Reason::Empty)
        );
    }

    #[test]
    fn a_removal_refuses_hostile_names_and_versions() {
        for name in hostile_names() {
            let mut remove = good_remove();
            remove.targets[0] = name.clone();
            assert_eq!(
                remove_err(remove),
                bad(Field::Targets, 0, Reason::BadPackageName),
                "target {name:?}"
            );

            let mut remove = good_remove();
            remove.transaction[0].name = name.clone();
            assert_eq!(
                remove_err(remove),
                bad(Field::Transaction, 0, Reason::BadPackageName),
                "line {name:?}"
            );
        }
        for version in ["", "-1", "1 2", "1;2", "1/2", "$(x)", "1\n", "a\0"] {
            let mut remove = good_remove();
            remove.transaction[0].version = version.to_string();
            assert_eq!(
                remove_err(remove),
                bad(Field::Transaction, 0, Reason::BadVersion),
                "version {version:?}"
            );
        }
    }

    #[test]
    fn a_removal_has_no_name_twice() {
        let mut remove = good_remove();
        remove.targets.push("firefox".to_string());
        assert_eq!(
            remove_err(remove),
            bad(Field::Targets, 1, Reason::Duplicate)
        );

        let mut remove = good_remove();
        remove.transaction.push(installed("firefox", "146.0-1"));
        assert_eq!(
            remove_err(remove),
            bad(Field::Transaction, 2, Reason::Duplicate)
        );
    }

    #[test]
    fn every_removal_target_is_in_the_confirmed_list() {
        let mut remove = good_remove();
        remove.targets.push("vim".to_string());
        assert_eq!(
            remove_err(remove),
            bad(Field::Targets, 1, Reason::NotInTransaction)
        );
    }

    #[test]
    fn the_sample_requests_are_valid() {
        for text in [INSTALL, UPDATE, BOTH, REMOVE] {
            let request: Request = serde_json::from_str(text).unwrap();
            assert_eq!(validate(&request), Ok(()));
        }
    }

    #[test]
    fn a_good_request_of_each_kind_is_valid() {
        assert_eq!(validate(&request(Action::Install(good_install()))), Ok(()));
        assert_eq!(
            validate(&request(Action::UpdateSystemAndInstall(good_install()))),
            Ok(())
        );
        assert_eq!(
            validate(&request(Action::UpdateSystem(good_update()))),
            Ok(())
        );
    }

    #[test]
    fn empty_lists_are_refused() {
        let mut no_targets = good_install();
        no_targets.targets.clear();
        assert_eq!(
            err(&request(Action::Install(no_targets.clone()))),
            bad(Field::Targets, 0, Reason::Empty)
        );
        assert_eq!(
            err(&request(Action::UpdateSystemAndInstall(no_targets))),
            bad(Field::Targets, 0, Reason::Empty)
        );

        let mut no_transaction = good_install();
        no_transaction.transaction.clear();
        assert_eq!(
            err(&request(Action::Install(no_transaction))),
            bad(Field::Transaction, 0, Reason::Empty)
        );
        assert_eq!(
            err(&request(Action::UpdateSystem(UpdateSystem {
                transaction: vec![]
            }))),
            bad(Field::Transaction, 0, Reason::Empty)
        );
    }

    #[test]
    fn providers_may_be_empty() {
        let mut install = good_install();
        install.providers.clear();
        install.transaction = vec![item("extra", "dbeaver", "25.2.1-1")];
        assert_eq!(validate(&request(Action::Install(install))), Ok(()));
    }

    #[test]
    fn too_many_of_anything_is_refused() {
        let mut install = good_install();
        install.targets = (0..=MAX_TARGETS)
            .map(|n| pkg("extra", &format!("p{n}")))
            .collect();
        assert_eq!(
            err(&request(Action::Install(install))),
            bad(Field::Targets, 0, Reason::TooMany)
        );

        let mut install = good_install();
        install.providers = (0..=MAX_PROVIDERS)
            .map(|n| choice(&format!("d{n}"), "extra", &format!("p{n}")))
            .collect();
        assert_eq!(
            err(&request(Action::Install(install))),
            bad(Field::Providers, 0, Reason::TooMany)
        );

        let items: Vec<TransactionItem> = (0..=MAX_TRANSACTION)
            .map(|n| item("extra", &format!("p{n}"), "1-1"))
            .collect();
        assert_eq!(
            err(&request(Action::UpdateSystem(UpdateSystem {
                transaction: items
            }))),
            bad(Field::Transaction, 0, Reason::TooMany)
        );
    }

    #[test]
    fn hostile_package_names_are_refused_everywhere_a_name_can_go() {
        for name in hostile_names() {
            let mut install = good_install();
            install.targets[0].name = name.clone();
            assert_eq!(
                err(&request(Action::Install(install))),
                bad(Field::Targets, 0, Reason::BadPackageName),
                "target {name:?}"
            );

            let mut install = good_install();
            install.providers[0].dependency = name.clone();
            assert_eq!(
                err(&request(Action::Install(install))),
                bad(Field::Providers, 0, Reason::BadPackageName),
                "dependency {name:?}"
            );

            let mut install = good_install();
            install.providers[0].chosen.name = name.clone();
            assert_eq!(
                err(&request(Action::Install(install))),
                bad(Field::Providers, 0, Reason::BadPackageName),
                "chosen {name:?}"
            );

            let mut update = good_update();
            update.transaction[0].name = name.clone();
            assert_eq!(
                err(&request(Action::UpdateSystem(update))),
                bad(Field::Transaction, 0, Reason::BadPackageName),
                "transaction {name:?}"
            );
        }
    }

    #[test]
    fn hostile_repo_names_are_refused_everywhere_a_repo_can_go() {
        let mut repos = hostile_names();
        repos.push("local".to_string());
        repos.push("\u{dc}n\u{ef}".to_string());
        for repo in repos {
            let mut install = good_install();
            install.targets[0].repo = repo.clone();
            assert_eq!(
                err(&request(Action::Install(install))),
                bad(Field::Targets, 0, Reason::BadRepoName),
                "target repo {repo:?}"
            );

            let mut install = good_install();
            install.providers[0].chosen.repo = repo.clone();
            assert_eq!(
                err(&request(Action::Install(install))),
                bad(Field::Providers, 0, Reason::BadRepoName),
                "chosen repo {repo:?}"
            );

            let mut update = good_update();
            update.transaction[0].repo = repo.clone();
            assert_eq!(
                err(&request(Action::UpdateSystem(update))),
                bad(Field::Transaction, 0, Reason::BadRepoName),
                "transaction repo {repo:?}"
            );
        }
    }

    #[test]
    fn a_transaction_item_is_valid_exactly_when_validate_would_accept_it() {
        for (repo, name, version) in [
            ("core", "glibc", "2.42-2"),
            ("extra", "vim", "9.1.1500-1"),
            ("extra", "linux-firmware", "1:20251111-1"),
            ("multilib", "lib32-gcc-libs", "15.2.1+r22+gc4e96a094636-1"),
        ] {
            assert!(
                is_valid_transaction_item(&item(repo, name, version)),
                "{name}"
            );
        }
        for (repo, name, version) in [
            ("", "vim", "1-1"),
            ("local", "vim", "1-1"),
            ("ex/tra", "vim", "1-1"),
            ("caf\u{e9}", "vim", "1-1"),
            ("extra", "", "1-1"),
            ("extra", "-U", "1-1"),
            ("extra", "a b", "1-1"),
            ("extra", "vim", ""),
            ("extra", "vim", "-1"),
            ("extra", "vim", "1 1"),
            ("extra", "vim", "1\n1"),
        ] {
            assert!(
                !is_valid_transaction_item(&item(repo, name, version)),
                "{repo:?} {name:?} {version:?}"
            );
        }
        assert!(!is_valid_transaction_item(&item(
            "extra",
            &"a".repeat(MAX_NAME_BYTES + 1),
            "1-1"
        )));
        assert!(!is_valid_transaction_item(&item(
            "extra",
            "vim",
            &"1".repeat(MAX_VERSION_BYTES + 1)
        )));
    }

    #[test]
    fn bad_versions_are_refused() {
        let long = "1".repeat(MAX_VERSION_BYTES + 1);
        for version in [
            "", "-1", "1 2", "1;2", "1/2", "$(x)", "1\n", "a\0", "\u{ff11}", "1\u{430}", &long,
        ] {
            let mut update = good_update();
            update.transaction[0].version = version.to_string();
            assert_eq!(
                err(&request(Action::UpdateSystem(update))),
                bad(Field::Transaction, 0, Reason::BadVersion),
                "version {version:?}"
            );
        }
    }

    #[test]
    fn real_looking_versions_are_accepted() {
        for version in [
            "1.0-1",
            "1:2.0-1",
            "25.0.1.u8-1",
            "2.42+r17+gabc-1",
            "6.0~rc1-1",
            "5_1-2",
        ] {
            let mut update = good_update();
            update.transaction[0].version = version.to_string();
            assert_eq!(
                validate(&request(Action::UpdateSystem(update))),
                Ok(()),
                "version {version:?}"
            );
        }
    }

    #[test]
    fn duplicates_are_refused() {
        // the same target twice
        let mut install = good_install();
        install.targets.push(pkg("extra", "dbeaver"));
        assert_eq!(
            err(&request(Action::Install(install))),
            bad(Field::Targets, 1, Reason::Duplicate)
        );

        // the same name in two repositories
        let mut install = good_install();
        install.targets.push(pkg("multilib", "dbeaver"));
        assert_eq!(
            err(&request(Action::Install(install))),
            bad(Field::Targets, 1, Reason::Duplicate)
        );

        // the same dependency answered twice
        let mut install = good_install();
        install
            .providers
            .push(choice("java-runtime", "extra", "jre17-openjdk"));
        install
            .transaction
            .push(item("extra", "jre17-openjdk", "17.0.1-1"));
        assert_eq!(
            err(&request(Action::Install(install))),
            bad(Field::Providers, 1, Reason::Duplicate)
        );

        // the same package chosen for two dependencies
        let mut install = good_install();
        install
            .providers
            .push(choice("java-environment", "extra", "jre-openjdk"));
        assert_eq!(
            err(&request(Action::Install(install))),
            bad(Field::Providers, 1, Reason::Duplicate)
        );

        // a chosen provider that is also a target
        let mut install = good_install();
        install.providers[0].chosen = pkg("extra", "dbeaver");
        assert_eq!(
            err(&request(Action::Install(install))),
            bad(Field::Providers, 0, Reason::Duplicate)
        );

        // the same package twice in the confirmed list
        let mut install = good_install();
        install
            .transaction
            .push(item("extra", "dbeaver", "25.2.1-1"));
        assert_eq!(
            err(&request(Action::Install(install))),
            bad(Field::Transaction, 2, Reason::Duplicate)
        );
    }

    #[test]
    fn targets_and_choices_must_be_in_the_confirmed_list_from_the_same_repo() {
        // target missing
        let mut install = good_install();
        install.transaction.retain(|i| i.name != "dbeaver");
        assert_eq!(
            err(&request(Action::Install(install))),
            bad(Field::Targets, 0, Reason::NotInTransaction)
        );

        // target there, but from another repository
        let mut install = good_install();
        install.targets[0].repo = "multilib".to_string();
        assert_eq!(
            err(&request(Action::Install(install))),
            bad(Field::Targets, 0, Reason::NotInTransaction)
        );

        // chosen provider missing
        let mut install = good_install();
        install.transaction.retain(|i| i.name != "jre-openjdk");
        assert_eq!(
            err(&request(Action::Install(install))),
            bad(Field::Providers, 0, Reason::NotInTransaction)
        );
    }

    #[test]
    fn the_error_names_the_position_of_the_first_problem() {
        let mut install = good_install();
        install.targets = vec![
            pkg("extra", "dbeaver"),
            pkg("extra", "gimp"),
            pkg("extra", "--force"),
        ];
        assert_eq!(
            err(&request(Action::Install(install))),
            bad(Field::Targets, 2, Reason::BadPackageName)
        );
    }

    // ---- the package cache (decision 0022) -------------------------------------------------------------

    fn clean(keep: u8, old: &[&str], removed: &[&str]) -> Request {
        let owned = |names: &[&str]| names.iter().map(|name| (*name).to_string()).collect();
        request(Action::CleanPackageCache(crate::CleanPackageCache {
            keep,
            old_versions: owned(old),
            removed_apps: owned(removed),
        }))
    }

    const OLD: &str = "vim-9.1-1-x86_64.pkg.tar.zst";
    const GONE: &str = "gimp-2:3.0-2-any.pkg.tar.xz";

    #[test]
    fn a_clean_of_one_group_or_both_is_valid() {
        for keep in 1..=3 {
            assert_eq!(validate(&clean(keep, &[OLD], &[GONE])), Ok(()));
        }
        assert_eq!(validate(&clean(3, &[OLD], &[])), Ok(()));
        assert_eq!(validate(&clean(3, &[], &[GONE])), Ok(()));
    }

    #[test]
    fn keep_is_one_two_or_three() {
        for keep in [0, 4, 255] {
            assert_eq!(
                err(&clean(keep, &[OLD], &[])),
                bad(Field::Keep, 0, Reason::BadKeep),
                "{keep}"
            );
        }
    }

    #[test]
    fn a_clean_with_nothing_in_either_group_is_refused() {
        assert_eq!(
            err(&clean(3, &[], &[])),
            bad(Field::OldVersions, 0, Reason::Empty)
        );
    }

    #[test]
    fn only_the_name_of_a_package_file_is_taken() {
        let long = format!("{}-1-1-any.pkg.tar.zst", "a".repeat(236));
        assert_eq!(long.len(), 256);
        for name in [
            "",
            "..",
            "../x-1-1-any.pkg.tar.zst",
            "/etc/passwd",
            "/var/cache/pacman/pkg/vim-9.1-1-x86_64.pkg.tar.zst",
            "a/vim-9.1-1-x86_64.pkg.tar.zst",
            "vim-9.1-1-x86_64.pkg.tar.zst/..",
            "vim-9.1-1-x86_64.pkg.tar.zst.part",
            "vim-9.1-1-x86_64.pkg.tar.zst.sig",
            "download-AbCd12",
            "-vim-9.1-1-x86_64.pkg.tar.zst",
            "vim-9.1-1-x86_64.pkg.tar.zst\0",
            "vim\0-9.1-1-x86_64.pkg.tar.zst",
            "vim-9.1-1-x86_64.pkg.tar.zst\n",
            "v\u{456}m-9.1-1-x86_64.pkg.tar.zst",
            "*.pkg.tar.zst",
            "--force",
            "vim",
            long.as_str(),
        ] {
            assert_eq!(
                err(&clean(3, &[OLD, name], &[])),
                bad(Field::OldVersions, 1, Reason::BadFileName),
                "{name:?}"
            );
            assert_eq!(
                err(&clean(3, &[], &[name])),
                bad(Field::RemovedApps, 0, Reason::BadFileName),
                "{name:?}"
            );
        }
    }

    #[test]
    fn a_name_of_255_bytes_is_taken() {
        let long = format!("{}-1-1-any.pkg.tar.zst", "a".repeat(235));
        assert_eq!(long.len(), 255);
        assert_eq!(validate(&clean(3, &[&long], &[])), Ok(()));
    }

    #[test]
    fn a_file_is_named_once() {
        assert_eq!(
            err(&clean(3, &[OLD, OLD], &[])),
            bad(Field::OldVersions, 1, Reason::Duplicate)
        );
        assert_eq!(
            err(&clean(3, &[OLD], &[GONE, OLD])),
            bad(Field::RemovedApps, 1, Reason::Duplicate)
        );
    }

    fn many(count: usize, from: usize) -> Vec<String> {
        (from..from + count)
            .map(|i| format!("a{i}-1-1-any.pkg.tar.zst"))
            .collect()
    }

    #[test]
    fn at_most_5000_files_in_both_groups_together() {
        let full = |old, removed| {
            request(Action::CleanPackageCache(crate::CleanPackageCache {
                keep: 3,
                old_versions: many(old, 0),
                removed_apps: many(removed, old),
            }))
        };
        assert_eq!(validate(&full(2_500, 2_500)), Ok(()));
        assert_eq!(validate(&full(5_000, 0)), Ok(()));
        assert_eq!(
            err(&full(5_000, 1)),
            bad(Field::RemovedApps, 0, Reason::TooMany)
        );
        assert_eq!(
            err(&full(5_001, 0)),
            bad(Field::OldVersions, 0, Reason::TooMany)
        );
    }

    /// The largest clean that is allowed still fits in a request and in the status file.
    #[test]
    fn the_largest_clean_fits_in_a_request_and_a_status_file() {
        let names = (0..MAX_CLEAN_FILES)
            .map(|i| {
                let ending = "-1-1-any.pkg.tar.zst";
                format!("{}{i:05}{ending}", "a".repeat(255 - 5 - ending.len()))
            })
            .collect::<Vec<_>>();
        assert!(names.iter().all(|name| name.len() == 255));
        let request = request(Action::CleanPackageCache(crate::CleanPackageCache {
            keep: 3,
            old_versions: names,
            removed_apps: vec![],
        }));
        assert_eq!(validate(&request), Ok(()));
        let bytes = crate::request_json(&request).unwrap();
        assert!(
            bytes.len() < crate::MAX_REQUEST_BYTES * 3 / 4,
            "{}",
            bytes.len()
        );
        // The status file holds the action and up to 0.32 MB of lines.
        assert!(bytes.len() + 400_000 < crate::MAX_STATUS_BYTES);
    }

    // ---- the journal (decision 0022, option B) ---------------------------------------------------------

    const SYSTEM_FILE: &str =
        "system@0123456789abcdef0123456789abcdef-0000000000000001-000660c361ae522b.journal";
    const USER_FILE: &str =
        "user-1000@0123456789abcdef0123456789abcdef-0000000000000002-000660c361ae522c.journal";

    fn trim(files: &[&str]) -> Request {
        request(Action::TrimJournal(crate::TrimJournal {
            age: crate::JournalAge::OneWeek,
            files: files.iter().map(|name| (*name).to_string()).collect(),
        }))
    }

    /// Names of archived files, `count` of them, all different.
    fn archived(count: usize) -> Vec<String> {
        (0..count)
            .map(|i| SYSTEM_FILE.replace("-0000000000000001-", &format!("-{i:016x}-")))
            .collect()
    }

    #[test]
    fn a_trim_of_archived_system_and_user_files_is_valid() {
        assert_eq!(validate(&trim(&[SYSTEM_FILE, USER_FILE])), Ok(()));
    }

    #[test]
    fn a_trim_with_no_file_is_refused() {
        assert_eq!(err(&trim(&[])), bad(Field::Files, 0, Reason::Empty));
    }

    #[test]
    fn only_the_name_of_an_archived_journal_file_is_taken() {
        // A user id padded with zeros still parses, so the length has its own limit.
        let long = USER_FILE.replace("user-1000", &format!("user-{}1000", "0".repeat(200)));
        assert!(long.len() > crate::MAX_JOURNAL_FILE_NAME_BYTES);
        for name in [
            "",
            "..",
            "system.journal",
            "user-1000.journal",
            "system@000660c361ae522b-0123456789abcdef.journal~",
            &format!("{SYSTEM_FILE}~"),
            &format!("../{SYSTEM_FILE}"),
            &format!("/var/log/journal/x/{SYSTEM_FILE}"),
            &format!("{SYSTEM_FILE}/.."),
            &format!("{SYSTEM_FILE}\0"),
            &format!("{SYSTEM_FILE}\n"),
            &SYSTEM_FILE.replace("system@", "s\u{443}stem@"),
            "system@*.journal",
            "*.journal",
            "--force",
            "vim-9.1-1-x86_64.pkg.tar.zst",
            &long,
        ] {
            assert_eq!(
                err(&trim(&[SYSTEM_FILE, name])),
                bad(Field::Files, 1, Reason::BadFileName),
                "{name:?}"
            );
        }
    }

    #[test]
    fn a_journal_file_is_named_once() {
        assert_eq!(
            err(&trim(&[SYSTEM_FILE, USER_FILE, SYSTEM_FILE])),
            bad(Field::Files, 2, Reason::Duplicate)
        );
    }

    #[test]
    fn at_most_1000_journal_files() {
        let of = |count| {
            request(Action::TrimJournal(crate::TrimJournal {
                age: crate::JournalAge::OneMonth,
                files: archived(count),
            }))
        };
        assert_eq!(validate(&of(1_000)), Ok(()));
        assert_eq!(err(&of(1_001)), bad(Field::Files, 0, Reason::TooMany));
    }
}
