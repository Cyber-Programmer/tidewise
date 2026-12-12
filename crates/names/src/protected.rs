//! What a removal must never take away (golden rule 8, decision 0021).
//!
//! One list for the app and the helper. No I/O: what only the machine knows (`MachineFacts`) is read by
//! `tidewise-pacman` and passed in.

use std::iter::Peekable;
use std::str::Chars;

/// Why a package is protected: the card words each family differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectedFamily {
    Core,
    /// The kernels, and their firmware and microcode: the card says "your kernel's firmware or microcode" for those.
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

// The fixed lists, as decision 0021 decides them. A name only ever matches an installed package, so a list may
// name things a machine does not have. All of them are real package names (`tests/fixtures/pacman/
// protected-names-si.txt`); "unmeasured" below means never seen on a running system (threat model question 52).

/// Core. `systemd-boot`, `systemd-networkd` and the journal are inside `systemd` (measured, container).
const CORE: [&str; 4] = ["base", "pacman", "systemd", "glibc"];

/// Microcode and firmware, part of the kernel family (decision 0021, note of 12 Dec 2026): nothing needs them, so
/// pacman would let them go. Unmeasured: what a machine does without them was not tried.
const FIRMWARE: [&str; 3] = ["amd-ucode", "intel-ucode", "linux-firmware"];

/// The split firmware packages (`linux-firmware-amdgpu`, ...), matched like a `HoldPkg` entry.
const FIRMWARE_PATTERN: &str = "linux-firmware-*";

/// Microcode or firmware: part of the kernel family, worded as such on the cards.
pub fn is_firmware(name: &str) -> bool {
    FIRMWARE.contains(&name)
        || HoldPattern::parse(FIRMWARE_PATTERN).is_ok_and(|pattern| pattern.matches(name))
}

/// Bootloaders, by name: finding the one in use means reading `/boot`, which the app cannot. Only `efibootmgr`
/// (and `systemd`) were seen on the test VM; the others are unmeasured.
const BOOTLOADERS: [&str; 5] = ["grub", "refind", "limine", "syslinux", "efibootmgr"];

/// Desktop sessions and display managers (option A). Measured: only the Plasma names and `plasma-login-manager`
/// (VM, Plasma 6.8.4). GNOME, Xfce, Cinnamon, MATE, LXQt, Budgie, Sway, Hyprland and the other display managers
/// are unmeasured.
const DESKTOP: [&str; 27] = [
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
];

/// Audio. Measured (VM): all but `pipewire-alsa` and `pulseaudio`.
const AUDIO: [&str; 7] = [
    "pipewire",
    "pipewire-audio",
    "pipewire-pulse",
    "pipewire-alsa",
    "pipewire-session-manager",
    "wireplumber",
    "pulseaudio",
];

/// Network. Only `networkmanager` was seen on the test VM.
const NETWORK: [&str; 4] = ["networkmanager", "iwd", "dhcpcd", "wpa_supplicant"];

/// Longest `HoldPkg` entry accepted, in bytes (a package name is far shorter).
const MAX_PATTERN_BYTES: usize = 255;

/// A pattern pacman would hand to `fnmatch` that this code does not understand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadPattern;

/// One piece of a pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    /// `*`
    Many,
    /// `?`
    One,
    Literal(char),
    /// `[a-z]` or `[!a-z]`: inclusive ranges, a single character being a range of itself.
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

impl Piece {
    /// Whether this piece (never `Many`) accepts the character.
    fn accepts(&self, c: char) -> bool {
        match self {
            Piece::Many => false,
            Piece::One => true,
            Piece::Literal(wanted) => *wanted == c,
            Piece::Class { negated, ranges } => {
                ranges.iter().any(|(low, high)| (*low..=*high).contains(&c)) != *negated
            }
        }
    }
}

/// One `HoldPkg` entry. pacman matches it with `fnmatch(pattern, name, 0)`; this is that for `*`, `?`, `[...]` and
/// `\`. Anything else it could mean (`[[:alpha:]]`) is refused, so the caller can refuse the removal instead of
/// taking the entry for one that matches nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldPattern {
    pieces: Vec<Piece>,
}

impl HoldPattern {
    pub fn parse(text: &str) -> Result<HoldPattern, BadPattern> {
        if text.is_empty()
            || text.len() > MAX_PATTERN_BYTES
            || !text.chars().all(|c| c.is_ascii() && !c.is_ascii_control())
        {
            return Err(BadPattern);
        }
        let mut chars = text.chars().peekable();
        let mut pieces = Vec::new();
        while let Some(c) = chars.next() {
            pieces.push(match c {
                '*' => Piece::Many,
                '?' => Piece::One,
                '\\' => Piece::Literal(chars.next().ok_or(BadPattern)?),
                '[' => class(&mut chars)?,
                other => Piece::Literal(other),
            });
        }
        Ok(HoldPattern { pieces })
    }

