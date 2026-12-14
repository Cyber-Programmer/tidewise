//! Where the user's app caches are (WBS 8.2, decision 0022). Pure: the caller reads the environment.

use std::ffi::OsStr;
use std::path::PathBuf;

/// The cache folder, with what it must never hold: the home folder and the person's data and settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheHome {
    pub path: PathBuf,
}

impl CacheHome {
    /// `$XDG_CACHE_HOME` if it is an absolute path, else `$HOME/.cache`. `None` without an absolute `$HOME`: what
    /// must be kept out of a cache folder can't be told then.
    pub fn new(
        xdg_cache_home: Option<&OsStr>,
        _xdg_data_home: Option<&OsStr>,
        _xdg_config_home: Option<&OsStr>,
        home: Option<&OsStr>,
    ) -> Option<Self> {
        let absolute = |value: &OsStr| Some(PathBuf::from(value)).filter(|path| path.is_absolute());
        let path = xdg_cache_home
            .and_then(absolute)
            .or_else(|| home.and_then(absolute).map(|home| home.join(".cache")))?;
        Some(Self { path })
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
