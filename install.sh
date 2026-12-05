#!/bin/sh
# Install Trine on Linux or macOS from a GitHub release.
#
#   curl -fsSL https://raw.githubusercontent.com/koongipaloongi/trine/main/install.sh | sh
#
# Settings (environment variables):
#   TRINE_VERSION        a release tag such as v1.0.0 (default: the latest release)
#   TRINE_INSTALL        where to install (default: ~/.trine; the program goes in its bin/)
#   TRINE_DOWNLOAD_BASE  where releases live (default: the GitHub releases of koongipaloongi/trine)
#
# The archive is checked against the release's SHA256SUMS before anything is installed. Nothing
# outside TRINE_INSTALL is changed: add its bin/ to your PATH yourself (the script says how).
set -eu

REPO_RELEASES="https://github.com/koongipaloongi/trine/releases"
base="${TRINE_DOWNLOAD_BASE:-$REPO_RELEASES}"
version="${TRINE_VERSION:-latest}"
dest="${TRINE_INSTALL:-$HOME/.trine}"

say() { printf 'trine-install: %s\n' "$1"; }
die() { printf 'trine-install: error: %s\n' "$1" >&2; exit 1; }

# ---- which build ----
os="$(uname -s)"
arch="$(uname -m)"
case "$arch" in
  x86_64 | amd64) arch=x86_64 ;;
  aarch64 | arm64) arch=aarch64 ;;
  *) die "no prebuilt Trine for $arch processors: build it from source (see docs/INSTALL.md)" ;;
esac
case "$os" in
  Linux) target="$arch-unknown-linux-gnu" ;;
  Darwin)
    target="$arch-apple-darwin"
    # an Intel shell under Rosetta on Apple silicon still gets the native build
    if [ "$arch" = x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ]; then
      target="aarch64-apple-darwin"
    fi
    ;;
  MINGW* | MSYS* | CYGWIN*) die "on Windows, use install.ps1 (see docs/INSTALL.md)" ;;
  *) die "no prebuilt Trine for $os: build it from source (see docs/INSTALL.md)" ;;
esac
archive="trine-$target.tar.gz"

if [ "$version" = latest ]; then
  url="$base/latest/download"
else
  case "$version" in v*) ;; *) version="v$version" ;; esac
  url="$base/download/$version"
fi

# ---- tools ----
if command -v curl >/dev/null 2>&1; then
  fetch() { curl -fsSL --retry 3 -o "$2" "$1"; }
elif command -v wget >/dev/null 2>&1; then
  fetch() { wget -q -O "$2" "$1"; }
else
  die "needs curl or wget"
fi
if command -v sha256sum >/dev/null 2>&1; then
  sha256() { sha256sum "$1" | cut -d' ' -f1; }
elif command -v shasum >/dev/null 2>&1; then
  sha256() { shasum -a 256 "$1" | cut -d' ' -f1; }
else
  die "needs sha256sum or shasum to check the download"
fi

tmp="$(mktemp -d 2>/dev/null || mktemp -d -t trine)"
trap 'rm -rf "$tmp"' EXIT INT TERM

# ---- download and check ----
say "downloading $archive ($version)"
fetch "$url/$archive" "$tmp/$archive" || die "couldn't download $url/$archive"
fetch "$url/SHA256SUMS" "$tmp/SHA256SUMS" || die "couldn't download $url/SHA256SUMS"
want="$(awk -v f="$archive" '$2 == f || $2 == "*" f { print $1 }' "$tmp/SHA256SUMS")"
[ -n "$want" ] || die "SHA256SUMS has no line for $archive"
got="$(sha256 "$tmp/$archive")"
[ "$want" = "$got" ] || die "checksum mismatch for $archive (expected $want, got $got): not installing"
say "checksum ok"

# ---- install ----
mkdir -p "$tmp/x"
tar -xzf "$tmp/$archive" -C "$tmp/x"
src="$tmp/x/trine-$target"
[ -f "$src/trine" ] || die "the archive doesn't contain trine-$target/trine"
mkdir -p "$dest/bin"
# replace atomically, so a running trine is never half-written
cp "$src/trine" "$dest/bin/trine.new"
chmod 755 "$dest/bin/trine.new"
mv -f "$dest/bin/trine.new" "$dest/bin/trine"
for f in LICENSE-MIT LICENSE-APACHE README.md CHANGELOG.md; do
  [ -f "$src/$f" ] && cp "$src/$f" "$dest/$f"
done
say "installed $("$dest/bin/trine" version) to $dest/bin/trine"

# ---- next steps ----
case ":${PATH:-}:" in
  *":$dest/bin:"*) ;;
  *)
    shell_rc="your shell's startup file"
    case "${SHELL:-}" in
      */zsh) shell_rc="~/.zshrc" ;;
      */bash) shell_rc="~/.bashrc" ;;
      */fish) shell_rc="~/.config/fish/config.fish" ;;
    esac
    say "add Trine to your PATH: put this line in $shell_rc"
    case "${SHELL:-}" in
      */fish) printf '\n    fish_add_path %s\n\n' "$dest/bin" ;;
      *) printf '\n    export PATH="%s:$PATH"\n\n' "$dest/bin" ;;
    esac
    ;;
esac
if ! "$dest/bin/trine" toolchain >/dev/null 2>&1; then
  say "note: no C compiler found. Trine runs programs without one; native builds (trine build) need Clang or GCC:"
  "$dest/bin/trine" toolchain 2>&1 | sed 's/^/    /' || true
fi
