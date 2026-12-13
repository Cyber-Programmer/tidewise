# Container tests (real pacman, as root, in a throwaway Arch container)

Some tests must run the real `pacman` as root (the helper, from M3 on). That is never done on your machine: these
tests run inside a **rootless Podman container** built from a pinned Arch image, with a tiny local repository of dummy
packages, and with **no network**.

## What runs where

```
your machine (normal user)            rootless Podman container (no network)
------------------------------        ----------------------------------------------
tests/container/run.sh        --->    pinned archlinux:base image + Arch Archive snapshot
  cargo builds the helper + tests     local repo /srv/tidewise-test (dummy packages)
  podman run ... --volume bin:ro      the test binary and /opt/tidewise/tidewise-helper, both read-only;
                                      the test runs as the container's "root"
                                      (= your normal user id on the host, see "Why rootless is safe")
```

Rules the harness keeps:

- Rootless Podman only. Never `--privileged`. `run.sh` refuses to run as root.
- The only host paths inside the container are the built test binary and the built `tidewise-helper` (from 5.3a on,
  at `/opt/tidewise/tidewise-helper`), each mounted read-only. (The package image is built from `git archive` of HEAD,
  copied into the image build, not mounted.) Each test file runs in its own fresh container, so state
  one test file leaves behind (for example installed packages) cannot disturb the next.
- Every test file runs with `no-new-privileges`, **except `app_private*`** (WBS 6.11). Those test the refresh an
  ordinary user's app starts, and a user's session does not have that bit. With the bit set, pacman can apply its
  Landlock filesystem sandbox anyway, so a refresh that fails on a real machine would pass here. Those containers are
  still rootless, with `--network=none` and no extra capability.
- `measure_failures` (WBS 6.7a) gets one extra mount: a 64 KiB tmpfs at `/opt/tidewise-small` (`--tmpfs`, made by podman
  itself: no capability, nothing from the host), the disk that fills up. It builds its own packages at test time with
  `bsdtar` and `repo-add` (the image needs no new package) and prints what pacman and the helper say between
  `=== FIXTURE … ===` markers; `extract-fixtures.sh` cuts a run's output into `tests/fixtures/pacman-failure/`. It is a
  measurement: re-run it after an image refresh or a pacman version change and read the diff of the fixtures.
- `--network=none` at test time. The network is used only while the image is built (base image and the Arch Archive
  snapshot), once.
- Every container test starts with `require_container()` (`src/lib.rs`). It says yes only if **both**
  `/run/.containerenv` (Podman/Docker make it) **and** `/srv/tidewise-test/tidewise-test.db.tar.gz` (only our image has
  it) exist. So the tests refuse on your host, and also in some other container such as a distrobox that shares your
  home folder. The smoke tests are `#[ignore]`, so `cargo test --all` never runs them.

## One-time setup (you run these; they need `sudo`)

```
sudo pacman -S podman                                  # if `pacman -Qu` is empty; otherwise: sudo pacman -Syu podman
podman info --format '{{.Host.Security.Rootless}}'     # must print: true
podman unshare cat /proc/self/uid_map                  # expect "0 <your uid> 1" and "1 100000 65536"
```

Rootless containers need a range of extra user ids for your user in `/etc/subuid` and `/etc/subgid`
(`<user>:100000:65536`). Arch creates them for new users; check with `grep "$USER" /etc/subuid /etc/subgid`.

Sources: ArchWiki, *Podman* (installation, rootless setup) <https://wiki.archlinux.org/title/Podman>; `subuid(5)` and
`subgid(5)`; `podman-run(1)` (`--network`, `--volume ...:ro`, `--security-opt`, and `/run/.containerenv`).

**Why rootless is safe here:** inside the container the test is "root" (uid 0), but rootless Podman maps container uid
0 to *your* uid on the host and the other container ids to the subuid range, so "root in the container" is just your
user outside it (user namespaces, `user_namespaces(7)`).

