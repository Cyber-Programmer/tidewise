//! Tests of the resolver engine. `World` is a small pretend repository that answers like pacman does where it
//! matters here: a dry run takes the first provider and lists dependencies first, an installed package satisfies a
//! dependency by itself, and a target pacman does not know is "not found". Which provider questions pacman has is
//! not worked out here: each test says them (`asks`). What real pacman asks is pinned by the container tests
//! (`app_check.rs`); this file tests what the resolver does with the answer.

use std::cell::RefCell;

use super::*;
use crate::{
    Comparison, Dependency, InstallReason, PackageDetails, VersionRule, parse_print, parse_si,
};

// ---- the pretend repository -----------------------------------------------------------------------------------

#[derive(Clone)]
struct Pkg {
    repo: &'static str,
    name: String,
    version: String,
    provides: Vec<String>,
    depends: Vec<String>,
    groups: Vec<String>,
}

#[derive(Default)]
struct World {
    pkgs: Vec<Pkg>,
    /// (name, version, provides)
    installed: Vec<(String, String, Vec<String>)>,
    /// (name, ignored)
    pending: Vec<(String, bool)>,
    /// Every dry run asked: (update, targets).
    runs: RefCell<Vec<(bool, Vec<String>)>>,
    /// pacman's questions: (words, candidates). One is open while no candidate is among the names.
    asks: Vec<(&'static str, Vec<&'static str>)>,
    /// What the check says instead of its normal answer.
    verdict: Option<CheckVerdict>,
    /// The check cannot be made in this session.
    cannot_ask: bool,
    moved: Option<&'static str>,
    /// Every check asked: its names.
    checks: RefCell<Vec<Vec<String>>>,
}

impl World {
    fn add(&mut self, name: &str, provides: &[&str], depends: &[&str]) -> &mut Self {
        self.pkgs.push(Pkg {
            repo: "test",
            name: name.to_string(),
            version: "1.0-1".to_string(),
            provides: provides.iter().map(|s| s.to_string()).collect(),
            depends: depends.iter().map(|s| s.to_string()).collect(),
            groups: Vec::new(),
        });
        self
    }

    fn group(&mut self, group: &str, members: &[&str]) -> &mut Self {
        for pkg in &mut self.pkgs {
            if members.contains(&pkg.name.as_str()) {
                pkg.groups.push(group.to_string());
            }
        }
        self
    }

    fn install(&mut self, name: &str, version: &str, provides: &[&str]) -> &mut Self {
        self.installed.push((
            name.to_string(),
            version.to_string(),
            provides.iter().map(|s| s.to_string()).collect(),
        ));
        self
    }

    fn pend(&mut self, name: &str, ignored: bool) -> &mut Self {
        self.pending.push((name.to_string(), ignored));
        self
    }

    /// The packages of the container tests (`tests/container/pkgs`), under shorter names.
    fn base() -> World {
        let mut w = World::default();
        w.add("hello", &[], &[])
            .add("lib", &[], &[])
            .add("app", &[], &["lib"])
            .add("prov-a", &["virt"], &[])
            .add("prov-b", &["virt"], &[])
            .add("needs-virt", &[], &["virt"])
            .add("vprov-1", &["vvirt=1"], &[])
            .add("vprov-2", &["vvirt=2"], &[])
            .add("vprov-3", &["vvirt=3"], &[])
            .add("needs-vvirt", &[], &["vvirt>=2"])
            .add("one-prov", &["single"], &[])
            .add("needs-one", &[], &["single"])
            .add("stale-prov", &["stale=1"], &[])
            .add("needs-stale", &[], &["stale>=2"])
            .add("chain-a", &["chain"], &["chain-b"])
            .add("chain-b", &["chain"], &[])
            .add("chain-c", &["chain"], &[])
            .add("needs-chain", &[], &["chain"])
            .add("zlib", &["libz.so=1"], &[])
            .add("needs-soname", &[], &["libz.so=1"]);
        w
    }

