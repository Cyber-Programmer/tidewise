//! `packaging/aur/release-pkgbuild.sh` (WBS 6.9): the only thing that makes the PKGBUILD attached to a release.
//!
//! The repository's PKGBUILD is a template with a local source and the checksum `SKIP` (`packaging.rs`). The script
//! takes the release tarball, reads the template and its `.SRCINFO` from inside it, and writes copies in which the
//! source is the release's download URL and the checksum is the tarball's sha256. These tests run the real script on
//! small tarballs made from the repository's real two files. What they guarantee: the released recipe differs from
//! the tagged template in exactly those two lines, and the script writes nothing at all rather than a `SKIP`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const URL: &str = "https://github.com/Cyber-Programmer/tidewise";

fn aur(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packaging/aur")
        .join(name)
}

fn template(name: &str) -> String {
    fs::read_to_string(aur(name)).unwrap()
}

/// A program by absolute path with a list of arguments and an empty environment, as the rest of the repository runs
/// programs. The paths are the same on Arch and on the Ubuntu of CI.
#[expect(
    clippy::disallowed_methods,
    reason = "this test runs the release script (bash), and tar and sha256sum on its own temporary files"
)]
fn run(program: &str, args: &[&str]) -> Output {
    Command::new(program)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|error| panic!("could not start {program}: {error}"))
}

/// A throwaway folder with a space in its name (a user's download folder may have one), removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "tidewise release test {}-{number}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        TempDir(path)
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_string()
    }
}

impl Drop for TempDir {
    #[expect(
        clippy::disallowed_methods,
        reason = "removes the folder this test itself made in the temporary directory"
    )]
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `<tmp>/tidewise-<version>.tar.gz` holding `tidewise-<version>/packaging/aur/{PKGBUILD,.SRCINFO}`, and each name in
/// `extra` as one more file at the top of the archive.
fn tarball(tmp: &TempDir, version: &str, pkgbuild: &str, srcinfo: &str, extra: &[&str]) -> String {
    let prefix = format!("tidewise-{version}");
    let tree = tmp.0.join("tree");
    let folder = tree.join(&prefix).join("packaging/aur");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("PKGBUILD"), pkgbuild).unwrap();
    fs::write(folder.join(".SRCINFO"), srcinfo).unwrap();
    let file = tmp.path(&format!("{prefix}.tar.gz"));
    let tree_arg = tree.to_str().unwrap().to_string();
    let mut args = vec!["--create", "--gzip", "--file", &file, "-C", &tree_arg];
    args.push(&prefix);
    for name in extra {
        fs::write(tree.join(name), "x").unwrap();
        args.push(name);
    }
    let made = run("/usr/bin/tar", &args);
    assert!(made.status.success(), "{made:?}");
    file
}

fn good_tarball(tmp: &TempDir) -> String {
    tarball(
        tmp,
        VERSION,
        &template("PKGBUILD"),
        &template(".SRCINFO"),
        &[],
    )
}

fn script(args: &[&str]) -> Output {
    let path = aur("release-pkgbuild.sh");
    let mut all = vec![path.to_str().unwrap()];
    all.extend_from_slice(args);
    run("/usr/bin/bash", &all)
}

/// The script refuses with its own message that holds `why`, and writes no output folder.
fn assert_refused(tmp: &TempDir, tarball: &str, why: &str) {
    let out = tmp.path("out");
    let result = script(&[tarball, &out]);
    let said = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(1), "{said}");
    assert!(
        said.starts_with("release-pkgbuild.sh: ") && said.contains(why),
        "expected {why:?} in: {said}"
    );
    assert!(!Path::new(&out).exists(), "it wrote {out} anyway");
}

/// The lines that differ, as (template, released). Same number of lines and the same end.
fn changed(before: &str, after: &str) -> Vec<(String, String)> {
    assert_eq!(before.split('\n').count(), after.split('\n').count());
    before
        .split('\n')
        .zip(after.split('\n'))
        .filter(|(old, new)| old != new)
        .map(|(old, new)| (old.to_string(), new.to_string()))
        .collect()
}