    /// Never exponential: on a mismatch only the last `*` takes one more character.
    pub fn matches(&self, name: &str) -> bool {
        let name: Vec<char> = name.chars().collect();
        let (mut piece, mut at) = (0, 0);
        // The piece after the last `*`, and how far into the name that `*` has reached.
        let mut star: Option<(usize, usize)> = None;
        while let Some(&c) = name.get(at) {
            match self.pieces.get(piece) {
                Some(Piece::Many) => {
                    piece += 1;
                    star = Some((piece, at));
                }
                Some(p) if p.accepts(c) => {
                    piece += 1;
                    at += 1;
                }
                _ => {
                    let Some((after_star, taken)) = star else {
                        return false;
                    };
                    piece = after_star;
                    at = taken + 1;
                    star = Some((after_star, at));
                }
            }
        }
        self.pieces.iter().skip(piece).all(|p| *p == Piece::Many)
    }
}

/// The rest of a `[...]`, the `[` already taken.
fn class(chars: &mut Peekable<Chars>) -> Result<Piece, BadPattern> {
    let negated = chars.next_if(|c| matches!(c, '!' | '^')).is_some();
    let mut ranges = Vec::new();
    loop {
        let mut low = chars.next().ok_or(BadPattern)?;
        match low {
            // A `]` right at the start is a plain character.
            ']' if !ranges.is_empty() => break,
            '[' if matches!(chars.peek(), Some(':' | '.' | '=')) => return Err(BadPattern),
            '\\' => low = chars.next().ok_or(BadPattern)?,
            _ => {}
        }
        let mut high = low;
        if chars.next_if_eq(&'-').is_some() {
            match chars.next().ok_or(BadPattern)? {
                // A `-` right before the end is a plain character.
                ']' => {
                    ranges.push((low, low));
                    ranges.push(('-', '-'));
                    break;
                }
                '\\' => high = chars.next().ok_or(BadPattern)?,
                '[' => return Err(BadPattern),
                other => high = other,
            }
        }
        if low > high {
            return Err(BadPattern);
        }
        ranges.push((low, high));
    }
    Ok(Piece::Class { negated, ranges })
}

/// The protected packages of `list`, in its order. `list` is the whole dry-run list, not only the targets: `-s` can
/// pull a protected package in.
pub fn protected_in(list: &[&str], facts: &MachineFacts) -> Vec<Protected> {
    list.iter()
        .filter_map(|name| {
            family_of(name, facts).map(|family| Protected {
                name: name.to_string(),
                family,
            })
        })
        .collect()
}

/// The first family that claims the name. `Held` is last, so that a card says the more specific reason.
fn family_of(name: &str, facts: &MachineFacts) -> Option<ProtectedFamily> {
    use ProtectedFamily::{Audio, Bootloader, Core, Desktop, Held, Kernel, Network};
    if CORE.contains(&name) {
        Some(Core)
    } else if facts.kernels.iter().any(|kernel| kernel == name) || is_firmware(name) {
        Some(Kernel)
    } else if BOOTLOADERS.contains(&name) {
        Some(Bootloader)
    } else if DESKTOP.contains(&name) || facts.display_manager.as_deref() == Some(name) {
        Some(Desktop)
    } else if AUDIO.contains(&name) {
        Some(Audio)
    } else if NETWORK.contains(&name) {
        Some(Network)
    } else if facts.hold_patterns.iter().any(|p| p.matches(name)) {
        Some(Held)
    } else {
        None
    }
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

    /// Without them the next start can fail or come up without hardware (decision 0021, note of 12 Dec 2026). The split
    /// `linux-firmware-*` packages are matched by pattern, so a new one is covered too.
    #[test]
    fn microcode_and_firmware_are_protected_with_the_kernels() {
        check_family(
            &[
                "amd-ucode",
                "intel-ucode",
                "linux-firmware",
                "linux-firmware-amdgpu",
                "linux-firmware-marvell",
                "linux-firmware-whence",
                "linux-firmware-a-later-one",
            ],
            Kernel,
        );
        for name in [
            "linux-firmware2",
            "my-linux-firmware-tool",
            "sof-firmware",
            "iucode-tool",
            "linux-api-headers",
        ] {
            assert_eq!(found(&[name], &MachineFacts::default()), vec![], "{name}");
        }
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
        assert_eq!(found(&["linux-api-headers", "linux-tools"], &vm()), vec![]);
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