    fn asking(&mut self, words: &'static str, candidates: &[&'static str]) -> &mut Self {
        self.asks.push((words, candidates.to_vec()));
        self
    }

    fn satisfies(dependency: &str, name: &str, provides: &[String]) -> bool {
        let (dep_name, rule) = split_dependency(dependency);
        if dep_name == name && rule.is_none() {
            return true;
        }
        if dep_name == name {
            // A rule on a real name: not modelled, the packages here are all version 1.
            return true;
        }
        provides.iter().any(|provided| {
            let (provided_name, version) = provided
                .split_once('=')
                .map_or((provided.as_str(), None), |(n, v)| (n, Some(v)));
            if provided_name != dep_name {
                return false;
            }
            match (rule, version) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some((op, wanted)), Some(have)) => {
                    let (have, wanted): (u32, u32) =
                        (have.parse().unwrap(), wanted.parse().unwrap());
                    match op {
                        "=" => have == wanted,
                        ">=" => have >= wanted,
                        ">" => have > wanted,
                        "<=" => have <= wanted,
                        _ => have < wanted,
                    }
                }
            }
        })
    }

    fn find(&self, target: &str) -> Option<usize> {
        match target.split_once('/') {
            Some((repo, name)) => self
                .pkgs
                .iter()
                .position(|p| p.repo == repo && p.name == name),
            None => self
                .pkgs
                .iter()
                .position(|p| Self::satisfies(target, &p.name, &p.provides)),
        }
    }

    /// Adds `index` after its dependencies. All targets are in the transaction before any dependency is resolved
    /// (the container fixtures `print-b-vprov-*-with-hello` show it): a dependency that a target satisfies is
    /// satisfied, and that target is added first.
    fn add_to_list(
        &self,
        index: usize,
        list: &mut Vec<usize>,
        targets: &[usize],
        unsatisfied: &mut Vec<(String, String)>,
    ) {
        if list.contains(&index) {
            return;
        }
        let pkg = &self.pkgs[index];
        for dependency in &pkg.depends {
            let satisfied_by = |i: &usize| {
                Self::satisfies(dependency, &self.pkgs[*i].name, &self.pkgs[*i].provides)
            };
            if list.iter().any(satisfied_by) {
                continue;
            }
            let installed = self
                .installed
                .iter()
                .any(|(name, _, provides)| Self::satisfies(dependency, name, provides));
            if installed {
                continue;
            }
            if let Some(target) = targets
                .iter()
                .copied()
                .find(|i| *i != index && satisfied_by(i))
            {
                self.add_to_list(target, list, targets, unsatisfied);
                continue;
            }
            match self
                .pkgs
                .iter()
                .position(|p| Self::satisfies(dependency, &p.name, &p.provides))
            {
                Some(provider) => self.add_to_list(provider, list, targets, unsatisfied),
                None => unsatisfied.push((dependency.clone(), pkg.name.clone())),
            }
        }
        list.push(index);
    }
}

fn split_dependency(dependency: &str) -> (&str, Option<(&str, &str)>) {
    match dependency.find(['<', '>', '=']) {
        None => (dependency, None),
        Some(at) => {
            let (name, rule) = dependency.split_at(at);
            let version_at = rule.find(|c: char| !"<>=".contains(c)).unwrap();
            let (op, version) = rule.split_at(version_at);
            (name, Some((op, version)))
        }
    }
}

fn to_dependency(text: &str) -> Dependency {
    let (name, rule) = split_dependency(text);
    Dependency {
        name: name.to_string(),
        rule: rule.map(|(op, version)| VersionRule {
            comparison: match op {
                "=" => Comparison::Equal,
                ">=" => Comparison::GreaterOrEqual,
                ">" => Comparison::Greater,
                "<=" => Comparison::LessOrEqual,
                _ => Comparison::Less,
            },
            version: version.to_string(),
        }),
    }
}

impl Facts for World {
    fn dry_run(&self, update: bool, targets: &[String]) -> Result<DryRun, PacmanError> {
        self.runs.borrow_mut().push((update, targets.to_vec()));
        let mut list = Vec::new();
        let mut unsatisfied = Vec::new();
        let mut not_found = Vec::new();
        let mut wanted: Vec<String> = Vec::new();
        if update {
            wanted.extend(
                self.pending
                    .iter()
                    .filter(|(_, ignored)| !ignored)
                    .map(|(name, _)| name.clone()),
            );
        }
        wanted.extend(targets.iter().cloned());
        let mut indexes = Vec::new();
        for target in &wanted {
            match self.find(target) {
                Some(index) => indexes.push(index),
                None => not_found.push(target.rsplit('/').next().unwrap().to_string()),
            }
        }
        for &index in &indexes {
            self.add_to_list(index, &mut list, &indexes, &mut unsatisfied);
        }
        if !not_found.is_empty() {
            return Ok(DryRun::Failed(PrintFailure::NotFound(not_found)));
        }
        if !unsatisfied.is_empty() {
            return Ok(DryRun::Failed(PrintFailure::Unsatisfiable(
                unsatisfied
                    .into_iter()
                    .map(|(dependency, required_by)| crate::UnsatisfiedDependency {
                        dependency,
                        required_by,
                    })
                    .collect(),
            )));
        }
        Ok(DryRun::Listed(
            list.into_iter()
                .map(|i| PrintedPackage {
                    repo: self.pkgs[i].repo.to_string(),
                    name: self.pkgs[i].name.clone(),
                    version: if self.pending.iter().any(|(n, _)| *n == self.pkgs[i].name) {
                        "9-1".to_string()
                    } else {
                        self.pkgs[i].version.clone()
                    },
                    download_size: 1000,
                })
                .collect(),
        ))
    }

