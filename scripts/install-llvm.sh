#!/usr/bin/env bash
# Install the LLVM release whose major matches rustc from apt.llvm.org.
#
# The GitHub Actions ubuntu-26.04 image ships Clang 20/21/22 and Ubuntu 26.04
# tops out at LLVM 22, while rustc 1.100 is LLVM 23. PGO's C++ half needs a
# clang++ whose profraw `llvm-profdata` can read, and the BOLT build wants an
# `ld.lld` from the same LLVM series as the binary it rewrites, so CI installs
# 23 explicitly instead of inheriting whatever the image happens to provide.
#
# Usage: scripts/install-llvm.sh [llvm-major]   (default: 23)
#
# After installation the unversioned names (`ld.lld`, `lld`, `llvm-bolt`,
# `merge-fdata`, `perf2bolt`) are symlinked into /usr/local/bin, which precedes
# /usr/bin on the runner. `-fuse-ld=lld` and qt-build-utils look for those
# names; the distro packages only install `*-23`.

set -euo pipefail

version="${1:-23}"
if [[ ! "$version" =~ ^[0-9]+$ ]]; then
  echo "usage: $0 [llvm-major]" >&2
  exit 2
fi

# shellcheck disable=SC1091
. /etc/os-release
codename="${UBUNTU_CODENAME:-${VERSION_CODENAME:-}}"
if [[ -z "$codename" ]]; then
  echo "could not determine the Ubuntu codename from /etc/os-release" >&2
  exit 1
fi

keyring=/etc/apt/keyrings/apt.llvm.org.asc
sources=/etc/apt/sources.list.d/llvm-${version}.list

# GitHub runs as a non-root user with passwordless sudo; a container or chroot
# may already be root and have no sudo installed.
if [[ $EUID -eq 0 ]]; then
  SUDO=()
else
  SUDO=(sudo)
fi

"${SUDO[@]}" install -d -m 0755 /etc/apt/keyrings
wget -qO- https://apt.llvm.org/llvm-snapshot.gpg.key |
  "${SUDO[@]}" tee "$keyring" >/dev/null
echo "deb [signed-by=${keyring}] https://apt.llvm.org/${codename}/ llvm-toolchain-${codename}-${version} main" |
  "${SUDO[@]}" tee "$sources" >/dev/null

"${SUDO[@]}" apt-get update -qq
# libclang-rt-23-dev carries libclang_rt.profile-*.a, which clang links into the
# instrumented C++ bridge; `clang-23` alone does not depend on it.
"${SUDO[@]}" apt-get install -y --no-install-recommends \
  "clang-${version}" \
  "lld-${version}" \
  "bolt-${version}" \
  "libclang-rt-${version}-dev"

for tool in ld.lld lld llvm-bolt merge-fdata perf2bolt; do
  "${SUDO[@]}" ln -sf "/usr/lib/llvm-${version}/bin/${tool}" "/usr/local/bin/${tool}"
done

# Fail here, where the reason is obvious, if apt resolved another release or an
# image-provided binary shadows the symlink. The caller decides whether a
# failure is fatal (perf-check) or means "use the distro LLVM" (release).
check() {
  local command="$1"
  local pattern="$2"
  if ! "$command" --version 2>/dev/null | grep -q "$pattern"; then
    echo "${command} is not the expected LLVM ${version} build:" >&2
    "$command" --version >&2 || true
    exit 1
  fi
}

check ld.lld "LLD ${version}\\."
check "clang++-${version}" "clang version ${version}\\."
check llvm-bolt "LLVM version ${version}\\."

printf 'llvm %s: %s, %s, %s\n' \
  "$version" \
  "$(command -v ld.lld) ($(ld.lld --version | head -n1))" \
  "$(command -v clang++-${version})" \
  "$(command -v llvm-bolt) ($(llvm-bolt --version | grep 'LLVM version' | head -n1))"
