//! Where the user's app caches are (WBS 8.2, decision 0022). Pure: the caller reads the environment.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

/// The cache folder, with what it must never hold: the home folder and the person's data and settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheHome {
    pub path: PathBuf,
    home: PathBuf,
    /// The data and config folders, the usual ones and those the environment names.
    own: Vec<PathBuf>,
}

impl CacheHome {
    /// `$XDG_CACHE_HOME` if it is an absolute path, else `$HOME/.cache`. `None` without an absolute `$HOME`: what
    /// must be kept out of a cache folder can't be told then.
    pub fn new(
        xdg_cache_home: Option<&OsStr>,
        xdg_data_home: Option<&OsStr>,
        xdg_config_home: Option<&OsStr>,
        home: Option<&OsStr>,
    ) -> Option<Self> {
        let absolute = |value: &OsStr| Some(PathBuf::from(value)).filter(|path| path.is_absolute());
        let home = home.and_then(absolute)?;
        let path = xdg_cache_home
            .and_then(absolute)
            .unwrap_or_else(|| home.join(".cache"));
        let mut own = vec![home.join(".local/share"), home.join(".config")];
        own.extend(
            [xdg_data_home, xdg_config_home]
                .into_iter()
                .flatten()
                .filter_map(absolute),
        );
        Some(Self { path, home, own })
    }

    /// Whether `folder`, written without links, is or holds the home, data or config folder, or is inside one of the
    /// last two. A cache folder anywhere else, on another drive too, is fine.
    pub(crate) fn holds_your_files(&self, folder: &Path) -> bool {
        // As written where it cannot be resolved: then it is not there, and nothing in it can be reached.
        let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        real(&self.home).starts_with(folder)
            || self
                .own
                .iter()
                .map(|own| real(own))
                .any(|own| folder.starts_with(&own) || own.starts_with(folder))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(xdg: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
        CacheHome::new(xdg.map(OsStr::new), None, None, home.map(OsStr::new))
            .map(|found| found.path)
    }

    #[test]
    fn an_absolute_xdg_cache_home_wins() {
        assert_eq!(of(Some("/x/c"), Some("/home/u")), Some("/x/c".into()));
    }

    #[test]
    fn otherwise_it_is_dot_cache_in_the_home() {
        for xdg in [None, Some(""), Some("relative"), Some("./c")] {
            assert_eq!(
                of(xdg, Some("/home/u")),
                Some("/home/u/.cache".into()),
                "{xdg:?}"
            );
        }
    }

    #[test]
    fn without_an_absolute_home_there_is_no_answer() {
        for home in [None, Some(""), Some("home/u")] {
            assert_eq!(of(None, home), None, "{home:?}");
            assert_eq!(of(Some("/x/c"), home), None, "{home:?}");
        }
    }
}