    fn details(&self, refs: &[PackageRef]) -> Result<DetailsLookup, PacmanError> {
        let mut found = Vec::new();
        let mut not_found = Vec::new();
        for item in refs {
            match self
                .pkgs
                .iter()
                .find(|p| p.repo == item.repo && p.name == item.name)
            {
                Some(p) => found.push(PackageDetails {
                    repo: p.repo.to_string(),
                    name: p.name.clone(),
                    version: p.version.clone(),
                    description: format!("{} for tests", p.name),
                    url: String::new(),
                    licenses: Vec::new(),
                    groups: p.groups.clone(),
                    provides: p.provides.iter().map(|t| to_dependency(t)).collect(),
                    depends_on: p.depends.iter().map(|t| to_dependency(t)).collect(),
                    optional_deps: Vec::new(),
                    conflicts_with: Vec::new(),
                    replaces: Vec::new(),
                    download_size: 1000,
                    download_size_text: "1000 B".to_string(),
                    installed_size: 2000,
                    installed_size_text: "2000 B".to_string(),
                }),
                None => not_found.push(item.clone()),
            }
        }
        Ok(DetailsLookup { found, not_found })
    }

    fn ask(&self, targets: &[String]) -> Result<Asked, PacmanError> {
        self.checks.borrow_mut().push(targets.to_vec());
        if self.cannot_ask {
            return Ok(Asked::NotAsked);
        }
        let said = "what pacman printed".to_string();
        if let Some(verdict) = &self.verdict {
            return Ok(Asked::Answered {
                verdict: verdict.clone(),
                said,
            });
        }
        let open: Vec<ProviderQuestion> = self
            .asks
            .iter()
            .filter(|(_, candidates)| {
                !candidates
                    .iter()
                    .any(|c| targets.contains(&format!("test/{c}")))
            })
            .map(|(words, candidates)| ProviderQuestion {
                dependency: words.to_string(),
                candidates: candidates.iter().map(|c| pr(c)).collect(),
            })
            .collect();
        let verdict = if open.is_empty() {
            let DryRun::Listed(list) = self.dry_run(false, targets)? else {
                return Ok(Asked::NotAsked);
            };
            // That was the fake's own look, not one of the resolver's runs.
            self.runs.borrow_mut().pop();
            CheckVerdict::Clear(Listed::Words(
                list.iter()
                    .map(|p| format!("{}-{}", p.name, p.version))
                    .collect(),
            ))
        } else {
            CheckVerdict::Questions(open)
        };
        Ok(Asked::Answered { verdict, said })
    }

    fn moved_database(&self) -> Result<Option<String>, PacmanError> {
        Ok(self.moved.map(str::to_string))
    }

    fn installed_is_newer(&self, installed: &str, new: &str) -> Result<bool, PacmanError> {
        // The versions here are single numbers with a release: compared as text of the same length.
        Ok(installed > new)
    }

    fn group_members(&self, group: &str) -> Result<Option<Vec<GroupMember>>, PacmanError> {
        let members: Vec<GroupMember> = self
            .pkgs
            .iter()
            .filter(|p| p.groups.iter().any(|g| g == group))
            .map(|p| GroupMember {
                group: group.to_string(),
                name: p.name.clone(),
            })
            .collect();
        Ok((!members.is_empty()).then_some(members))
    }

    fn installed(&self) -> Result<Vec<InstalledPackage>, PacmanError> {
        Ok(self
            .installed
            .iter()
            .map(|(name, version, _)| InstalledPackage {
                name: name.clone(),
                version: version.clone(),
                description: String::new(),
                installed_size: 500,
                reason: InstallReason::Explicit,
                required_by: Vec::new(),
            })
            .collect())
    }

    fn pending_updates(&self) -> Result<Vec<PendingUpdate>, PacmanError> {
        Ok(self
            .pending
            .iter()
            .map(|(name, ignored)| PendingUpdate {
                name: name.clone(),
                installed_version: "1.0-1".to_string(),
                new_version: "9-1".to_string(),
                ignored: *ignored,
            })
            .collect())
    }
}

// ---- helpers --------------------------------------------------------------------------------------------------

fn pr(name: &str) -> PackageRef {
    PackageRef {
        repo: "test".to_string(),
        name: name.to_string(),
    }
}

fn want(names: &[&str]) -> ResolveInput {
    ResolveInput {
        targets: names.iter().map(|n| pr(n)).collect(),
        ..ResolveInput::default()
    }
}

fn answer(dependency: &str, chosen: &str) -> ProviderAnswer {
    ProviderAnswer {
        dependency: dependency.to_string(),
        chosen: pr(chosen),
    }
}

fn plan(resolution: Result<Resolution, PacmanError>) -> InstallPlan {
    match resolution {
        Ok(Resolution::Ready(plan)) => plan,
        other => panic!("expected Ready, got {other:?}"),
    }
}

fn questions(resolution: Result<Resolution, PacmanError>) -> Vec<Question> {
    match resolution {
        Ok(Resolution::NeedsAnswers(questions)) => questions,
        other => panic!("expected NeedsAnswers, got {other:?}"),
    }
}

fn blockers(resolution: Result<Resolution, PacmanError>) -> Vec<Blocker> {
    match resolution {
        Ok(Resolution::Blocked(blockers)) => blockers,
        other => panic!("expected Blocked, got {other:?}"),
    }
}

fn item_names(plan: &InstallPlan) -> Vec<(&str, Role)> {
    plan.items
        .iter()
        .map(|item| (item.package.name.as_str(), item.role))
        .collect()
}