## Run

```
tests/container/run.sh                  # all container tests
tests/container/run.sh dependency       # only tests whose name contains "dependency"
```

The first run builds the image (needs network, a few minutes). Later runs reuse it from Podman's cache, which builds
again only what changed.

## Images and cleanup (7.12)

There is one image of each kind, always tagged `latest`: `localhost/tidewise-test`, `localhost/tidewise-package-build`
(the package's build stage, kept so its downloads stay cached) and `localhost/tidewise-package-test`. All carry the
label `io.github.tidewise.test=1`.

After building, `run.sh` calls `cleanup.sh`, which removes old tags of those three names and dangling images with that
label. Nothing else on the machine is touched. Its test uses a fake podman and removes nothing:
`tests/container/cleanup.test.sh` (not in CI).

An untagged image built before 7.12 has no label, so `cleanup.sh` leaves it. `podman images -f dangling=true` lists
those; check that they are yours before removing them by hand.

CI: not built yet. GitHub's Ubuntu runners should be able to run rootless Podman, but I have not checked, so a
CI job comes in its own task.

## What is in the image

- `docker.io/library/archlinux:base`, **pinned by digest** in the `Containerfile` (image version `20261108.0.623074`).
- Packages from the **Arch Linux Archive snapshot** of the same day, not a live mirror
  (<https://wiki.archlinux.org/title/Arch_Linux_Archive>), so a rebuild gives the same versions.
- `/srv/tidewise-test`: a local repository `[tidewise-test]` (`SigLevel = Never`, for this repository in this image
  only) with dummy packages built from `pkgs/*/PKGBUILD` by `makepkg` and indexed with `repo-add`:
  `tidewise-dummy-hello`, `tidewise-dummy-lib`, `tidewise-dummy-app` (depends on the lib), and, for the helper's jobs
  (5.3b): `-prov-a` and `-prov-b` (both provide `tidewise-virtual`), `-needs-virtual` (depends on it), `-conf-x` and
  `-conf-y` (conflict with each other), `-upd` 1.0, `-old`, `-scriptlet` (its install script reports its environment,
  umask and a command found through `PATH` into `/tmp/tidewise-scriptlet-*`), and `-slow-a` / `-slow-b` (install
  scripts that sleep 3 seconds and leave `/tmp/tidewise-slow-*-started|done` markers).
  For the removal check (5.3c): `-victim`, `-remover` (its install script deletes the victim's database entry, so the
  victim vanishes from `pacman -Q`) and `-breaker` (its install script removes `ALPM_DB_VERSION`, so the next `pacman -Q`
  fails with exit 255 until the test puts the file back from `/tmp/tidewise-db-version-backup`).
- `/srv/tidewise-later`: packages built from `pkgs-later/` that are **not** in the repository database: `tidewise-dummy-upd`
  2.0 (a newer version of the one in the repository) and `tidewise-dummy-new` (replaces `tidewise-dummy-old`). A test
  copies one into `/srv/tidewise-test`, runs `repo-add` and `pacman -Sy`, and an update or a pending replacement
  exists, with no network.
- The package lists were refreshed once at build time, so tests use a plain `pacman -S` (never `-Sy`: golden rule 4).

## The package image (5.5)

`tests/container/tests/package.rs` tests the real package, so it runs in a second image, `localhost/tidewise-package-test`
(`Containerfile.package`), built on top of the test image above:

1. `run.sh` makes a tarball of `git archive` of **HEAD** (prefix `tidewise-<pkgver>/`, `gzip -n`, so the same commit gives
   the same bytes) and takes `PKGBUILD` and `.SRCINFO` from HEAD. It warns when the working tree has uncommitted changes:
   the package is HEAD, not your files. Commit before you run it.
2. **Build stage** (a clean pinned Arch from the same Archive snapshot): `base-devel`, `rust` and the recipe's own `depends`
   and `makedepends` are installed, then `makepkg` runs as the ordinary user `builder`: `build()`, `check()` (the whole
   workspace's tests, in release mode) and `package()`. The release build takes about 15 minutes; podman caches the stage,
   so it is rebuilt only when HEAD's tarball, the recipe or `Containerfile.package` changes.
3. **Test stage**: the test image, plus the package, `binutils`, `namcap`, `desktop-file-utils` and the package's runtime
   dependencies. No Rust toolchain.

Needs network **only while building** (the Archive snapshot, and crates.io for `cargo build --locked`); the tests run with
`--network=none`. The pacman calls of this file that run while the image is built use `--disable-download-timeout`,
because the Arch Archive server is sometimes slow ("Operation too slow", seen on every attempt on 16 Nov 2026); it is
never used at test time. If a build fails with that error anyway, run it again later.

```
tests/container/run.sh package          # build the package image if HEAD changed, run only the package tests
tests/container/run.sh                  # everything (the package image is built too)
tests/container/run.sh polkit           # a filter that does not say "package" does not build or run the package image
```

The tests install the package with `pacman -U`, check owners, modes, no setuid, no RPATH/RUNPATH, `ldd`, `namcap`
(only the accepted lines in `ACCEPTED_NAMCAP`, each with its reason), `.SRCINFO` against `makepkg --printsrcinfo`, polkitd
with the policy **the package** installed, a real `pkexec` job through the installed helper, and `pacman -R`.

Every test file whose name starts with `package` runs in this image. `package_hostile.rs` (5.6) is the hostile-input table:
one test, 106 rows, each sent through the real `pkexec` to the installed helper (bad names, bad JSON, 2 MiB and more,
hostile `argv[1]`, wrong program names, a hostile environment, a leaked descriptor, values pkexec itself refuses), with the
whole journal entry compared and "nothing changed" checked after every row; it takes about 20 seconds once the image
exists. The caller is root, so it shows what reaches the helper, not pkexec's protection for an ordinary user (the VM
checklist, `docs/security/pentest-checklist.md`). To run only it: `tests/container/run.sh package_hostile`.

## Re-read the 6.22 measurement on every image or pacman change

`pacman_check_folder.rs` and `pacman_check_folder_locked.rs` measure what the install check relies on (decision 0014):
root's `pacman -Sw`, run in a folder whose `sync` and `local` are links to pacman's real ones, writes nothing through
them and makes and needs no real `db.lck`, for pacman 7.1.0. The helper does not check this at run time. **Re-run both
files and read their output (`tests/container/run.sh pacman_check_folder -- --nocapture`) on every image refresh and
every pacman version change**, and stop if anything real changed.

## Refreshing the image

Do it about once a month, or when `run.sh` fails with `GLIBC_x.y not found` (your machine's glibc is newer than the
image's, and the test binaries and the helper are built on your machine):

1. `podman pull docker.io/library/archlinux:base`
2. `podman image inspect docker.io/library/archlinux:base --format '{{.Digest}} {{.Labels}}'` for the new digest and the
   `org.opencontainers.image.version` label (its date, `YYYYMMDD`).
3. In the `Containerfile`, set the new digest in `FROM` and the same day in `ARCHIVE_DAY` (`YYYY/MM/DD`) and the version
   in the comment.
4. `tests/container/run.sh`, then one commit: `chore(container): refresh base image to YYYY-MM-DD`.

## Troubleshooting

- **`pasta failed ... Failed to open() /dev/net/tun: No such device` while building.** Seen on 14 Nov 2026: the running
  kernel (7.2.9) was older than the installed `linux` package (7.3.4), so its modules directory was gone and `tun`
  could not load. Reboot into the installed kernel. (Only the build needs this network; tests use `--network=none`.)
- **`run.sh: podman is not running rootless`**: see the one-time setup.
- **A test says "refusing to run"**: you ran the binary outside `run.sh`. That is the guard working.
