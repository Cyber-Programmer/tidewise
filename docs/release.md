# Releasing Tidewise (GitHub release; the AUR comes later)

Written for v0.1.0. A release has two assets:

| Asset | What it is |
|---|---|
| `tidewise-0.1.0.tar.gz` | our own `git archive` of the tag |
| `PKGBUILD` | made by `packaging/aur/release-pkgbuild.sh`: downloads that tarball and checks its sha256 |

No prebuilt package. Users put the `PKGBUILD` in an empty folder and run `makepkg -si`.

**[human]** marks a step only the human runs: it pushes, publishes, needs `sudo`, or needs a person at a screen.
Claude Code may run the others, and never pushes, tags a release or publishes.

Run the commands from the repository, in one shell, in this order. Stop at the first step that fails.

```bash
set -o pipefail
repo=$PWD
rel=$HOME/tidewise-release-0.1.0    # a new folder outside the repository
mkdir "$rel"
```

Tools, once **[human]**: `sudo pacman -Syu --needed devtools namcap github-cli`

## 0. Start from the commit to release **[human]**

```bash
git switch main
git pull
git status --porcelain      # must print nothing
git log --oneline -1
```

CI must be green on that commit. (CI does not run on tags.) If the release date is not the one in the `CHANGELOG.md`
heading, fix the heading in a one-line PR first, then start this step again.

## 1. Tag **[human]**

Use a signed tag only if `git config user.signingkey` prints a key. On 11 Dec 2026 it printed nothing, so:

```bash
git config user.signingkey                    # prints nothing: use -a
git tag -a v0.1.0 -m "Tidewise 0.1.0"         # with a key instead: git tag -s v0.1.0 -m "Tidewise 0.1.0"
```

The tag stays on this machine until step 6: nothing is pushed before the checks have passed.

## 2. The tarball

```bash
git archive --format=tar --prefix=tidewise-0.1.0/ v0.1.0 | gzip -n > "$rel/tidewise-0.1.0.tar.gz"
sha256sum "$rel/tidewise-0.1.0.tar.gz"
git archive --format=tar --prefix=tidewise-0.1.0/ v0.1.0 | gzip -n | sha256sum    # must be the same sum
```

## 3. The release PKGBUILD

```bash
packaging/aur/release-pkgbuild.sh "$rel/tidewise-0.1.0.tar.gz" "$rel/release"
git show v0.1.0:packaging/aur/PKGBUILD | diff - "$rel/release/PKGBUILD"    # two lines differ: source, sha256sums
(cd "$rel/release" && makepkg --printsrcinfo | diff - .SRCINFO)            # must print nothing
```

## 4. Clean chroot build

The tarball goes next to the PKGBUILD because its URL has no asset yet. makepkg uses the local file and still checks
the sha256. `check()` must run: do not pass `--nocheck`.

```bash
cp "$rel/tidewise-0.1.0.tar.gz" "$rel/release/"
cd "$rel/release"
extra-x86_64-build 2>&1 | tee build.log; echo "exit: $?"    # [human]: devtools asks for sudo
# go on only after "exit: 0" (it is the build's own status only with `set -o pipefail`, set above)
namcap PKGBUILD
namcap tidewise-0.1.0-1-x86_64.pkg.tar.zst
```

Only the namcap lines listed in `ACCEPTED_NAMCAP` (`tests/container/tests/package.rs`) are expected; no `E:` line.

No builder path may be in the programs. In the chroot the sources are in `/build/tidewise/src` and cargo's home is
`/build/.cargo` (a bare `/build/…` or `/cargo/…` is what we remap to, and is fine):

```bash
mkdir "$rel/unpacked"
bsdtar -xf tidewise-0.1.0-1-x86_64.pkg.tar.zst -C "$rel/unpacked"
grep -aF -c -e /build/tidewise/src -e /build/.cargo -e "$HOME" -e "$USER" \
  "$rel/unpacked/usr/bin/tidewise" "$rel/unpacked/usr/lib/tidewise/tidewise-helper"    # both counts 0
cd "$repo"
```

