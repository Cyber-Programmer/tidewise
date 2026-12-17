# Releasing Tidewise (GitHub release; the AUR comes later)

Written for v0.1.0 and used for every release since. `$ver` is the version being released. A release has two assets:

| Asset | What it is |
|---|---|
| `tidewise-$ver.tar.gz` | our own `git archive` of the tag |
| `PKGBUILD` | made by `packaging/aur/release-pkgbuild.sh`: downloads that tarball and checks its sha256 |

No prebuilt package. Users put the `PKGBUILD` in an empty folder and run `makepkg -si`.

**[human]** marks a step only the human runs: it pushes, publishes, needs `sudo`, or needs a person at a screen.
Claude Code may run the others, and never pushes, tags a release or publishes.

Run the commands from the repository, in one `bash` shell, in this order. Stop at the first step that fails.

Set the version once, here:

```bash
ver=0.3.0
set -o pipefail
repo=$PWD
rel=$HOME/tidewise-release-$ver    # a new folder outside the repository
```

Every later block is in `{ … }` and starts with a check of `$ver`, so in a shell without it the whole block stops.
Make the release folder:

```bash
{
: "${ver:?set it first: ver=0.3.0}"
mkdir "$rel"
}
```

Tools, once **[human]**: `sudo pacman -Syu --needed devtools namcap github-cli`

## 0. Start from the commit to release **[human]**

In **every new terminal**, run the first block above again (`ver`, `pipefail`, `repo`, `rel`), from the repository.

```bash
{
: "${ver:?set it first: ver=0.3.0}"
git switch main
git pull
git status --porcelain      # must print nothing
git log --oneline -1
}
```

CI must be green on that commit. (CI does not run on tags.) If the release date is not the one in the `CHANGELOG.md`
heading, fix the heading in a one-line PR first, then start this step again.

## 1. Tag **[human]**

Use a signed tag only if `git config user.signingkey` prints a key. On 11 Dec 2026 it printed nothing, so:

```bash
{
: "${ver:?set it first: ver=0.3.0}"
git config user.signingkey                    # prints nothing: use -a
git tag -a "v$ver" -m "Tidewise $ver"         # with a key instead: git tag -s "v$ver" -m "Tidewise $ver"
}
```

The tag stays on this machine until step 6: nothing is pushed before the checks have passed.

## 2. The tarball

```bash
{
: "${ver:?set it first: ver=0.3.0}"
git archive --format=tar --prefix="tidewise-$ver/" "v$ver" | gzip -n > "$rel/tidewise-$ver.tar.gz"
sha256sum "$rel/tidewise-$ver.tar.gz"
git archive --format=tar --prefix="tidewise-$ver/" "v$ver" | gzip -n | sha256sum    # must be the same sum
}
```

## 3. The release PKGBUILD

```bash
{
: "${ver:?set it first: ver=0.3.0}"
packaging/aur/release-pkgbuild.sh "$rel/tidewise-$ver.tar.gz" "$rel/release"
git show "v$ver":packaging/aur/PKGBUILD | diff - "$rel/release/PKGBUILD"    # two lines differ: source, sha256sums
(cd "$rel/release" && makepkg --printsrcinfo | diff - .SRCINFO)            # must print nothing
}
```

## 4. Clean chroot build

The tarball goes next to the PKGBUILD because its URL has no asset yet. makepkg uses the local file and still checks
the sha256. `check()` must run: do not pass `--nocheck`.

```bash
{
: "${ver:?set it first: ver=0.3.0}"
cp "$rel/tidewise-$ver.tar.gz" "$rel/release/"
cd "$rel/release"
extra-x86_64-build 2>&1 | tee build.log; echo "exit: $?"    # [human]: devtools asks for sudo
# go on only after "exit: 0" (it is the build's own status only with `set -o pipefail`, set above)
namcap PKGBUILD
namcap "tidewise-$ver-1-x86_64.pkg.tar.zst"
}
```

Only the namcap lines listed in `ACCEPTED_NAMCAP` (`tests/container/tests/package.rs`) are expected; no `E:` line.

No builder path may be in the programs. In the chroot the sources are in `/build/tidewise/src` and cargo's home is
`/build/.cargo` (a bare `/build/…` or `/cargo/…` is what we remap to, and is fine):

