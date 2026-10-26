#!/usr/bin/env bash
# One-time setup for building the iOS launcher with xtool on this machine
# (no sudo: everything lands under $SIGLUS_DEVTOOLS, default ~/.devtools).
#
#   ./platform/scripts/setup_ios_xtool.sh                 # install xtool + report
#   ./platform/scripts/setup_ios_xtool.sh --install-swift # also install Swift 6.4
#   ./platform/scripts/setup_ios_xtool.sh --xip ~/Downloads/Xcode_27.1.xip
#   ./platform/scripts/setup_ios_xtool.sh --login         # Apple ID (signing only)
#   ./platform/scripts/setup_ios_xtool.sh --check         # just report the status
#
# What this does NOT do for you: downloading Xcode*.xip. Apple requires an
# interactive Apple ID login for it (https://developer.apple.com/download/all/),
# so grab the .xip yourself and pass it with --xip. The SDK inside that archive
# is what makes both the Swift link step and the Rust cross build possible.
#
# See platform/ios/XTOOL.md for the full walkthrough.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=ios_xtool_env.sh
source "$SCRIPT_DIR/ios_xtool_env.sh"

XTOOL_VERSION="${XTOOL_VERSION:-1.24.0}"
SWIFT_VERSION="${SWIFT_VERSION:-6.4.1}"

DO_INSTALL_XTOOL=1
DO_INSTALL_SWIFT=0
DO_SDK=0
DO_LOGIN=0
XIP_PATH=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --check) DO_INSTALL_XTOOL=0; shift ;;
    --install-swift) DO_INSTALL_SWIFT=1; shift ;;
    --swift-url) SWIFT_URL="$2"; DO_INSTALL_SWIFT=1; shift 2 ;;
    --xip) XIP_PATH="$2"; DO_SDK=1; shift 2 ;;
    --login) DO_LOGIN=1; shift ;;
    -h|--help)
      sed -n '2,20p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
      exit 0 ;;
    *) echo "ERROR: unknown option: $1" >&2; exit 2 ;;
  esac
done

say() { echo "[xtool-setup] $*"; }
warn() { echo "[xtool-setup] WARNING: $*" >&2; }

free_gib() {
  df -BG --output=avail "$HOME" 2>/dev/null | tail -1 | tr -dc '0-9'
}

# ---------------------------------------------------------------- xtool binary
install_xtool() {
  local arch asset url tmp
  arch="$(uname -m)"
  case "$arch" in
    x86_64) asset="xtool-x86_64.AppImage" ;;
    aarch64 | arm64) asset="xtool-aarch64.AppImage" ;;
    *) warn "no xtool release asset for arch '$arch'; install xtool manually."; return 0 ;;
  esac

  if [[ -n "$(siglus_xtool_bin)" ]]; then
    say "xtool already present: $(siglus_xtool_bin) ($("$(siglus_xtool_bin)" --version 2>/dev/null | head -1 || echo '?'))"
    return 0
  fi

  url="https://github.com/xtool-org/xtool/releases/download/${XTOOL_VERSION}/${asset}"
  tmp="$SIGLUS_DEVTOOLS/downloads/${asset}"
  say "downloading $url"
  mkdir -p "$SIGLUS_DEVTOOLS/downloads" "$SIGLUS_DEVTOOLS/bin"
  curl -fL --retry 3 -o "$tmp" "$url"
  chmod +x "$tmp"

  # AppImage needs libfuse2 which modern Ubuntu dropped; extracting is both
  # dependency-free and root-free.
  say "extracting AppImage into $SIGLUS_DEVTOOLS/xtool-app"
  rm -rf "$SIGLUS_DEVTOOLS/xtool-app"
  (
    cd "$SIGLUS_DEVTOOLS/downloads"
    "./$(basename "$tmp")" --appimage-extract >/dev/null
  )
  mv "$SIGLUS_DEVTOOLS/downloads/squashfs-root" "$SIGLUS_DEVTOOLS/xtool-app"
  ln -sf "$SIGLUS_DEVTOOLS/xtool-app/usr/bin/xtool" "$SIGLUS_DEVTOOLS/bin/xtool"
  say "installed: $("$SIGLUS_DEVTOOLS/bin/xtool" --version | head -1)"
}

# ------------------------------------------------------------ swift toolchain
detect_swift_url() {
  local id ver iddir pretty
  if [[ -n "${SWIFT_URL:-}" ]]; then
    printf '%s\n' "$SWIFT_URL"
    return 0
  fi
  id=$(. /etc/os-release && echo "${ID:-}")
  ver=$(. /etc/os-release && echo "${VERSION_ID:-}")
  case "$id:$ver" in
    ubuntu:22.04 | ubuntu:24.04 | ubuntu:25.04 | ubuntu:26.04 | debian:12 | debian:13) ;;
    *)
      return 1
      ;;
  esac
  iddir="${id}$(echo "$ver" | tr -d '.')"
  pretty="${id}${ver}"
  printf 'https://download.swift.org/swift-%s-release/%s/swift-%s-RELEASE/swift-%s-RELEASE-%s.tar.gz\n' \
    "$SWIFT_VERSION" "$iddir" "$SWIFT_VERSION" "$SWIFT_VERSION" "$pretty"
}