/// The dependency and the candidates' names of the only question.
fn the_provider_question(questions: &[Question]) -> (&str, Vec<&str>, usize) {
    match questions {
        [
            Question::ChooseProvider {
                dependency,
                candidates,
                default,
                ..
            },
        ] => (
            dependency.as_str(),
            candidates.iter().map(|c| c.package.name.as_str()).collect(),
            *default,
        ),
        other => panic!("expected one provider question, got {other:?}"),
    }
}

// ---- plain installs -------------------------------------------------------------------------------------------

#[test]
fn a_plain_package_is_ready_with_its_sizes() {
    let world = World::base();
    let plan = plan(resolve_with(&want(&["hello"]), &world));
    assert_eq!(item_names(&plan), [("hello", Role::Target)]);
    assert_eq!(plan.decision, InstallDecision::Allowed { ignored: 0 });
    assert_eq!(plan.targets, [pr("hello")]);
    assert!(plan.providers.is_empty());
    assert_eq!((plan.download_total, plan.installed_total), (1000, 2000));
}

#[test]
fn a_dependency_comes_first_and_is_marked_as_one() {
    let world = World::base();
    let plan = plan(resolve_with(&want(&["app"]), &world));
    assert_eq!(
        item_names(&plan),
        [("lib", Role::Dependency), ("app", Role::Target)]
    );
    assert_eq!((plan.download_total, plan.installed_total), (2000, 4000));
}

#[test]
fn nothing_to_install_is_blocked() {
    let world = World::base();
    assert_eq!(
        blockers(resolve_with(&ResolveInput::default(), &world)),
        [Blocker::NothingToInstall]
    );
}

#[test]
fn a_name_that_is_not_valid_is_refused_before_pacman_runs() {
    let world = World::base();
    let mut input = want(&["hello"]);
    input.targets[0].name = "--force".to_string();
    assert!(matches!(
        resolve_with(&input, &world),
        Err(PacmanError::BadPackageRef { .. })
    ));
    assert!(world.runs.borrow().is_empty());
}

#[test]
fn an_unknown_package_is_not_found() {
    let world = World::base();
    assert_eq!(
        blockers(resolve_with(&want(&["nosuch"]), &world)),
        [Blocker::NotFound(vec!["nosuch".to_string()])]
    );
}

// ---- stale lists: "Update system and install" -----------------------------------------------------------------

#[test]
fn pending_updates_turn_the_install_into_update_and_install() {
    let mut world = World::base();
    world.install("lib", "0.5-1", &[]).pend("lib", false);
    let plan = plan(resolve_with(&want(&["hello"]), &world));
    assert_eq!(
        plan.decision,
        InstallDecision::MustUpdateSystem {
            count: 1,
            ignored: 0
        }
    );
    assert_eq!(
        item_names(&plan),
        [("lib", Role::Update), ("hello", Role::Target)]
    );
    assert!(world.runs.borrow().iter().all(|(update, _)| *update));
}

#[test]
fn updates_held_back_by_ignorepkg_do_not_block_and_no_dry_run_updates() {
    let mut world = World::base();
    world.install("lib", "0.5-1", &[]).pend("lib", true);
    let plan = plan(resolve_with(&want(&["hello"]), &world));
    assert_eq!(plan.decision, InstallDecision::Allowed { ignored: 1 });
    assert!(world.runs.borrow().iter().all(|(update, _)| !*update));
}

#[test]
fn an_installed_package_that_is_being_updated_is_not_a_provider_choice() {
    // `bash`-like: installed, provides what the target needs, and has an update in the list.
    let mut world = World::base();
    world
        .add("bash-like", &["virt"], &[])
        .install("bash-like", "0.5-1", &["virt"])
        .pend("bash-like", false);
    let plan = plan(resolve_with(&want(&["needs-virt"]), &world));
    assert!(plan.providers.is_empty());
    assert!(
        item_names(&plan).contains(&("bash-like", Role::Update)),
        "{:?}",
        item_names(&plan)
    );
}

// ---- providers: pacman's own questions ------------------------------------------------------------------------

/// Y-02: several packages provide `virt`, but pacman has no question (it takes one it needs anyway). Neither does
/// Tidewise, and no provider is named.
#[test]
fn nothing_is_asked_when_pacman_has_no_question() {
    let world = World::base();
    let plan = plan(resolve_with(&want(&["needs-virt"]), &world));
    assert!(plan.providers.is_empty());
    assert!(plan.asked);
    assert_eq!(
        item_names(&plan),
        [("prov-a", Role::Dependency), ("needs-virt", Role::Target)]
    );
    assert_eq!(
        *world.checks.borrow(),
        [vec!["test/needs-virt".to_string()]]
    );
}

