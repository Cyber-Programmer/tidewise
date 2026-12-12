//! The words and values of every removal card (WBS 7.2 to 7.4, 7.7, decision 0021). One card shape for all of them:
//! the review, the refusals and the results. No Slint types, no pacman calls.

use std::collections::HashMap;

use tidewise_helper_protocol::Notice;
use tidewise_pacman::{ProtectedFamily, ProtectedInstall, RemovalCheck, RemovalPlan};

/// Where the removal was started: from a package's details, or from the "Not needed" list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Package,
    Orphans,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowView {
    pub name: String,
    pub version: String,
    /// "about 84.2 MB", or empty when the size is not known.
    pub size: String,
    /// "used by vlc", or empty.
    pub chip: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionView {
    pub heading: String,
    pub rows: Vec<RowView>,
}

/// What the main button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Primary {
    /// Red: send the removal to the helper.
    Uninstall,
    /// Teal: read the installed list again.
    Refresh,
    /// Teal: leave the card.
    BackToApps,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CardView {
    pub title: String,
    /// Paragraphs above everything else.
    pub body: Vec<String>,
    /// Amber notes.
    pub notes: Vec<String>,
    pub sections: Vec<SectionView>,
    /// Under the sections.
    pub after: String,
    /// The heading of `list`, or empty.
    pub list_heading: String,
    /// Plain names; the screen shows the first three and then the button `show_all`.
    pub list: Vec<String>,
    /// "Show all 7", or empty when the whole list shows.
    pub show_all: String,
    /// The sentence above the Copy rows.
    pub command_intro: String,
    pub commands: Vec<String>,
    pub technical: Vec<String>,
    pub primary: Option<(Primary, String)>,
    /// "Back", or empty.
    pub secondary: String,
    /// Under the buttons.
    pub footnote: String,
}

/// How many names a list shows before "Show all N".
pub const LIST_SHOWN: usize = 3;
/// How many optional-use notes the review shows before "and N more".
const NOTES_SHOWN: usize = 3;

/// The review of a removal that can go ahead. `sizes`: installed bytes by name, as Apps already has them.
pub fn review_card(
    _plan: &RemovalPlan,
    _origin: Origin,
    _sizes: &HashMap<String, u64>,
) -> CardView {
    CardView::default()
}

/// The card for a dry run that did not give a list. `targets` is what was asked for; `protection` says which of the
/// found packages runs the sign-in screen. `None` for `Listed`.
pub fn refusal_card(
    _check: &RemovalCheck,
    _targets: &[String],
    _origin: Origin,
    _protection: &[ProtectedInstall],
) -> Option<CardView> {
    None
}

/// The card after pacman reported success. `plan` is what was confirmed; `notices` are the helper's.
pub fn done_card(
    _plan: &RemovalPlan,
    _targets: &[String],
    _sizes: &HashMap<String, u64>,
    _notices: &[Notice],
) -> CardView {
    CardView::default()
}

/// The words for a family inside a sentence.
pub fn family_phrase(_family: ProtectedFamily, _name: &str, _sign_in_screen: bool) -> &'static str {
    ""
}

/// The words on the shield row of a protected package.
pub fn shield_words(_family: ProtectedFamily, _name: &str, _sign_in_screen: bool) -> String {
    String::new()
}

/// The amber note when the helper could not compare the installed lists.
pub const CHECK_SKIPPED: &str = "";

#[cfg(test)]
mod tests {
    use super::*;
    use tidewise_pacman::{Need, Protected, ProtectedFamily as Family, RemovalItem};

    const MB: u64 = 1024 * 1024;

    fn item(name: &str, picked: bool, optional_for: &[&str]) -> RemovalItem {
        RemovalItem {
            name: name.to_string(),
            version: "1.0-1".to_string(),
            picked,
            optional_for: strings(optional_for),
        }
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(ToString::to_string).collect()
    }

    fn plan(items: Vec<RemovalItem>) -> RemovalPlan {
        RemovalPlan { items }
    }

    fn sizes() -> HashMap<String, u64> {
        [("vlc", 40 * MB), ("libx", 10 * MB), ("liby", MB)]
            .into_iter()
            .map(|(name, size)| (name.to_string(), size))
            .collect()
    }

    fn protected(found: &[(&str, Family)]) -> RemovalCheck {
        RemovalCheck::Protected(
            found
                .iter()
                .map(|(name, family)| Protected {
                    name: name.to_string(),
                    family: *family,
                })
                .collect(),
        )
    }

