//! Where the user's app caches are (WBS 8.2, decision 0022). Pure: the caller reads the environment.

use std::ffi::OsStr;
use std::path::PathBuf;

/// `$XDG_CACHE_HOME` if it is an absolute path, else `$HOME/.cache`. `None` with neither.
pub fn cache_home(xdg_cache_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    let absolute = |value: &OsStr| Some(PathBuf::from(value)).filter(|path| path.is_absolute());
    xdg_cache_home
        .and_then(absolute)
        .or_else(|| home.and_then(absolute).map(|home| home.join(".cache")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(xdg: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
        cache_home(xdg.map(OsStr::new), home.map(OsStr::new))
    }

    #[test]
    fn an_absolute_xdg_cache_home_wins() {
        assert_eq!(of(Some("/x/c"), Some("/home/u")), Some("/x/c".into()));
        assert_eq!(of(Some("/x/c"), None), Some("/x/c".into()));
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
        }
    }
}