#[test]
fn pacmans_question_has_its_candidates_in_its_order_with_the_first_as_the_default() {
    let mut world = World::base();
    // pacman's order is not the alphabet: it is shown as it is.
    world.asking("virt", &["prov-b", "prov-a"]);
    let found = questions(resolve_with(&want(&["needs-virt"]), &world));
    let [
        Question::ChooseProvider {
            dependency,
            name,
            needed_by,
            candidates,
            default,
        },
    ] = found.as_slice()
    else {
        panic!("{found:?}");
    };
    assert_eq!(
        (dependency.as_str(), name.as_str(), *default),
        ("virt", "virt", 0)
    );
    assert_eq!(needed_by.as_deref(), Some("needs-virt"));
    assert_eq!(
        candidates
            .iter()
            .map(|c| (
                c.package.name.as_str(),
                c.description.as_str(),
                c.provides.clone()
            ))
            .collect::<Vec<_>>(),
        [
            ("prov-b", "prov-b for tests", vec!["virt".to_string()]),
            ("prov-a", "prov-a for tests", vec!["virt".to_string()]),
        ]
    );
}

#[test]
fn an_answered_provider_is_named_after_the_targets_in_the_dry_run_and_the_check() {
    let mut world = World::base();
    world.asking("virt", &["prov-a", "prov-b"]);
    let mut input = want(&["needs-virt"]);
    input.provider_answers = vec![answer("virt", "prov-b")];
    let plan = plan(resolve_with(&input, &world));
    assert_eq!(
        item_names(&plan),
        [("prov-b", Role::Provider), ("needs-virt", Role::Target)]
    );
    assert_eq!(plan.providers, [answer("virt", "prov-b")]);
    let named = vec!["test/needs-virt".to_string(), "test/prov-b".to_string()];
    assert_eq!(*world.checks.borrow(), std::slice::from_ref(&named));
    assert!(world.runs.borrow().iter().any(|(_, names)| *names == named));
}

#[test]
fn every_question_of_one_run_is_given_in_pacmans_order() {
    let mut world = World::base();
    world
        .asking("virt", &["prov-a", "prov-b"])
        .asking("vvirt>=2", &["vprov-2", "vprov-3"]);
    let found = questions(resolve_with(&want(&["needs-virt", "needs-vvirt"]), &world));
    let words: Vec<(&str, &str)> = found
        .iter()
        .map(|q| match q {
            Question::ChooseProvider {
                dependency, name, ..
            } => (dependency.as_str(), name.as_str()),
            other => panic!("{other:?}"),
        })
        .collect();
    // The words are pacman's; the name the request carries has no version rule.
    assert_eq!(words, [("virt", "virt"), ("vvirt>=2", "vvirt")]);
}

/// U-03: where the old rules found no fit they named pacman's default unasked. pacman's question is the question.
#[test]
fn a_question_pacman_has_is_asked_whatever_else_provides_the_name() {
    let mut world = World::base();
    world
        .add("odd-target", &["virt=9"], &[])
        .asking("virt", &["prov-a", "prov-b"]);
    let found = questions(resolve_with(&want(&["needs-virt", "odd-target"]), &world));
    assert_eq!(
        the_provider_question(&found),
        ("virt", vec!["prov-a", "prov-b"], 0)
    );
}

#[test]
fn a_shared_library_question_is_asked_like_any_other() {
    let mut world = World::base();
    world
        .add("zlib-ng", &["libz.so=1"], &[])
        .asking("libz.so=1", &["zlib", "zlib-ng"]);
    let found = questions(resolve_with(&want(&["needs-soname"]), &world));
    let [
        Question::ChooseProvider {
            dependency, name, ..
        },
    ] = found.as_slice()
    else {
        panic!("{found:?}");
    };
    assert_eq!(
        (dependency.as_str(), name.as_str()),
        ("libz.so=1", "libz.so")
    );
}

/// The request holds one answer per name (threat model 42 a).
#[test]
fn a_second_question_about_an_answered_name_blocks_the_install() {
    let mut world = World::base();
    world
        .asking("virt=1", &["prov-a"])
        .asking("virt=2", &["prov-b"]);
    let mut input = want(&["needs-virt"]);
    input.provider_answers = vec![answer("virt", "prov-a")];
    assert_eq!(
        blockers(resolve_with(&input, &world)),
        [Blocker::TwoVersionsNeeded {
            dependency: "virt".to_string()
        }]
    );
}

/// Review R-01 of 6.20b: pacman can ask about one name twice in one run (`x>=2` and `x=1`, 64 and 32 bit sonames).
/// The request holds one answer per name, so only the first is asked; pacman is asked again with it.
#[test]
fn one_name_asked_twice_in_one_run_is_shown_once() {
    let mut world = World::base();
    world
        .asking("virt>=1", &["prov-a", "prov-b"])
        .asking("virt=2", &["vprov-2", "vprov-3"]);
    let found = questions(resolve_with(&want(&["needs-virt"]), &world));
    assert_eq!(
        the_provider_question(&found),
        ("virt>=1", vec!["prov-a", "prov-b"], 0)
    );
}

/// A package is named once, whatever it was picked for: the helper refuses a request that chooses one twice.
#[test]
fn one_package_picked_for_two_names_is_named_once() {
    let mut world = World::base();
    world.add("both", &["v1", "v2"], &[]);
    let mut input = want(&["hello"]);
    input.provider_answers = vec![answer("v1", "both"), answer("v2", "both")];
    assert_eq!(
        plan(resolve_with(&input, &world)).providers,
        [answer("v1", "both")]
    );
}

