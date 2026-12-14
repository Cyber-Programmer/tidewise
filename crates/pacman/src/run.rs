//! Runs pacman and turns its output into values. Everything here only reads; `run_holding` is the one exception, used
//! by `private_lists` to refresh the app's own private copy of the package lists.
//!
//! This is the only module that starts a process. The work is split in two so it can be tested
//! without pacman: "run the process" (`run`) and "turn its `Output` into the result"
//! (`packages_from_output`).

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::time::Duration;

use rustix::process::{Pid, Signal, getpgrp, kill_process_group};

use crate::ask::{Asked, ask_about_install, ask_about_update};
use crate::cache_read::parse_cache_dirs;
use crate::resolve::{
    DryRun, Facts, first_downgrade, resolve_with, same_list, unfinished, unrecognised,
};
use crate::sync::{parse_dbpath, parse_repo_list, sync_lists_in};
use crate::{
    Blocker, CheckVerdict, DetailsLookup, GroupMember, HeldBlock, InstalledPackage, PackageRef,
    PacmanError, ParseError, PendingUpdate, ProviderQuestion, Resolution, ResolveInput,
    SearchResult, SyncLists, UpdatePlan, dependency_text, held_block, installed_is_newer,
    is_standard_database_path, listed_replacements, parse_print, parse_qi, parse_qu, parse_si,
    parse_ss, update_plan,
};
use crate::{PackageGroup, group_up, parse_group_names, parse_print_failure, parse_qq, parse_sg};
use tidewise_names::{is_valid_package_name, is_valid_repo_name};

/// Absolute path: never looked up through `PATH`.
pub(crate) const PACMAN: &str = "/usr/bin/pacman";

/// pacman's own version comparison (the same package).
const VERCMP: &str = "/usr/bin/vercmp";

/// pacman's own tool for reading pacman.conf (the same package). Also an absolute path.
pub(crate) const PACMAN_CONF: &str = "/usr/bin/pacman-conf";

/// Builds the command: absolute program, arguments as a list (no shell), empty environment
/// except `LC_ALL=C`, and no stdin so pacman can never wait for a prompt.
#[expect(
    clippy::disallowed_methods,
    reason = "the one place the read-only side starts a program: absolute path, argument list, no shell (golden rule 3)"
)]
fn pacman_command(program: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    command
}

/// How long a stopped program has between SIGTERM and SIGKILL.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// The process group to signal for a child started with `process_group(0)`: the child's own pid. Never group 0
/// ("mine"), 1 (everything the user may signal) or `ours`, the group this app is in.
fn own_child_group(child: u32, ours: Option<Pid>) -> Option<Pid> {
    let ours = ours?;
    let pid = i32::try_from(child).ok().filter(|pid| *pid > 1)?;
    let group = Pid::from_raw(pid)?;
    (group != ours).then_some(group)
}

/// Ends a child that was started in its own process group, with everything it started in that group: SIGTERM, a
/// grace, then SIGKILL. SIGTERM first matters: `fakeroot`'s script then stops its daemon `faked`, which has a group of
/// its own and would survive a SIGKILL (measured, WBS 6.5).
///
/// The caller must not have reaped the child yet: until then its pid, and so the group, cannot be anyone else's.
fn stop_group(child: &mut Child) {
    match own_child_group(child.id(), Some(getpgrp())) {
        Some(group) => {
            // An error means there is nothing left to signal.
            let _ = kill_process_group(group, Signal::TERM);
            std::thread::sleep(STOP_GRACE);
            let _ = kill_process_group(group, Signal::KILL);
        }
        None => {
            let _ = child.kill();
        }
    }
}

/// Runs `program` with `held` as its stdin, in a process group of its own, and waits for it. For the private list
/// refresh (`private_lists`), which passes its locked folder this way: the child and whatever it starts then keep the
/// lock. pacman reads nothing from it (`-Sy` asks nothing; a folder can't be read as input anyway).
///
/// `stop` is asked twenty times a second; once it says yes the whole group is ended. Only stderr is kept.
pub(crate) fn run_holding(
    program: &Path,
    args: &[String],
    held: File,
    stop: &dyn Fn() -> bool,
) -> io::Result<Output> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut command = pacman_command(program, &args);
    command.stdin(Stdio::from(held)).stdout(Stdio::null());
    watch(command, stop)
}

/// As `run_holding`, for the check (`ask`): stdin stays `/dev/null`, so pacman gets no answer to anything, and both
/// of its streams are kept.
pub(crate) fn run_watched(
    program: &Path,
    args: &[String],
    stop: &dyn Fn() -> bool,
) -> io::Result<Output> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut command = pacman_command(program, &args);
    command.stdout(Stdio::piped());
    watch(command, stop)
}

/// Reads a pipe on a thread of its own, so a full pipe never blocks the child.
fn drain(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
    let (sender, received) = mpsc::channel();
    match pipe {
        Some(mut pipe) => {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                let _ = sender.send(bytes);
            });
        }
        None => {
            let _ = sender.send(Vec::new());
        }
    }
    received
}