```bash
{
: "${ver:?set it first: ver=0.3.0}"
mkdir "$rel/unpacked"
bsdtar -xf "tidewise-$ver-1-x86_64.pkg.tar.zst" -C "$rel/unpacked"
grep -aF -c -e /build/tidewise/src -e /build/.cargo -e "$HOME" -e "$USER" \
  "$rel/unpacked/usr/bin/tidewise" "$rel/unpacked/usr/lib/tidewise/tidewise-helper"    # both counts 0
cd "$repo"
}
```

Also look through `$rel/release/build.log` for `Package contains reference to $srcdir`: it must not be there.

## 5. VM install from the release PKGBUILD **[human]**

On a clean snapshot of the Arch VM, with `base-devel` and `rust` installed: put `release/PKGBUILD` **and**
`tidewise-$ver.tar.gz` into a new, empty folder, then `makepkg -si` as a normal user.

Check:

- the window opens from the application menu (Wayland and, if you have it, X11), with its icon;
- Apps lists the packages; Search finds one;
- install one package, then a group; one password prompt each;
- Update system;
- close the window during a job and open Tidewise again: the job is shown;
- `sudo pacman -R tidewise` removes it.

### For v0.3.0

The release package gets five checks of the 8.8 VM check (`docs/8.8-vm-check.md`), from **one** revert to the
`8.8-ready` snapshot.

1. Revert to `8.8-ready` and start the VM.
2. Before `makepkg -si`, check that both are installed: `pacman -Q base-devel rust`. If either is missing, run
   `sudo pacman -Syu --needed base-devel rust` (never `-S` alone), then reboot.
3. After any reboot, mount the second drive (a reboot unmounts it):
   `sudo mount -o loop ~/tv-disk.img /mnt/tvdisk && sudo chown "$USER": /mnt/tvdisk`
4. Install the release package as above. If `makepkg -s` downloaded anything into the package cache, write it down.
5. Run the checks below in this order, with no further revert: C5 changes nothing, C8 cleans packages and app caches,
   C11 touches only the Trash, C15 only the journal, and C21 needs C8's cleaned cache.
6. Then the general checks above, with `sudo pacman -R tidewise` last. The seeded cache files are not real packages:
   install nothing from the cache, and do not reinstall cowsay or figlet. For "install one package", choose another.

C5 has the only Cancel, so there is one failed password try.

| # | Do | Expect |
| --- | --- | --- |
| C5 | Firefox closed. Clean up, keep 3, Review → Remove <size> → Cancel in the password window, then Review again | "Tidewise couldn't clean up", "Tidewise didn't get permission…", Review again and Back to Clean up; the same review opens, with no password window; the files are still there |
| C8 | Back to Clean up, Scan again, Review → Remove <size>, password once | One password prompt; "N freed", "Clean-up finished"; 6 package files removed. That number holds only if the cache still has just the seeded old versions: otherwise compare with the review's list |
| C11 | Put a file from the second drive in the Trash (the commands are in C11), Scan again, Trash → Review… | "Empty the Trash?" listing `tv-many` and `tv-other-drive.txt`; "Delete 2 items for good"; no password; "The Trash is empty."; `~/Documents/tv-keep.txt` still says `keep` |
| C15 | Old system logs → Review…, at 2 weeks press Remove <size> of logs, password (no Cancel) | "Old logs removed"; the files of `~/tv-journal.txt` whose Tail is more than 2 weeks old are gone, the others are there; `journalctl -n 5` works |
| C21 | Keep 1 and clean the package rows, close Tidewise, then `mkdir -p /tmp/tv-empty && MESA_SHADER_CACHE_DISABLE=true XDG_CACHE_HOME=/tmp/tv-empty tidewise` | "Nothing to clean right now"; the Trash and logs rows as before |

## 6. Publish **[human]**

GitHub's **release immutability** is to be on for every release after v0.1.0 (v0.1.0 itself was published before it
was on). **Once published, an immutable release's tag and assets can never change: a fix is a new version.** So the
release is made as a draft, checked, and only then published.

**Before anything else here:** on GitHub, Settings → General → Releases: "Enable release immutability" is **on**.
v0.2.0 is the first release it applies to.