#[test]
fn an_answer_naming_an_installed_package_or_a_target_is_not_sent() {
    let mut world = World::base();
    world.install("prov-b", "1.0-1", &["virt"]);
    let mut input = want(&["needs-virt"]);
    input.provider_answers = vec![answer("virt", "prov-b")];
    assert_eq!(plan(resolve_with(&input, &world)).providers, []);

    let world = World::base();
    let mut input = want(&["needs-virt", "prov-a"]);
    input.provider_answers = vec![answer("virt", "prov-a")];
    assert_eq!(plan(resolve_with(&input, &world)).providers, []);
}

#[test]
fn nothing_providing_the_dependency_is_its_own_state() {
    let world = World::base();
    assert_eq!(
        blockers(resolve_with(&want(&["needs-stale"]), &world)),
        [Blocker::NothingProvides {
            dependency: "stale>=2".to_string(),
            required_by: "needs-stale".to_string(),
        }]
    );
}

// ---- what else the check can say ------------------------------------------------------------------------------

#[test]
fn a_line_tidewise_does_not_know_blocks_with_pacmans_words() {
    let mut world = World::base();
    world.verdict = Some(CheckVerdict::Unrecognised("something new".to_string()));
    let found = blockers(resolve_with(&want(&["hello"]), &world));
    assert!(
        matches!(found.as_slice(), [Blocker::UnrecognisedOutput { details }]
            if details.starts_with("something new\n") && details.contains("what pacman printed")),
        "{found:?}"
    );
}

#[test]
fn a_check_that_did_not_finish_is_an_error_of_the_check_and_never_ready() {
    for verdict in [CheckVerdict::Cut, CheckVerdict::Unfinished] {
        let mut world = World::base();
        world.verdict = Some(verdict);
        assert!(matches!(
            resolve_with(&want(&["hello"]), &world),
            Err(PacmanError::Check { .. })
        ));
    }
}

#[test]
fn a_check_that_lists_other_packages_than_the_dry_run_can_be_tried_again() {
    let mut world = World::base();
    world.verdict = Some(CheckVerdict::Clear(Listed::Words(vec![
        "other-1-1".to_string(),
    ])));
    // The lists or the installed packages changed in between: not a bug, and worth another try.
    assert!(matches!(
        resolve_with(&want(&["hello"]), &world),
        Err(PacmanError::Check { .. })
    ));
}

#[test]
fn where_pacman_cannot_be_asked_the_plan_says_so() {
    let mut world = World::base();
    world.cannot_ask = true;
    assert!(!plan(resolve_with(&want(&["hello"]), &world)).asked);
}

#[test]
fn with_updates_waiting_no_check_is_made() {
    let mut world = World::base();
    world.install("lib", "0.5-1", &[]).pend("lib", false);
    assert!(!plan(resolve_with(&want(&["hello"]), &world)).asked);
    assert!(world.checks.borrow().is_empty());
}

#[test]
fn a_listed_package_older_than_the_installed_one_is_a_downgrade() {
    let mut world = World::base();
    world.install("hello", "2.0-1", &[]);
    let mut input = want(&["hello"]);
    input.reinstall = vec![pr("hello")];
    assert_eq!(
        blockers(resolve_with(&input, &world)),
        [Blocker::Downgrade {
            package: "hello".to_string(),
            installed: "2.0-1".to_string(),
            new: "1.0-1".to_string(),
        }]
    );
}

#[test]
fn a_moved_database_blocks_before_anything_else_runs() {
    let mut world = World::base();
    world.moved = Some("/srv/db");
    assert_eq!(
        blockers(resolve_with(&want(&["hello"]), &world)),
        [Blocker::DatabaseMoved {
            path: "/srv/db".to_string()
        }]
    );
    assert!(world.runs.borrow().is_empty() && world.checks.borrow().is_empty());
}

#[test]
fn the_same_dry_run_is_never_asked_twice_in_one_call() {
    let world = World::base();
    let mut input = want(&["needs-virt", "hello"]);
    input.provider_answers = vec![answer("virt", "prov-b")];
    let _ = plan(resolve_with(&input, &world));
    let runs = world.runs.borrow();
    let mut seen = std::collections::HashSet::new();
    for run in runs.iter() {
        assert!(seen.insert(run.clone()), "asked twice: {run:?}");
    }
    assert!(!runs.is_empty(), "{runs:?}");
}

#[test]
fn the_package_list_folder_is_part_of_what_a_cached_dry_run_is_for() {
    let world = World::base();
    let mut engine = Engine::new(&world, Some(PathBuf::from("/var/lib/pacman/")));
    let targets = ["test/hello".to_string()];
    engine.dry_run(false, &targets).unwrap();
    engine.dry_run(false, &targets).unwrap();
    assert_eq!(world.runs.borrow().len(), 1, "same folder: one pacman run");
    engine.dbpath = Some(PathBuf::from("/run/tidewise-helper-lists/"));
    engine.dry_run(false, &targets).unwrap();
    assert_eq!(
        world.runs.borrow().len(),
        2,
        "another folder: a new pacman run"
    );
}

// ---- rounds ---------------------------------------------------------------------------------------------------

