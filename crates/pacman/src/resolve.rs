//! The install resolver (WBS 6.1, 6.20b): from "install these" to the exact list for the confirm screen, or to the
//! questions pacman has (which provider), and the ones Tidewise has (which group members, reinstall?).
//!
//! The dry run (`pacman -S --print`) gives the list and never asks anything. Which provider is a question is pacman's
//! to say: the resolver runs pacman's own check (`-Sw` with no answers, decision 0011), the same signal the root
//! helper uses, and shows pacman's question with pacman's candidates, order and default (golden rule 10). Tidewise
//! has no rule of its own about providers. Pure logic over `Facts`; the real facts are in `run.rs`.
//!
//! One call is one *round*. The answers go in as further names; an answer can bring a new question, so the caller
//! asks again with `round` raised, at most `MAX_ROUNDS` times.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::ask::Asked;
use crate::{
    CheckVerdict, DetailsLookup, GroupMember, InstallDecision, InstalledPackage, Listed,
    PackageDetails, PackageRef, PacmanError, PendingUpdate, PrintFailure, PrintedPackage,
    ProviderQuestion, VersionChange, install_decision, version_change,
};
use tidewise_names::{is_valid_package_name, is_valid_repo_name};

/// Most rounds of questions one install may take, one question to a round when the answer is not pacman's default.
pub const MAX_ROUNDS: u32 = 20;

/// What to resolve. `Default` is "nothing", the real package lists and round 0.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolveInput {
    /// Packages the user chose, as `repo/name` (from search results).
    pub targets: Vec<PackageRef>,
    /// Groups the user chose (`plasma`). Their members are asked about, see `Question::ChooseGroupMembers`.
    pub groups: Vec<String>,
    pub group_answers: Vec<GroupAnswer>,
    pub provider_answers: Vec<ProviderAnswer>,
    /// Targets that are installed already and the user said to reinstall.
    pub reinstall: Vec<PackageRef>,
    /// How many earlier calls ended in `NeedsAnswers`. `next_round` raises it.
    pub round: u32,
    /// The folder with pacman's databases (`--dbpath`), or `None` for the real one. Every pacman call of the
    /// resolver uses it, so a private copy of the package lists (WBS 6.11) can be resolved against.
    pub dbpath: Option<PathBuf>,
}

impl ResolveInput {
    /// The same input for the next round, after the caller added the answers.
    pub fn next_round(mut self) -> Self {
        self.round += 1;
        self
    }
}

/// The members of a group the user kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupAnswer {
    pub group: String,
    pub members: Vec<PackageRef>,
}

/// The package the user picked for a name several packages provide (`java-runtime` -> `extra/jre-openjdk`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderAnswer {
    pub dependency: String,
    pub chosen: PackageRef,
}

