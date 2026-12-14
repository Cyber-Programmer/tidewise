//! The only pacman command lines the helper can build (threats T-04, T-05, T-11; golden rules 3, 4, 10).
//!
//! One template per `PacmanCommand`. Everything before `--` is fixed text; the only caller-supplied values are
//! package names, placed after `--`, after being checked once more against the same allow-lists the protocol used.
//! The other programs are `vercmp` (WBS 6.20), given two versions that pass `is_version_text` and nothing else, and
//! `pacman-conf`, given one fixed word (`DBPath`, `CacheDir` or `HoldPkg`). `pacman -Qoq` is given a path the helper
//! read from the system itself.
//!
//! There is no free-form option anywhere: a request cannot add `--root`, `--overwrite`, `-d`, `-U` or anything else.
//!
//! `--noconfirm` and `--ask 66` appear only on real (non-dry-run) transactions, never on a read; a removal has
//! `--noconfirm` and no `--ask` (decision 0021). `--ask 66` is
//! 2 + 64 from `alpm_question_type_t` (`/usr/include/alpm.h`): it inverts the default answer of "replace this
//! package?" (which pacman answers yes, and a replacement REMOVES the old package) and of "import this PGP key?" (yes
//! by default under `--noconfirm`), so both become "no". See `docs/decisions/0006-pacman-noconfirm-ask.md`.
//! `-y` appears only in `PrivateSync`, and there only with `--dbpath /run/tidewise-helper-lists/ --logfile /dev/null`: no
//! command can refresh the real package lists (decision 0007, golden rule 4). The private copy is moved into place by
//! `lists.rs`, only after its dry run equals the list the user confirmed.

use tidewise_helper_protocol::PackageRef;
use tidewise_pacman::{Dependency, dependency_text};

use crate::lists::{CheckCache, CheckFolder, LISTS_DBPATH};
use tidewise_names::{is_helper_repo_name, is_valid_package_name, is_version_text};

/// pacman, by absolute path (no `PATH` lookup, no shell).
pub const PACMAN: &str = "/usr/bin/pacman";

/// What the helper may ask pacman to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PacmanCommand {
    /// `pacman -Qu`: pending updates (a read).
    PendingUpdates,
    /// `pacman -Sy --dbpath /run/tidewise-helper-lists/ --logfile /dev/null`: refresh the PRIVATE copy of the package
    /// lists. Once per update, never before a plain install. The real lists are never refreshed by any command.
    PrivateSync,
    /// `pacman -Su --print ... --dbpath /run/tidewise-helper-lists/ --logfile /dev/null [-- ...]`: what a full update
    /// (plus these, if any) would do against the private copy (a read). Must equal the confirmed list before the
    /// private lists are moved into place.
    PrivateDryRunUpdate(Vec<PackageRef>),
    /// `pacman -S --print ...`: what installing these would do (a read).
    DryRunInstall(Vec<PackageRef>),
    /// `pacman -Su --print ...`: what a full update (plus these, if any) would do (a read).
    DryRunUpdate(Vec<PackageRef>),
    /// `pacman -Sw --dbpath /run/tidewise-helper-lists/<this check's folder>/ --cachedir <that>/cache/ --logfile /dev/null
    /// -- ...`: what pacman would ask while installing these (WBS 6.20, golden rule 10). Never `--noconfirm`, never `--ask`:
    /// with stdin at its end pacman takes the default provider and then answers "no" to the download, so nothing is fetched.
    CheckInstall(Vec<PackageRef>, CheckFolder),
    /// `pacman -Suw` with the same options and no names: the same for a full update, on the PRIVATE copy.
    CheckUpdate(CheckCache),
    /// `pacman -S --noconfirm --ask 66 -- ...`: the real install.
    RealInstall(Vec<PackageRef>),
    /// `pacman -Su --noconfirm --ask 66 [-- ...]`: the real update (plus these, if any). No `-y`.
    RealUpdate(Vec<PackageRef>),
    /// `pacman -D --asdeps -- ...`: mark these (the chosen providers) as installed as dependencies.
    MarkAsDeps(Vec<PackageRef>),
    /// `pacman -Si -- repo/name ...`: what the repositories say about these (a read). The provider check of an install
    /// reads `Depends On` and `Provides` from it (golden rule 10).
    PackageDetails(Vec<PackageRef>),
    /// `pacman -Si --dbpath /run/tidewise-helper-lists/ -- repo/name ...`: the same, from the PRIVATE copy of the
    /// package lists (a read). The provider check of a system update, before anything is moved (golden rule 10).
    PrivatePackageDetails(Vec<PackageRef>),
    /// `pacman -T -- name[<op>version]`: is this satisfied by what is installed? (a read; exit 127 means no).
    DepTest(Dependency),
    /// `/usr/bin/vercmp <installed> <new>`: which of two versions is newer (a read; WBS 6.20). Not pacman: `program`
    /// says what is started. Both versions come from pacman's output and pass `is_version_text`.
    VersionCompare { installed: String, new: String },
    /// `pacman -Q`: every installed package and version (a read, fixed argv, no names). Taken before and after a real
    /// run: the difference shows what disappeared.
    ListInstalled,
    /// `/usr/bin/pacman-conf DBPath`: where pacman's database is, as `pacman.conf` has it (a read; review R-01 of
    /// 6.20a). Not pacman: `program` says what is started.
    DatabasePath,
    /// `/usr/bin/pacman-conf CacheDir`: the package cache folders of `pacman.conf`, one per line (a read; WBS 6.17).
    /// Only used to report download progress. Not pacman: `program` says what is started.
    CacheFolders,
    /// `/usr/bin/pacman-conf CleanMethod`: which cached files pacman.conf says to keep (a read; review 8.1 R-01).
    CleanMethod,
    /// `pacman -Sl`: every package the sync databases name, with its version (a read). Only for a clean under
    /// `CleanMethod = KeepCurrent`.
    SyncList,
    /// `pacman -Qq`: the names of every installed package (a read). The check of a removal's targets.
    InstalledNames,
    /// `pacman -Qg`: every installed group member (a read). A removal target that names an installed group is refused
    /// (WBS 7.10).
    InstalledGroups,
    /// `/usr/bin/pacman-conf HoldPkg`: the held patterns (a read). Not pacman: `program` says what is started.
    HoldPkg,
    /// `pacman -Qoq -- <path>`: which package owns a file (a read). The path is one root read itself (a kernel's
    /// `pkgbase` file, the display manager's unit), never one from the request.
    OwnerOf(String),
    /// `pacman -Rs --print --print-format '%n %v' -- ...`: what removing these would take (a read; decision 0021).
    DryRunRemove(Vec<String>),
    /// `pacman -Rs --noconfirm -- ...`: the real removal.
    RealRemove(Vec<String>),
}