/// `app2` needs `v1` (provided by p1a and p1b); pacman then asks about `v2` below p1b.
fn two_level_world() -> World {
    let mut w = World::default();
    w.add("app2", &[], &["v1"])
        .add("p1a", &["v1"], &[])
        .add("p1b", &["v1"], &["v2"])
        .add("p2a", &["v2"], &[])
        .add("p2b", &["v2"], &[])
        .asking("v1", &["p1a", "p1b"]);
    w
}

#[test]
fn an_answer_can_bring_a_second_round_question() {
    let mut world = two_level_world();
    let mut input = want(&["app2"]);
    let first = questions(resolve_with(&input, &world));
    assert_eq!(the_provider_question(&first), ("v1", vec!["p1a", "p1b"], 0));

    world.asking("v2", &["p2a", "p2b"]);
    input.provider_answers = vec![answer("v1", "p1b")];
    input = input.next_round();
    assert_eq!(input.round, 1);
    let second = questions(resolve_with(&input, &world));
    assert_eq!(
        the_provider_question(&second),
        ("v2", vec!["p2a", "p2b"], 0),
        "v1 is answered and pacman does not ask it again"
    );

    input.provider_answers.push(answer("v2", "p2b"));
    input = input.next_round();
    let plan = plan(resolve_with(&input, &world));
    assert_eq!(plan.providers, [answer("v1", "p1b"), answer("v2", "p2b")]);
}

#[test]
fn twenty_rounds_are_allowed_one_question_each() {
    assert_eq!(MAX_ROUNDS, 20);
}

#[test]
fn the_last_allowed_round_may_still_ask_and_the_next_one_is_an_error() {
    let world = two_level_world();
    let mut input = want(&["app2"]);
    input.round = MAX_ROUNDS - 1;
    assert!(matches!(
        resolve_with(&input, &world),
        Ok(Resolution::NeedsAnswers(_))
    ));
    input.round = MAX_ROUNDS;
    assert!(matches!(
        resolve_with(&input, &world),
        Err(PacmanError::TooManyRounds { limit }) if limit == MAX_ROUNDS
    ));
}

#[test]
fn a_round_past_the_cap_that_has_nothing_to_ask_is_still_fine() {
    let world = World::base();
    let mut input = want(&["hello"]);
    input.round = MAX_ROUNDS;
    assert!(matches!(
        resolve_with(&input, &world),
        Ok(Resolution::Ready(_))
    ));
}

// ---- groups ---------------------------------------------------------------------------------------------------

fn group_world() -> World {
    let mut w = World::base();
    w.group("grp", &["hello", "lib"])
        .install("lib", "1.0-1", &[]);
    w
}

#[test]
fn a_group_is_a_question_with_installed_members_marked() {
    let world = group_world();
    let input = ResolveInput {
        groups: vec!["grp".to_string()],
        ..ResolveInput::default()
    };
    let found = questions(resolve_with(&input, &world));
    let [Question::ChooseGroupMembers { group, members }] = found.as_slice() else {
        panic!("{found:?}");
    };
    assert_eq!(group, "grp");
    assert_eq!(
        members
            .iter()
            .map(|m| (m.package.name.as_str(), m.installed_version.as_deref()))
            .collect::<Vec<_>>(),
        [("hello", None), ("lib", Some("1.0-1"))]
    );
    assert_eq!(members[0].package, pr("hello"));
}

#[test]
fn the_kept_members_become_targets() {
    let world = group_world();
    let input = ResolveInput {
        groups: vec!["grp".to_string()],
        group_answers: vec![GroupAnswer {
            group: "grp".to_string(),
            members: vec![pr("hello")],
        }],
        ..ResolveInput::default()
    };
    let plan = plan(resolve_with(&input, &world));
    assert_eq!(plan.targets, [pr("hello")]);
    assert_eq!(item_names(&plan), [("hello", Role::Target)]);
}

#[test]
fn an_unknown_group_is_blocked() {
    let world = group_world();
    let input = ResolveInput {
        groups: vec!["nogroup".to_string()],
        ..ResolveInput::default()
    };
    assert_eq!(
        blockers(resolve_with(&input, &world)),
        [Blocker::UnknownGroup("nogroup".to_string())]
    );
}

#[test]
fn a_plan_item_keeps_pacmans_words_for_its_installed_size() {
    let world = World::base();
    let plan = plan(resolve_with(&want(&["hello"]), &world));
    assert_eq!(plan.items[0].installed_size_text, "2000 B");
    assert_eq!(plan.items[0].current_size, None);
}

#[test]
fn a_plan_item_that_is_installed_now_says_how_much_it_takes() {
    let mut world = World::base();
    world.install("hello", "1.0-1", &[]);
    let mut input = want(&["hello", "app"]);
    input.reinstall = vec![pr("hello")];
    let plan = plan(resolve_with(&input, &world));
    let sizes: Vec<(&str, Option<u64>)> = plan
        .items
        .iter()
        .map(|item| (item.package.name.as_str(), item.current_size))
        .collect();
    assert_eq!(sizes, [("hello", Some(500)), ("lib", None), ("app", None)]);
}

// ---- installed targets ----------------------------------------------------------------------------------------