/// Starts `command` in a process group of its own and waits for it, ending the group once `stop` says so.
fn watch(mut command: Command, stop: &dyn Fn() -> bool) -> io::Result<Output> {
    let mut child = command.stderr(Stdio::piped()).process_group(0).spawn()?;
    let output = drain(child.stdout.take());
    let errors = drain(child.stderr.take());
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if stop() {
            stop_group(&mut child);
            break child.wait()?;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // A program that left the group could still hold a pipe open, so these waits have a limit too.
    let stdout = output.recv_timeout(STOP_GRACE).unwrap_or_default();
    let stderr = errors.recv_timeout(STOP_GRACE).unwrap_or_default();
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// The package cache folders, from `pacman-conf CacheDir`. Read-only, no root.
pub fn cache_dirs() -> Result<Vec<PathBuf>, PacmanError> {
    let output = run(Path::new(PACMAN_CONF), &["CacheDir"])?;
    check_exit(&output)?;
    Ok(parse_cache_dirs(&String::from_utf8_lossy(&output.stdout))?)
}

/// pacman's database folder, from `pacman-conf DBPath`.
pub(crate) fn dbpath() -> Result<PathBuf, PacmanError> {
    dbpath_from_output(&run(Path::new(PACMAN_CONF), &["DBPath"])?)
}

/// Every installed package, from one `pacman -Qi` call (with no names it prints all of them).
///
/// Read-only, no root, no shell. Blocks until pacman finishes (no timeout yet).
pub fn installed_packages() -> Result<Vec<InstalledPackage>, PacmanError> {
    let output = run(Path::new(PACMAN), &["-Qi"])?;
    packages_from_output(&output)
}

/// Every package group with its members, from `pacman -Sg` and then `pacman -Sg -- <every name>` (WBS 6.12).
///
/// Two calls, about a second together: the first prints the names only, the second the members of all of them,
/// grouped here in the order of the names. Reads the real package lists the way `search` does: no `-Sy`, no network,
/// no root. A pacman that fails (for example with no package lists yet) is an error with its own words. Blocks until
/// pacman finishes (no timeout yet).
pub fn package_groups() -> Result<Vec<PackageGroup>, PacmanError> {
    let names = group_names_from_output(&run(Path::new(PACMAN), &["-Sg"])?)?;
    let Some(args) = members_args(&names) else {
        return Ok(Vec::new());
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run(Path::new(PACMAN), &args)?;
    check_exit(&output)?;
    let members = parse_sg(&String::from_utf8_lossy(&output.stdout))?;
    Ok(group_up(&names, members))
}

/// The names of the installed packages, from `pacman -Qq`. Read-only, no root. Blocks until pacman finishes.
pub fn installed_names() -> Result<Vec<String>, PacmanError> {
    let output = run(Path::new(PACMAN), &["-Qq"])?;
    check_exit(&output)?;
    Ok(parse_qq(&String::from_utf8_lossy(&output.stdout))?)
}

/// The names `pacman -Sg` printed, or pacman's own words when it failed. Pure: takes an `Output`, runs nothing.
fn group_names_from_output(output: &Output) -> Result<Vec<String>, PacmanError> {
    check_exit(output)?;
    Ok(parse_group_names(&String::from_utf8_lossy(&output.stdout))?)
}

/// The arguments that ask for the members of these groups, or `None` for no names: `pacman -Sg` alone prints
/// the names only, and the caller must not run it as if it printed members. `--` always comes before the names.
fn members_args(names: &[String]) -> Option<Vec<String>> {
    if names.is_empty() {
        return None;
    }
    let mut args = vec!["-Sg".to_string(), "--".to_string()];
    args.extend(names.iter().cloned());
    Some(args)
}

/// Searches the repositories pacman knows (official and third-party) with `pacman -Ss`.
///
/// Every space-separated term must match (name or description), literally: `c++` means `c++`, not a
/// pattern. An empty or blank `query` returns no results without running pacman. Results are in pacman's
/// order; use `SearchResult::is_official` to tell Arch's own repos from third-party ones.
/// Read-only, no root, no shell. Blocks until pacman finishes (no timeout yet).
pub fn search(query: &str) -> Result<Vec<SearchResult>, PacmanError> {
    let Some(args) = search_args(query)? else {
        return Ok(Vec::new());
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run(Path::new(PACMAN), &args)?;
    results_from_output(&output)
}

/// Checks the packages to look up and removes repeats (keeping first-seen order).
///
/// Nothing invalid may reach pacman: every repo and name is checked first. An empty request stays empty,
/// and the caller must not run pacman for it (`pacman -Si` with no names prints every package).
fn details_request(refs: &[PackageRef]) -> Result<Vec<PackageRef>, PacmanError> {
    // Check everything first, repeats included: one bad entry refuses the whole request.
    for item in refs {
        if !is_valid_repo_name(&item.repo) {
            return Err(PacmanError::BadPackageRef {
                reason: "the repository name is not valid",
            });
        }
        if !is_valid_package_name(&item.name) {
            return Err(PacmanError::BadPackageRef {
                reason: "the package name is not valid",
            });
        }
    }
    // Asking twice would print the package twice, and then a result could not be matched to one request.
    let mut seen = HashSet::new();
    Ok(refs
        .iter()
        .filter(|item| seen.insert(*item))
        .cloned()
        .collect())
}

/// The arguments for `pacman -Si`: `--` always comes before the names, so no name can be an option.
fn details_args(request: &[PackageRef]) -> Vec<String> {
    let mut args = vec!["-Si".to_string(), "--".to_string()];
    args.extend(
        request
            .iter()
            .map(|item| format!("{}/{}", item.repo, item.name)),
    );
    args
}

/// Turns what `pacman -Si` printed into found and not-found packages. Pure: takes an `Output`, runs nothing.
///
/// `request` is the checked, de-duplicated list that was asked for.
fn lookup_from_output(
    output: &Output,
    request: &[PackageRef],
) -> Result<DetailsLookup, PacmanError> {
    // The exit code counts the unknown names (1, 2, 3, ...) so it can't tell "some missing" from a real
    // failure. The words on stderr can: see `missing_from_stderr`.
    let not_found = if output.status.success() {
        Vec::new()
    } else if let Some(missing) = missing_from_stderr(output, request) {
        missing
    } else {
        check_exit(output)?;
        Vec::new()
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let found = parse_si(&text)?;

    // Every record must be something we asked for, once.
    let mut seen = HashSet::new();
    for details in &found {
        let asked = request
            .iter()
            .any(|item| item.repo == details.repo && item.name == details.name);
        if !asked || !seen.insert((details.repo.as_str(), details.name.as_str())) {
            return Err(ParseError::UnexpectedPackage {
                repo: details.repo.clone(),
                name: details.name.clone(),
            }
            .into());
        }
    }
    // Every request must be answered: described, or reported as not found.
    for item in request {
        if !seen.contains(&(item.repo.as_str(), item.name.as_str())) && !not_found.contains(item) {
            return Err(ParseError::MissingPackage {
                repo: item.repo.clone(),
                name: item.name.clone(),
            }
            .into());
        }
    }
    Ok(DetailsLookup { found, not_found })
}

/// The packages pacman said were not found, if that is ALL it complained about.
///
/// Every non-empty stderr line must be exactly `error: package 'repo/name' was not found` for a package in
/// the request. Anything else (an unknown repository, a warning, an empty stderr, a signal) returns `None`
/// and the caller reports a failure. The result follows the request's order.
fn missing_from_stderr(output: &Output, request: &[PackageRef]) -> Option<Vec<PackageRef>> {
    output.status.code()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut missing = HashSet::new();
    for line in stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        let asked = line
            .strip_prefix("error: package '")?
            .strip_suffix("' was not found")?;
        let item = request
            .iter()
            .find(|item| format!("{}/{}", item.repo, item.name) == asked)?;
        missing.insert(item);
    }
    if missing.is_empty() {
        return None;
    }
    Some(
        request
            .iter()
            .filter(|item| missing.contains(item))
            .cloned()
            .collect(),
    )
}

/// Looks up the details of packages in the repositories with `pacman -Si`.
///
/// Pass what a search result gave you (`PackageRef::from(&result)`). Repeats are asked once. A name pacman does
/// not know is not an error: it comes back in `not_found` next to the packages that were found. An invalid
/// repository or package name is refused before pacman starts (`BadPackageRef`); an empty list returns an
/// empty answer without running pacman. Reads the local sync database only (no `-Sy`, no network, no root).
/// Blocks until pacman finishes (no timeout yet).
pub fn package_details(refs: &[PackageRef]) -> Result<DetailsLookup, PacmanError> {
    let request = details_request(refs)?;
    if request.is_empty() {
        // `pacman -Si` with no names prints EVERY package, so it must not run.
        return Ok(DetailsLookup {
            found: Vec::new(),
            not_found: Vec::new(),
        });
    }
    let args = details_args(&request);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run(Path::new(PACMAN), &args)?;
    lookup_from_output(&output, &request)
}

/// The installed packages that have a newer version in the sync databases already on disk, from `pacman -Qu`.
///
/// This is "how far behind the system is", measured against the package lists as they are now: it never
/// refreshes them (no `-Sy`, no network, no root). An empty list means up to date with those lists. Lines pacman
/// marks `[ignored]` (IgnorePkg / IgnoreGroup) are kept, with `ignored` set. Check `sync_lists` for how old the
/// lists are. Blocks until pacman finishes (no timeout yet).
pub fn pending_updates() -> Result<Vec<PendingUpdate>, PacmanError> {
    pending_updates_in(None)
}

/// `pending_updates`, measured against the lists in another database folder: `Lists::Private` from
/// `refresh_private_lists`. `None` is the real one.
pub fn pending_updates_in(dbpath: Option<&Path>) -> Result<Vec<PendingUpdate>, PacmanError> {
    let args = with_dbpath(dbpath, vec!["-Qu".to_string()]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run(Path::new(PACMAN), &args)?;
    updates_from_output(&output)
}

/// Do the package lists exist, and how new are they? Reads pacman's own configuration and the files, nothing else.
///
/// Asks `pacman-conf` for `DBPath` and the repository list (so nothing is hard-coded), then looks at
/// `<DBPath>/sync/<repo>.db` for each repository. Compare `SyncLists::newest` with the current time yourself.
/// Read-only: no `-Sy`, no network, no root. Blocks until `pacman-conf` finishes (no timeout yet).
pub fn sync_lists() -> Result<SyncLists, PacmanError> {
    let dbpath = dbpath()?;
    let repos = repos_from_output(&run(Path::new(PACMAN_CONF), &["--repo-list"])?)?;
    sync_lists_in(&dbpath.join("sync"), &repos)
}

/// Longest search text we accept, in characters (after trimming).
const MAX_QUERY_CHARS: usize = 100;

/// Turns what the user typed into the arguments for `pacman -Ss`.
///
/// `Ok(None)`: nothing to search for, so pacman must not be run (`pacman -Ss` alone lists everything).
fn search_args(query: &str) -> Result<Option<Vec<String>>, PacmanError> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(None);
    }
    if query.chars().count() > MAX_QUERY_CHARS {
        return Err(PacmanError::BadQuery {
            reason: "the search text is too long",
        });
    }
    // Spaces, tabs and newlines just separate terms; any other control character is refused.
    if query
        .chars()
        .any(|c| c.is_control() && !c.is_ascii_whitespace())
    {
        return Err(PacmanError::BadQuery {
            reason: "the search text contains a control character",
        });
    }
    // "-Ss" then "--" ALWAYS come first, so a term like "--help" or "-dd" can never be an option.
    // pacman ANDs the terms, which is what a person typing two words expects.
    let mut args = vec!["-Ss".to_string(), "--".to_string()];
    args.extend(query.split_whitespace().map(escape_ere));
    Ok(Some(args))
}

/// Puts a backslash before every POSIX ERE special character, so the term is matched literally.
/// (pacman treats each search term as a regular expression. `-` and `_` are not special.)
fn escape_ere(term: &str) -> String {
    let mut escaped = String::with_capacity(term.len());
    for c in term.chars() {
        if ".[](){}*+?|^$\\".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// Starts the program and waits for it. Start-up failures become `NotFound` or `Spawn`.
pub(crate) fn run(program: &Path, args: &[&str]) -> Result<Output, PacmanError> {
    pacman_command(program, args)
        .output()
        .map_err(|source| match source.kind() {
            io::ErrorKind::NotFound => PacmanError::NotFound {
                program: program.to_path_buf(),
            },
            _ => PacmanError::Spawn {
                program: program.to_path_buf(),
                source,
            },
        })
}

/// A non-zero exit (or a signal) is an error that keeps pacman's own words.
pub(crate) fn check_exit(output: &Output) -> Result<(), PacmanError> {
    if output.status.success() {
        return Ok(());
    }
    Err(PacmanError::Failed {
        code: output.status.code(),
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
    })
}

/// Turns what pacman printed into packages. Pure: takes an `Output`, runs nothing.
fn packages_from_output(output: &Output) -> Result<Vec<InstalledPackage>, PacmanError> {
    check_exit(output)?;
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(parse_qi(&text)?)
}

/// Turns what `pacman -Ss` printed into results. Pure: takes an `Output`, runs nothing.
fn results_from_output(output: &Output) -> Result<Vec<SearchResult>, PacmanError> {
    // `pacman -Ss` exits 1 when nothing matches, and says nothing at all. A bad pattern also exits 1,
    // but then it explains itself on stderr, so "no results" needs all three: exit 1, no stdout, no stderr.
    if output.status.code() == Some(1)
        && output.stdout.is_empty()
        && String::from_utf8_lossy(&output.stderr).trim().is_empty()
    {
        return Ok(Vec::new());
    }
    check_exit(output)?;
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(parse_ss(&text)?)
}

/// Turns what `pacman -Qu` printed into pending updates. Pure: takes an `Output`, runs nothing.
fn updates_from_output(output: &Output) -> Result<Vec<PendingUpdate>, PacmanError> {
    // Like `-Ss`: pacman exits 1 and prints nothing when there is nothing to list. Missing sync databases
    // also exit 1 with an empty stdout, but explain themselves on stderr, so "no updates" needs all three:
    // exit 1, no stdout, no stderr.
    if output.status.code() == Some(1)
        && output.stdout.is_empty()
        && String::from_utf8_lossy(&output.stderr).trim().is_empty()
    {
        return Ok(Vec::new());
    }
    check_exit(output)?;
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(parse_qu(&text)?)
}

/// Turns what `pacman-conf DBPath` printed into a path. Pure: takes an `Output`, runs nothing.
fn dbpath_from_output(output: &Output) -> Result<PathBuf, PacmanError> {
    check_exit(output)?;
    Ok(parse_dbpath(&String::from_utf8_lossy(&output.stdout))?)
}

/// Turns what `pacman-conf --repo-list` printed into repository names. Pure: takes an `Output`, runs nothing.
fn repos_from_output(output: &Output) -> Result<Vec<String>, PacmanError> {
    check_exit(output)?;
    Ok(parse_repo_list(&String::from_utf8_lossy(&output.stdout))?)
}

// ---- the install resolver's pacman (WBS 6.1) ----------------------------------------------------------------

/// Resolves an install request against the real pacman: see `ResolveInput` and `Resolution`.
///
/// Read-only, no root: dry runs (`-S --print`), `-Sg`, `-Ss`, `-Si`, `-Qi` and `-Qu`, every one with
/// `--dbpath <input.dbpath>` when a folder is given. Blocks until pacman finishes (no timeout yet).
pub fn resolve(input: &ResolveInput) -> Result<Resolution, PacmanError> {
    resolve_watched(input, &AtomicBool::new(false))
}

/// `resolve`, ending pacman's check when `cancel` is set (the user left the screen).
///
/// pacman is asked its questions only for the real database (`input.dbpath` is `None`): that is what a plain install
/// is made from.
pub fn resolve_watched(
    input: &ResolveInput,
    cancel: &AtomicBool,
) -> Result<Resolution, PacmanError> {
    let facts = RealFacts {
        dbpath: input.dbpath.clone(),
        cancel,
        run: &|args: &[String]| {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            run(Path::new(PACMAN), &args)
        },
    };
    resolve_with(input, &facts)
}

/// Puts `--dbpath <folder>` before the `--` that starts the names (an option after it would be a package name),
/// or at the end when there are no names. No folder: unchanged.
///
/// The folder was checked by `resolve` (absolute, plain text, no control character) before any command is built.
fn with_dbpath(dbpath: Option<&Path>, mut args: Vec<String>) -> Vec<String> {
    if let Some(folder) = dbpath {
        let at = args
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(args.len());
        args.splice(
            at..at,
            [
                "--dbpath".to_string(),
                folder.to_string_lossy().into_owned(),
            ],
        );
    }
    args
}

/// `-S --print` (`-Su` for "Update system and install") of these targets, one `repo/name version size` line each.
/// Never `-y`: installing against the current lists, or a full update, never a refresh followed by an install.
fn dry_run_args(update: bool, targets: &[String]) -> Vec<String> {
    let mut args: Vec<String> = [
        if update { "-Su" } else { "-S" },
        "--print",
        "--print-format",
        "%r/%n %v %s",
    ]
    .iter()
    .map(|arg| arg.to_string())
    .collect();
    if !targets.is_empty() {
        args.push("--".to_string());
        args.extend(targets.iter().cloned());
    }
    args
}

/// `-Sg <group>`.
fn group_args(group: &str) -> Vec<String> {
    vec!["-Sg".to_string(), "--".to_string(), group.to_string()]
}

/// `-T` prints what is NOT satisfied and exits 127 for it.
fn deptest_from_output(output: &Output) -> Result<bool, PacmanError> {
    if output.status.code() == Some(127) {
        return Ok(false);
    }
    check_exit(output)?;
    Ok(true)
}

/// A dry run's result: the list, or one of the failures the resolver has a state for. Anything else is an error
/// with pacman's own words.
fn dry_run_from_output(output: &Output) -> Result<DryRun, PacmanError> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    if output.status.code() == Some(1) {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if let Some(failure) = parse_print_failure(&stdout, &stderr) {
            return Ok(DryRun::Failed(failure));
        }
    }
    check_exit(output)?;
    Ok(DryRun::Listed(parse_print(&stdout)?))
}

/// The members of a group, or `None` when pacman says the group does not exist.
fn group_from_output(
    output: &Output,
    group: &str,
) -> Result<Option<Vec<GroupMember>>, PacmanError> {
    // Only pacman's exact sentence for this group, on stderr alone, means "no such group".
    let unknown = format!("error: package group '{group}' was not found");
    if output.status.code() == Some(1)
        && output.stdout.is_empty()
        && String::from_utf8_lossy(&output.stderr).trim_end_matches('\n') == unknown
    {
        return Ok(None);
    }
    check_exit(output)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(Some(parse_sg(&stdout)?))
}

/// What "Update system" shows: the plan, or why there is none to confirm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateLookup {
    Plan(Box<UpdatePlan>),
    /// A package held by `IgnorePkg` would have to be upgraded too: nothing can be updated.
    HeldBlock(HeldBlock),
    /// pacman has these questions, and an update carries no answers (golden rule 10, decision 0009).
    Asks(Vec<ProviderQuestion>),
    /// The same stops as for an install: a downgrade, an unknown line, a moved database.
    Blocked(Blocker),
}

/// The review of a full update against the lists in `dbpath` (`None`: the real ones). Read-only, no root: `-Qu`,
/// `-Su --print`, `-Si` of what it lists, `-Qi`, `vercmp`, and, on the app's private lists, pacman's own check
/// (`-Suw` with no answers). Never `-y`. Blocks until pacman finishes (no timeout yet).
pub fn update_lookup(dbpath: Option<&Path>) -> Result<UpdateLookup, PacmanError> {
    update_lookup_watched(dbpath, &AtomicBool::new(false))
}

/// `update_lookup`, ending pacman's check when `cancel` is set.
pub fn update_lookup_watched(
    dbpath: Option<&Path>,
    cancel: &AtomicBool,
) -> Result<UpdateLookup, PacmanError> {
    update_lookup_with(
        &|args| {
            let args = with_dbpath(dbpath, args.to_vec());
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            run(Path::new(PACMAN), &args)
        },
        &RealJudge { dbpath, cancel },
    )
}

/// What the update review needs beyond pacman's reads.
trait Judge {
    fn moved_database(&self) -> Result<Option<String>, PacmanError>;
    fn installed_is_newer(&self, installed: &str, new: &str) -> Result<bool, PacmanError>;
    /// pacman's own check of a full update.
    fn ask(&self) -> Result<Asked, PacmanError>;
}

struct RealJudge<'a> {
    dbpath: Option<&'a Path>,
    cancel: &'a AtomicBool,
}

impl Judge for RealJudge<'_> {
    fn moved_database(&self) -> Result<Option<String>, PacmanError> {
        moved_database()
    }
    fn installed_is_newer(&self, installed: &str, new: &str) -> Result<bool, PacmanError> {
        vercmp_newer(installed, new)
    }
    fn ask(&self) -> Result<Asked, PacmanError> {
        match self.dbpath {
            Some(folder) => ask_about_update(folder, self.cancel),
            None => Ok(Asked::NotAsked),
        }
    }
}

/// `Some(path)` when `pacman.conf` puts the database somewhere else than `/var/lib/pacman`.
pub fn moved_database() -> Result<Option<String>, PacmanError> {
    let output = run(Path::new(PACMAN_CONF), &["DBPath"])?;
    check_exit(&output)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok((!is_standard_database_path(&stdout)).then(|| stdout.trim_end().to_string()))
}

/// `vercmp`: is `installed` newer than `new`? Both passed `version_change`: plain text, and neither starts with `-`.
fn vercmp_newer(installed: &str, new: &str) -> Result<bool, PacmanError> {
    let output = run(Path::new(VERCMP), &[installed, new])?;
    check_exit(&output)?;
    installed_is_newer(&String::from_utf8_lossy(&output.stdout)).ok_or(PacmanError::Inconsistent {
        reason: "two package versions could not be compared",
    })
}

fn update_lookup_with(
    run: &dyn Fn(&[String]) -> Result<Output, PacmanError>,
    judge: &dyn Judge,
) -> Result<UpdateLookup, PacmanError> {
    if let Some(path) = judge.moved_database()? {
        return Ok(UpdateLookup::Blocked(Blocker::DatabaseMoved { path }));
    }
    // `-Qu` exits 1 when there is nothing to list, and for errors too: stderr decides, as in the helper.
    let qu = run(&["-Qu".to_string()])?;
    let nothing_listed = qu.status.code() == Some(1)
        && !String::from_utf8_lossy(&qu.stderr)
            .lines()
            .any(|line| line.starts_with("error:"));
    if !nothing_listed {
        check_exit(&qu)?;
    }
    let qu = String::from_utf8_lossy(&qu.stdout);

    let print = run(&dry_run_args(true, &[]))?;
    let stdout = String::from_utf8_lossy(&print.stdout);
    if print.status.code() == Some(1) {
        let stderr = String::from_utf8_lossy(&print.stderr);
        if let Some(block) = held_block(&qu, &stdout, &stderr)? {
            return Ok(UpdateLookup::HeldBlock(block));
        }
    }
    check_exit(&print)?;

    let refs: Vec<PackageRef> = parse_print(&stdout)?
        .into_iter()
        .map(|package| PackageRef {
            repo: package.repo,
            name: package.name,
        })
        .collect();
    let request = details_request(&refs)?;
    // `pacman -Si` with no names would print every package.
    let si = if request.is_empty() {
        String::new()
    } else {
        let output = run(&details_args(&request))?;
        check_exit(&output)?;
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let qi = run(&["-Qi".to_string()])?;
    check_exit(&qi)?;
    let qi = String::from_utf8_lossy(&qi.stdout);

    let mut plan = update_plan(&qu, &stdout, &si, &qi)?;
    let details = parse_si(&si)?;
    let installed: HashSet<String> = parse_qi(&qi)?.into_iter().map(|p| p.name).collect();
    plan.replacements = listed_replacements(
        &details.iter().collect::<Vec<_>>(),
        |name| installed.contains(name),
        // A version that cannot be written as an argument counts as fitting: block rather than guess.
        |old| match dependency_text(old) {
            Some(text) => deptest_from_output(&run(&["-T".to_string(), "--".to_string(), text])?),
            None => Ok(true),
        },
    )?;
    // A replacement or a conflict is blocked already, and pacman's check would only stop at its own prompt about it.
    if plan.items.is_empty() || !plan.replacements.is_empty() || !plan.conflicts.is_empty() {
        return Ok(UpdateLookup::Plan(Box::new(plan)));
    }
    let versions = plan.items.iter().map(|item| {
        (
            item.package.name.as_str(),
            item.installed_version.as_deref(),
            item.version.as_str(),
        )
    });
    if let Some(blocker) =
        first_downgrade(versions, |have, new| judge.installed_is_newer(have, new))?
    {
        return Ok(UpdateLookup::Blocked(blocker));
    }
    if let Asked::Answered { verdict, said } = judge.ask()? {
        match verdict {
            CheckVerdict::Questions(questions) => return Ok(UpdateLookup::Asks(questions)),
            CheckVerdict::Clear(packages) => same_list(
                &packages,
                plan.items.iter().map(|item| {
                    (
                        item.package.repo.as_str(),
                        item.package.name.as_str(),
                        item.version.as_str(),
                    )
                }),
            )?,
            CheckVerdict::Unrecognised(line) => {
                return Ok(UpdateLookup::Blocked(unrecognised(&line, &said)));
            }
            CheckVerdict::Cut | CheckVerdict::Unfinished => return Err(unfinished()),
        }
        plan.asked = true;
    }
    Ok(UpdateLookup::Plan(Box::new(plan)))
}

/// The resolver's view of pacman. `run` starts the program with these arguments (a function, so a test can record
/// them); every command line goes through `with_dbpath`.
struct RealFacts<'a> {
    dbpath: Option<PathBuf>,
    cancel: &'a AtomicBool,
    run: &'a dyn Fn(&[String]) -> Result<Output, PacmanError>,
}

impl RealFacts<'_> {
    fn go(&self, args: Vec<String>) -> Result<Output, PacmanError> {
        (self.run)(&with_dbpath(self.dbpath.as_deref(), args))
    }
}