/// Why no command line was built. A code only; the offending text is never repeated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgsRefused {
    /// A repository or package name failed the allow-list.
    BadName,
    /// The command needs at least one package and has none.
    NoTargets,
}

/// A check: the options exactly as approved (WBS 6.20), with the job's own cache folder. Nothing here may answer a
/// question.
fn check(
    operation: &str,
    cache: CheckCache,
    names: Vec<String>,
    needs: Names,
) -> Result<Vec<String>, ArgsRefused> {
    let cache = format!("{LISTS_DBPATH}{}/", cache.name());
    build(
        &[operation],
        &[
            "--dbpath",
            LISTS_DBPATH,
            "--cachedir",
            &cache,
            "--logfile",
            "/dev/null",
        ],
        names,
        needs,
    )
}

/// The argument list (without the program name) for `command`.
pub fn args(command: &PacmanCommand) -> Result<Vec<String>, ArgsRefused> {
    let dry_run = ["--print", "--print-format", "%r/%n %v %s"];
    let real = ["--noconfirm", "--ask", "66"];
    match command {
        PacmanCommand::PendingUpdates => Ok(fixed(&["-Qu"])),
        PacmanCommand::PrivateSync => Ok(fixed(&[
            "-Sy",
            "--dbpath",
            LISTS_DBPATH,
            "--logfile",
            "/dev/null",
        ])),
        PacmanCommand::PrivateDryRunUpdate(packages) => build(
            &["-Su"],
            &[
                &dry_run[..],
                &["--dbpath", LISTS_DBPATH, "--logfile", "/dev/null"],
            ]
            .concat(),
            repo_and_name(packages)?,
            Names::Optional,
        ),
        PacmanCommand::DryRunInstall(packages) => {
            build(&["-S"], &dry_run, repo_and_name(packages)?, Names::Required)
        }
        PacmanCommand::DryRunUpdate(packages) => build(
            &["-Su"],
            &dry_run,
            repo_and_name(packages)?,
            Names::Optional,
        ),
        // The check's own folder: its `sync` and `local` are links to pacman's real ones, its `cache/` is empty (WBS 6.22).
        PacmanCommand::CheckInstall(packages, folder) => {
            let dir = format!("{LISTS_DBPATH}{}/", folder.name());
            let cache = format!("{dir}cache/");
            build(
                &["-Sw"],
                &[
                    "--dbpath",
                    &dir,
                    "--cachedir",
                    &cache,
                    "--logfile",
                    "/dev/null",
                ],
                repo_and_name(packages)?,
                Names::Required,
            )
        }
        PacmanCommand::CheckUpdate(cache) => check("-Suw", *cache, Vec::new(), Names::Optional),
        PacmanCommand::RealInstall(packages) => {
            build(&["-S"], &real, repo_and_name(packages)?, Names::Required)
        }
        PacmanCommand::RealUpdate(packages) => {
            build(&["-Su"], &real, repo_and_name(packages)?, Names::Optional)
        }
        PacmanCommand::MarkAsDeps(packages) => build(
            &["-D"],
            &["--asdeps"],
            name_only(packages)?,
            Names::Required,
        ),
        PacmanCommand::PackageDetails(packages) => {
            build(&["-Si"], &[], repo_and_name(packages)?, Names::Required)
        }
        PacmanCommand::PrivatePackageDetails(packages) => build(
            &["-Si"],
            &["--dbpath", LISTS_DBPATH],
            repo_and_name(packages)?,
            Names::Required,
        ),
        PacmanCommand::DepTest(dependency) => {
            let text = dependency_text(dependency).ok_or(ArgsRefused::BadName)?;
            build(&["-T"], &[], vec![text], Names::Required)
        }
        PacmanCommand::ListInstalled => Ok(fixed(&["-Q"])),
        PacmanCommand::DatabasePath => Ok(fixed(&["DBPath"])),
        PacmanCommand::CacheFolders => Ok(fixed(&["CacheDir"])),
        PacmanCommand::CleanMethod => Ok(fixed(&["CleanMethod"])),
        PacmanCommand::SyncList => Ok(fixed(&["-Sl"])),
        PacmanCommand::InstalledNames => Ok(fixed(&["-Qq"])),
        PacmanCommand::InstalledGroups => Ok(fixed(&["-Qg"])),
        PacmanCommand::HoldPkg => Ok(fixed(&["HoldPkg"])),
        PacmanCommand::OwnerOf(path) => {
            if is_plain_path(path) {
                build(&["-Qoq"], &[], vec![path.clone()], Names::Required)
            } else {
                Err(ArgsRefused::BadName)
            }
        }
        // `-Rs` exactly: one `-s`, so what the user installed explicitly stays (golden rule 10, decision 0021). No
        // `--ask`: a removal raises none of libalpm's questions, and its one question, HoldPkg, must keep its "no".
        PacmanCommand::DryRunRemove(names) => build(
            &["-Rs"],
            &["--print", "--print-format", "%n %v"],
            installed_names(names)?,
            Names::Required,
        ),
        PacmanCommand::RealRemove(names) => build(
            &["-Rs"],
            &["--noconfirm"],
            installed_names(names)?,
            Names::Required,
        ),
        PacmanCommand::VersionCompare { installed, new } => {
            if is_version_text(installed) && is_version_text(new) {
                Ok(vec![installed.clone(), new.clone()])
            } else {
                Err(ArgsRefused::BadName)
            }
        }
    }
}