The notes are this version's section of the CHANGELOG. Push the tag and make the draft:

```bash
{
: "${ver:?set it first: ver=0.3.0}"
git push origin "v$ver"
awk -v head="## [$ver]" 'index($0, head) == 1 {on = 1; next} /^## \[|^\[/ {on = 0} on' CHANGELOG.md > "$rel/notes.md"
cat "$rel/notes.md"      # read it
gh release create "v$ver" --draft --verify-tag --title "Tidewise $ver" --notes-file "$rel/notes.md" \
  "$rel/tidewise-$ver.tar.gz" "$rel/release/PKGBUILD"
}
```

Check the draft: exactly two assets, their digests equal to the local sums, and the notes right. `gh release view
"v$ver"` cannot see a draft (a draft's address is `untagged-…`, not the tag), so ask the list of releases, which shows
drafts to someone who may push:

```bash
{
: "${ver:?set it first: ver=0.3.0}"
draft=".[] | select(.draft and .tag_name == \"v$ver\")"
gh api 'repos/{owner}/{repo}/releases' \
  --jq "$draft | .assets[] | \"\(.digest | ltrimstr(\"sha256:\"))  \(.name)\"" | LC_ALL=C sort > "$rel/draft-sums"
{ (cd "$rel" && sha256sum "tidewise-$ver.tar.gz"); (cd "$rel/release" && sha256sum PKGBUILD); } \
  | LC_ALL=C sort > "$rel/local-sums"
cat "$rel/draft-sums"                       # must be two lines; nothing means no draft was found
diff "$rel/draft-sums" "$rel/local-sums" && [ "$(wc -l < "$rel/draft-sums")" -eq 2 ] && echo "DRAFT OK"
gh api 'repos/{owner}/{repo}/releases' --jq "$draft | .body"      # read the notes
}
```

**Do not publish until this has printed two lines and then `DRAFT OK`.** Then publish:

```bash
{
: "${ver:?set it first: ver=0.3.0}"
gh release edit "v$ver" --draft=false
}
```

## 7. Exactly as a user **[human]**

In a new, empty folder (nothing local to fall back on):

```bash
{
: "${ver:?set it first: ver=0.3.0}"
curl -LO "https://github.com/Cyber-Programmer/tidewise/releases/download/v$ver/PKGBUILD"
cmp PKGBUILD "$rel/release/PKGBUILD"
makepkg --verifysource      # downloads the asset and checks its sha256
}
```

Then, on the VM's clean snapshot again, follow the README's Install section word for word.

## 8. Back to main

On a branch, through a pull request:

- `docs/progress.md`: the tagged commit, the tarball's sha256, the release's address, what the checks showed;
- `README.md`: point the PKGBUILD download link to `v$ver`, and update the status note;
- `CHANGELOG.md`: check that an empty `## [Unreleased]` heading is above this version;
- `docs/security/threat-model.md`: close any item the release settles.

## If something is wrong

- **Before step 6:** fix it through a PR. Then delete the local tag **[human]** (`git tag -d "v$ver"`), remove the
  `$rel` folder and start again.
- **In step 6, before publishing:** the same, and also delete the draft and the pushed tag **[human]**
  (`gh release delete "v$ver"`, `git push origin ":refs/tags/v$ver"`).
- **After publishing:** never move the tag or replace the tarball: its sha256 is in the PKGBUILD people have. Fix it
  and release the next patch version.

## Later: AUR **[human]**

AUR registration is closed on 11 Dec 2026. When it opens:

1. Make an account and add your SSH public key to it.
2. `git clone ssh://aur@aur.archlinux.org/tidewise.git` (an empty repository the first time).
3. Copy `PKGBUILD` and `.SRCINFO` from the folder the script wrote (step 3), not from `packaging/aur/`.
4. Add a `# Maintainer: name <contact>` line at the top of the `PKGBUILD` (namcap asks for it). See threat model
   item 30 for the licence of the package sources, still to be decided.
5. `makepkg --printsrcinfo > .SRCINFO`, `git add PKGBUILD .SRCINFO`, commit, `git push`.

Then change "AUR package: coming" in the README.