#[test]
fn a_target_that_is_installed_at_the_repository_version_asks_before_reinstalling() {
    let mut world = World::base();
    world.install("hello", "1.0-1", &[]);
    let found = questions(resolve_with(&want(&["hello"]), &world));
    assert_eq!(
        found,
        [Question::AlreadyInstalled {
            target: pr("hello"),
            installed_version: "1.0-1".to_string(),
            repo_version: "1.0-1".to_string(),
            differs_without_update: false,
        }]
    );
    let mut input = want(&["hello"]);
    input.reinstall = vec![pr("hello")];
    let plan = plan(resolve_with(&input, &world));
    assert_eq!(plan.items[0].installed_version.as_deref(), Some("1.0-1"));
}

#[test]
fn an_installed_version_that_differs_with_no_update_pending_would_be_a_downgrade() {
    let mut world = World::base();
    world.install("hello", "2.0-1", &[]);
    let found = questions(resolve_with(&want(&["hello"]), &world));
    assert!(matches!(
        found.as_slice(),
        [Question::AlreadyInstalled {
            differs_without_update: true,
            ..
        }]
    ));
}

#[test]
fn an_installed_target_with_an_update_pending_is_simply_updated() {
    let mut world = World::base();
    world.install("hello", "0.9-1", &[]).pend("hello", false);
    let plan = plan(resolve_with(&want(&["hello"]), &world));
    assert!(matches!(
        plan.decision,
        InstallDecision::MustUpdateSystem { count: 1, .. }
    ));
    assert_eq!(item_names(&plan), [("hello", Role::Target)]);
    assert_eq!(plan.items[0].installed_version.as_deref(), Some("0.9-1"));
}

// ---- a request that does not come back under its own name -----------------------------------------------------

/// Answers every dry run with fixed text, for the fixture tests.
struct Scripted {
    print: &'static str,
    si: &'static str,
}

impl Facts for Scripted {
    fn dry_run(&self, _update: bool, _targets: &[String]) -> Result<DryRun, PacmanError> {
        Ok(DryRun::Listed(parse_print(self.print).unwrap()))
    }
    fn details(&self, refs: &[PackageRef]) -> Result<DetailsLookup, PacmanError> {
        let all = parse_si(self.si).unwrap();
        let (found, missing): (Vec<_>, Vec<_>) = refs
            .iter()
            .partition(|r| all.iter().any(|d| d.repo == r.repo && d.name == r.name));
        Ok(DetailsLookup {
            found: all
                .into_iter()
                .filter(|d| found.iter().any(|r| r.repo == d.repo && r.name == d.name))
                .collect(),
            not_found: missing.into_iter().cloned().collect(),
        })
    }
    fn ask(&self, _targets: &[String]) -> Result<Asked, PacmanError> {
        Ok(Asked::NotAsked)
    }
    fn moved_database(&self) -> Result<Option<String>, PacmanError> {
        Ok(None)
    }
    fn installed_is_newer(&self, _installed: &str, _new: &str) -> Result<bool, PacmanError> {
        Ok(false)
    }
    fn group_members(&self, _group: &str) -> Result<Option<Vec<GroupMember>>, PacmanError> {
        Ok(None)
    }
    fn installed(&self) -> Result<Vec<InstalledPackage>, PacmanError> {
        Ok(Vec::new())
    }
    fn pending_updates(&self) -> Result<Vec<PendingUpdate>, PacmanError> {
        Ok(Vec::new())
    }
}

const RENAMED: &str =
    include_str!("../../../../tests/fixtures/pacman/print-renamed-iptables-nft.txt");
const SI_IPTABLES: &str = include_str!("../../../../tests/fixtures/pacman/si-iptables.txt");
const SI_ZSH: &str = include_str!("../../../../tests/fixtures/pacman/si-zsh.txt");

fn ref_in(repo: &str, name: &str) -> PackageRef {
    PackageRef {
        repo: repo.to_string(),
        name: name.to_string(),
    }
}

#[test]
fn a_requested_package_that_is_now_provided_by_another_is_never_ready() {
    // Real output: `pacman -S iptables-nft` answers with core/iptables, which provides and replaces that name.
    let facts = Scripted {
        print: RENAMED,
        si: SI_IPTABLES,
    };
    let input = ResolveInput {
        targets: vec![ref_in("core", "iptables-nft")],
        ..ResolveInput::default()
    };
    assert_eq!(
        blockers(resolve_with(&input, &facts)),
        [Blocker::ReplacedBy {
            requested: ref_in("core", "iptables-nft"),
            by: vec![ref_in("core", "iptables")],
        }]
    );
}

#[test]
fn a_requested_package_missing_with_nothing_to_explain_it_is_blocked_too() {
    let facts = Scripted {
        print: RENAMED,
        si: SI_ZSH,
    };
    let input = ResolveInput {
        targets: vec![ref_in("extra", "zsh")],
        ..ResolveInput::default()
    };
    assert_eq!(
        blockers(resolve_with(&input, &facts)),
        [Blocker::MissingFromList {
            requested: ref_in("extra", "zsh")
        }]
    );
}
