//! The request types: what the app asks the helper to do.
//!
//! Install, update the system, both in one transaction, remove installed packages, clean the package cache, or trim the
//! journal. There is no field that maps to a pacman option, no path, no URL and no free text: the helper chooses what to run
//! from the variant alone (threat model T-04, T-05).

use serde::{Deserialize, Serialize};

/// The protocol version this build speaks (4: the package cache clean and the journal trim, neither shipped before). A
/// request with any other number is refused.
pub const PROTOCOL_VERSION: u32 = 4;

/// One JSON object on the helper's stdin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub protocol_version: u32,
    pub action: Action,
}

/// What to do. Written as `{"install": {...}}`, one key, so each variant is a plain struct.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// `pacman -S <targets and chosen providers>` against the current package lists.
    Install(Install),
    /// `pacman -Syu`.
    UpdateSystem(UpdateSystem),
    /// `pacman -Syu <targets and chosen providers>`.
    UpdateSystemAndInstall(Install),
    /// `pacman -Rs <targets>` (decision 0021).
    Remove(Remove),
    /// Remove cached package files (decision 0022). The helper reads the cache folders itself and works out the list
    /// again; the request only says what was confirmed.
    CleanPackageCache(CleanPackageCache),
    /// Remove archived journal files (decision 0022). The helper reads the journal folders itself and works out the list
    /// again; the request only says what was confirmed.
    TrimJournal(TrimJournal),
}

/// A trim of the journal: the chosen age and the confirmed archived files, by name only. There is no folder, no path and
/// no option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrimJournal {
    /// A file may go only if its last entry is older than this.
    pub age: JournalAge,
    /// The files as they were confirmed.
    pub files: Vec<String>,
}

/// The ages a person can choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalAge {
    OneWeek,
    TwoWeeks,
    OneMonth,
}

/// A clean of the package cache: how many versions to keep and the confirmed package files, by name only. There is no
/// path, no folder and no option. A signature is never named: the helper takes each package's `.sig` with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CleanPackageCache {
    /// How many of the newest versions of an installed package stay: 1 to 3.
    pub keep: u8,
    /// The "old versions" group as it was confirmed. Empty when the group was not ticked.
    pub old_versions: Vec<String>,
    /// The "files of removed apps" group as it was confirmed. Empty when the group was not ticked.
    pub removed_apps: Vec<String>,
}

/// A removal: the installed packages the user picked and the list they confirmed. There is no repository (an installed
/// package has none to pin) and no option: the helper chooses the command line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remove {
    /// Installed package names.
    pub targets: Vec<String>,
    /// The confirmed list, as `pacman -Rs --print --print-format '%n %v'` printed it: picked and pulled in. The helper
    /// redoes the dry run and refuses on any difference (TOCTOU, threat T-09).
    pub transaction: Vec<InstalledItem>,
}

/// One line of the confirmed list of a removal: a name and the installed version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledItem {
    pub name: String,
    pub version: String,
}

/// An install: what the user asked for, which providers they chose, and the list they confirmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Install {
    /// The packages the user asked for.
    pub targets: Vec<PackageRef>,
    /// Answers to "choose a provider" questions (for example `java-runtime` -> `jre-openjdk`).
    pub providers: Vec<ProviderChoice>,
    /// The exact list the confirm screen showed. The helper redoes the dry run and refuses on any
    /// difference (TOCTOU, threat T-09).
    pub transaction: Vec<TransactionItem>,
}

/// A full system update and the list the user confirmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateSystem {
    pub transaction: Vec<TransactionItem>,
}

/// A package in a repository: `extra/dbeaver`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageRef {
    pub repo: String,
    pub name: String,
}

/// The user's answer to a provider question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderChoice {
    /// The name that several packages provide (`java-runtime`).
    pub dependency: String,
    /// The package the user picked for it.
    pub chosen: PackageRef,
}