fn pair(old: &str, new: &str) -> (String, String) {
    (old.to_string(), new.to_string())
}

#[test]
fn the_released_files_differ_from_the_template_in_the_source_and_checksum_only() {
    let tmp = TempDir::new();
    let file = good_tarball(&tmp);
    let out = tmp.path("out");
    let result = script(&[&file, &out]);
    assert!(result.status.success(), "{result:?}");

    let sums = run("/usr/bin/sha256sum", &[&file]);
    let sum = String::from_utf8(sums.stdout).unwrap()[..64].to_string();
    let read = |name: &str| fs::read_to_string(Path::new(&out).join(name)).unwrap();

    assert_eq!(
        changed(&template("PKGBUILD"), &read("PKGBUILD")),
        [
            pair(
                r#"source=("$pkgname-$pkgver.tar.gz")"#,
                r#"source=("$url/releases/download/v$pkgver/$pkgname-$pkgver.tar.gz")"#,
            ),
            pair("sha256sums=('SKIP')", &format!("sha256sums=('{sum}')")),
        ]
    );
    assert_eq!(
        changed(&template(".SRCINFO"), &read(".SRCINFO")),
        [
            pair(
                &format!("\tsource = tidewise-{VERSION}.tar.gz"),
                &format!("\tsource = {URL}/releases/download/v{VERSION}/tidewise-{VERSION}.tar.gz"),
            ),
            pair("\tsha256sums = SKIP", &format!("\tsha256sums = {sum}")),
        ]
    );
}

#[test]
fn it_refuses_without_exactly_a_tarball_and_a_folder() {
    let tmp = TempDir::new();
    let file = good_tarball(&tmp);
    for args in [
        &[][..],
        &[file.as_str()][..],
        &[file.as_str(), "a", "b"][..],
    ] {
        let result = script(args);
        assert_eq!(result.status.code(), Some(1), "{args:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("usage:"));
    }
}

#[test]
fn it_refuses_a_tarball_that_is_not_named_like_a_release() {
    let tmp = TempDir::new();
    let file = good_tarball(&tmp);
    let other = tmp.path("tidewise.tar.gz");
    fs::copy(&file, &other).unwrap();
    assert_refused(&tmp, &other, "not named tidewise-X.Y.Z.tar.gz");
}

#[test]
fn it_refuses_an_entry_outside_the_versions_folder() {
    let tmp = TempDir::new();
    let file = tarball(
        &tmp,
        VERSION,
        &template("PKGBUILD"),
        &template(".SRCINFO"),
        &["stray"],
    );
    assert_refused(&tmp, &file, "outside tidewise-");
}

#[test]
fn it_refuses_a_version_the_template_does_not_have() {
    let tmp = TempDir::new();
    let file = tarball(
        &tmp,
        "9.9.9",
        &template("PKGBUILD"),
        &template(".SRCINFO"),
        &[],
    );
    assert_refused(&tmp, &file, "pkgver=9.9.9");
}

#[test]
fn it_refuses_a_recipe_that_is_not_the_template() {
    // Already filled (or edited by hand): the script does not guess what to replace.
    let tmp = TempDir::new();
    let filled = template("PKGBUILD").replace("'SKIP'", &format!("'{}'", "a".repeat(64)));
    let file = tarball(&tmp, VERSION, &filled, &template(".SRCINFO"), &[]);
    assert_refused(&tmp, &file, "sha256sums=('SKIP')");
}

#[test]
fn it_never_writes_a_recipe_that_still_says_skip() {
    // A second array the two replacements do not know about.
    let tmp = TempDir::new();
    let sneaky = format!("{}sha256sums_x86_64=('SKIP')\n", template("PKGBUILD"));
    let file = tarball(&tmp, VERSION, &sneaky, &template(".SRCINFO"), &[]);
    assert_refused(&tmp, &file, "SKIP is still in");
}

#[test]
fn it_does_not_write_into_a_folder_that_exists() {
    let tmp = TempDir::new();
    let file = good_tarball(&tmp);
    let out = tmp.path("out");
    fs::create_dir(&out).unwrap();
    let result = script(&[&file, &out]);
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("already exists"));
    assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
}