impl Facts for RealFacts<'_> {
    fn dry_run(&self, update: bool, targets: &[String]) -> Result<DryRun, PacmanError> {
        dry_run_from_output(&self.go(dry_run_args(update, targets))?)
    }

    fn details(&self, refs: &[PackageRef]) -> Result<DetailsLookup, PacmanError> {
        let request = details_request(refs)?;
        if request.is_empty() {
            return Ok(DetailsLookup {
                found: Vec::new(),
                not_found: Vec::new(),
            });
        }
        lookup_from_output(&self.go(details_args(&request))?, &request)
    }

    fn ask(&self, targets: &[String]) -> Result<Asked, PacmanError> {
        match self.dbpath {
            Some(_) => Ok(Asked::NotAsked),
            None => ask_about_install(targets, self.cancel),
        }
    }

    fn moved_database(&self) -> Result<Option<String>, PacmanError> {
        moved_database()
    }

    fn installed_is_newer(&self, installed: &str, new: &str) -> Result<bool, PacmanError> {
        vercmp_newer(installed, new)
    }

    fn group_members(&self, group: &str) -> Result<Option<Vec<GroupMember>>, PacmanError> {
        group_from_output(&self.go(group_args(group))?, group)
    }

    fn installed(&self) -> Result<Vec<InstalledPackage>, PacmanError> {
        packages_from_output(&self.go(vec!["-Qi".to_string()])?)
    }

    fn pending_updates(&self) -> Result<Vec<PendingUpdate>, PacmanError> {
        updates_from_output(&self.go(vec!["-Qu".to_string()])?)
    }
}

#[cfg(test)]
mod resolver_tests {
    use super::*;
    use crate::PrintFailure;
    use std::cell::RefCell;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    const SG_PLASMA: &str = include_str!("../../../tests/fixtures/pacman/sg-plasma.txt");
    const CRON: &str = include_str!("../../../tests/fixtures/pacman/print-cron.txt");
    const NOT_FOUND: &str =
        include_str!("../../../tests/fixtures/pacman/print-not-found.stderr.txt");
    const NO_FIT_OUT: &str =
        include_str!("../../../tests/fixtures/pacman/container/print-no-fit.stdout.txt");
    const NO_FIT_ERR: &str =
        include_str!("../../../tests/fixtures/pacman/container/print-no-fit.stderr.txt");
    const GROUP_NOT_FOUND: &str =
        include_str!("../../../tests/fixtures/pacman/sg-not-found.stderr.txt");