/// One line of the confirmed list, as `pacman -S --print` reports it: repository, name, version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransactionItem {
    pub repo: String,
    pub name: String,
    pub version: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSTALL: &str = include_str!("../../../tests/fixtures/helper-protocol/install.json");
    const UPDATE: &str = include_str!("../../../tests/fixtures/helper-protocol/update-system.json");
    const BOTH: &str =
        include_str!("../../../tests/fixtures/helper-protocol/update-system-and-install.json");

    const REMOVE: &str = include_str!("../../../tests/fixtures/helper-protocol/remove.json");

    fn parse(text: &str) -> Result<Request, serde_json::Error> {
        serde_json::from_str(text)
    }

    #[test]
    fn each_fixture_parses_into_its_variant() {
        assert!(matches!(parse(INSTALL).unwrap().action, Action::Install(_)));
        assert!(matches!(
            parse(UPDATE).unwrap().action,
            Action::UpdateSystem(_)
        ));
        assert!(matches!(
            parse(BOTH).unwrap().action,
            Action::UpdateSystemAndInstall(_)
        ));
    }

    #[test]
    fn each_variant_survives_a_round_trip() {
        for text in [INSTALL, UPDATE, BOTH] {
            let request = parse(text).unwrap();
            let again = serde_json::to_string(&request).unwrap();
            assert_eq!(parse(&again).unwrap(), request);
        }
    }

    #[test]
    fn install_fixture_has_the_confirmed_list_and_the_provider_choice() {
        let Action::Install(install) = parse(INSTALL).unwrap().action else {
            panic!("not an install");
        };
        assert_eq!(install.targets.len(), 1);
        assert_eq!(install.providers.len(), 1);
        assert_eq!(install.transaction.len(), 5);
        assert_eq!(install.providers[0].dependency, "java-runtime");
    }

    #[test]
    fn a_removal_parses_and_survives_a_round_trip() {
        let request = parse(REMOVE).unwrap();
        let Action::Remove(remove) = &request.action else {
            panic!("not a removal");
        };
        assert_eq!(remove.targets, ["firefox"]);
        assert_eq!(remove.transaction.len(), 3);
        assert_eq!(remove.transaction[2].version, "145.0-1");
        let again = serde_json::to_string(&request).unwrap();
        assert_eq!(parse(&again).unwrap(), request);
    }

    #[test]
    fn a_removal_has_no_field_for_an_option() {
        for case in [
            r#"{"protocol_version":4,"action":{"remove":{"targets":["a"],"transaction":[],"recursive":true}}}"#,
            r#"{"protocol_version":4,"action":{"remove":{"targets":["a"],"transaction":[{"name":"a","version":"1-1","repo":"extra"}]}}}"#,
            r#"{"protocol_version":4,"action":{"remove":{"targets":[{"name":"a"}],"transaction":[]}}}"#,
        ] {
            assert!(parse(case).is_err(), "should refuse: {case}");
        }
    }

    #[test]
    fn an_unknown_field_is_refused_at_every_level() {
        let cases = [
            // top level
            r#"{"protocol_version":4,"root":"/x","action":{"update_system":{"transaction":[]}}}"#,
            // inside the action
            r#"{"protocol_version":4,"action":{"update_system":{"transaction":[],"--root":"/x"}}}"#,
            // inside a package reference
            r#"{"protocol_version":4,"action":{"install":{"targets":[{"repo":"extra","name":"a","path":"/x"}],"providers":[],"transaction":[]}}}"#,
            // inside a provider choice
            r#"{"protocol_version":4,"action":{"install":{"targets":[],"providers":[{"dependency":"a","chosen":{"repo":"extra","name":"b"},"force":true}],"transaction":[]}}}"#,
            // inside a transaction item
            r#"{"protocol_version":4,"action":{"update_system":{"transaction":[{"repo":"core","name":"a","version":"1-1","url":"http://x"}]}}}"#,
        ];
        for case in cases {
            assert!(parse(case).is_err(), "should refuse: {case}");
        }
    }

    #[test]
    fn an_unknown_action_is_refused() {
        for case in [
            r#"{"protocol_version":4,"action":{"erase":{"transaction":[]}}}"#,
            r#"{"protocol_version":4,"action":{"upgrade_file":{"path":"/tmp/a.pkg.tar.zst"}}}"#,
            r#"{"protocol_version":4,"action":"install"}"#,
            r#"{"protocol_version":4,"action":{}}"#,
        ] {
            assert!(parse(case).is_err(), "should refuse: {case}");
        }
    }

    #[test]
    fn an_action_with_two_keys_is_refused() {
        let case = r#"{"protocol_version":4,"action":{"update_system":{"transaction":[]},"install":{"targets":[],"providers":[],"transaction":[]}}}"#;
        assert!(parse(case).is_err());
    }

    #[test]
    fn a_repeated_key_is_refused() {
        let case = r#"{"protocol_version":4,"protocol_version":4,"action":{"update_system":{"transaction":[]}}}"#;
        assert!(parse(case).is_err());
    }

    #[test]
    fn a_missing_field_is_refused() {
        let case = r#"{"protocol_version":4}"#;
        assert!(parse(case).is_err());
    }

    const CLEAN: &str =
        include_str!("../../../tests/fixtures/helper-protocol/clean-package-cache.json");

    #[test]
    fn a_cache_clean_parses_and_survives_a_round_trip() {
        let request = parse(CLEAN).unwrap();
        let Action::CleanPackageCache(clean) = &request.action else {
            panic!("not a clean");
        };
        assert_eq!(
            (
                clean.keep,
                clean.old_versions.len(),
                clean.removed_apps.len()
            ),
            (3, 2, 1)
        );
        let again = serde_json::to_string(&request).unwrap();
        assert_eq!(parse(&again).unwrap(), request);
    }

    #[test]
    fn a_cache_clean_has_no_field_for_a_path_a_folder_or_an_option() {
        for case in [
            r#"{"protocol_version":4,"action":{"clean_package_cache":{"keep":3,"old_versions":[],"removed_apps":[],"cache_dir":"/x"}}}"#,
            r#"{"protocol_version":4,"action":{"clean_package_cache":{"keep":3,"old_versions":[{"name":"a","folder":"/x"}],"removed_apps":[]}}}"#,
            r#"{"protocol_version":4,"action":{"clean_package_cache":{"keep":3,"files":[],"old_versions":[],"removed_apps":[]}}}"#,
            r#"{"protocol_version":4,"action":{"clean_package_cache":{"keep":3,"old_versions":[]}}}"#,
            r#"{"protocol_version":4,"action":{"clean_package_cache":{"keep":"3","old_versions":[],"removed_apps":[]}}}"#,
            r#"{"protocol_version":4,"action":{"clean_package_cache":{"keep":-1,"old_versions":[],"removed_apps":[]}}}"#,
            r#"{"protocol_version":4,"action":{"clean_package_cache":{"keep":256,"old_versions":[],"removed_apps":[]}}}"#,
            r#"{"protocol_version":4,"action":{"clean_package_cache":{"old_versions":[],"removed_apps":[]}}}"#,
        ] {
            assert!(parse(case).is_err(), "should refuse: {case}");
        }
    }

    const TRIM: &str = include_str!("../../../tests/fixtures/helper-protocol/trim-journal.json");

    #[test]
    fn a_journal_trim_is_an_age_and_names_and_nothing_else() {
        let parsed = parse(TRIM).unwrap();
        let Action::TrimJournal(trim) = &parsed.action else {
            panic!("{parsed:?}");
        };
        assert_eq!(trim.age, JournalAge::TwoWeeks);
        assert_eq!(trim.files.len(), 2);
        assert_eq!(serde_json::to_string(&parsed).unwrap(), TRIM.trim_end());
        for (from, to) in [
            ("two_weeks", "one_day"),
            (r#""age":"two_weeks","#, ""),
            (r#""files":["#, r#""folder":"/var/log/journal","files":["#),
        ] {
            assert!(parse(&TRIM.replace(from, to)).is_err(), "{to}");
        }
    }
}