    fn install(name: &str, family: Family, sign_in_screen: bool) -> ProtectedInstall {
        ProtectedInstall {
            name: name.to_string(),
            family,
            sign_in_screen,
        }
    }

    fn card(check: RemovalCheck, targets: &[&str], origin: Origin) -> CardView {
        refusal_card(&check, &strings(targets), origin, &[]).expect("a refusal card")
    }

    #[test]
    fn the_review_of_one_package_and_what_goes_with_it() {
        let plan = plan(vec![item("vlc", true, &[]), item("libx", false, &[])]);
        let view = review_card(&plan, Origin::Package, &sizes());
        assert_eq!(view.title, "Uninstall vlc?");
        assert_eq!(
            view.body,
            ["2 packages will be removed. This frees about 50 MB."]
        );
        let headings: Vec<&str> = view.sections.iter().map(|s| s.heading.as_str()).collect();
        assert_eq!(
            headings,
            ["You chose", "Also removed: nothing else needs them"]
        );
        assert_eq!(view.sections[0].rows[0].size, "about 40 MB");
        assert_eq!(view.sections[1].rows[0].name, "libx");
        assert_eq!(
            view.after,
            "Settings files you changed are kept, with .pacsave added to their names."
        );
        assert_eq!(
            view.technical,
            ["pacman -Rs vlc", "vlc 1.0-1", "libx 1.0-1"]
        );
        assert_eq!(
            view.primary,
            Some((Primary::Uninstall, "Uninstall 2 packages".to_string()))
        );
        assert_eq!(view.secondary, "Back");
        assert_eq!(view.footnote, "Next: one password prompt for all 2.");
        assert!(view.notes.is_empty());
    }

    #[test]
    fn a_review_of_one_package_alone_has_one_heading_and_names_it_on_the_button() {
        let view = review_card(
            &plan(vec![item("vlc", true, &[])]),
            Origin::Package,
            &sizes(),
        );
        assert_eq!(
            view.body,
            ["1 package will be removed. This frees about 40 MB."]
        );
        assert_eq!(view.sections.len(), 1);
        assert_eq!(
            view.primary,
            Some((Primary::Uninstall, "Uninstall vlc".to_string()))
        );
        assert_eq!(view.footnote, "Next: one password prompt.");
    }

    #[test]
    fn a_size_that_is_not_known_is_left_out_of_the_row_and_the_total() {
        let view = review_card(
            &plan(vec![item("vlc", true, &[]), item("other", false, &[])]),
            Origin::Package,
            &sizes(),
        );
        assert_eq!(view.sections[1].rows[0].size, "");
        assert_eq!(view.body, ["2 packages will be removed."]);
    }

    #[test]
    fn the_review_from_the_orphans_counts_what_pacman_removes() {
        let view = review_card(
            &plan(vec![item("libx", true, &[]), item("liby", false, &[])]),
            Origin::Orphans,
            &sizes(),
        );
        assert_eq!(view.title, "Remove 2 packages that aren't needed?");
        let one = review_card(
            &plan(vec![item("libx", true, &[])]),
            Origin::Orphans,
            &sizes(),
        );
        assert_eq!(one.title, "Remove 1 package that isn't needed?");
    }

    #[test]
    fn optional_use_is_said_on_the_row_and_in_an_amber_note() {
        let plan = plan(vec![
            item("vlc", true, &["mpv"]),
            item("libx", false, &["gimp", "kate"]),
        ]);
        let view = review_card(&plan, Origin::Package, &sizes());
        assert_eq!(view.sections[0].rows[0].chip, "used by mpv");
        assert_eq!(view.sections[1].rows[0].chip, "used by gimp and 1 more");
        assert_eq!(
            view.notes,
            [
                "mpv uses vlc for some features. They stop working until you install it again.",
                "libx goes too. gimp and kate use it for some features, which stop working until you install libx \
                 again.",
            ]
        );
    }

