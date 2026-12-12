//! What a removal must never take away (golden rule 8, decision 0021).
//!
//! One list for the app and the helper. No I/O: what only the machine knows (`MachineFacts`) is read by
//! `tidewise-pacman` and passed in.

/// Why a package is protected: the card words each family differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectedFamily {
    Core,
    Kernel,
    Bootloader,
    Desktop,
    Audio,
    Network,
    /// Only `HoldPkg` in pacman.conf protects it.
    Held,
}

/// One protected package found in a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Protected {
    pub name: String,
    pub family: ProtectedFamily,
}

/// What only the machine can say. The caller reads it; if it cannot, it must refuse the removal, never pass an
/// empty value instead.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MachineFacts {
    /// `HoldPkg` from `pacman-conf`.
    pub hold_patterns: Vec<HoldPattern>,
    /// The packages that own a `/usr/lib/modules/*/pkgbase` file.
    pub kernels: Vec<String>,
    /// The package that owns the unit behind `display-manager.service`.
    pub display_manager: Option<String>,
}

/// A pattern pacman would hand to `fnmatch` that this code does not understand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadPattern;

/// One `HoldPkg` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldPattern;

impl HoldPattern {
    pub fn parse(_text: &str) -> Result<HoldPattern, BadPattern> {
        Ok(HoldPattern)
    }

    pub fn matches(&self, _name: &str) -> bool {
        false
    }
}