    fn fake_output(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    // --- with_dbpath ---

    #[test]
    fn the_folder_goes_before_the_double_dash() {
        let args = with_dbpath(
            Some(Path::new("/run/lists/")),
            strings(&["-S", "--print", "--", "extra/zsh"]),
        );
        assert_eq!(
            args,
            strings(&[
                "-S",
                "--print",
                "--dbpath",
                "/run/lists/",
                "--",
                "extra/zsh"
            ])
        );
    }

    #[test]
    fn without_names_the_folder_goes_last() {
        let args = with_dbpath(Some(Path::new("/run/lists/")), strings(&["-Qu"]));
        assert_eq!(args, strings(&["-Qu", "--dbpath", "/run/lists/"]));
    }

    #[test]
    fn no_folder_changes_nothing() {
        let args = strings(&["-S", "--", "extra/zsh"]);
        assert_eq!(with_dbpath(None, args.clone()), args);
    }

    #[test]
    fn a_name_that_looks_like_the_option_stays_after_the_double_dash() {
        // Only the first `--` counts: what follows is names, whatever it looks like.
        let args = with_dbpath(
            Some(Path::new("/run/lists/")),
            strings(&["-S", "--", "--dbpath", "extra/zsh"]),
        );
        assert_eq!(
            args,
            strings(&[
                "-S",
                "--dbpath",
                "/run/lists/",
                "--",
                "--dbpath",
                "extra/zsh"
            ])
        );
    }

    // --- the argument lists ---

    #[test]
    fn a_dry_run_prints_repo_name_version_and_size() {
        assert_eq!(
            dry_run_args(false, &strings(&["extra/zsh", "extra/bc"])),
            strings(&[
                "-S",
                "--print",
                "--print-format",
                "%r/%n %v %s",
                "--",
                "extra/zsh",
                "extra/bc"
            ])
        );
    }

    #[test]
    fn an_update_and_install_dry_run_is_su_and_never_sy() {
        let args = dry_run_args(true, &strings(&["extra/zsh"]));
        assert_eq!(args.first().map(String::as_str), Some("-Su"));
        // Golden rule 4: no refresh (-y, -yy, -Sy, -Syu) anywhere in a command that installs.
        assert!(
            args.iter()
                .all(|arg| !arg.starts_with("-Sy") && !arg.starts_with("-y"))
        );
        let plain = dry_run_args(false, &strings(&["extra/zsh"]));
        assert!(
            plain
                .iter()
                .all(|arg| !arg.starts_with("-Sy") && !arg.starts_with("-y"))
        );
    }

    #[test]
    fn a_group_is_asked_after_the_double_dash() {
        assert_eq!(group_args("plasma"), strings(&["-Sg", "--", "plasma"]));
    }

    // --- every command line carries the folder ---

    #[test]
    fn every_pacman_call_of_the_resolver_carries_the_folder_before_any_double_dash() {
        let recorded: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
        let run = |args: &[String]| -> Result<Output, PacmanError> {
            recorded.borrow_mut().push(args.to_vec());
            Ok(fake_output(0, "", ""))
        };
        let cancel = AtomicBool::new(false);
        let facts = RealFacts {
            dbpath: Some(PathBuf::from("/run/lists/")),
            cancel: &cancel,
            run: &run,
        };
        let item = PackageRef {
            repo: "extra".to_string(),
            name: "zsh".to_string(),
        };
        let _ = facts.dry_run(false, &strings(&["extra/zsh"]));
        let _ = facts.dry_run(true, &strings(&["extra/zsh"]));
        let _ = facts.details(&[item]);
        let _ = facts.group_members("plasma");
        let _ = facts.installed();
        let _ = facts.pending_updates();
        let recorded = recorded.borrow();
        assert_eq!(recorded.len(), 6, "{recorded:?}");
        for args in recorded.iter() {
            let at = args.iter().position(|a| a == "--dbpath");
            let names_at = args.iter().position(|a| a == "--");
            assert!(at.is_some(), "no --dbpath in {args:?}");
            assert_eq!(
                args.get(at.unwrap_or(0) + 1).map(String::as_str),
                Some("/run/lists/")
            );
            if let (Some(at), Some(names_at)) = (at, names_at) {
                assert!(at < names_at, "--dbpath after the names in {args:?}");
            }
        }
    }

    #[test]
    fn no_folder_means_no_dbpath_option_anywhere() {
        let recorded: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
        let run = |args: &[String]| -> Result<Output, PacmanError> {
            recorded.borrow_mut().push(args.to_vec());
            Ok(fake_output(0, "", ""))
        };
        let cancel = AtomicBool::new(false);
        let facts = RealFacts {
            dbpath: None,
            cancel: &cancel,
            run: &run,
        };
        let _ = facts.dry_run(false, &strings(&["extra/zsh"]));
        let _ = facts.installed();
        let _ = facts.pending_updates();
        assert!(recorded.borrow().iter().flatten().all(|a| a != "--dbpath"));
    }

    // --- reading the answers ---

    #[test]
    fn a_dry_run_that_worked_is_the_list() {
        let DryRun::Listed(list) = dry_run_from_output(&fake_output(0, CRON, "")).unwrap() else {
            panic!("expected a list");
        };
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].name, "cronie");
    }

    #[test]
    fn a_dry_run_that_failed_in_a_known_way_is_a_state_not_an_error() {
        let not_found = dry_run_from_output(&fake_output(1, "", NOT_FOUND)).unwrap();
        assert!(matches!(
            not_found,
            DryRun::Failed(PrintFailure::NotFound(_))
        ));
        let no_fit = dry_run_from_output(&fake_output(1, NO_FIT_OUT, NO_FIT_ERR)).unwrap();
        assert!(matches!(
            no_fit,
            DryRun::Failed(PrintFailure::Unsatisfiable(_))
        ));
    }

    #[test]
    fn a_dry_run_that_failed_in_an_unknown_way_keeps_pacmans_words() {
        let lock = "error: failed to init transaction (unable to lock database)\n";
        let error = dry_run_from_output(&fake_output(1, "", lock))
            .err()
            .unwrap();
        assert!(
            matches!(&error, PacmanError::Failed { code: Some(1), stderr } if stderr.contains("unable to lock")),
            "{error:?}"
        );
    }

    #[test]
    fn a_dry_run_whose_list_cannot_be_read_is_a_parse_error() {
        let error = dry_run_from_output(&fake_output(0, "extra/zsh 5.9-1\n", ""))
            .err()
            .unwrap();
        assert!(matches!(error, PacmanError::Parse(_)), "{error:?}");
    }

    #[test]
    fn a_group_is_its_members_or_none_when_pacman_does_not_know_it() {
        let members = group_from_output(&fake_output(0, SG_PLASMA, ""), "plasma")
            .unwrap()
            .unwrap();
        assert_eq!(members.len(), 68);
        assert_eq!(
            group_from_output(&fake_output(1, "", GROUP_NOT_FOUND), "no-such-group-zz").unwrap(),
            None
        );
    }

    #[test]
    fn only_the_exact_group_not_found_sentence_means_none() {
        // Another group's name, extra words, or output on stdout are failures.
        assert!(group_from_output(&fake_output(1, "", GROUP_NOT_FOUND), "other").is_err());
        let extra = format!("{GROUP_NOT_FOUND}warning: something\n");
        assert!(group_from_output(&fake_output(1, "", &extra), "no-such-group-zz").is_err());
        assert!(
            group_from_output(
                &fake_output(1, "plasma x\n", GROUP_NOT_FOUND),
                "no-such-group-zz"
            )
            .is_err()
        );
        assert!(
            group_from_output(&fake_output(2, "", GROUP_NOT_FOUND), "no-such-group-zz").is_err()
        );
    }

    /// Not a check: prints what the resolver says on THIS machine, for a person to read (WBS 6.1, manual).
    /// `cargo test -p tidewise-pacman -- --ignored --nocapture resolve_on_this_machine`. Read-only: dry runs only.
    #[test]
    #[ignore = "runs the real pacman on this machine (read-only); for a person to read"]
    fn resolve_on_this_machine() {
        let pick = |name: &str| -> Option<PackageRef> {
            let found = search(&format!("^{name}$")).ok()?;
            found.iter().find(|r| r.name == name).map(PackageRef::from)
        };
        for name in [
            "zsh",
            "dbeaver",
            "cron",
            "plasma-meta",
            "tidewise-no-such-package",
        ] {
            let started = std::time::Instant::now();
            let target = pick(name).unwrap_or(PackageRef {
                repo: "extra".to_string(),
                name: name.to_string(),
            });
            let input = ResolveInput {
                targets: vec![target],
                ..ResolveInput::default()
            };
            let result = resolve(&input);
            println!("== {name}  ({:.1?})\n{result:#?}", started.elapsed());
        }
        let started = std::time::Instant::now();
        let input = ResolveInput {
            groups: vec!["plasma".to_string()],
            ..ResolveInput::default()
        };
        println!(
            "== group plasma ({:.1?})\n{:#?}",
            started.elapsed(),
            resolve(&input).map(|r| match r {
                Resolution::NeedsAnswers(q) => format!("{} question(s)", q.len()),
                other => format!("{other:?}"),
            })
        );
    }

    // --- the public function ---

    #[test]
    fn a_folder_that_is_not_absolute_is_refused_before_pacman_runs() {
        let input = ResolveInput {
            targets: vec![PackageRef {
                repo: "extra".to_string(),
                name: "zsh".to_string(),
            }],
            dbpath: Some(PathBuf::from("relative/lists/")),
            ..ResolveInput::default()
        };
        assert!(matches!(
            resolve(&input),
            Err(PacmanError::BadDbPath { .. })
        ));
    }

    #[test]
    fn nothing_to_install_never_starts_pacman() {
        assert!(matches!(
            resolve(&ResolveInput::default()),
            Ok(Resolution::Blocked(_))
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ParseError;
    use std::ffi::OsStr;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    const MULTI: &str = include_str!("../../../tests/fixtures/pacman/qi-multi.txt");

    /// A fake pacman result. `code` is the exit code (0 = success).
    fn fake_output(code: i32, stdout: &[u8], stderr: &[u8]) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
        }
    }

    /// Runs `packages_from_output` and returns its error, with a clear message if it succeeded.
    fn expect_error(output: &Output) -> PacmanError {
        match packages_from_output(output) {
            Err(error) => error,
            Ok(packages) => panic!("expected an error, got {} packages", packages.len()),
        }
    }

    #[test]
    fn success_output_parses_like_parse_qi() {
        let output = fake_output(0, MULTI.as_bytes(), b"");
        let packages = packages_from_output(&output).unwrap();
        assert_eq!(packages, parse_qi(MULTI).unwrap());
        assert!(!packages.is_empty());
    }

    #[test]
    fn command_is_absolute_pacman_with_arg_list_and_c_locale() {
        let cmd = pacman_command(Path::new(PACMAN), &["-Qi"]);
        assert_eq!(cmd.get_program(), "/usr/bin/pacman");
        let args: Vec<&OsStr> = cmd.get_args().collect();
        assert_eq!(args, ["-Qi"]);
        let envs: Vec<_> = cmd.get_envs().collect();
        assert_eq!(envs, [(OsStr::new("LC_ALL"), Some(OsStr::new("C")))]);
    }

    #[test]
    fn non_zero_exit_keeps_stderr() {
        let text = "error: package 'x' was not found\n";
        let output = fake_output(1, b"", text.as_bytes());
        let error = expect_error(&output);
        assert!(
            matches!(&error, PacmanError::Failed { code: Some(1), stderr }
                if stderr == "error: package 'x' was not found"),
            "got {error:?}"
        );
        assert!(
            error
                .to_string()
                .contains("error: package 'x' was not found")
        );
        assert!(error.to_string().contains("1"));
    }

    #[test]
    fn exit_by_signal_has_no_code() {
        // Raw wait status 9 = "killed by signal 9".
        let output = Output {
            status: ExitStatus::from_raw(9),
            stdout: Vec::new(),
            stderr: b"partial".to_vec(),
        };
        let error = expect_error(&output);
        assert!(
            matches!(&error, PacmanError::Failed { code: None, stderr } if stderr == "partial"),
            "got {error:?}"
        );
        assert!(error.to_string().contains("signal"));
    }

    #[test]
    fn unparseable_text_is_wrapped_parse_error() {
        let broken = include_str!("../../../tests/fixtures/pacman/qi-broken-truncated.txt");
        let error = expect_error(&fake_output(0, broken.as_bytes(), b""));
        let expected = parse_qi(broken).unwrap_err();
        assert!(
            matches!(&error, PacmanError::Parse(inner) if *inner == expected),
            "got {error:?}"
        );
        assert!(error.to_string().contains("zsh"));
        assert!(error.to_string().contains("Installed Size"));
        let source = std::error::Error::source(&error).map(ToString::to_string);
        assert_eq!(source, Some(expected.to_string()));
    }

    #[test]
    fn invalid_utf8_becomes_replacement_char() {
        let zsh = include_str!("../../../tests/fixtures/pacman/qi-zsh.txt");
        let mut bytes = zsh.as_bytes().to_vec();
        // Put a byte that is never valid UTF-8 into the description.
        let at = zsh.find("programmable").unwrap();
        bytes[at] = 0xFF;
        let packages = packages_from_output(&fake_output(0, &bytes, b"")).unwrap();
        assert_eq!(packages.len(), 1);
        assert_eq!(packages[0].name, "zsh");
        assert!(
            packages[0].description.contains('\u{FFFD}'),
            "{:?}",
            packages[0].description
        );
        assert!(!packages[0].description.contains("programmable"));
    }

    #[test]
    fn invalid_utf8_in_a_name_is_still_rejected() {
        let zsh = include_str!("../../../tests/fixtures/pacman/qi-zsh.txt");
        let mut bytes = zsh.as_bytes().to_vec();
        let at = zsh.find("zsh").unwrap(); // the Name value
        bytes[at] = 0xFF;
        let error = expect_error(&fake_output(0, &bytes, b""));
        // The name becomes "\u{FFFD}sh", which is not an allowed package name.
        assert!(
            matches!(
                &error,
                PacmanError::Parse(ParseError::BadValue { field: "Name", .. })
            ),
            "got {error:?}"
        );
    }

    #[test]
    fn missing_program_is_not_found() {
        let error = run(Path::new("/nonexistent/pacman"), &["-Qi"]).unwrap_err();
        assert!(
            matches!(&error, PacmanError::NotFound { program } if program == Path::new("/nonexistent/pacman")),
            "got {error:?}"
        );
        assert!(error.to_string().contains("/nonexistent/pacman"));
    }

    #[test]
    fn unstartable_program_is_spawn_error() {
        // A directory exists but cannot be executed.
        let error = run(Path::new("/"), &[]).unwrap_err();
        assert!(matches!(&error, PacmanError::Spawn { .. }), "got {error:?}");
        assert!(std::error::Error::source(&error).is_some());
    }

    #[test]
    fn run_returns_the_process_output() {
        // /usr/bin/true exists on every Linux (including CI); this only checks that
        // `run` hands back a finished process, not anything about pacman.
        let output = run(Path::new("/usr/bin/true"), &[]).unwrap();
        assert!(output.status.success());
        let output = run(Path::new("/usr/bin/false"), &[]).unwrap();
        assert_eq!(output.status.code(), Some(1));
    }

    /// The only test that runs the real pacman. Needs an Arch machine, so CI skips it.
    /// Run it with: `cargo test -p tidewise-pacman -- --ignored`
    #[test]
    #[ignore = "runs the real /usr/bin/pacman; run with: cargo test -p tidewise-pacman -- --ignored"]
    fn real_pacman_lists_every_installed_package() {
        let packages = installed_packages().unwrap();
        assert!(packages.iter().any(|p| p.name == "pacman"));

        // Cross-check "no names prints every package" against a separate `-Qq` run.
        let output = run(Path::new(PACMAN), &["-Qq"]).unwrap();
        check_exit(&output).unwrap();
        let names = crate::parse_qq(&String::from_utf8_lossy(&output.stdout)).unwrap();
        assert_eq!(packages.len(), names.len());
    }
}