Also look through `$rel/release/build.log` for `Package contains reference to $srcdir`: it must not be there.

## 5. VM install from the release PKGBUILD **[human]**

On a clean snapshot of the Arch VM, with `base-devel` and `rust` installed: put `release/PKGBUILD` **and**
`tidewise-0.1.0.tar.gz` into a new, empty folder, then `makepkg -si` as a normal user.

Check:

- the window opens from the application menu (Wayland and, if you have it, X11), with its icon;
- Apps lists the packages; Search finds one;
- install one package, then a group; one password prompt each;
- Update system;
- close the window during a job and open Tidewise again: the job is shown;
- `sudo pacman -R tidewise` removes it.

## 6. Publish **[human]**

GitHub's **release immutability** is to be on for every release after v0.1.0 (v0.1.0 itself was published before it
was on). **Once published, an immutable release's tag and assets can never change: a fix is a new version.** So the
release is made as a draft, checked, and only then published.

The notes are the 0.1.0 section of the CHANGELOG. Push the tag and make the draft:

```bash
git push origin v0.1.0
awk '/^## \[0\.1\.0\]/ {on = 1; next} /^## \[|^\[/ {on = 0} on' CHANGELOG.md > "$rel/notes.md"
cat "$rel/notes.md"      # read it
gh release create v0.1.0 --draft --verify-tag --title "Tidewise 0.1.0" --notes-file "$rel/notes.md" \
  "$rel/tidewise-0.1.0.tar.gz" "$rel/release/PKGBUILD"
```

Check the draft: exactly two assets, their digests equal to the local sums, and the notes right:

```bash
gh release view v0.1.0 --json assets --jq '.assets[] | "\(.digest)  \(.name)"'
sha256sum "$rel/tidewise-0.1.0.tar.gz" "$rel/release/PKGBUILD"
gh release view v0.1.0 --json body --jq .body
```

Then publish:

```bash
gh release edit v0.1.0 --draft=false
```

## 7. Exactly as a user **[human]**

In a new, empty folder (nothing local to fall back on):

```bash
curl -LO https://github.com/Cyber-Programmer/tidewise/releases/download/v0.1.0/PKGBUILD
cmp PKGBUILD "$rel/release/PKGBUILD"
makepkg --verifysource      # downloads the asset and checks its sha256
```

Then, on the VM's clean snapshot again, follow the README's Install section word for word.

## 8. Back to main

On a branch, through a pull request:

- `docs/progress.md`: the tagged commit, the tarball's sha256, the release's address, what the checks showed;
- `CHANGELOG.md`: a new `## [Unreleased]` heading above 0.1.0;
- `docs/security/threat-model.md`, item 28: closed.

## If something is wrong

- **Before step 6:** fix it through a PR. Then delete the local tag **[human]** (`git tag -d v0.1.0`), remove the
  `$rel` folder and start again.
- **In step 6, before publishing:** the same, and also delete the draft and the pushed tag **[human]**
  (`gh release delete v0.1.0`, `git push origin :refs/tags/v0.1.0`).
- **After publishing:** never move the tag or replace the tarball: its sha256 is in the PKGBUILD people have. Fix it
  and release 0.1.1.

## Later: AUR **[human]**

AUR registration is closed on 11 Dec 2026. When it opens:

1. Make an account and add your SSH public key to it.
2. `git clone ssh://aur@aur.archlinux.org/tidewise.git` (an empty repository the first time).
3. Copy `PKGBUILD` and `.SRCINFO` from the folder the script wrote (step 3), not from `packaging/aur/`.
4. Add a `# Maintainer: name <contact>` line at the top of the `PKGBUILD` (namcap asks for it). See threat model
   item 30 for the licence of the package sources, still to be decided.
5. `makepkg --printsrcinfo > .SRCINFO`, `git add PKGBUILD .SRCINFO`, commit, `git push`.

Then change "AUR package: coming" in the README.
