//! What Tidewise knows about folders in `~/.cache` (decision 0022): a short list in code, each entry with its reason.
//! Everything not on it is unknown; nothing is guessed from a folder's content.

/// What the screen does with a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// Made again by itself: ticked.
    Rebuilds,
    /// Needs a download to rebuild: not ticked.
    Costly,
    /// Sign-ins or keys would be lost: not offered.
    Sensitive,
    /// Not on the list: not ticked, "Tidewise doesn't know this folder".
    Unknown,
}

/// Why a folder has its tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    MadeFromLocalFiles,
    WebPagesFetchedAgain,
    BuiltPackages,
    DownloadedModels,
    DownloadedBrowsers,
    LauncherCode,
    BrowserProfile,
    Keys,
    Cookies,
    NotKnown,
}

/// The tier of the top-level folder `name`, and why.
pub fn tier_of(_name: &str) -> (Tier, Why) {
    (Tier::Unknown, Why::NotKnown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folders_of_decision_0022_have_their_tier_and_reason() {
        use Tier::{Costly, Rebuilds, Sensitive};
        use Why::*;
        for (name, tier, why) in [
            ("thumbnails", Rebuilds, MadeFromLocalFiles),
            ("mesa_shader_cache", Rebuilds, MadeFromLocalFiles),
            ("fontconfig", Rebuilds, MadeFromLocalFiles),
            ("mozilla", Rebuilds, WebPagesFetchedAgain),
            ("google-chrome", Rebuilds, WebPagesFetchedAgain),
            ("chromium", Rebuilds, WebPagesFetchedAgain),
            ("yay", Costly, BuiltPackages),
            ("paru", Costly, BuiltPackages),
            ("huggingface", Costly, DownloadedModels),
            ("ms-playwright", Costly, DownloadedBrowsers),
            ("hyperframes", Costly, DownloadedBrowsers),
            ("legendary", Costly, LauncherCode),
            ("heroic_gogdl", Costly, LauncherCode),
            ("ms-playwright-mcp", Sensitive, BrowserProfile),
            ("Proton", Sensitive, Keys),
            ("stirling.pdf.dev", Sensitive, Cookies),
        ] {
            assert_eq!(tier_of(name), (tier, why), "{name}");
        }
    }

    #[test]
    fn a_name_must_match_exactly() {
        for name in [
            "",
            "Thumbnails",
            "mozilla2",
            "proton",
            "yay ",
            "something-else",
        ] {
            assert_eq!(tier_of(name), (Tier::Unknown, Why::NotKnown), "{name:?}");
        }
    }
}
