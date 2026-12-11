#!/usr/bin/bash
# Makes the PKGBUILD and .SRCINFO of a release from the release tarball (WBS 6.9; docs/release.md).
#
#   packaging/aur/release-pkgbuild.sh tidewise-X.Y.Z.tar.gz <new folder>
#
# The repository's PKGBUILD is a template: a local source and the checksum SKIP, because it cannot
# hold the checksum of a tarball made from itself. Both files are read from INSIDE the tarball, so
# the released recipe is the tagged template by construction. Two lines change in each: the source
# becomes the release's download URL, and SKIP becomes the tarball's sha256. Anything unexpected,
# and above all a SKIP left anywhere, stops the script before it writes. Nothing uses the network.
set -euo pipefail
export LC_ALL=C PATH=/usr/bin
unset TAR_OPTIONS GZIP

url='https://github.com/Cyber-Programmer/tidewise'

die() {
  echo "release-pkgbuild.sh: $*" >&2
  exit 1
}

# replace_line <array name> <old line> <new line>: exactly one line of the array must be <old line>.
replace_line() {
  local -n lines=$1
  local i found=0
  for i in "${!lines[@]}"; do
    if [ "${lines[$i]}" = "$2" ]; then
      lines[i]=$3
      found=$((found + 1))
    fi
  done
  [ "$found" -eq 1 ] || die "the template must have exactly one line: $2"
}

[ "$#" -eq 2 ] || die "usage: release-pkgbuild.sh <tidewise-X.Y.Z.tar.gz> <new folder>"
tarball=$1
out=$2
[ -f "$tarball" ] || die "no such file: $tarball"
[ ! -e "$out" ] || die "$out already exists"
[[ ${tarball##*/} =~ ^tidewise-([0-9]+\.[0-9]+\.[0-9]+)\.tar\.gz$ ]] ||
  die "not named tidewise-X.Y.Z.tar.gz: ${tarball##*/}"
pkgver=${BASH_REMATCH[1]}
prefix="tidewise-$pkgver/"

entries=$(tar --list --gzip --file="$tarball") || die "cannot read $tarball"
while IFS= read -r entry; do
  [[ $entry == "$prefix"* ]] || die "an entry outside $prefix: $entry"
done <<<"$entries"
for file in PKGBUILD .SRCINFO; do
  [[ $'\n'$entries$'\n' == *$'\n'"${prefix}packaging/aur/$file"$'\n'* ]] ||
    die "the tarball has no packaging/aur/$file"
done

mapfile -t pkgbuild < <(tar -xOzf "$tarball" "${prefix}packaging/aur/PKGBUILD")
mapfile -t srcinfo < <(tar -xOzf "$tarball" "${prefix}packaging/aur/.SRCINFO")

sum=$(sha256sum <"$tarball")
sum=${sum%% *}
[[ $sum =~ ^[0-9a-f]{64}$ ]] || die "no sha256 for $tarball"

# The single quotes are on purpose: the PKGBUILD keeps its variables.
asset='$url/releases/download/v$pkgver/$pkgname-$pkgver.tar.gz'
# The first two change nothing: they check the template is for this version and this address.
replace_line pkgbuild "pkgver=$pkgver" "pkgver=$pkgver"
replace_line pkgbuild "url='$url'" "url='$url'"
replace_line pkgbuild 'source=("$pkgname-$pkgver.tar.gz")' "source=(\"$asset\")"
replace_line pkgbuild "sha256sums=('SKIP')" "sha256sums=('$sum')"
replace_line srcinfo $'\t'"source = tidewise-$pkgver.tar.gz" \
  $'\t'"source = $url/releases/download/v$pkgver/tidewise-$pkgver.tar.gz"
replace_line srcinfo $'\t'"sha256sums = SKIP" $'\t'"sha256sums = $sum"

for line in "${pkgbuild[@]}" "${srcinfo[@]}"; do
  [[ $line =~ ^[[:space:]]*# ]] && continue
  [[ $line != *SKIP* ]] || die "SKIP is still in: $line"
done

mkdir -- "$out"
printf '%s\n' "${pkgbuild[@]}" >"$out/PKGBUILD"
printf '%s\n' "${srcinfo[@]}" >"$out/.SRCINFO"
echo "wrote $out/PKGBUILD and $out/.SRCINFO (sha256 $sum)"