#[cfg(test)]
mod search_args_tests {
    use super::*;

    /// The arguments for `query`, with a clear message if there are none or it was refused.
    fn args(query: &str) -> Vec<String> {
        match search_args(query) {
            Ok(Some(args)) => args,
            other => panic!("{query:?}: expected arguments, got {other:?}"),
        }
    }

    fn refused(query: &str) -> &'static str {
        match search_args(query) {
            Err(PacmanError::BadQuery { reason }) => reason,
            other => panic!("{query:?}: expected BadQuery, got {other:?}"),
        }
    }

    #[test]
    fn empty_or_blank_query_means_do_not_run_pacman() {
        for query in ["", " ", "   ", "\t", "\n", " \t\n "] {
            assert!(
                matches!(search_args(query), Ok(None)),
                "{query:?} should give no arguments"
            );
        }
    }

    #[test]
    fn plain_word_gets_the_fixed_prefix() {
        assert_eq!(args("firefox"), ["-Ss", "--", "firefox"]);
        assert_eq!(args("  firefox \n"), ["-Ss", "--", "firefox"]);
    }

    #[test]
    fn terms_are_split_on_any_whitespace() {
        assert_eq!(
            args("firefox  dev\tkit\nx"),
            ["-Ss", "--", "firefox", "dev", "kit", "x"]
        );
    }

    #[test]
    fn option_lookalikes_stay_search_words_after_double_dash() {
        assert_eq!(args("--help"), ["-Ss", "--", "--help"]);
        assert_eq!(args("-dd"), ["-Ss", "--", "-dd"]);
        assert_eq!(args("--noconfirm -y"), ["-Ss", "--", "--noconfirm", "-y"]);
    }

    #[test]
    fn every_ere_special_character_is_escaped() {
        for special in ".[](){}*+?|^$\\".chars() {
            let query = format!("a{special}b");
            assert_eq!(args(&query), ["-Ss", "--", &format!("a\\{special}b")]);
        }
        assert_eq!(args("c++"), ["-Ss", "--", r"c\+\+"]);
        assert_eq!(args("("), ["-Ss", "--", r"\("]);
        assert_eq!(args("["), ["-Ss", "--", r"\["]);
        assert_eq!(args("a.*b"), ["-Ss", "--", r"a\.\*b"]);
    }

    #[test]
    fn ordinary_package_name_characters_are_left_alone() {
        assert_eq!(args("lib32-glibc_2@x"), ["-Ss", "--", "lib32-glibc_2@x"]);
        assert_eq!(args("café"), ["-Ss", "--", "café"]);
    }

    #[test]
    fn length_cap_counts_characters_after_trimming() {
        assert_eq!(args(&"x".repeat(100)).len(), 3);
        assert_eq!(args(&format!("  {}  ", "x".repeat(100))).len(), 3);
        assert_eq!(args(&"é".repeat(100)).len(), 3); // 200 bytes, 100 characters
        assert!(refused(&"x".repeat(101)).contains("long"));
        assert!(refused(&"é".repeat(101)).contains("long"));
    }

    #[test]
    fn control_characters_are_refused() {
        for query in ["foo\0bar", "foo\x07", "a\x1bb", "\x7f", "a\u{85}b"] {
            assert!(refused(query).contains("control"), "{query:?}");
        }
    }

    #[test]
    fn refusal_message_is_plain() {
        let error = search_args(&"x".repeat(101)).unwrap_err();
        assert!(error.to_string().starts_with("search text not accepted:"));
    }
}

#[cfg(test)]
mod search_output_tests {
    use super::*;
    use crate::{ParseError, parse_ss};
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    const SAMPLE: &str = include_str!("../../../tests/fixtures/pacman/ss-sample.txt");
    const THIRD_PARTY: &str = include_str!("../../../tests/fixtures/pacman/ss-third-party.txt");
    const TRUNCATED: &str = include_str!("../../../tests/fixtures/pacman/ss-broken-truncated.txt");
    const BAD_BYTE: &[u8] = include_bytes!("../../../tests/fixtures/pacman/ss-bad-byte.bin");