install_swift() {
  if [[ -n "$(siglus_swift_bin)" ]]; then
    say "swift already present: $(siglus_swift_bin) ($(siglus_swift_bin) --version 2>/dev/null | head -1 || echo '?'))"
    return 0
  fi
  local url
  if ! url="$(detect_swift_url)"; then
    warn "no Swift download known for this distro; see https://www.swift.org/download/ and extract it to $SIGLUS_DEVTOOLS/swift"
    return 0
  fi
  local avail
  avail="$(free_gib || echo 0)"; avail="${avail:-0}"
  if (( avail < 8 )); then
    warn "only ${avail}G free on $HOME; the Swift toolchain needs ~1.1G download and ~4G unpacked."
    warn "free up space, then re-run with --install-swift."
    return 0
  fi
  say "downloading Swift $SWIFT_VERSION (~1.1G)"
  mkdir -p "$SIGLUS_DEVTOOLS/downloads" "$SIGLUS_DEVTOOLS/swift"
  curl -fL --retry 3 -o "$SIGLUS_DEVTOOLS/downloads/swift-${SWIFT_VERSION}.tar.gz" "$url"
  say "extracting into $SIGLUS_DEVTOOLS/swift"
  tar -xzf "$SIGLUS_DEVTOOLS/downloads/swift-${SWIFT_VERSION}.tar.gz" -C "$SIGLUS_DEVTOOLS/swift" --strip-components=1
  rm -f "$SIGLUS_DEVTOOLS/downloads/swift-${SWIFT_VERSION}.tar.gz"
  say "installed: $("$SIGLUS_DEVTOOLS/swift/usr/bin/swift" --version | head -1)"
}

# --------------------------------------------------------------------- report
status() {
  local xt sw bundle sdk clang ar
  xt="$(siglus_xtool_bin)"; sw="$(siglus_swift_bin)"
  bundle="$(siglus_sdk_bundle)"; sdk="$(siglus_ios_sysroot)"
  clang="$(siglus_ios_clang)"; ar="$(siglus_ios_ar)"

  echo
  echo "xtool          : ${xt:-MISSING (run without --check to install)}"
  echo "swift          : ${sw:-MISSING (rerun with --install-swift)}"
  echo "clang          : ${clang:-MISSING (needs a clang that knows Apple targets)}"
  echo "llvm-ar        : ${ar:-MISSING}"
  echo "libclang bindgen: ${LIBCLANG_PATH:-not set (system default)}"
  echo "Darwin SDK     : ${bundle:-NOT INSTALLED (rerun with --xip /path/to/Xcode*.xip)}"
  echo "iPhoneOS.sdk   : ${sdk:-NOT FOUND inside the bundle}"
  echo "rustup target  : $(rustup target list --installed 2>/dev/null | grep -c '^aarch64-apple-ios$' || true) of 1 (aarch64-apple-ios)"
  echo "usbmuxd        : $(command -v usbmuxd || echo 'only needed to install onto a device')"
  echo "free on \$HOME  : $(free_gib || echo '?')G"
  if [[ -n "$xt" ]]; then
    echo "xtool SDK stat : $("$xt" sdk status 2>&1 | head -1 || true)"
    echo "xtool auth     : $("$xt" auth status 2>&1 | head -1 || true)"
  fi
  echo
}

if (( DO_INSTALL_XTOOL )); then install_xtool; fi
if (( DO_INSTALL_SWIFT )); then install_swift; fi

if (( DO_SDK )); then
  xt="$(siglus_xtool_bin)" || { echo "ERROR: xtool not installed" >&2; exit 1; }
  [[ -f "$XIP_PATH" || -d "$XIP_PATH" ]] || { echo "ERROR: no such Xcode archive/dir: $XIP_PATH" >&2; exit 1; }
  avail="$(free_gib || echo 0)"; avail="${avail:-0}"
  if (( avail < 16 )); then
    warn "only ${avail}G free; the .xip alone is 10G+ and the slim SDK adds ~4G. Extraction may fail."
  fi
  # --slim keeps only the SDKs/toolchains xtool needs instead of a full Xcode.app
  # copy, and is the difference between ~4G and ~25G on disk.
  say "installing the Darwin SDK from $XIP_PATH (this unpacks Xcode; expect 10+ minutes)"
  "$xt" sdk install --slim "$XIP_PATH"
  if [[ "$XIP_PATH" == *.xip ]]; then
    say "done. You can now delete $XIP_PATH to free ~10G; xtool keeps the extracted SDK."
  fi
fi

if (( DO_LOGIN )); then
  xt="$(siglus_xtool_bin)" || { echo "ERROR: xtool not installed" >&2; exit 1; }
  say "logging in is only needed for --sign / device install (see XTOOL.md)"
  "$xt" auth login
fi

if [[ -n "$(siglus_xtool_bin)" ]] && [[ ! -d "$(siglus_sdk_bundle)" ]]; then
  warn "no Darwin SDK yet: build_ipa will fail. Download Xcode 27.1 from"
  warn "https://developer.apple.com/download/all/?q=Xcode (Apple ID login required)"
  warn "then rerun: $0 --xip ~/Downloads/Xcode_27.1.xip"
fi

if [[ -n "$(siglus_xtool_bin)" ]] && ! rustup target list --installed 2>/dev/null | grep -q '^aarch64-apple-ios$'; then
  say "adding the aarch64-apple-ios Rust target"
  rustup target add aarch64-apple-ios
fi

status

say "next step: ./platform/scripts/build_ios_xtool_ipa.sh"