/// The protected packages of `list`, in its order. `list` is the whole dry-run list, not only the targets.
pub fn protected_in(_list: &[&str], _facts: &MachineFacts) -> Vec<Protected> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProtectedFamily::{Audio, Bootloader, Core, Desktop, Held, Kernel, Network};

    fn pattern(text: &str) -> HoldPattern {
        HoldPattern::parse(text).unwrap()
    }

    /// The test VM (`tests/fixtures/pacman/vm/`): `HoldPkg`, the kernel and the display manager.
    fn vm() -> MachineFacts {
        MachineFacts {
            hold_patterns: vec![pattern("pacman"), pattern("glibc")],
            kernels: vec!["linux".to_string()],
            display_manager: Some("plasma-login-manager".to_string()),
        }
    }

    fn found(list: &[&str], facts: &MachineFacts) -> Vec<(String, ProtectedFamily)> {
        protected_in(list, facts)
            .into_iter()
            .map(|p| (p.name, p.family))
            .collect()
    }

    fn all(names: &[&str], family: ProtectedFamily) -> Vec<(String, ProtectedFamily)> {
        names.iter().map(|n| (n.to_string(), family)).collect()
    }

    fn check_family(names: &[&str], family: ProtectedFamily) {
        // No machine facts: the fixed list alone has to do it.
        assert_eq!(found(names, &MachineFacts::default()), all(names, family));
    }

    #[test]
    fn the_core_packages_are_protected() {
        check_family(&["base", "pacman", "systemd", "glibc"], Core);
    }

    #[test]
    fn the_bootloaders_are_protected() {
        check_family(
            &["grub", "refind", "limine", "syslinux", "efibootmgr"],
            Bootloader,
        );
    }

    #[test]
    fn the_desktop_sessions_and_display_managers_are_protected() {
        check_family(
            &[
                "plasma-workspace",
                "plasma-desktop",
                "kwin",
                "gnome-shell",
                "gnome-session",
                "mutter",
                "xfce4-session",
                "xfwm4",
                "xfce4-panel",
                "xfdesktop",
                "cinnamon",
                "cinnamon-session",
                "muffin",
                "mate-session-manager",
                "marco",
                "mate-panel",
                "lxqt-session",
                "budgie-desktop",
                "sway",
                "hyprland",
                "sddm",
                "plasma-login-manager",
                "gdm",
                "lightdm",
                "greetd",
                "ly",
                "lxdm",
            ],
            Desktop,
        );
    }

    #[test]
    fn audio_is_protected() {
        check_family(
            &[
                "pipewire",
                "pipewire-audio",
                "pipewire-pulse",
                "pipewire-alsa",
                "pipewire-session-manager",
                "wireplumber",
                "pulseaudio",
            ],
            Audio,
        );
    }

    #[test]
    fn network_is_protected() {
        check_family(
            &["networkmanager", "iwd", "dhcpcd", "wpa_supplicant"],
            Network,
        );
    }

    #[test]
    fn a_kernel_is_protected_because_it_owns_a_pkgbase_file_not_because_of_its_name() {
        let facts = MachineFacts {
            kernels: vec!["tidewise-dummy-rm-kernel".to_string()],
            ..MachineFacts::default()
        };
        // `protected-pulled-in.stdout.txt`: `-s` pulled the kernel in next to the package that was picked.
        assert_eq!(
            found(
                &["tidewise-dummy-rm-innocent", "tidewise-dummy-rm-kernel"],
                &facts
            ),
            all(&["tidewise-dummy-rm-kernel"], Kernel)
        );
        assert_eq!(
            found(&["linux-api-headers", "linux-firmware"], &vm()),
            vec![]
        );
        assert_eq!(found(&["linux"], &vm()), all(&["linux"], Kernel));
    }

    #[test]
    fn the_display_manager_found_on_the_machine_is_protected_even_if_no_list_names_it() {
        let facts = MachineFacts {
            display_manager: Some("some-new-greeter".to_string()),
            ..MachineFacts::default()
        };
        assert_eq!(
            found(&["some-new-greeter"], &facts),
            all(&["some-new-greeter"], Desktop)
        );
    }

    #[test]
    fn a_holdpkg_pattern_protects_what_it_matches() {
        let facts = MachineFacts {
            hold_patterns: vec![pattern("my-*")],
            ..MachineFacts::default()
        };
        assert_eq!(
            found(&["my-tool", "other"], &facts),
            all(&["my-tool"], Held)
        );
    }

    #[test]
    fn each_name_gets_one_family_in_list_order_and_the_specific_one_wins_over_held() {
        assert_eq!(
            found(
                &["vlc", "pacman", "linux", "systemd", "plasma-workspace"],
                &vm()
            ),
            vec![
                ("pacman".to_string(), Core),
                ("linux".to_string(), Kernel),
                ("systemd".to_string(), Core),
                ("plasma-workspace".to_string(), Desktop),
            ]
        );
    }

    #[test]
    fn hold_patterns_match_like_fnmatch() {
        let cases: &[(&str, &[&str], &[&str])] = &[
            ("pacman", &["pacman"], &["pacma", "pacmann", "Pacman"]),
            ("linux*", &["linux", "linux-lts"], &["xlinux"]),
            ("*-git", &["a-git", "-git"], &["a-gitx", "git"]),
            ("h?ld", &["hold", "h-ld"], &["hld", "hoold"]),
            ("h[oe]ld", &["hold", "held"], &["hald"]),
            ("v[0-9]", &["v0", "v9"], &["va", "v10"]),
            ("v[!0-9]", &["va"], &["v1"]),
            ("v[^0-9]", &["va"], &["v1"]),
            ("[]a]", &["]", "a"], &["b"]),
            ("[a-]", &["a", "-"], &["b"]),
            (r"a\*", &["a*"], &["ab"]),
            ("*a*b*", &["xaybz", "ab"], &["ba"]),
            ("*", &["", "anything"], &[]),
        ];
        for (text, yes, no) in cases {
            let pattern = pattern(text);
            for name in *yes {
                assert!(pattern.matches(name), "{text} should match {name}");
            }
            for name in *no {
                assert!(!pattern.matches(name), "{text} should not match {name}");
            }
        }
    }

    #[test]
    fn a_pattern_that_is_not_understood_is_refused_never_silently_unmatched() {
        for text in [
            "",
            "[",
            "[abc",
            "[]",
            "[!]",
            "[[:alpha:]]",
            "[[.a.]]",
            "[[=a=]]",
            "[z-a]",
            "a\\",
            "a\0b",
            "a\nb",
            "расman",
            &"a".repeat(256),
        ] {
            assert_eq!(HoldPattern::parse(text), Err(BadPattern), "{text:?}");
        }
    }

    #[test]
    fn many_stars_on_a_long_name_finish_fast() {
        // A backtracking matcher would need ages for this.
        let pattern = pattern(&format!("{}b", "*a".repeat(100)));
        let start = std::time::Instant::now();
        assert!(!pattern.matches(&"a".repeat(10_000)));
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn hostile_names_are_never_taken_for_a_protected_one() {
        let long = "a".repeat(100_000);
        let hostile = [
            "--force",
            "--",
            "-pacman",
            "../pacman",
            "/usr/bin/pacman",
            "*",
            "pacman*",
            "pacman\0",
            "pacman ",
            " pacman",
            "PACMAN",
            "расman",
            "",
            "linux\nlinux",
            long.as_str(),
        ];
        assert_eq!(found(&hostile, &vm()), vec![]);
        let many = vec!["pacman"; 10_000];
        assert_eq!(protected_in(&many, &vm()).len(), 10_000);
    }
}