/// How a resolve call ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// Every question is answered and every provider is named: this is the list to confirm.
    Ready(InstallPlan),
    /// The user must answer these, then the caller resolves again (`ResolveInput::next_round`).
    NeedsAnswers(Vec<Question>),
    /// Nothing can be installed as asked, and no answer changes that. Text for the user comes from these.
    Blocked(Vec<Blocker>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Question {
    /// pacman asks which package provides `dependency`; it would take `candidates[default]` by itself.
    ChooseProvider {
        /// pacman's words, for example `java-runtime>=21` or `libjack.so=0-64`.
        dependency: String,
        /// The name without a version rule: what the request to the helper carries.
        name: String,
        /// A listed package that depends on it, when `-Si` shows one.
        needed_by: Option<String>,
        /// pacman's candidates, in pacman's order.
        candidates: Vec<Candidate>,
        default: usize,
    },
    /// A group was chosen: which of its members? All are offered; installed ones are marked.
    ChooseGroupMembers {
        group: String,
        members: Vec<GroupChoice>,
    },
    /// The target is installed already. Reinstall it (`ResolveInput::reinstall`), or drop it.
    AlreadyInstalled {
        target: PackageRef,
        installed_version: String,
        repo_version: String,
        /// The installed version is not the repository's and no update is pending: installing would downgrade it.
        differs_without_update: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub package: PackageRef,
    pub version: String,
    pub description: String,
    /// The names it provides, without versions.
    pub provides: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupChoice {
    pub package: PackageRef,
    pub version: String,
    /// `Some` when installed: such members are not selected by default.
    pub installed_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocker {
    /// No target and no group was given.
    NothingToInstall,
    /// pacman does not know these names.
    NotFound(Vec<String>),
    UnknownRepo(String),
    UnknownGroup(String),
    /// Nothing in the repositories provides `dependency` (for example the only provider is too old).
    NothingProvides {
        dependency: String,
        required_by: String,
    },
    /// The requested package does not come back under its own name: it is now provided by `by`.
    ReplacedBy {
        requested: PackageRef,
        by: Vec<PackageRef>,
    },
    /// The requested package is not in the list and nothing in it explains why.
    MissingFromList {
        requested: PackageRef,
    },
    /// pacman asks about a name that is answered already (`java-runtime=17` and `=21`). The request holds one
    /// answer per name, so the helper could not be told both (threat model 42 a).
    TwoVersionsNeeded {
        dependency: String,
    },
    /// pacman's check said something Tidewise does not know: pacman's lines, for Technical details.
    UnrecognisedOutput {
        details: String,
    },
    /// The list holds an older version of an installed package (no downgrades, decision 0011).
    Downgrade {
        package: String,
        installed: String,
        new: String,
    },
    /// `pacman.conf` moves the database: what `pacman-conf DBPath` printed.
    DatabaseMoved {
        path: String,
    },
}

/// The exact list for the confirm screen, and what to send to the helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallPlan {
    /// `Allowed`: install against the current lists. `MustUpdateSystem`: "Update system and install".
    pub decision: InstallDecision,
    /// What the helper's `targets` hold: the chosen packages, group members expanded.
    pub targets: Vec<PackageRef>,
    /// The user's answers to pacman's questions.
    pub providers: Vec<ProviderAnswer>,
    /// Whether pacman was asked its questions. `false`: it could not be here, and only the helper will ask.
    pub asked: bool,
    /// The lines of the dry run, in pacman's order: the list the helper compares.
    pub items: Vec<PlanItem>,
    /// Bytes to download (the sum of `PlanItem::download_size`).
    pub download_total: u64,
    /// Bytes on disk once installed (the sum of `PlanItem::installed_size`).
    pub installed_total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanItem {
    pub package: PackageRef,
    pub version: String,
    pub role: Role,
    /// `Some` when another version is installed now.
    pub installed_version: Option<String>,
    pub download_size: u64,
    pub installed_size: u64,
    /// pacman's own words for `installed_size` (`-Si`, like `6.94 MiB`); empty if `-Si` had no record.
    pub installed_size_text: String,
    /// Bytes the version installed now takes (`-Qi`); `None` when the package is not installed.
    pub current_size: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The user chose it (or kept it from a group).
    Target,
    /// A package the user picked when pacman asked.
    Provider,
    /// Pulled in because something needs it.
    Dependency,
    /// An update that comes with "Update system and install".
    Update,
}

/// What the resolver needs to know about pacman. The real one runs pacman with `--dbpath`; tests use a fake.
pub(crate) trait Facts {
    /// `pacman -S --print` (`-Su` when `update`) of these targets (`repo/name` or a plain name).
    fn dry_run(&self, update: bool, targets: &[String]) -> Result<DryRun, PacmanError>;
    fn details(&self, refs: &[PackageRef]) -> Result<DetailsLookup, PacmanError>;
    /// pacman's own check of an install of these `repo/name`s (`-Sw` with no answers).
    fn ask(&self, targets: &[String]) -> Result<Asked, PacmanError>;
    /// `Some(path)` when `pacman.conf` puts the database somewhere else than `/var/lib/pacman`.
    fn moved_database(&self) -> Result<Option<String>, PacmanError>;
    /// `vercmp`: is `installed` newer than `new`?
    fn installed_is_newer(&self, installed: &str, new: &str) -> Result<bool, PacmanError>;
    /// `None` when pacman does not know the group.
    fn group_members(&self, group: &str) -> Result<Option<Vec<GroupMember>>, PacmanError>;
    fn installed(&self) -> Result<Vec<InstalledPackage>, PacmanError>;
    fn pending_updates(&self) -> Result<Vec<PendingUpdate>, PacmanError>;
}

#[derive(Clone)]
pub(crate) enum DryRun {
    Listed(Vec<PrintedPackage>),
    Failed(PrintFailure),
}

/// Most provider answers the helper accepts in one request (`MAX_PROVIDERS` in `helper-protocol`).
const MAX_PROVIDERS: usize = 100;

/// One resolve call against `facts`.
pub(crate) fn resolve_with(
    input: &ResolveInput,
    facts: &dyn Facts,
) -> Result<Resolution, PacmanError> {
    check_input(input)?;
    if input.targets.is_empty() && input.groups.is_empty() {
        return Ok(Resolution::Blocked(vec![Blocker::NothingToInstall]));
    }
    Engine::new(facts, input.dbpath.clone()).run(input)
}

/// Refuses names that could not come from pacman, before anything runs.
fn check_input(input: &ResolveInput) -> Result<(), PacmanError> {
    let bad = |reason| Err(PacmanError::BadPackageRef { reason });
    let refs = input
        .targets
        .iter()
        .chain(&input.reinstall)
        .chain(input.group_answers.iter().flat_map(|a| &a.members))
        .chain(input.provider_answers.iter().map(|a| &a.chosen));
    for item in refs {
        if !is_valid_repo_name(&item.repo) {
            return bad("the repository name is not valid");
        }
        if !is_valid_package_name(&item.name) {
            return bad("the package name is not valid");
        }
    }
    let names = input
        .groups
        .iter()
        .chain(input.group_answers.iter().map(|a| &a.group))
        .chain(input.provider_answers.iter().map(|a| &a.dependency));
    for name in names {
        if !is_valid_package_name(name) {
            return bad("a group or dependency name is not valid");
        }
    }
    if let Some(path) = &input.dbpath {
        let text = path.to_str().ok_or(PacmanError::BadDbPath {
            reason: "it is not plain text",
        })?;
        if !text.starts_with('/') || text.chars().any(char::is_control) {
            return Err(PacmanError::BadDbPath {
                reason: "it is not an absolute path",
            });
        }
    }
    Ok(())
}

/// What one call remembers so that no dry run, details lookup or search is asked twice. Dropped at the end of the
/// call ("per round"). The key of a dry run holds everything that decides its answer: the package-list folder, the
/// update flag and the full target list in order (targets, group members and answers included).
struct Engine<'a> {
    facts: &'a dyn Facts,
    dbpath: Option<PathBuf>,
    runs: HashMap<RunKey, DryRun>,
    details: HashMap<PackageRef, PackageDetails>,
    unknown: HashSet<PackageRef>,
}

#[derive(PartialEq, Eq, Hash)]
struct RunKey {
    dbpath: Option<PathBuf>,
    update: bool,
    targets: Vec<String>,
}

fn spec(item: &PackageRef) -> String {
    format!("{}/{}", item.repo, item.name)
}

fn blockers_of(failure: PrintFailure) -> Vec<Blocker> {
    match failure {
        PrintFailure::NotFound(names) => vec![Blocker::NotFound(names)],
        PrintFailure::UnknownRepo(repo) => vec![Blocker::UnknownRepo(repo)],
        PrintFailure::Unsatisfiable(list) => list
            .into_iter()
            .map(|item| Blocker::NothingProvides {
                dependency: item.dependency,
                required_by: item.required_by,
            })
            .collect(),
    }
}

impl<'a> Engine<'a> {
    fn new(facts: &'a dyn Facts, dbpath: Option<PathBuf>) -> Self {
        Self {
            facts,
            dbpath,
            runs: HashMap::new(),
            details: HashMap::new(),
            unknown: HashSet::new(),
        }
    }

    fn dry_run(&mut self, update: bool, targets: &[String]) -> Result<DryRun, PacmanError> {
        let key = RunKey {
            dbpath: self.dbpath.clone(),
            update,
            targets: targets.to_vec(),
        };
        if let Some(known) = self.runs.get(&key) {
            return Ok(known.clone());
        }
        let result = self.facts.dry_run(update, targets)?;
        self.runs.insert(key, result.clone());
        Ok(result)
    }

    /// Looks up the packages not known yet, in one call.
    fn load_details(&mut self, refs: &[PackageRef]) -> Result<(), PacmanError> {
        let mut missing: Vec<PackageRef> = Vec::new();
        for item in refs {
            if !self.details.contains_key(item)
                && !self.unknown.contains(item)
                && !missing.contains(item)
            {
                missing.push(item.clone());
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        let lookup = self.facts.details(&missing)?;
        for details in lookup.found {
            let item = PackageRef {
                repo: details.repo.clone(),
                name: details.name.clone(),
            };
            self.details.insert(item, details);
        }
        self.unknown.extend(lookup.not_found);
        Ok(())
    }

    fn details_of(&self, item: &PackageRef) -> Option<&PackageDetails> {
        self.details.get(item)
    }

    fn needs(&self, questions: Vec<Question>, round: u32) -> Result<Resolution, PacmanError> {
        if round >= MAX_ROUNDS {
            return Err(PacmanError::TooManyRounds { limit: MAX_ROUNDS });
        }
        Ok(Resolution::NeedsAnswers(questions))
    }

    fn run(&mut self, input: &ResolveInput) -> Result<Resolution, PacmanError> {
        if let Some(path) = self.facts.moved_database()? {
            return Ok(Resolution::Blocked(vec![Blocker::DatabaseMoved { path }]));
        }
        let installed: HashMap<String, InstalledPackage> = self
            .facts
            .installed()?
            .into_iter()
            .map(|package| (package.name.clone(), package))
            .collect();
        let pending = self.facts.pending_updates()?;
        let decision = install_decision(&pending);
        let update = matches!(decision, InstallDecision::MustUpdateSystem { .. });
        let updating: HashSet<&str> = pending
            .iter()
            .filter(|item| !item.ignored)
            .map(|item| item.name.as_str())
            .collect();

        // Groups and installed targets come first: the providers depend on which packages are wanted.
        let mut open = Vec::new();
        let mut requested: Vec<PackageRef> = Vec::new();
        for item in &input.targets {
            if !requested.contains(item) {
                requested.push(item.clone());
            }
        }
        for group in &input.groups {
            if let Some(answer) = input.group_answers.iter().find(|a| a.group == *group) {
                for member in &answer.members {
                    if !requested.contains(member) {
                        requested.push(member.clone());
                    }
                }
                continue;
            }
            match self.group_question(update, group, &installed)? {
                Ok(question) => open.push(question),
                Err(blocked) => return Ok(blocked),
            }
        }
        for item in &input.targets {
            let Some(current) = installed.get(&item.name) else {
                continue;
            };
            if input.reinstall.contains(item) || updating.contains(item.name.as_str()) {
                continue;
            }
            self.load_details(std::slice::from_ref(item))?;
            if let Some(details) = self.details_of(item) {
                open.push(Question::AlreadyInstalled {
                    target: item.clone(),
                    installed_version: current.version.clone(),
                    repo_version: details.version.clone(),
                    differs_without_update: current.version != details.version,
                });
            }
        }
        if !open.is_empty() {
            return self.needs(open, input.round);
        }

        // The answers, as further names. An installed package or a target is never named a second time: pacman would
        // list it again, and the helper refuses a package chosen twice.
        // Nor twice: one package picked for two names covers both.
        let mut providers: Vec<ProviderAnswer> = Vec::new();
        for answer in &input.provider_answers {
            if !installed.contains_key(&answer.chosen.name)
                && !requested.contains(&answer.chosen)
                && !providers.iter().any(|other| other.chosen == answer.chosen)
            {
                providers.push(answer.clone());
            }
        }
        if providers.len() > MAX_PROVIDERS {
            return Err(PacmanError::Inconsistent {
                reason: "more provider choices than the helper accepts",
            });
        }
        let mut names: Vec<String> = requested.iter().map(spec).collect();
        for answer in &providers {
            let name = spec(&answer.chosen);
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let list = match self.dry_run(update, &names)? {
            DryRun::Listed(list) => list,
            DryRun::Failed(failure) => return Ok(Resolution::Blocked(blockers_of(failure))),
        };
        let mut asked_for = requested.clone();
        asked_for.extend(providers.iter().map(|a| a.chosen.clone()));
        let listed: Vec<PackageRef> = list.iter().map(printed_ref).collect();
        self.load_details(&listed)?;
        if let Some(blocked) = self.requested_missing(&asked_for, &listed) {
            return Ok(blocked);
        }

        // Only a plain install is checked: with updates waiting nothing is installed (the app offers the update).
        let asked = if update {
            Asked::NotAsked
        } else {
            self.facts.ask(&names)?
        };
        let was_asked = asked != Asked::NotAsked;
        if let Asked::Answered { verdict, said } = asked {
            match verdict {
                CheckVerdict::Questions(open) => {
                    return self.pacmans_questions(open, &listed, &providers, input.round, said);
                }
                CheckVerdict::Clear(packages) => same_list(
                    &packages,
                    list.iter()
                        .map(|p| (p.repo.as_str(), p.name.as_str(), p.version.as_str())),
                )?,
                CheckVerdict::Unrecognised(line) => {
                    return Ok(blocked_by(unrecognised(&line, &said)));
                }
                CheckVerdict::Cut | CheckVerdict::Unfinished => return Err(unfinished()),
            }
        }
        let versions = list.iter().map(|item| {
            let have = installed.get(&item.name).map(|p| p.version.as_str());
            (item.name.as_str(), have, item.version.as_str())
        });
        if let Some(blocker) = first_downgrade(versions, |have, new| {
            self.facts.installed_is_newer(have, new)
        })? {
            return Ok(Resolution::Blocked(vec![blocker]));
        }
        let mut plan = self.plan(
            decision, &requested, providers, &list, &installed, &updating,
        );
        plan.asked = was_asked;
        Ok(Resolution::Ready(plan))
    }

    /// pacman's questions as the app shows them, in pacman's order. Pacman asked every one of them at once, each
    /// later one under its own default for the earlier ones: the app shows them one at a time.
    fn pacmans_questions(
        &mut self,
        open: Vec<ProviderQuestion>,
        listed: &[PackageRef],
        answered: &[ProviderAnswer],
        round: u32,
        said: String,
    ) -> Result<Resolution, PacmanError> {
        let mut questions = Vec::new();
        let mut names: Vec<String> = Vec::new();
        for question in open {
            let Some(name) = name_of(&question.dependency) else {
                return Ok(blocked_by(unrecognised(&question.dependency, &said)));
            };
            if answered.iter().any(|a| a.dependency == name) {
                return Ok(Resolution::Blocked(vec![Blocker::TwoVersionsNeeded {
                    dependency: name,
                }]));
            }
            // The request holds one answer per name: a second question about it waits. pacman is asked again with
            // the first answer, and either has no question left or asks about an answered name (blocked, above).
            if names.contains(&name) {
                continue;
            }
            names.push(name.clone());
            self.load_details(&question.candidates)?;
            let candidates = question
                .candidates
                .iter()
                .map(|package| {
                    let details = self.details_of(package);
                    Candidate {
                        package: package.clone(),
                        version: details.map(|d| d.version.clone()).unwrap_or_default(),
                        description: details.map(|d| d.description.clone()).unwrap_or_default(),
                        provides: details
                            .map(|d| d.provides.iter().map(|p| p.name.clone()).collect())
                            .unwrap_or_default(),
                    }
                })
                .collect();
            let needed_by = listed
                .iter()
                .find(|item| {
                    self.details_of(item)
                        .is_some_and(|d| d.depends_on.iter().any(|need| need.name == name))
                })
                .map(|item| item.name.clone());
            questions.push(Question::ChooseProvider {
                dependency: question.dependency,
                name,
                needed_by,
                candidates,
                default: 0,
            });
        }
        self.needs(questions, round)
    }

    /// The question for a group, or the reason it cannot be asked.
    fn group_question(
        &mut self,
        update: bool,
        group: &str,
        installed: &HashMap<String, InstalledPackage>,
    ) -> Result<Result<Question, Resolution>, PacmanError> {
        let Some(members) = self.facts.group_members(group)? else {
            return Ok(Err(Resolution::Blocked(vec![Blocker::UnknownGroup(
                group.to_string(),
            )])));
        };
        // `-Sg` gives names only; the repository and version come from a dry run of the names.
        let names: Vec<String> = members.iter().map(|m| m.name.clone()).collect();
        let list = match self.dry_run(update, &names)? {
            DryRun::Listed(list) => list,
            DryRun::Failed(failure) => {
                return Ok(Err(Resolution::Blocked(blockers_of(failure))));
            }
        };
        let choices = members
            .iter()
            .filter_map(|member| {
                let printed = list.iter().find(|p| p.name == member.name)?;
                Some(GroupChoice {
                    package: printed_ref(printed),
                    version: printed.version.clone(),
                    installed_version: installed.get(&member.name).map(|p| p.version.clone()),
                })
            })
            .collect();
        Ok(Ok(Question::ChooseGroupMembers {
            group: group.to_string(),
            members: choices,
        }))
    }

    /// A requested package that is not in the list under its own name is never silently dropped.
    fn requested_missing(&self, asked: &[PackageRef], listed: &[PackageRef]) -> Option<Resolution> {
        let mut blockers = Vec::new();
        for item in asked.iter().filter(|item| !listed.contains(item)) {
            let by: Vec<PackageRef> = listed
                .iter()
                .filter(|other| !asked.contains(other))
                .filter(|other| {
                    self.details_of(other).is_some_and(|d| {
                        d.provides
                            .iter()
                            .chain(&d.replaces)
                            .any(|p| p.name == item.name)
                    })
                })
                .cloned()
                .collect();
            blockers.push(if by.is_empty() {
                Blocker::MissingFromList {
                    requested: item.clone(),
                }
            } else {
                Blocker::ReplacedBy {
                    requested: item.clone(),
                    by,
                }
            });
        }
        (!blockers.is_empty()).then_some(Resolution::Blocked(blockers))
    }

    fn plan(
        &self,
        decision: InstallDecision,
        requested: &[PackageRef],
        providers: Vec<ProviderAnswer>,
        list: &[PrintedPackage],
        installed: &HashMap<String, InstalledPackage>,
        updating: &HashSet<&str>,
    ) -> InstallPlan {
        let mut items = Vec::new();
        for printed in list {
            let package = printed_ref(printed);
            let role = if requested.contains(&package) {
                Role::Target
            } else if providers.iter().any(|a| a.chosen == package) {
                Role::Provider
            } else if updating.contains(printed.name.as_str()) {
                Role::Update
            } else {
                Role::Dependency
            };
            let current = installed.get(&printed.name);
            let details = self.details_of(&package);
            items.push(PlanItem {
                installed_version: current.map(|p| p.version.clone()),
                download_size: printed.download_size,
                installed_size: details.map_or(0, |d| d.installed_size),
                installed_size_text: details
                    .map(|d| d.installed_size_text.clone())
                    .unwrap_or_default(),
                current_size: current.map(|p| p.installed_size),
                version: printed.version.clone(),
                package,
                role,
            });
        }
        InstallPlan {
            decision,
            targets: requested.to_vec(),
            providers,
            asked: false,
            download_total: items.iter().map(|i| i.download_size).sum(),
            installed_total: items.iter().map(|i| i.installed_size).sum(),
            items,
        }
    }
}

/// The name pacman's words ask about (`java-runtime>=21` -> `java-runtime`), if it is a plain name.
fn name_of(dependency: &str) -> Option<String> {
    let name = dependency.split(['<', '>', '=']).next().unwrap_or_default();
    is_valid_package_name(name).then(|| name.to_string())
}

/// pacman's check must list exactly what the dry run listed, or the review would show another list.
pub(crate) fn same_list<'a>(
    checked: &Listed,
    wanted: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
) -> Result<(), PacmanError> {
    if checked.holds_exactly(wanted) {
        Ok(())
    } else {
        // The lists or the installed packages can change between the two reads: worth another try.
        Err(PacmanError::Check {
            reason: "its list differs from the dry run's; something may have changed meanwhile",
        })
    }
}

/// pacman's check did not run to its end. An error of the check, so nothing older is shown in its place.
pub(crate) fn unfinished() -> PacmanError {
    PacmanError::Check {
        reason: "pacman did not finish",
    }
}

/// The first package of a list that would go back to an older version, if any. `listed` is
/// `(name, installed version, listed version)`; `newer` asks `vercmp`.
pub(crate) fn first_downgrade<'a>(
    listed: impl IntoIterator<Item = (&'a str, Option<&'a str>, &'a str)>,
    newer: impl Fn(&str, &str) -> Result<bool, PacmanError>,
) -> Result<Option<Blocker>, PacmanError> {
    for (name, installed, new) in listed {
        let have = match version_change(installed, new) {
            VersionChange::None => continue,
            VersionChange::Unreadable => {
                return Err(PacmanError::Inconsistent {
                    reason: "a package version has characters Tidewise does not accept",
                });
            }
            VersionChange::Compare { installed } => installed,
        };
        if newer(have, new)? {
            return Ok(Some(Blocker::Downgrade {
                package: name.to_string(),
                installed: have.to_string(),
                new: new.to_string(),
            }));
        }
    }
    Ok(None)
}

pub(crate) fn unrecognised(line: &str, said: &str) -> Blocker {
    // The line that stopped it comes first.
    Blocker::UnrecognisedOutput {
        details: format!("{line}\n{said}"),
    }
}

fn blocked_by(blocker: Blocker) -> Resolution {
    Resolution::Blocked(vec![blocker])
}

fn printed_ref(printed: &PrintedPackage) -> PackageRef {
    PackageRef {
        repo: printed.repo.clone(),
        name: printed.name.clone(),
    }
}

#[cfg(test)]
mod tests;