/// vercmp, by absolute path.
pub const VERCMP: &str = "/usr/bin/vercmp";

/// pacman-conf, by absolute path.
pub const PACMAN_CONF: &str = "/usr/bin/pacman-conf";

/// The program `command` starts.
pub fn program(command: &PacmanCommand) -> &'static str {
    match command {
        PacmanCommand::VersionCompare { .. } => VERCMP,
        PacmanCommand::DatabasePath
        | PacmanCommand::CacheFolders
        | PacmanCommand::CleanMethod
        | PacmanCommand::HoldPkg => PACMAN_CONF,
        _ => PACMAN,
    }
}

/// Whether a command may run without any package.
#[derive(Clone, Copy)]
enum Names {
    Required,
    Optional,
}

fn fixed(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| part.to_string()).collect()
}

/// `operation`, then the fixed options, then (if there are names) `--` and the names.
fn build(
    operation: &[&str],
    options: &[&str],
    names: Vec<String>,
    needs: Names,
) -> Result<Vec<String>, ArgsRefused> {
    if names.is_empty() {
        return match needs {
            Names::Required => Err(ArgsRefused::NoTargets),
            Names::Optional => Ok([operation, options]
                .concat()
                .iter()
                .map(|p| p.to_string())
                .collect()),
        };
    }
    let mut built = fixed(operation);
    built.extend(fixed(options));
    built.push("--".to_string());
    built.extend(names);
    Ok(built)
}

/// Both parts must pass the allow-lists; the first bad one refuses everything (never "cleaned").
fn checked(packages: &[PackageRef]) -> Result<(), ArgsRefused> {
    let all_good = packages
        .iter()
        .all(|package| is_helper_repo_name(&package.repo) && is_valid_package_name(&package.name));
    if all_good {
        Ok(())
    } else {
        Err(ArgsRefused::BadName)
    }
}

/// `repo/name`, for `-S` (pins the repository the user confirmed).
fn repo_and_name(packages: &[PackageRef]) -> Result<Vec<String>, ArgsRefused> {
    checked(packages)?;
    Ok(packages
        .iter()
        .map(|package| format!("{}/{}", package.repo, package.name))
        .collect())
}

/// The names of installed packages, for `-R`.
fn installed_names(names: &[String]) -> Result<Vec<String>, ArgsRefused> {
    if names.iter().all(|name| is_valid_package_name(name)) {
        Ok(names.to_vec())
    } else {
        Err(ArgsRefused::BadName)
    }
}

/// An absolute path with no control character, no longer than the system allows.
fn is_plain_path(path: &str) -> bool {
    path.starts_with('/') && path.len() <= MAX_PATH_BYTES && !path.chars().any(char::is_control)
}

/// `PATH_MAX` of Linux.
const MAX_PATH_BYTES: usize = 4096;