    /// A fake pacman result. `code` is the exit code (0 = success).
    fn fake_output(code: i32, stdout: &[u8], stderr: &[u8]) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
        }
    }

    fn expect_error(output: &Output) -> PacmanError {
        match results_from_output(output) {
            Err(error) => error,
            Ok(results) => panic!("expected an error, got {} results", results.len()),
        }
    }

    #[test]
    fn success_output_parses_like_parse_ss() {
        let results = results_from_output(&fake_output(0, SAMPLE.as_bytes(), b"")).unwrap();
        assert_eq!(results, parse_ss(SAMPLE).unwrap());
        assert_eq!(results.len(), 7);
    }

    #[test]
    fn third_party_repos_and_pacmans_order_survive() {
        let results = results_from_output(&fake_output(0, THIRD_PARTY.as_bytes(), b"")).unwrap();
        let names: Vec<&str> = results.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            ["zsh", "tidewise-demo", "demo-tools", "odd-one", "acl"]
        );
        assert!(!results[1].is_official());
    }

    #[test]
    fn exit_0_with_no_text_is_no_results() {
        assert!(
            results_from_output(&fake_output(0, b"", b""))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn exit_1_with_nothing_printed_is_no_results_not_an_error() {
        assert!(
            results_from_output(&fake_output(1, b"", b""))
                .unwrap()
                .is_empty()
        );
        // A lone newline on stderr is still "nothing said".
        assert!(
            results_from_output(&fake_output(1, b"", b"\n"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn exit_1_with_stderr_text_is_an_error() {
        // What pacman 7.1.0 really prints for a bad regular expression.
        let stderr = b"error: search failed: invalid regular expression\n";
        let error = expect_error(&fake_output(1, b"", stderr));
        assert!(
            matches!(&error, PacmanError::Failed { code: Some(1), stderr }
                if stderr == "error: search failed: invalid regular expression"),
            "got {error:?}"
        );
    }

    #[test]
    fn exit_1_with_stdout_text_is_an_error() {
        let error = expect_error(&fake_output(1, SAMPLE.as_bytes(), b""));
        assert!(
            matches!(&error, PacmanError::Failed { code: Some(1), .. }),
            "got {error:?}"
        );
    }

    #[test]
    fn other_exit_codes_and_signals_are_errors() {
        let error = expect_error(&fake_output(2, b"", b""));
        assert!(
            matches!(&error, PacmanError::Failed { code: Some(2), .. }),
            "got {error:?}"
        );
        let killed = Output {
            status: ExitStatus::from_raw(9),
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        let error = expect_error(&killed);
        assert!(
            matches!(&error, PacmanError::Failed { code: None, .. }),
            "got {error:?}"
        );
    }

    #[test]
    fn unparseable_text_is_wrapped_parse_error() {
        let error = expect_error(&fake_output(0, TRUNCATED.as_bytes(), b""));
        let expected = parse_ss(TRUNCATED).unwrap_err();
        assert!(
            matches!(&error, PacmanError::Parse(inner) if *inner == expected),
            "got {error:?}"
        );
    }

    #[test]
    fn invalid_utf8_in_a_description_becomes_replacement_char() {
        let results = results_from_output(&fake_output(0, BAD_BYTE, b"")).unwrap();
        assert_eq!(results.len(), 7);
        let baobab = results.iter().find(|r| r.name == "baobab").unwrap();
        assert_eq!(
            baobab.description,
            "A graphical \u{FFFD}irectory tree analyzer"
        );
    }

    #[test]
    fn invalid_utf8_in_a_name_is_still_rejected() {
        let mut bytes = SAMPLE.as_bytes().to_vec();
        let at = SAMPLE.find("zsh").unwrap(); // the name in "extra/zsh"
        bytes[at] = 0xFF;
        let error = expect_error(&fake_output(0, &bytes, b""));
        assert!(
            matches!(
                &error,
                PacmanError::Parse(ParseError::BadValue { field: "Name", .. })
            ),
            "got {error:?}"
        );
    }
}

/// Runs the real pacman, read-only. Needs an Arch machine, so CI skips them.
/// Run with: `cargo test -p tidewise-pacman -- --ignored`
#[cfg(test)]
mod real_search_tests {
    use super::*;

    fn mentions(result: &SearchResult, term: &str) -> bool {
        result.name.to_lowercase().contains(term)
            || result.description.to_lowercase().contains(term)
    }

    #[test]
    #[ignore = "runs the real /usr/bin/pacman; run with: cargo test -p tidewise-pacman -- --ignored"]
    fn real_pacman_search_is_literal_and_anded() {
        // A normal search finds the official package.
        let zsh = search("zsh").unwrap();
        assert!(zsh.iter().any(|r| r.name == "zsh" && r.is_official()));

        // No match is an empty list, not an error; blank text never reaches pacman.
        assert!(search("zzqqxxnotapkg").unwrap().is_empty());
        assert!(search("   ").unwrap().is_empty());

        // "c++" is literal. pacman also matches what a package *provides* (flac provides libFLAC++.so), so
        // not every hit says "c++" in its name or description; but some do, and far fewer than for "c".
        let cpp = search("c++").unwrap();
        assert!(cpp.iter().any(|r| mentions(r, "c++")));
        assert!(cpp.len() < search("c").unwrap().len());

        // Every term must match: two words give fewer hits than the first word alone.
        let both = search("gnome calculator").unwrap();
        assert!(both.iter().any(|r| r.name == "gnome-calculator"));
        assert!(both.len() < search("gnome").unwrap().len());

        // Characters that would break a regex, and option look-alikes, are plain search words.
        for query in ["(", "[", "a.*b", "--help", "-dd", "--noconfirm"] {
            assert!(search(query).is_ok(), "{query:?}");
        }
    }
}

#[cfg(test)]
mod details_tests {
    use super::*;

    fn pkg(repo: &str, name: &str) -> PackageRef {
        PackageRef {
            repo: repo.to_string(),
            name: name.to_string(),
        }
    }

    fn refused(refs: &[PackageRef]) -> &'static str {
        match details_request(refs) {
            Err(PacmanError::BadPackageRef { reason }) => reason,
            other => panic!("{refs:?}: expected BadPackageRef, got {other:?}"),
        }
    }

    #[test]
    fn empty_request_stays_empty() {
        assert_eq!(details_request(&[]).unwrap(), []);
    }

    #[test]
    fn valid_refs_keep_their_order() {
        let refs = [
            pkg("extra", "zsh"),
            pkg("core", "glibc"),
            pkg("my repo.x", "a+b"),
        ];
        assert_eq!(details_request(&refs).unwrap(), refs);
    }

    #[test]
    fn repeated_refs_are_removed_keeping_first_seen_order() {
        let refs = [
            pkg("extra", "zsh"),
            pkg("core", "glibc"),
            pkg("extra", "zsh"),
            pkg("extra", "bc"),
            pkg("core", "glibc"),
        ];
        assert_eq!(
            details_request(&refs).unwrap(),
            [
                pkg("extra", "zsh"),
                pkg("core", "glibc"),
                pkg("extra", "bc")
            ]
        );
    }

    #[test]
    fn same_name_in_two_repos_is_not_a_repeat() {
        let refs = [pkg("extra", "x"), pkg("testing", "x")];
        assert_eq!(details_request(&refs).unwrap(), refs);
    }

    #[test]
    fn bad_repo_names_are_refused() {
        for repo in ["", "a/b", "local", "a\nb", "a\0b"] {
            assert_eq!(
                refused(&[pkg(repo, "zsh")]),
                "the repository name is not valid",
                "{repo:?}"
            );
        }
    }

    #[test]
    fn bad_package_names_are_refused() {
        for name in [
            "",
            "-dd",
            "--help",
            ".x",
            "foo bar",
            "$(x)",
            "x\n",
            "a/b",
            "caf\u{e9}",
            "--overwrite",
        ] {
            assert_eq!(
                refused(&[pkg("extra", name)]),
                "the package name is not valid",
                "{name:?}"
            );
        }
    }

    #[test]
    fn one_bad_ref_among_good_ones_refuses_everything() {
        let refs = [
            pkg("extra", "zsh"),
            pkg("extra", "--force"),
            pkg("core", "bc"),
        ];
        assert_eq!(refused(&refs), "the package name is not valid");
        // Even when the bad one is a repeat of itself.
        let twice = [pkg("extra", "-x"), pkg("extra", "-x")];
        assert_eq!(refused(&twice), "the package name is not valid");
    }

    #[test]
    fn args_are_si_then_double_dash_then_repo_slash_name() {
        let request = [pkg("extra", "zsh"), pkg("core", "glibc")];
        assert_eq!(
            details_args(&request),
            ["-Si", "--", "extra/zsh", "core/glibc"]
        );
    }
}

#[cfg(test)]
mod lookup_tests {
    use super::*;
    use crate::{ParseError, parse_si};
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    const ZSH: &str = include_str!("../../../tests/fixtures/pacman/si-zsh.txt");
    const MULTI: &str = include_str!("../../../tests/fixtures/pacman/si-multi.txt");
    const BROKEN: &str = include_str!("../../../tests/fixtures/pacman/si-broken-truncated.txt");
    const BAD_BYTE: &[u8] = include_bytes!("../../../tests/fixtures/pacman/si-bad-byte.bin");
    const NOT_FOUND: &str = include_str!("../../../tests/fixtures/pacman/si-not-found.stderr.txt");
    const UNKNOWN_REPO: &str =
        include_str!("../../../tests/fixtures/pacman/si-unknown-repo.stderr.txt");

    fn fake_output(code: i32, stdout: &[u8], stderr: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    fn pkg(repo: &str, name: &str) -> PackageRef {
        PackageRef {
            repo: repo.to_string(),
            name: name.to_string(),
        }
    }

    fn names(lookup: &DetailsLookup) -> Vec<&str> {
        lookup.found.iter().map(|p| p.name.as_str()).collect()
    }

    fn failed(result: Result<DetailsLookup, PacmanError>) -> (Option<i32>, String) {
        match result {
            Err(PacmanError::Failed { code, stderr }) => (code, stderr),
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    fn parse_error(result: Result<DetailsLookup, PacmanError>) -> ParseError {
        match result {
            Err(PacmanError::Parse(error)) => error,
            other => panic!("expected a parse error, got {other:?}"),
        }
    }

    #[test]
    fn success_gives_found_records_and_nothing_missing() {
        let request = [pkg("extra", "zsh")];
        let lookup = lookup_from_output(&fake_output(0, ZSH.as_bytes(), ""), &request).unwrap();
        assert_eq!(lookup.found, parse_si(ZSH).unwrap());
        assert_eq!(lookup.not_found, []);
    }

    #[test]
    fn success_keeps_pacmans_order() {
        let request = [pkg("core", "man-db"), pkg("core", "less")];
        let lookup = lookup_from_output(&fake_output(0, MULTI.as_bytes(), ""), &request).unwrap();
        assert_eq!(names(&lookup), ["man-db", "less"]);
    }

    #[test]
    fn unknown_name_is_partial_success_not_an_error() {
        let request = [pkg("extra", "zsh"), pkg("extra", "nosuchpkg")];
        let output = fake_output(1, ZSH.as_bytes(), NOT_FOUND);
        let lookup = lookup_from_output(&output, &request).unwrap();
        assert_eq!(names(&lookup), ["zsh"]);
        assert_eq!(lookup.not_found, [pkg("extra", "nosuchpkg")]);
    }

    #[test]
    fn nothing_found_is_still_not_an_error() {
        let request = [pkg("extra", "a"), pkg("core", "b"), pkg("extra", "c")];
        let stderr = "error: package 'extra/a' was not found\n\
                      error: package 'core/b' was not found\n\
                      error: package 'extra/c' was not found\n";
        // The exit code counts the misses; it must not matter whether it is 1, 3 or 255.
        for code in [1, 3, 255] {
            let lookup = lookup_from_output(&fake_output(code, b"", stderr), &request).unwrap();
            assert_eq!(lookup.found, []);
            assert_eq!(lookup.not_found, request, "exit code {code}");
        }
    }

    #[test]
    fn not_found_follows_request_order_not_stderr_order() {
        let request = [pkg("extra", "a"), pkg("extra", "b")];
        let stderr =
            "error: package 'extra/b' was not found\nerror: package 'extra/a' was not found\n";
        let lookup = lookup_from_output(&fake_output(2, b"", stderr), &request).unwrap();
        assert_eq!(lookup.not_found, request);
    }

    #[test]
    fn any_other_stderr_line_makes_it_a_failure() {
        // An unknown repository adds a line that is not a "not found" line.
        let request = [pkg("nosuchrepo", "zsh")];
        let (code, stderr) = failed(lookup_from_output(
            &fake_output(2, b"", UNKNOWN_REPO),
            &request,
        ));
        assert_eq!(code, Some(2));
        assert!(stderr.contains("repository 'nosuchrepo' does not exist"));

        let request = [pkg("extra", "zsh"), pkg("extra", "x")];
        let stderr = "warning: something odd\nerror: package 'extra/x' was not found\n";
        failed(lookup_from_output(
            &fake_output(1, ZSH.as_bytes(), stderr),
            &request,
        ));
    }

    #[test]
    fn a_not_found_line_for_a_package_we_did_not_ask_for_is_a_failure() {
        let request = [pkg("extra", "zsh")];
        let stderr = "error: package 'extra/other' was not found\n";
        failed(lookup_from_output(&fake_output(1, b"", stderr), &request));
    }

    #[test]
    fn non_zero_exit_with_empty_stderr_is_a_failure() {
        let request = [pkg("extra", "zsh")];
        let (code, stderr) = failed(lookup_from_output(&fake_output(1, b"", ""), &request));
        assert_eq!((code, stderr.as_str()), (Some(1), ""));
    }

    #[test]
    fn a_signal_is_a_failure() {
        let output = Output {
            status: ExitStatus::from_raw(9),
            stdout: Vec::new(),
            stderr: b"partial".to_vec(),
        };
        let (code, stderr) = failed(lookup_from_output(&output, &[pkg("extra", "zsh")]));
        assert_eq!((code, stderr.as_str()), (None, "partial"));
    }

    #[test]
    fn a_record_that_was_not_asked_for_is_refused() {
        let request = [pkg("core", "bc")];
        let error = parse_error(lookup_from_output(
            &fake_output(0, ZSH.as_bytes(), ""),
            &request,
        ));
        assert_eq!(
            error,
            ParseError::UnexpectedPackage {
                repo: "extra".to_string(),
                name: "zsh".to_string()
            }
        );
    }

    #[test]
    fn the_right_name_in_the_wrong_repo_is_refused() {
        let request = [pkg("core", "zsh")];
        let error = parse_error(lookup_from_output(
            &fake_output(0, ZSH.as_bytes(), ""),
            &request,
        ));
        assert!(
            matches!(error, ParseError::UnexpectedPackage { .. }),
            "{error:?}"
        );
    }

    #[test]
    fn a_record_printed_twice_is_refused() {
        let twice = format!("{ZSH}{ZSH}");
        let request = [pkg("extra", "zsh")];
        let error = parse_error(lookup_from_output(
            &fake_output(0, twice.as_bytes(), ""),
            &request,
        ));
        assert!(
            matches!(error, ParseError::UnexpectedPackage { .. }),
            "{error:?}"
        );
    }

    #[test]
    fn a_requested_package_pacman_said_nothing_about_is_reported() {
        // Exit 0 but only zsh printed: core/bc is neither found nor not-found.
        let request = [pkg("extra", "zsh"), pkg("core", "bc")];
        let error = parse_error(lookup_from_output(
            &fake_output(0, ZSH.as_bytes(), ""),
            &request,
        ));
        assert_eq!(
            error,
            ParseError::MissingPackage {
                repo: "core".to_string(),
                name: "bc".to_string()
            }
        );
        // The same on the partial path.
        let request = [
            pkg("extra", "zsh"),
            pkg("extra", "nosuchpkg"),
            pkg("core", "bc"),
        ];
        let error = parse_error(lookup_from_output(
            &fake_output(1, ZSH.as_bytes(), NOT_FOUND),
            &request,
        ));
        assert!(
            matches!(error, ParseError::MissingPackage { .. }),
            "{error:?}"
        );
    }

    #[test]
    fn unparseable_text_is_wrapped_parse_error() {
        let request = [pkg("extra", "dmd")];
        let error = parse_error(lookup_from_output(
            &fake_output(0, BROKEN.as_bytes(), ""),
            &request,
        ));
        assert_eq!(error, parse_si(BROKEN).unwrap_err());
    }

    #[test]
    fn invalid_utf8_becomes_replacement_char() {
        let request = [pkg("extra", "zsh")];
        let lookup = lookup_from_output(&fake_output(0, BAD_BYTE, ""), &request).unwrap();
        assert_eq!(names(&lookup), ["zsh"]);
        let found = lookup.found.first().unwrap();
        assert!(
            found.description.contains('\u{FFFD}'),
            "{:?}",
            found.description
        );
    }

    #[test]
    fn new_parse_errors_say_what_happened() {
        let unexpected = ParseError::UnexpectedPackage {
            repo: "extra".to_string(),
            name: "zsh".to_string(),
        };
        assert_eq!(
            unexpected.to_string(),
            "pacman printed extra/zsh, which was not asked for (or printed it twice)"
        );
        let missing = ParseError::MissingPackage {
            repo: "core".to_string(),
            name: "bc".to_string(),
        };
        assert_eq!(
            missing.to_string(),
            "pacman said nothing about core/bc: neither details nor \"not found\""
        );
    }
}

#[cfg(test)]
mod details_runner_tests {
    use super::*;

    fn pkg(repo: &str, name: &str) -> PackageRef {
        PackageRef {
            repo: repo.to_string(),
            name: name.to_string(),
        }
    }

    #[test]
    fn empty_request_returns_an_empty_answer_without_running_pacman() {
        let lookup = package_details(&[]).unwrap();
        assert_eq!(lookup.found, []);
        assert_eq!(lookup.not_found, []);
    }

    #[test]
    fn a_bad_ref_is_refused_before_pacman_runs() {
        let error = package_details(&[pkg("extra", "--noconfirm")]).unwrap_err();
        assert!(
            matches!(error, PacmanError::BadPackageRef { .. }),
            "got {error:?}"
        );
    }
}

/// Runs the real pacman, read-only. Needs an Arch machine, so CI skips them.
/// Run with: `cargo test -p tidewise-pacman -- --ignored`
#[cfg(test)]
mod real_details_tests {
    use super::*;

    #[test]
    #[ignore = "runs the real /usr/bin/pacman; run with: cargo test -p tidewise-pacman -- --ignored"]
    fn real_pacman_details_found_not_found_and_repeats() {
        let zsh = PackageRef {
            repo: "extra".to_string(),
            name: "zsh".to_string(),
        };
        let unknown = PackageRef {
            repo: "extra".to_string(),
            name: "zzqqxxnotapkg".to_string(),
        };
        // zsh twice: it is asked once and answered once.
        let lookup = package_details(&[zsh.clone(), unknown.clone(), zsh.clone()]).unwrap();
        assert_eq!(lookup.found.len(), 1);
        let found = lookup.found.first().unwrap();
        assert_eq!((found.repo.as_str(), found.name.as_str()), ("extra", "zsh"));
        assert!(found.installed_size > 0 && !found.installed_size_text.is_empty());
        assert_eq!(lookup.not_found, [unknown]);

        // The right name in the wrong repository is "not found", not a failure.
        let wrong_repo = PackageRef {
            repo: "core".to_string(),
            name: "zsh".to_string(),
        };
        let lookup = package_details(std::slice::from_ref(&wrong_repo)).unwrap();
        assert_eq!(lookup.found, []);
        assert_eq!(lookup.not_found, [wrong_repo]);

        // A repository pacman does not have is a real failure.
        let no_repo = PackageRef {
            repo: "nosuchrepo".to_string(),
            name: "zsh".to_string(),
        };
        assert!(matches!(
            package_details(&[no_repo]),
            Err(PacmanError::Failed { .. })
        ));
    }
}

#[cfg(test)]
mod updates_output_tests {
    use super::*;
    use crate::parse_qu;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    const SAMPLE: &str = include_str!("../../../tests/fixtures/pacman/qu-sample.txt");
    const IGNORED: &str = include_str!("../../../tests/fixtures/pacman/qu-ignored.txt");
    const NEVER_SYNCED: &str =
        include_str!("../../../tests/fixtures/pacman/qu-never-synced.stderr.txt");
    const TRUNCATED: &str = include_str!("../../../tests/fixtures/pacman/qu-broken-truncated.txt");
    const BAD_BYTE: &[u8] = include_bytes!("../../../tests/fixtures/pacman/qu-bad-byte.bin");

    /// A fake pacman result. `code` is the exit code (0 = success).
    fn fake_output(code: i32, stdout: &[u8], stderr: &[u8]) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
        }
    }

    fn expect_error(output: &Output) -> PacmanError {
        match updates_from_output(output) {
            Err(error) => error,
            Ok(updates) => panic!("expected an error, got {} updates", updates.len()),
        }
    }

    #[test]
    fn success_output_parses_like_parse_qu() {
        let updates = updates_from_output(&fake_output(0, SAMPLE.as_bytes(), b"")).unwrap();
        assert_eq!(updates, parse_qu(SAMPLE).unwrap());
        assert_eq!(updates.len(), 8);
    }

    #[test]
    fn ignored_lines_are_kept_with_the_flag() {
        let updates = updates_from_output(&fake_output(0, IGNORED.as_bytes(), b"")).unwrap();
        let ignored: Vec<&str> = updates
            .iter()
            .filter(|u| u.ignored)
            .map(|u| u.name.as_str())
            .collect();
        assert_eq!(ignored, ["7zip", "aom"]);
    }

    #[test]
    fn exit_0_with_a_warning_on_stderr_still_parses() {
        let updates = updates_from_output(&fake_output(
            0,
            SAMPLE.as_bytes(),
            b"warning: something harmless\n",
        ))
        .unwrap();
        assert_eq!(updates.len(), 8);
    }

    #[test]
    fn exit_0_with_no_text_is_no_updates() {
        assert!(
            updates_from_output(&fake_output(0, b"", b""))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn exit_1_with_nothing_printed_is_no_updates_not_an_error() {
        // Seen on the real pacman 7.1.0 when nothing is pending.
        assert!(
            updates_from_output(&fake_output(1, b"", b""))
                .unwrap()
                .is_empty()
        );
        // A lone newline on stderr is still "nothing said".
        assert!(
            updates_from_output(&fake_output(1, b"", b"\n"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn exit_1_with_the_never_synced_warning_is_an_error() {
        // Real stderr when the sync databases do not exist: also exit 1 with an empty stdout, so
        // only the words on stderr tell it apart from "no updates".
        let error = expect_error(&fake_output(1, b"", NEVER_SYNCED.as_bytes()));
        assert!(
            matches!(&error, PacmanError::Failed { code: Some(1), stderr }
                if stderr == "warning: database file for 'core' does not exist (use '-Sy' to download)"),
            "got {error:?}"
        );
    }

    #[test]
    fn exit_1_with_stdout_text_is_an_error() {
        let error = expect_error(&fake_output(1, SAMPLE.as_bytes(), b""));
        assert!(
            matches!(&error, PacmanError::Failed { code: Some(1), .. }),
            "got {error:?}"
        );
    }

    #[test]
    fn other_exit_codes_and_signals_are_errors() {
        let error = expect_error(&fake_output(2, b"", b""));
        assert!(
            matches!(&error, PacmanError::Failed { code: Some(2), .. }),
            "got {error:?}"
        );
        let killed = Output {
            status: ExitStatus::from_raw(9),
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        let error = expect_error(&killed);
        assert!(
            matches!(&error, PacmanError::Failed { code: None, .. }),
            "got {error:?}"
        );
    }

    #[test]
    fn unparseable_text_is_wrapped_parse_error() {
        let error = expect_error(&fake_output(0, TRUNCATED.as_bytes(), b""));
        let expected = parse_qu(TRUNCATED).unwrap_err();
        assert!(
            matches!(&error, PacmanError::Parse(inner) if *inner == expected),
            "got {error:?}"
        );
    }

    #[test]
    fn invalid_utf8_in_a_name_is_rejected() {
        let error = expect_error(&fake_output(0, BAD_BYTE, b""));
        assert!(
            matches!(
                &error,
                PacmanError::Parse(ParseError::BadUpdateLine { line_number: 5, .. })
            ),
            "got {error:?}"
        );
    }
}

/// Runs the real pacman, read-only. Needs an Arch machine, so CI skips them.
#[cfg(test)]
mod real_updates_tests {
    use super::*;

    #[test]
    #[ignore = "runs the real /usr/bin/pacman; run with: cargo test -p tidewise-pacman -- --ignored"]
    fn real_pacman_pending_updates_are_installed_packages() {
        let updates = pending_updates().unwrap();
        let installed = installed_packages().unwrap();
        for update in &updates {
            assert!(
                installed.iter().any(|p| p.name == update.name),
                "{} is pending but not installed",
                update.name
            );
            assert_ne!(update.installed_version, update.new_version);
        }
    }
}

#[cfg(test)]
mod config_output_tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    const DBPATH: &str = include_str!("../../../tests/fixtures/pacman/pacman-conf-dbpath.txt");
    const REPO_LIST: &str =
        include_str!("../../../tests/fixtures/pacman/pacman-conf-repo-list.txt");

    fn fake_output(code: i32, stdout: &[u8], stderr: &[u8]) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
        }
    }

    #[test]
    fn dbpath_output_becomes_a_path() {
        let path = dbpath_from_output(&fake_output(0, DBPATH.as_bytes(), b"")).unwrap();
        assert_eq!(path, PathBuf::from("/var/lib/pacman/"));
    }

    #[test]
    fn repo_list_output_becomes_names() {
        let repos = repos_from_output(&fake_output(0, REPO_LIST.as_bytes(), b"")).unwrap();
        assert_eq!(repos, ["core", "extra", "multilib"]);
    }

    #[test]
    fn a_failing_pacman_conf_keeps_its_words() {
        let stderr = b"error: config file /etc/pacman.conf could not be read\n";
        for error in [
            dbpath_from_output(&fake_output(1, b"", stderr)).unwrap_err(),
            repos_from_output(&fake_output(1, b"", stderr)).unwrap_err(),
        ] {
            assert!(
                matches!(&error, PacmanError::Failed { code: Some(1), stderr }
                    if stderr == "error: config file /etc/pacman.conf could not be read"),
                "got {error:?}"
            );
        }
    }

    #[test]
    fn unusable_pacman_conf_text_is_a_parse_error() {
        let error = dbpath_from_output(&fake_output(0, b"relative/path\n", b"")).unwrap_err();
        assert!(
            matches!(
                &error,
                PacmanError::Parse(ParseError::BadConfigLine { what: "DBPath", .. })
            ),
            "got {error:?}"
        );
        let error = repos_from_output(&fake_output(0, b"core\n\n", b"")).unwrap_err();
        assert!(
            matches!(
                &error,
                PacmanError::Parse(ParseError::BadConfigLine {
                    what: "repository",
                    line_number: 2,
                    ..
                })
            ),
            "got {error:?}"
        );
    }
}

/// Runs the real pacman-conf, read-only. Needs an Arch machine, so CI skips it.
#[cfg(test)]
mod real_sync_tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    #[ignore = "runs the real /usr/bin/pacman-conf; run with: cargo test -p tidewise-pacman -- --ignored"]
    fn real_sync_lists_are_found_and_not_in_the_future() {
        let lists = sync_lists().unwrap();
        // Mirror timestamps can't be newer than now (plus a little clock slack).
        if let Some(newest) = lists.newest {
            assert!(newest <= SystemTime::now() + std::time::Duration::from_secs(3600));
        }
        // Every configured repo is either found (then `newest` is set) or listed as missing.
        assert!(lists.newest.is_some() || !lists.missing.is_empty());
    }
}

/// Runs the real vercmp, read-only, on the whole fixture. Run it after a pacman upgrade: it says whether pacman's
/// comparison still answers what `crate::vercmp` was written against.
#[cfg(test)]
mod real_vercmp_tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    #[ignore = "runs the real /usr/bin/vercmp about 10000 times; run with: cargo test -p tidewise-pacman -- --ignored"]
    fn the_real_vercmp_still_gives_the_fixtures_answers() {
        let changed: Vec<_> = crate::vercmp::tests::pairs()
            .filter(|(a, b, answer)| {
                let output = run(Path::new(VERCMP), &[a, b]).unwrap();
                let expected = match answer {
                    Ordering::Less => "-1",
                    Ordering::Equal => "0",
                    Ordering::Greater => "1",
                };
                String::from_utf8_lossy(&output.stdout).trim() != expected
            })
            .collect();
        assert!(changed.is_empty(), "{changed:?}");
    }
}

#[cfg(test)]
mod update_lookup_tests {
    use super::*;
    use crate::Listed;
    use std::cell::{Cell, RefCell};
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    macro_rules! saved {
        ($case:literal, $kind:literal) => {
            include_str!(concat!(
                "../../../tests/fixtures/pacman/container/update-",
                $case,
                "-",
                $kind,
                ".txt"
            ))
        };
    }

    fn output(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    /// A pretend judge: what the check says, and what was asked of it.
    #[derive(Default)]
    struct Fake {
        moved: Option<&'static str>,
        /// `None`: pacman could not be asked.
        verdict: Option<CheckVerdict>,
        newer: bool,
        checks: Cell<u32>,
    }

    impl Judge for Fake {
        fn moved_database(&self) -> Result<Option<String>, PacmanError> {
            Ok(self.moved.map(str::to_string))
        }
        fn installed_is_newer(&self, _installed: &str, _new: &str) -> Result<bool, PacmanError> {
            Ok(self.newer)
        }
        fn ask(&self) -> Result<Asked, PacmanError> {
            self.checks.set(self.checks.get() + 1);
            Ok(match &self.verdict {
                None => Asked::NotAsked,
                Some(verdict) => Asked::Answered {
                    verdict: verdict.clone(),
                    said: "what pacman printed".to_string(),
                },
            })
        }
    }

    /// Answers by the first argument, and records every command line.
    fn lookup_judged(
        answers: [Output; 4],
        judge: &Fake,
    ) -> (Result<UpdateLookup, PacmanError>, Vec<String>) {
        let seen = RefCell::new(Vec::new());
        let result = update_lookup_with(
            &|args| {
                seen.borrow_mut().push(args.join(" "));
                let [qu, print, si, qi] = &answers;
                Ok(match args.first().map(String::as_str) {
                    Some("-Qu") => qu.clone(),
                    Some("-Su") => print.clone(),
                    Some("-Si") => si.clone(),
                    Some("-Qi") => qi.clone(),
                    other => panic!("unexpected command {other:?}"),
                })
            },
            judge,
        );
        (result, seen.into_inner())
    }

    fn lookup(answers: [Output; 4]) -> (Result<UpdateLookup, PacmanError>, Vec<String>) {
        lookup_judged(answers, &Fake::default())
    }

    /// The three-package update of the `provider` fixtures.
    fn three() -> [Output; 4] {
        [
            output(0, saved!("provider", "qu.stdout"), ""),
            output(0, saved!("provider", "print.stdout"), ""),
            output(0, saved!("provider", "si.stdout"), ""),
            output(0, saved!("provider", "qi.stdout"), ""),
        ]
    }

    /// pacman's check agreeing with the dry run of `three`.
    fn clear() -> CheckVerdict {
        CheckVerdict::Clear(Listed::Words(
            crate::parse_print(saved!("provider", "print.stdout"))
                .unwrap()
                .iter()
                .map(|p| format!("{}-{}", p.name, p.version))
                .collect(),
        ))
    }

    fn plan_of(result: Result<UpdateLookup, PacmanError>) -> UpdatePlan {
        match result {
            Ok(UpdateLookup::Plan(plan)) => *plan,
            other => panic!("expected a plan, got {other:?}"),
        }
    }

    #[test]
    fn an_update_pacman_has_no_question_about_is_a_plan_that_was_asked() {
        let judge = Fake {
            verdict: Some(clear()),
            ..Fake::default()
        };
        let (result, _) = lookup_judged(three(), &judge);
        assert!(plan_of(result).asked);
        assert_eq!(judge.checks.get(), 1);
    }

    #[test]
    fn where_pacman_cannot_be_asked_the_plan_says_so() {
        let (result, _) = lookup(three());
        assert!(!plan_of(result).asked);
    }

    #[test]
    fn pacmans_questions_block_the_update_with_its_candidates() {
        let question = ProviderQuestion {
            dependency: "tidewise-virtual".to_string(),
            candidates: vec![PackageRef {
                repo: "tidewise-test".to_string(),
                name: "tidewise-dummy-prov-a".to_string(),
            }],
        };
        let judge = Fake {
            verdict: Some(CheckVerdict::Questions(vec![question.clone()])),
            ..Fake::default()
        };
        let (result, _) = lookup_judged(three(), &judge);
        assert_eq!(result.unwrap(), UpdateLookup::Asks(vec![question]));
    }

    /// Review R-02 and R-04 of 6.20b: both are the check's own failure, so the app never answers with older lists.
    #[test]
    fn another_list_and_an_unfinished_check_are_errors_of_the_check() {
        for verdict in [
            CheckVerdict::Clear(Listed::Words(vec!["other-1-1".to_string()])),
            CheckVerdict::Unfinished,
            CheckVerdict::Cut,
        ] {
            let judge = Fake {
                verdict: Some(verdict.clone()),
                ..Fake::default()
            };
            let (result, _) = lookup_judged(three(), &judge);
            assert!(
                matches!(result, Err(PacmanError::Check { .. })),
                "{verdict:?}: {result:?}"
            );
        }
    }

    #[test]
    fn an_unknown_line_blocks_with_pacmans_words() {
        let judge = Fake {
            verdict: Some(CheckVerdict::Unrecognised("something new".to_string())),
            ..Fake::default()
        };
        let (result, _) = lookup_judged(three(), &judge);
        assert!(
            matches!(&result, Ok(UpdateLookup::Blocked(Blocker::UnrecognisedOutput { details }))
                if details.starts_with("something new\n")),
            "{result:?}"
        );
    }

    #[test]
    fn a_downgrade_in_the_list_blocks_before_pacman_is_asked() {
        let judge = Fake {
            newer: true,
            verdict: Some(clear()),
            ..Fake::default()
        };
        let (result, _) = lookup_judged(three(), &judge);
        assert!(
            matches!(&result, Ok(UpdateLookup::Blocked(Blocker::Downgrade { package, .. }))
                if package == "tidewise-dummy-upd"),
            "{result:?}"
        );
        assert_eq!(judge.checks.get(), 0);
    }

    #[test]
    fn a_moved_database_blocks_before_anything_is_read() {
        let judge = Fake {
            moved: Some("/srv/db"),
            ..Fake::default()
        };
        let (result, seen) = lookup_judged(three(), &judge);
        assert_eq!(
            result.unwrap(),
            UpdateLookup::Blocked(Blocker::DatabaseMoved {
                path: "/srv/db".to_string()
            })
        );
        assert!(seen.is_empty(), "{seen:?}");
    }

    #[test]
    fn nothing_to_update_or_a_blocked_plan_is_not_checked() {
        let judge = Fake {
            verdict: Some(clear()),
            ..Fake::default()
        };
        let (result, _) = lookup_judged(
            [
                output(1, "", ""),
                output(0, "", ""),
                output(1, "", "never asked"),
                output(0, saved!("conflict", "qi.stdout"), ""),
            ],
            &judge,
        );
        assert!(plan_of(result).items.is_empty());
        let (result, _) = lookup_judged(
            [
                output(0, saved!("conflict", "qu.stdout"), ""),
                output(0, saved!("conflict", "print.stdout"), ""),
                output(0, saved!("conflict", "si.stdout"), ""),
                output(0, saved!("conflict", "qi.stdout"), ""),
            ],
            &judge,
        );
        assert!(!plan_of(result).conflicts.is_empty());
        assert_eq!(judge.checks.get(), 0);
    }

    #[test]
    fn the_review_reads_qu_the_dry_run_si_of_the_list_and_qi() {
        let (result, seen) = lookup([
            output(0, saved!("provider", "qu.stdout"), ""),
            output(0, saved!("provider", "print.stdout"), ""),
            output(0, saved!("provider", "si.stdout"), ""),
            output(0, saved!("provider", "qi.stdout"), ""),
        ]);
        assert_eq!(
            seen,
            [
                "-Qu",
                "-Su --print --print-format %r/%n %v %s",
                "-Si -- tidewise-test/tidewise-dummy-upd tidewise-test/tidewise-dummy-prov-a \
                 tidewise-test/tidewise-dummy-upd-virt",
                "-Qi",
            ]
        );
        assert_eq!(plan_of(result).items.len(), 3);
        // Golden rule 4: nothing here refreshes a package list.
        assert!(
            seen.iter()
                .all(|line| !line.contains("-y") && !line.contains("-Sy"))
        );
    }

    #[test]
    fn an_empty_dry_run_asks_for_no_details() {
        // `pacman -Si` with no names would print every package.
        let (result, seen) = lookup([
            output(1, "", ""),
            output(0, "", ""),
            output(1, "", "never asked"),
            output(0, saved!("conflict", "qi.stdout"), ""),
        ]);
        let Ok(UpdateLookup::Plan(plan)) = result else {
            panic!("{result:?}");
        };
        assert!(plan.items.is_empty());
        assert!(!seen.iter().any(|line| line.starts_with("-Si")), "{seen:?}");
    }

    #[test]
    fn a_held_block_is_told_apart_from_any_other_failed_dry_run() {
        let (held, _) = lookup([
            output(0, saved!("needs-held", "qu.stdout"), ""),
            output(
                1,
                saved!("needs-held", "print.stdout"),
                saved!("needs-held", "print.stderr"),
            ),
            output(0, "", ""),
            output(0, "", ""),
        ]);
        assert!(
            matches!(held, Ok(UpdateLookup::HeldBlock(ref b)) if b.held == "tidewise-dummy-upd"),
            "{held:?}"
        );
        let (other, _) = lookup([
            output(1, "", ""),
            output(1, "", "error: something else\n"),
            output(0, "", ""),
            output(0, "", ""),
        ]);
        assert!(
            matches!(other, Err(PacmanError::Failed { ref stderr, .. }) if stderr.contains("something else")),
            "{other:?}"
        );
    }

    #[test]
    fn a_qu_that_failed_with_an_error_line_is_not_no_updates() {
        let (result, _) = lookup([
            output(1, "", "error: failed to open database\n"),
            output(0, "", ""),
            output(0, "", ""),
            output(0, "", ""),
        ]);
        assert!(
            matches!(result, Err(PacmanError::Failed { .. })),
            "{result:?}"
        );
    }
}

/// Stopping the private refresh (WBS 6.5). These start real, harmless programs (`sleep`, `ls`).
#[cfg(test)]
mod holding_tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::time::Instant;

    fn held() -> File {
        File::open("/").unwrap()
    }

    fn words(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn the_group_signalled_is_only_ever_the_childs_own() {
        let ours = Pid::from_raw(500);
        for refused in [0, 1, 500, u32::MAX] {
            assert_eq!(own_child_group(refused, ours), None, "{refused}");
        }
        assert_eq!(own_child_group(501, ours), Pid::from_raw(501));
        // Without knowing our own group there is nothing to compare with.
        assert_eq!(own_child_group(501, None), None);
    }

    #[test]
    fn a_stop_ends_a_running_program_early() {
        let started = Instant::now();
        let output = run_holding(Path::new("/usr/bin/sleep"), &words(&["8"]), held(), &|| {
            true
        })
        .unwrap();
        assert!(!output.status.success());
        assert!(started.elapsed() < Duration::from_secs(6));
    }

    #[test]
    fn a_program_that_ignores_sigterm_is_killed_after_the_grace() {
        let started = Instant::now();
        let output = run_holding(
            Path::new("/usr/bin/env"),
            &words(&["--ignore-signal=TERM", "/usr/bin/sleep", "20"]),
            held(),
            // Late enough for `env` to have set the signal aside.
            &|| started.elapsed() > Duration::from_millis(500),
        )
        .unwrap();
        assert_eq!(output.status.signal(), Some(9));
        assert!(started.elapsed() >= STOP_GRACE);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// Only the stopped child's group is signalled: another child, and this test process, carry on.
    #[test]
    fn stopping_one_program_leaves_another_running() {
        let other = std::thread::spawn(|| {
            run_holding(Path::new("/usr/bin/sleep"), &words(&["3"]), held(), &|| {
                false
            })
            .unwrap()
        });
        let stopped = run_holding(Path::new("/usr/bin/sleep"), &words(&["8"]), held(), &|| {
            true
        })
        .unwrap();
        assert!(!stopped.status.success());
        assert!(other.join().unwrap().status.success());
    }

    #[test]
    fn a_program_that_ends_by_itself_keeps_its_status_and_its_errors() {
        let output = run_holding(
            Path::new("/usr/bin/ls"),
            &words(&["/nonexistent-for-tidewise"]),
            held(),
            &|| false,
        )
        .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("nonexistent-for-tidewise"));
    }
}

#[cfg(test)]
mod group_list_tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    const NAMES: &str = include_str!("../../../tests/fixtures/pacman/sg-names.txt");
    const TWO_REPOS: &str = include_str!("../../../tests/fixtures/pacman/sg-two-repos.txt");
    const NO_LISTS: &str =
        "warning: database file for 'core' does not exist (use '-Sy' to download)\n";

    fn output(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    #[test]
    fn the_group_names_of_the_real_output_are_read() {
        let names = group_names_from_output(&output(0, NAMES, "")).unwrap();
        assert_eq!(names.len(), 107);
        assert_eq!(names[0], "pro-audio");
    }

    #[test]
    fn no_groups_at_all_is_an_empty_list_not_an_error() {
        assert_eq!(
            group_names_from_output(&output(0, "", "")).unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_pacman_that_fails_keeps_its_words() {
        let error = group_names_from_output(&output(1, "", NO_LISTS)).unwrap_err();
        assert!(
            matches!(&error, PacmanError::Failed { code: Some(1), stderr } if stderr.contains("does not exist")),
            "{error:?}"
        );
    }

    #[test]
    fn text_that_is_not_a_list_of_names_is_a_parse_error() {
        let error = group_names_from_output(&output(0, "plasma gnome\n", "")).unwrap_err();
        assert!(matches!(error, PacmanError::Parse(_)), "{error:?}");
    }

    #[test]
    fn the_members_are_asked_with_a_double_dash_before_the_names() {
        let names = vec!["plasma".to_string(), "gnome".to_string()];
        assert_eq!(
            members_args(&names),
            Some(vec![
                "-Sg".to_string(),
                "--".to_string(),
                "plasma".to_string(),
                "gnome".to_string()
            ])
        );
    }

    #[test]
    fn no_names_means_pacman_is_not_asked_for_members() {
        assert_eq!(members_args(&[]), None);
    }

    #[test]
    fn a_group_in_two_repositories_reads_as_one_group_with_one_member() {
        let names = vec!["tidewise-grp".to_string()];
        let members = parse_sg(TWO_REPOS).unwrap();
        assert_eq!(
            group_up(&names, members),
            vec![PackageGroup {
                name: "tidewise-grp".to_string(),
                members: vec!["tidewise-dummy-upd-grp".to_string()],
            }]
        );
    }
}