    #[test]
    fn three_notes_show_and_all_of_them_are_in_the_technical_details() {
        let items = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|name| item(name, true, &["app"]))
            .collect();
        let view = review_card(&plan(items), Origin::Orphans, &HashMap::new());
        assert_eq!(view.notes.len(), 4);
        assert_eq!(view.notes[3], "and 2 more");
        assert!(
            view.technical
                .iter()
                .any(|line| line.starts_with("app uses e for some features.")),
            "{:?}",
            view.technical
        );
    }

    #[test]
    fn a_needed_target_names_who_needs_it_once_each_and_offers_no_removal() {
        let need = |target: &str, by: &str| Need {
            target: target.to_string(),
            dependency: target.to_string(),
            required_by: by.to_string(),
            line: format!(":: removing {target} breaks dependency '{target}' required by {by}"),
        };
        let needs = vec![
            need("libx", "vlc"),
            need("libx", "mpv"),
            need("liby", "vlc"),
            need("libx", "gimp"),
            need("libx", "kate"),
        ];
        let view = card(RemovalCheck::Needed(needs), &["libx"], Origin::Package);
        assert_eq!(view.title, "libx can't be uninstalled on its own");
        assert_eq!(
            view.body,
            [
                "Other installed packages need it, and removing it would break them, so Tidewise won't. Nothing was \
              changed. If you don't need them, uninstall them first."
            ]
        );
        assert_eq!(view.list_heading, "Needed by");
        assert_eq!(view.list, ["vlc", "mpv", "gimp", "kate"]);
        assert_eq!(view.show_all, "Show all 4");
        assert_eq!(view.technical.len(), 5);
        assert!(view.technical[0].starts_with(":: removing libx"));
        assert_eq!((view.primary, view.commands.len()), (None, 0));
        assert_eq!(view.secondary, "Back");
    }

    #[test]
    fn a_protected_package_that_would_be_pulled_in_is_named_with_the_way_to_keep_it() {
        let view = card(
            protected(&[("linux", Family::Kernel)]),
            &["vlc"],
            Origin::Package,
        );
        assert_eq!(view.title, "Uninstalling vlc would also remove a kernel");
        assert_eq!(
            view.body,
            [
                "It was the only package that needed linux, so pacman would remove it too. Tidewise never removes a \
              kernel. Nothing was changed."
            ]
        );
        assert_eq!(
            view.command_intro,
            "To keep linux and still uninstall vlc, mark it as installed by you in a terminal, then try again:"
        );
        assert_eq!(view.commands, ["sudo pacman -D --asexplicit linux"]);
        assert_eq!(view.primary, None);
    }

    #[test]
    fn from_the_orphans_the_card_speaks_of_the_ticked_packages() {
        let view = card(
            protected(&[("pipewire", Family::Audio)]),
            &["a", "b"],
            Origin::Orphans,
        );
        assert_eq!(
            view.title,
            "Removing the packages you ticked would also remove pipewire"
        );
        assert_eq!(
            view.body,
            [
                "One of them was the only package that needed it, so pacman would remove it too. Tidewise keeps your \
              sound. Nothing was changed."
            ]
        );
        assert_eq!(
            view.command_intro,
            "Untick the package that uses it, or mark pipewire as installed by you in a terminal:"
        );
        assert_eq!(view.commands, ["sudo pacman -D --asexplicit pipewire"]);
    }

    #[test]
    fn several_pulled_in_protected_packages_make_one_card() {
        let view = card(
            protected(&[("linux", Family::Kernel), ("iwd", Family::Network)]),
            &["vlc"],
            Origin::Package,
        );
        assert_eq!(
            view.title,
            "Uninstalling vlc would also remove protected packages"
        );
        assert_eq!(
            view.body,
            [
                "pacman would remove linux (a kernel) and iwd (your network) too, because nothing else needs them. \
              Tidewise never removes those. Nothing was changed."
            ]
        );
        assert_eq!(
            view.commands,
            [
                "sudo pacman -D --asexplicit linux",
                "sudo pacman -D --asexplicit iwd"
            ]
        );
    }

    #[test]
    fn a_desktop_target_gets_the_command_but_the_sign_in_screen_does_not() {
        let desktop = protected(&[("gnome-shell", Family::Desktop)]);
        let view = refusal_card(
            &desktop,
            &strings(&["gnome-shell"]),
            Origin::Package,
            &[install("gnome-shell", Family::Desktop, false)],
        )
        .unwrap();
        assert_eq!(view.title, "gnome-shell is a desktop, so Tidewise keeps it");
        assert_eq!(
            view.body,
            [
                "Tidewise keeps every desktop it knows, even one you don't use, because removing the one you sign in to \
              would leave you without a desktop. Nothing was changed."
            ]
        );
        assert_eq!(
            view.command_intro,
            "If you're sure you don't use it, you can remove it in a terminal:"
        );
        assert_eq!(view.commands, ["sudo pacman -Rs gnome-shell"]);

        let greeter = protected(&[("sddm", Family::Desktop)]);
        let view = refusal_card(
            &greeter,
            &strings(&["sddm"]),
            Origin::Package,
            &[install("sddm", Family::Desktop, true)],
        )
        .unwrap();
        assert_eq!(
            view.title,
            "sddm is your sign-in screen, so Tidewise keeps it"
        );
        assert_eq!(
            view.body,
            [
                "Tidewise never removes your sign-in screen: a mistake there can stop your computer from starting or \
              connecting. Nothing was changed."
            ]
        );
        assert!(view.commands.is_empty() && view.command_intro.is_empty());

        // Nothing is known about it: no command is offered.
        let view = card(
            protected(&[("sddm", Family::Desktop)]),
            &["sddm"],
            Origin::Package,
        );
        assert!(view.commands.is_empty(), "{:?}", view.commands);
    }

    #[test]
    fn every_other_family_target_has_no_command_and_a_target_wins_over_a_pulled_in_one() {
        for (name, family, phrase) in [
            ("grub", Family::Bootloader, "your bootloader"),
            ("linux", Family::Kernel, "a kernel"),
            (
                "amd-ucode",
                Family::Kernel,
                "your kernel's firmware or microcode",
            ),
            ("pipewire", Family::Audio, "your sound"),
            ("iwd", Family::Network, "your network"),
            ("systemd", Family::Core, "part of pacman or systemd"),
            ("base", Family::Core, "part of base"),
            ("vim", Family::Held, "a package kept by HoldPkg"),
        ] {
            let view = card(
                protected(&[("zzz", Family::Audio), (name, family)]),
                &[name],
                Origin::Package,
            );
            assert!(
                view.title.starts_with(&format!("{name} is ")),
                "{}",
                view.title
            );
            assert_eq!(
                view.body,
                [format!(
                    "Tidewise never removes {phrase}: a mistake there can stop your computer from starting or \
                     connecting. Nothing was changed."
                )]
            );
            assert!(view.commands.is_empty(), "{name}");
        }
    }

    #[test]
    fn a_package_that_is_gone_offers_a_refresh() {
        let one = card(
            RemovalCheck::NotInstalled(strings(&["vlc"])),
            &["vlc"],
            Origin::Package,
        );
        assert_eq!(one.title, "vlc isn't installed any more");
        assert_eq!(
            one.body,
            [
                "It was removed after Apps read the list, perhaps in a terminal. Nothing was changed."
            ]
        );
        assert_eq!(
            one.primary,
            Some((Primary::Refresh, "Refresh Apps".to_string()))
        );
        assert!(one.list.is_empty());

        let two = card(
            RemovalCheck::NotInstalled(strings(&["a", "b"])),
            &["a", "b", "c"],
            Origin::Orphans,
        );
        assert_eq!(
            two.title,
            "2 of the packages you chose aren't installed any more"
        );
        assert_eq!(two.list, ["a", "b"]);
    }

    #[test]
    fn a_group_name_gets_the_command_to_remove_it_by_hand() {
        let one = card(
            RemovalCheck::GroupName(strings(&["rhvoice"])),
            &["rhvoice"],
            Origin::Package,
        );
        assert_eq!(one.title, "rhvoice is also the name of a group");
        assert_eq!(
            one.body,
            [
                "Tidewise can't be sure pacman would remove only the package, so it won't. Nothing was changed. You can \
              remove it in a terminal:"
            ]
        );
        assert_eq!(one.commands, ["sudo pacman -Rs rhvoice"]);
        assert_eq!(one.primary, None);
        let two = card(
            RemovalCheck::GroupName(strings(&["a", "b"])),
            &["a", "b"],
            Origin::Orphans,
        );
        assert_eq!(
            two.title,
            "2 of the packages you chose are also names of groups"
        );
        assert_eq!(two.commands, ["sudo pacman -Rs a", "sudo pacman -Rs b"]);
    }

    #[test]
    fn pacmans_holdpkg_question_names_no_package() {
        let view = card(RemovalCheck::Held, &["vlc"], Origin::Package);
        assert_eq!(
            view.title,
            "Uninstalling vlc would also remove a package kept by HoldPkg"
        );
        assert_eq!(
            view.body,
            ["Tidewise never removes those. Nothing was changed."]
        );
        let view = card(RemovalCheck::Held, &["a", "b"], Origin::Orphans);
        assert_eq!(
            view.title,
            "Removing the packages you ticked would also remove a package kept by HoldPkg"
        );
    }

    #[test]
    fn a_list_is_not_a_refusal() {
        let check = RemovalCheck::Listed(plan(vec![item("vlc", true, &[])]));
        assert_eq!(refusal_card(&check, &[], Origin::Package, &[]), None);
    }

    #[test]
    fn the_done_card_says_what_went_and_what_it_freed() {
        let plan = plan(vec![item("vlc", true, &[]), item("libx", false, &[])]);
        let view = done_card(&plan, &strings(&["vlc"]), &sizes(), &[]);
        assert_eq!(view.title, "vlc is uninstalled");
        assert_eq!(
            view.body,
            ["2 packages were removed. About 50 MB is free again."]
        );
        assert_eq!(
            view.primary,
            Some((Primary::BackToApps, "Back to Apps".to_string()))
        );
        assert!(view.notes.is_empty() && view.secondary.is_empty());

        let many = done_card(&plan, &strings(&["vlc", "libx"]), &HashMap::new(), &[]);
        assert_eq!(many.title, "2 packages are uninstalled");
        assert_eq!(many.body, ["2 packages were removed."]);
    }

    #[test]
    fn a_skipped_after_check_claims_nothing_about_what_was_removed() {
        let plan = plan(vec![item("vlc", true, &[])]);
        let view = done_card(
            &plan,
            &strings(&["vlc"]),
            &sizes(),
            &[Notice::RemovalCheckSkipped],
        );
        assert_eq!(view.title, "pacman finished");
        assert_eq!(view.body, ["pacman reported success."]);
        assert_eq!(view.notes, [CHECK_SKIPPED]);
    }

    #[test]
    fn what_the_after_check_found_is_said_with_the_missing_ones_first() {
        let plan = plan(vec![item("vlc", true, &[])]);
        let done = |notices: &[Notice]| done_card(&plan, &strings(&["vlc"]), &sizes(), notices);

        let partly = done(&[Notice::RemovalIncomplete(2)]);
        assert_eq!(partly.title, "vlc is partly uninstalled");
        assert_eq!(
            partly.body,
            [
                "2 packages from your list are still installed. pacman reported success, so something put them back or \
              kept them. Apps shows what is installed now."
            ]
        );

        let more = done(&[Notice::RemovedNotListed(1)]);
        assert_eq!(more.title, "vlc is uninstalled, and more went with it");
        assert_eq!(
            more.body,
            [
                "1 package that wasn't on your list was removed too. Tidewise didn't ask pacman for that; a script or \
              another program may have done it. Check Apps, and pacman's log under technical details."
            ]
        );
        assert_eq!(more.technical, ["/var/log/pacman.log"]);

        let both = done(&[Notice::RemovedNotListed(3), Notice::RemovalIncomplete(1)]);
        assert_eq!(both.title, "vlc is uninstalled, and more went with it");
        assert_eq!(both.body.len(), 2);
        assert!(both.body[0].starts_with("1 package from your list is still installed."));
        assert!(both.body[1].starts_with("3 packages that weren't on your list were removed too."));
    }

    #[test]
    fn the_shield_row_names_the_family() {
        for (name, family, sign_in, words) in [
            ("kwin", Family::Desktop, false, "Part of your desktop"),
            ("sddm", Family::Desktop, true, "Your sign-in screen"),
            ("linux", Family::Kernel, false, "A kernel"),
            (
                "linux-firmware-amdgpu",
                Family::Kernel,
                false,
                "Your kernel's firmware or microcode",
            ),
            ("grub", Family::Bootloader, false, "Your bootloader"),
            ("pipewire", Family::Audio, false, "Sound"),
            ("iwd", Family::Network, false, "Network"),
            ("pacman", Family::Core, false, "Part of pacman or systemd"),
            ("base", Family::Core, false, "Part of base"),
            (
                "vim",
                Family::Held,
                false,
                "Kept by HoldPkg in your pacman settings",
            ),
        ] {
            assert_eq!(
                shield_words(family, name, sign_in),
                format!("{words}. Tidewise keeps it."),
                "{name}"
            );
        }
    }
}