/// `name`, for `-D` (it takes installed package names).
fn name_only(packages: &[PackageRef]) -> Result<Vec<String>, ArgsRefused> {
    checked(packages)?;
    Ok(packages
        .iter()
        .map(|package| package.name.clone())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tidewise_pacman::{Comparison, VersionRule};

    fn pkg(repo: &str, name: &str) -> PackageRef {
        PackageRef {
            repo: repo.to_string(),
            name: name.to_string(),
        }
    }

    const CACHE: CheckCache = CheckCache { pid: 12, serial: 3 };
    const FOLDER: CheckFolder = CheckFolder { pid: 12, serial: 3 };

    fn two() -> Vec<PackageRef> {
        vec![pkg("extra", "dbeaver"), pkg("extra", "jre-openjdk")]
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    /// Every command the helper can build, with two packages (none for the two that may have none).
    fn all_commands() -> Vec<PacmanCommand> {
        vec![
            PacmanCommand::PendingUpdates,
            PacmanCommand::PrivateSync,
            PacmanCommand::PrivateDryRunUpdate(two()),
            PacmanCommand::PrivateDryRunUpdate(vec![]),
            PacmanCommand::DryRunInstall(two()),
            PacmanCommand::CheckInstall(two(), FOLDER),
            PacmanCommand::CheckUpdate(CACHE),
            PacmanCommand::DryRunUpdate(two()),
            PacmanCommand::DryRunUpdate(vec![]),
            PacmanCommand::RealInstall(two()),
            PacmanCommand::RealUpdate(two()),
            PacmanCommand::RealUpdate(vec![]),
            PacmanCommand::MarkAsDeps(two()),
            PacmanCommand::PackageDetails(two()),
            PacmanCommand::PrivatePackageDetails(two()),
            PacmanCommand::DepTest(need("java-runtime", Some("17"))),
            PacmanCommand::ListInstalled,
            compare("1:2.0-1", "9.9-9"),
            PacmanCommand::DatabasePath,
            PacmanCommand::CacheFolders,
            PacmanCommand::CleanMethod,
            PacmanCommand::SyncList,
            PacmanCommand::InstalledNames,
            PacmanCommand::InstalledGroups,
            PacmanCommand::HoldPkg,
            PacmanCommand::OwnerOf(PKGBASE.to_string()),
            PacmanCommand::DryRunRemove(removed()),
            PacmanCommand::RealRemove(removed()),
        ]
    }

    const PKGBASE: &str = "/usr/lib/modules/7.3.8-arch1-1/pkgbase";

    fn removed() -> Vec<String> {
        strings(&["firefox", "mailcap"])
    }

    fn compare(installed: &str, new: &str) -> PacmanCommand {
        PacmanCommand::VersionCompare {
            installed: installed.to_string(),
            new: new.to_string(),
        }
    }

    /// Every command that starts pacman. `vercmp` takes two versions and `pacman-conf` one fixed word, so the checks
    /// about pacman's options and `--` do not apply to them; they have their own tests.
    fn pacman_commands() -> Vec<PacmanCommand> {
        all_commands()
            .into_iter()
            .filter(|c| {
                !matches!(
                    c,
                    PacmanCommand::VersionCompare { .. }
                        | PacmanCommand::DatabasePath
                        | PacmanCommand::CacheFolders
                        | PacmanCommand::CleanMethod
                        | PacmanCommand::HoldPkg
                )
            })
            .collect()
    }

    #[test]
    fn the_version_comparison_is_vercmp_with_the_two_versions() {
        let command = compare("1:2.0_rc1+3~a-1", "2.0-1");
        assert_eq!(program(&command), "/usr/bin/vercmp");
        assert_eq!(args(&command), Ok(strings(&["1:2.0_rc1+3~a-1", "2.0-1"])));
        for command in pacman_commands() {
            assert_eq!(program(&command), "/usr/bin/pacman", "{command:?}");
        }
    }

    /// The command exactly as the human approved it (WBS 6.17).
    #[test]
    fn the_clean_rules_are_two_fixed_reads() {
        assert_eq!(program(&PacmanCommand::CleanMethod), "/usr/bin/pacman-conf");
        assert_eq!(
            args(&PacmanCommand::CleanMethod),
            Ok(strings(&["CleanMethod"]))
        );
        assert_eq!(program(&PacmanCommand::SyncList), "/usr/bin/pacman");
        assert_eq!(args(&PacmanCommand::SyncList), Ok(strings(&["-Sl"])));
    }

    #[test]
    fn the_cache_folders_are_asked_of_pacman_conf() {
        assert_eq!(
            program(&PacmanCommand::CacheFolders),
            "/usr/bin/pacman-conf"
        );
        assert_eq!(
            args(&PacmanCommand::CacheFolders),
            Ok(strings(&["CacheDir"]))
        );
    }

    /// The command exactly as the human approved it (review R-01 of 6.20a).
    #[test]
    fn the_database_location_is_asked_of_pacman_conf() {
        assert_eq!(
            program(&PacmanCommand::DatabasePath),
            "/usr/bin/pacman-conf"
        );
        assert_eq!(args(&PacmanCommand::DatabasePath), Ok(strings(&["DBPath"])));
    }

    #[test]
    fn a_version_with_anything_else_in_it_is_refused() {
        for bad in [
            "", "-1", "-h", "1 2", "1;2", "1/2", "$(x)", "1\n", "1\0", "=1",
        ] {
            for command in [compare(bad, "1-1"), compare("1-1", bad)] {
                assert_eq!(args(&command), Err(ArgsRefused::BadName), "{command:?}");
            }
        }
    }

    /// A number for each kind of command. The match has no `_` arm on purpose (review 5.8 R-07): a new `PacmanCommand`
    /// does not compile here until it is given a number, and `LAST` must grow with it, which makes
    /// `every_command_kind_is_in_the_table` fail until `all_commands()` holds one of the new kind. Every template test
    /// (no dangerous option, `-y` only in the sync, `--noconfirm` only in real runs, `--print` only in dry runs) loops
    /// over that table, so a command outside it would be checked by none of them.
    fn kind(command: &PacmanCommand) -> usize {
        match command {
            PacmanCommand::PendingUpdates => 0,
            PacmanCommand::PrivateSync => 1,
            PacmanCommand::DryRunInstall(_) => 2,
            PacmanCommand::DryRunUpdate(_) => 3,
            PacmanCommand::RealInstall(_) => 4,
            PacmanCommand::RealUpdate(_) => 5,
            PacmanCommand::MarkAsDeps(_) => 6,
            PacmanCommand::ListInstalled => 7,
            PacmanCommand::PrivateDryRunUpdate(_) => 8,
            PacmanCommand::PackageDetails(_) => 9,
            PacmanCommand::PrivatePackageDetails(_) => 10,
            PacmanCommand::CheckInstall(..) => 11,
            PacmanCommand::DepTest(_) => 12,
            PacmanCommand::CheckUpdate(_) => 13,
            PacmanCommand::VersionCompare { .. } => 14,
            PacmanCommand::DatabasePath => 15,
            PacmanCommand::CacheFolders => 16,
            PacmanCommand::CleanMethod => 23,
            PacmanCommand::SyncList => 24,
            PacmanCommand::InstalledNames => 17,
            PacmanCommand::InstalledGroups => 18,
            PacmanCommand::HoldPkg => 19,
            PacmanCommand::OwnerOf(_) => 20,
            PacmanCommand::DryRunRemove(_) => 21,
            PacmanCommand::RealRemove(_) => 22,
        }
    }
    /// The highest number `kind` hands out. Raise it together with a new arm.
    const LAST: usize = 24;

    #[test]
    fn every_command_kind_is_in_the_table() {
        let in_the_table: std::collections::BTreeSet<usize> =
            all_commands().iter().map(kind).collect();
        let every_kind: std::collections::BTreeSet<usize> = (0..=LAST).collect();
        assert_eq!(
            in_the_table, every_kind,
            "all_commands() lacks a kind of command"
        );
    }

    fn before_the_double_dash(args: &[String]) -> Vec<&str> {
        args.iter()
            .map(String::as_str)
            .take_while(|arg| *arg != "--")
            .collect()
    }

    // ---- the exact command lines ------------------------------------------------------------------------

    /// The two check commands exactly as the human approved them (WBS 6.20; the install's own folder, WBS 6.22).
    #[test]
    fn the_exact_check_commands() {
        let mut install = strings(&[
            "-Sw",
            "--dbpath",
            "/run/tidewise-helper-lists/check-12-3/",
            "--cachedir",
            "/run/tidewise-helper-lists/check-12-3/cache/",
            "--logfile",
            "/dev/null",
        ]);
        install.extend(strings(&["--", "extra/dbeaver", "extra/jre-openjdk"]));
        assert_eq!(
            args(&PacmanCommand::CheckInstall(two(), FOLDER)),
            Ok(install)
        );
        let update = strings(&[
            "-Suw",
            "--dbpath",
            "/run/tidewise-helper-lists/",
            "--cachedir",
            "/run/tidewise-helper-lists/check-cache-12-3/",
            "--logfile",
            "/dev/null",
        ]);
        assert_eq!(args(&PacmanCommand::CheckUpdate(CACHE)), Ok(update));
        assert_eq!(
            args(&PacmanCommand::CheckInstall(vec![], FOLDER)),
            Err(ArgsRefused::NoTargets)
        );
        assert_eq!(
            args(&PacmanCommand::CheckInstall(
                vec![pkg("extra", "--ask")],
                FOLDER
            )),
            Err(ArgsRefused::BadName)
        );
    }

    /// With `--ask` of any value pacman answers "yes" at the end of stdin and installs (measured, WBS 6.20). A check
    /// must carry nothing that answers a question.
    #[test]
    fn a_check_never_answers_anything() {
        for command in [
            PacmanCommand::CheckInstall(two(), FOLDER),
            PacmanCommand::CheckUpdate(CACHE),
        ] {
            let built = args(&command).unwrap();
            for arg in &built {
                for forbidden in [
                    "--noconfirm",
                    "--ask",
                    "--confirm",
                    "-y",
                    "--refresh",
                    "--overwrite",
                ] {
                    assert!(
                        arg != forbidden && !arg.starts_with(&format!("{forbidden}=")),
                        "{command:?}: {arg}"
                    );
                }
            }
            assert!(built[0].ends_with('w'), "{built:?}: not download-only");
        }
    }

    #[test]
    fn the_exact_argument_list_of_every_command() {
        let cases: Vec<(PacmanCommand, Vec<String>)> = vec![
            (PacmanCommand::PendingUpdates, strings(&["-Qu"])),
            (PacmanCommand::SyncList, strings(&["-Sl"])),
            (
                PacmanCommand::PrivateSync,
                strings(&[
                    "-Sy",
                    "--dbpath",
                    "/run/tidewise-helper-lists/",
                    "--logfile",
                    "/dev/null",
                ]),
            ),
            (
                PacmanCommand::PrivateDryRunUpdate(two()),
                strings(&[
                    "-Su",
                    "--print",
                    "--print-format",
                    "%r/%n %v %s",
                    "--dbpath",
                    "/run/tidewise-helper-lists/",
                    "--logfile",
                    "/dev/null",
                    "--",
                    "extra/dbeaver",
                    "extra/jre-openjdk",
                ]),
            ),
            (
                PacmanCommand::PrivateDryRunUpdate(vec![]),
                strings(&[
                    "-Su",
                    "--print",
                    "--print-format",
                    "%r/%n %v %s",
                    "--dbpath",
                    "/run/tidewise-helper-lists/",
                    "--logfile",
                    "/dev/null",
                ]),
            ),
            (
                PacmanCommand::DryRunInstall(two()),
                strings(&[
                    "-S",
                    "--print",
                    "--print-format",
                    "%r/%n %v %s",
                    "--",
                    "extra/dbeaver",
                    "extra/jre-openjdk",
                ]),
            ),
            (
                PacmanCommand::DryRunUpdate(two()),
                strings(&[
                    "-Su",
                    "--print",
                    "--print-format",
                    "%r/%n %v %s",
                    "--",
                    "extra/dbeaver",
                    "extra/jre-openjdk",
                ]),
            ),
            (
                PacmanCommand::DryRunUpdate(vec![]),
                strings(&["-Su", "--print", "--print-format", "%r/%n %v %s"]),
            ),
            (
                PacmanCommand::RealInstall(two()),
                strings(&[
                    "-S",
                    "--noconfirm",
                    "--ask",
                    "66",
                    "--",
                    "extra/dbeaver",
                    "extra/jre-openjdk",
                ]),
            ),
            (
                PacmanCommand::RealUpdate(two()),
                strings(&[
                    "-Su",
                    "--noconfirm",
                    "--ask",
                    "66",
                    "--",
                    "extra/dbeaver",
                    "extra/jre-openjdk",
                ]),
            ),
            (
                PacmanCommand::RealUpdate(vec![]),
                strings(&["-Su", "--noconfirm", "--ask", "66"]),
            ),
            (
                // -D and -Q take plain names, not repo/name.
                PacmanCommand::MarkAsDeps(two()),
                strings(&["-D", "--asdeps", "--", "dbeaver", "jre-openjdk"]),
            ),
            (
                PacmanCommand::PackageDetails(two()),
                strings(&["-Si", "--", "extra/dbeaver", "extra/jre-openjdk"]),
            ),
            // The provider check of a system update: the private copy, its fixed path, nothing else.
            (
                PacmanCommand::PrivatePackageDetails(two()),
                strings(&[
                    "-Si",
                    "--dbpath",
                    "/run/tidewise-helper-lists/",
                    "--",
                    "extra/dbeaver",
                    "extra/jre-openjdk",
                ]),
            ),
            (
                PacmanCommand::DepTest(need("java-runtime", Some("1:17"))),
                strings(&["-T", "--", "java-runtime>=1:17"]),
            ),
            (
                PacmanCommand::DepTest(need("sh", None)),
                strings(&["-T", "--", "sh"]),
            ),
            // The whole installed list: fixed argv, no names at all.
            (PacmanCommand::ListInstalled, strings(&["-Q"])),
        ];
        for (command, expected) in cases {
            assert_eq!(args(&command), Ok(expected), "{command:?}");
        }
    }

    #[test]
    fn the_program_is_pacman_by_absolute_path() {
        assert_eq!(PACMAN, "/usr/bin/pacman");
    }

    // ---- nothing the caller chose can sit before the double dash -----------------------------------------

    #[test]
    fn before_the_double_dash_there_is_only_fixed_text() {
        let fixed = [
            "-Qu",
            "-Sy",
            "-S",
            "-Su",
            "-Si",
            "-Sw",
            "-Suw",
            "-T",
            "-Q",
            "-D",
            "--print",
            "--print-format",
            "%r/%n %v %s",
            "--noconfirm",
            "--ask",
            "66",
            "--asdeps",
            // A removal and its reads (decision 0021).
            "-Qq",
            "-Qg",
            "-Sl",
            "-Qoq",
            "-Rs",
            "%n %v",
            // The two private commands only, and only these exact values (checked in
            // `the_two_dangerous_looking_options_exist_only_with_their_fixed_values`).
            "--dbpath",
            "/run/tidewise-helper-lists/",
            "--logfile",
            "/dev/null",
            // The checks only: an update's in the shared folder, an install's in a folder of its own.
            "--cachedir",
            "/run/tidewise-helper-lists/check-cache-12-3/",
            "/run/tidewise-helper-lists/check-12-3/",
            "/run/tidewise-helper-lists/check-12-3/cache/",
        ];
        for command in pacman_commands() {
            let built = args(&command).unwrap();
            for arg in before_the_double_dash(&built) {
                assert!(
                    fixed.contains(&arg),
                    "{command:?}: {arg:?} is not fixed text"
                );
            }
        }
    }

    #[test]
    fn every_package_goes_after_the_double_dash() {
        for command in pacman_commands() {
            let built = args(&command).unwrap();
            let after: Vec<&String> = built
                .iter()
                .skip_while(|arg| *arg != "--")
                .skip(1)
                .collect();
            let names_given = !matches!(
                command,
                PacmanCommand::PendingUpdates
                    | PacmanCommand::ListInstalled
                    | PacmanCommand::PrivateSync
                    | PacmanCommand::DryRunUpdate(_)
                    | PacmanCommand::PrivateDryRunUpdate(_)
                    | PacmanCommand::RealUpdate(_)
                    | PacmanCommand::CheckUpdate(_)
                    | PacmanCommand::InstalledNames
                    | PacmanCommand::InstalledGroups
                    | PacmanCommand::SyncList
            ) || built.contains(&"--".to_string());
            if names_given {
                assert!(built.contains(&"--".to_string()), "{command:?}");
                assert!(!after.is_empty(), "{command:?}");
            }
            // Reads that take no names carry no `--` at all (R-05): `-Q` must stay a fixed argv.
            if matches!(
                command,
                PacmanCommand::ListInstalled
                    | PacmanCommand::InstalledNames
                    | PacmanCommand::InstalledGroups
            ) {
                assert!(!built.contains(&"--".to_string()), "{command:?}");
            }
        }
    }

    /// `name`, or `name>=version`.
    fn need(name: &str, at_least: Option<&str>) -> Dependency {
        Dependency {
            name: name.to_string(),
            rule: at_least.map(|version| VersionRule {
                comparison: Comparison::GreaterOrEqual,
                version: version.to_string(),
            }),
        }
    }

    #[test]
    fn the_search_and_the_deptest_take_nothing_that_is_not_plain() {
        // Nothing outside the allow-list can reach the pattern, wherever in the list it is: no `|`, `)`, `*` or space
        // that would turn one name into a wider regex.
        for bad in [
            "-x", "a b", "", "a$(b)", "a|b", "*", "../x", "a)|(.*", "a\\", ".a", "a\n",
        ] {
            assert_eq!(
                args(&PacmanCommand::DepTest(need(bad, None))),
                Err(ArgsRefused::BadName),
                "{bad:?}"
            );
        }
        for version in ["", "-1", "1 2", "1;2"] {
            assert_eq!(
                args(&PacmanCommand::DepTest(need("a", Some(version)))),
                Err(ArgsRefused::BadName),
                "{version:?}"
            );
        }
    }

    fn is_a_check(command: &PacmanCommand) -> bool {
        matches!(
            command,
            PacmanCommand::CheckInstall(..) | PacmanCommand::CheckUpdate(_)
        )
    }

    /// The commands that read or write the private copy of the lists.
    fn may_name_a_dbpath(command: &PacmanCommand) -> bool {
        may_name_a_logfile(command) || matches!(command, PacmanCommand::PrivatePackageDetails(_))
    }

    /// The two that would otherwise write to pacman's log (`-Si` writes nothing there).
    fn may_name_a_logfile(command: &PacmanCommand) -> bool {
        matches!(
            command,
            PacmanCommand::PrivateSync
                | PacmanCommand::PrivateDryRunUpdate(_)
                | PacmanCommand::CheckInstall(..)
                | PacmanCommand::CheckUpdate(_)
        )
    }

    // ---- the options that would make the helper a root shell (T-04, T-05) --------------------------------

    #[test]
    fn no_command_can_carry_a_dangerous_option() {
        let forbidden = [
            "--root",
            "-r",
            "--dbpath",
            "-b",
            "--config",
            "--hookdir",
            "--gpgdir",
            "--cachedir",
            "--sysroot",
            "--logfile",
            "--overwrite",
            "-d",
            "-dd",
            "--nodeps",
            "--assume-installed",
            "--noscriptlet",
            "--dbonly",
            "--disable-sandbox",
            "-U",
            "--upgrade",
            "-R",
            "--remove",
            "--needed",
            "--asexplicit",
            "--downloadonly",
            "-w",
            "--sysupgrade",
            "--refresh",
        ];
        // `-Sl` (a clean under `CleanMethod = KeepCurrent`) is one of those looked at.
        assert!(pacman_commands().contains(&PacmanCommand::SyncList));
        for command in pacman_commands() {
            let built = args(&command).unwrap();
            for arg in &built {
                for option in forbidden {
                    // The private commands carry these, with fixed values (next test).
                    if (option == "--dbpath" && may_name_a_dbpath(&command))
                        || (option == "--logfile" && may_name_a_logfile(&command))
                        || (option == "--cachedir" && is_a_check(&command))
                    {
                        continue;
                    }
                    assert!(
                        arg != option && !arg.starts_with(&format!("{option}=")),
                        "{command:?} contains {option}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_two_dangerous_looking_options_exist_only_with_their_fixed_values() {
        for command in all_commands() {
            let built = args(&command).unwrap();
            let install_check = matches!(command, PacmanCommand::CheckInstall(..));
            for (option, value) in [
                (
                    "--dbpath",
                    if install_check {
                        "/run/tidewise-helper-lists/check-12-3/"
                    } else {
                        "/run/tidewise-helper-lists/"
                    },
                ),
                ("--logfile", "/dev/null"),
                (
                    "--cachedir",
                    if install_check {
                        "/run/tidewise-helper-lists/check-12-3/cache/"
                    } else {
                        "/run/tidewise-helper-lists/check-cache-12-3/"
                    },
                ),
            ] {
                let at: Vec<usize> = built
                    .iter()
                    .enumerate()
                    .filter(|(_, arg)| *arg == option || arg.starts_with(&format!("{option}=")))
                    .map(|(i, _)| i)
                    .collect();
                let allowed = match option {
                    "--dbpath" => may_name_a_dbpath(&command),
                    "--cachedir" => is_a_check(&command),
                    _ => may_name_a_logfile(&command),
                };
                if allowed {
                    assert_eq!(at.len(), 1, "{command:?}: {option}");
                    assert_eq!(built.get(at[0]), Some(&option.to_string()));
                    assert_eq!(
                        built.get(at[0] + 1),
                        Some(&value.to_string()),
                        "{command:?}"
                    );
                } else {
                    assert!(at.is_empty(), "{command:?} carries {option}");
                }
            }
        }
    }

    #[test]
    fn y_only_ever_comes_with_the_private_dbpath_and_a_null_logfile() {
        // Decision 0007: no command can refresh the real package lists. Any command with a -y carries
        // `--dbpath /run/tidewise-helper-lists/` and `--logfile /dev/null`, both as exact adjacent pairs.
        let mut refreshes = 0;
        for command in all_commands() {
            let built = args(&command).unwrap();
            let has_y = before_the_double_dash(&built)
                .iter()
                .any(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.contains('y'));
            if !has_y {
                continue;
            }
            refreshes += 1;
            assert_eq!(command, PacmanCommand::PrivateSync);
            assert!(
                built
                    .windows(2)
                    .any(|p| p[0] == "--dbpath" && p[1] == "/run/tidewise-helper-lists/"),
                "{command:?} refreshes without the private --dbpath: {built:?}"
            );
            assert!(
                built
                    .windows(2)
                    .any(|p| p[0] == "--logfile" && p[1] == "/dev/null"),
                "{command:?} refreshes without --logfile /dev/null: {built:?}"
            );
        }
        assert_eq!(refreshes, 1, "exactly one command refreshes the lists");
    }

    #[test]
    fn noconfirm_belongs_to_real_transactions_only_and_ask_to_the_real_sync_ones() {
        for command in all_commands() {
            let built = args(&command).unwrap();
            // `--ask` inverts the default of libalpm's questions, which only a sync transaction raises. A removal can
            // raise pacman's own HoldPkg question, whose default is No and must stay No (decision 0021).
            let real_sync = matches!(
                command,
                PacmanCommand::RealInstall(_) | PacmanCommand::RealUpdate(_)
            );
            let real = real_sync || matches!(command, PacmanCommand::RealRemove(_));
            assert_eq!(
                built.contains(&"--noconfirm".to_string()),
                real,
                "{command:?}"
            );
            assert_eq!(
                built.contains(&"--ask".to_string()),
                real_sync,
                "{command:?}"
            );
            if real_sync {
                let at = built.iter().position(|arg| arg == "--ask").unwrap();
                assert_eq!(built.get(at + 1), Some(&"66".to_string()), "{command:?}");
            }
        }
    }

    #[test]
    fn print_belongs_to_the_dry_runs_only() {
        for command in all_commands() {
            let built = args(&command).unwrap();
            let dry = matches!(
                command,
                PacmanCommand::DryRunInstall(_)
                    | PacmanCommand::DryRunUpdate(_)
                    | PacmanCommand::PrivateDryRunUpdate(_)
                    | PacmanCommand::DryRunRemove(_)
            );
            assert_eq!(built.contains(&"--print".to_string()), dry, "{command:?}");
        }
    }

    // ---- removal (decision 0021, golden rule 10) ---------------------------------------------------------

    #[test]
    fn the_removal_argv_is_rs_noconfirm_and_the_names() {
        let command = PacmanCommand::RealRemove(removed());
        assert_eq!(program(&command), "/usr/bin/pacman");
        assert_eq!(
            args(&command),
            Ok(strings(&["-Rs", "--noconfirm", "--", "firefox", "mailcap"]))
        );
    }

    #[test]
    fn the_removal_dry_run_is_rs_print_with_names_and_versions() {
        assert_eq!(
            args(&PacmanCommand::DryRunRemove(removed())),
            Ok(strings(&[
                "-Rs",
                "--print",
                "--print-format",
                "%n %v",
                "--",
                "firefox",
                "mailcap"
            ]))
        );
    }

    #[test]
    fn the_reads_of_a_removal_are_exactly_these() {
        assert_eq!(args(&PacmanCommand::InstalledNames), Ok(strings(&["-Qq"])));
        assert_eq!(args(&PacmanCommand::InstalledGroups), Ok(strings(&["-Qg"])));
        assert_eq!(args(&PacmanCommand::HoldPkg), Ok(strings(&["HoldPkg"])));
        assert_eq!(program(&PacmanCommand::HoldPkg), "/usr/bin/pacman-conf");
        assert_eq!(
            args(&PacmanCommand::OwnerOf(PKGBASE.to_string())),
            Ok(strings(&["-Qoq", "--", PKGBASE]))
        );
    }

    #[test]
    fn no_removal_command_can_cascade_skip_checks_or_take_settings_files() {
        let forbidden = [
            "--cascade",
            "-c",
            "--nosave",
            "-n",
            "--unneeded",
            "-u",
            "--recursive",
            "-d",
            "-dd",
            "--nodeps",
            "--ask",
            "--overwrite",
        ];
        for command in [
            PacmanCommand::DryRunRemove(removed()),
            PacmanCommand::RealRemove(removed()),
        ] {
            let built = args(&command).unwrap();
            // Exactly one operation word, `-Rs`: one `-s`, never `-ss`, and no other letter.
            let options: Vec<&str> = before_the_double_dash(&built)
                .into_iter()
                .filter(|arg| arg.starts_with('-') && !arg.starts_with("--"))
                .collect();
            assert_eq!(options, ["-Rs"], "{command:?}");
            for option in forbidden {
                assert!(!built.contains(&option.to_string()), "{command:?} {option}");
            }
        }
    }

    #[test]
    fn a_removal_refuses_hostile_names_and_an_empty_list() {
        for name in [
            "",
            "-U",
            "-dd",
            "--cascade",
            "--root=/x",
            ".hidden",
            "../x",
            "a b",
            "a\nb",
            "*",
            "/tmp/a.pkg.tar.zst",
            "caf\u{e9}",
            "extra/vim",
        ] {
            let names = vec!["vim".to_string(), name.to_string()];
            for command in [
                PacmanCommand::DryRunRemove(names.clone()),
                PacmanCommand::RealRemove(names),
            ] {
                assert_eq!(args(&command), Err(ArgsRefused::BadName), "{command:?}");
            }
        }
        for command in [
            PacmanCommand::DryRunRemove(vec![]),
            PacmanCommand::RealRemove(vec![]),
        ] {
            assert_eq!(args(&command), Err(ArgsRefused::NoTargets), "{command:?}");
        }
    }

    #[test]
    fn only_a_plain_absolute_path_can_be_asked_about() {
        let long = format!("/{}", "a".repeat(4096));
        for path in [
            "",
            "relative/pkgbase",
            "-x",
            "/a\nb",
            "/a\0b",
            "/a\u{1b}b",
            long.as_str(),
        ] {
            assert_eq!(
                args(&PacmanCommand::OwnerOf(path.to_string())),
                Err(ArgsRefused::BadName),
                "{path:?}"
            );
        }
    }

    // ---- hostile names are refused, never cleaned ---------------------------------------------------------

    fn commands_with(package: PackageRef) -> Vec<PacmanCommand> {
        vec![
            PacmanCommand::DryRunInstall(vec![package.clone()]),
            PacmanCommand::DryRunUpdate(vec![package.clone()]),
            PacmanCommand::PrivateDryRunUpdate(vec![package.clone()]),
            PacmanCommand::RealInstall(vec![package.clone()]),
            PacmanCommand::RealUpdate(vec![package.clone()]),
            PacmanCommand::MarkAsDeps(vec![package.clone()]),
            PacmanCommand::PackageDetails(vec![package.clone()]),
            PacmanCommand::PrivatePackageDetails(vec![package.clone()]),
        ]
    }

    #[test]
    fn hostile_package_names_are_refused_in_every_command() {
        for name in [
            "",
            "-U",
            "--root=/x",
            "--force",
            ".hidden",
            "../x",
            "a b",
            "a\nb",
            "a\0b",
            "*",
            "/tmp/a.pkg.tar.zst",
            "file:///x",
            "caf\u{e9}",
            "\u{430}pp",
            "extra/vim",
        ] {
            for command in commands_with(pkg("extra", name)) {
                assert_eq!(
                    args(&command),
                    Err(ArgsRefused::BadName),
                    "{name:?} in {command:?}"
                );
            }
        }
    }

    #[test]
    fn hostile_repository_names_are_refused_in_every_command() {
        for repo in [
            "",
            "local",
            "ex/tra",
            "extra x",
            "--root=/x",
            "-U",
            "caf\u{e9}",
            "a\0b",
        ] {
            for command in commands_with(pkg(repo, "vim")) {
                assert_eq!(
                    args(&command),
                    Err(ArgsRefused::BadName),
                    "{repo:?} in {command:?}"
                );
            }
        }
    }

    #[test]
    fn one_bad_name_among_good_ones_refuses_the_whole_command() {
        let list = vec![
            pkg("extra", "vim"),
            pkg("extra", "--force"),
            pkg("extra", "git"),
        ];
        assert_eq!(
            args(&PacmanCommand::RealInstall(list)),
            Err(ArgsRefused::BadName)
        );
    }

    #[test]
    fn commands_that_need_packages_refuse_an_empty_list() {
        for command in [
            PacmanCommand::DryRunInstall(vec![]),
            PacmanCommand::RealInstall(vec![]),
            PacmanCommand::MarkAsDeps(vec![]),
            PacmanCommand::PackageDetails(vec![]),
            PacmanCommand::PrivatePackageDetails(vec![]),
        ] {
            assert_eq!(args(&command), Err(ArgsRefused::NoTargets), "{command:?}");
        }
    }

    #[test]
    fn the_refusal_never_repeats_the_name() {
        let refused = args(&PacmanCommand::RealInstall(vec![pkg(
            "extra",
            "SECRET/etc/shadow",
        )]));
        assert!(!format!("{refused:?}").contains("SECRET"));
    }

    #[test]
    fn the_order_of_the_packages_is_kept() {
        let list = vec![pkg("extra", "b"), pkg("core", "a"), pkg("extra", "c")];
        let built = args(&PacmanCommand::RealInstall(list)).unwrap();
        assert_eq!(
            &built[5..],
            strings(&["extra/b", "core/a", "extra/c"]).as_slice()
        );
    }
}
