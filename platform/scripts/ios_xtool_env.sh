#!/usr/bin/env bash
# Shared environment for the xtool (Linux/macOS) iOS build path.
#
# Sourced by setup_ios_xtool.sh and build_ios_xtool_ipa.sh; not meant to be run
# directly. Nothing here needs root: tools live under $SIGLUS_DEVTOOLS
# (default ~/.devtools) and the Apple SDK lives in the SwiftPM SDK directory.
#
# Exposed helpers:
#   siglus_xtool_bin       -> absolute path of the xtool executable (or empty)
#   siglus_swift_bin       -> absolute path of swift (or empty)
#   siglus_sdk_bundle      -> path of the installed darwin.artifactbundle (or empty)
#   siglus_ios_sysroot     -> path of the iPhoneOS SDK inside that bundle (or empty)
#   siglus_ios_clang       -> clang to use for the iOS cross build (or empty)
#   siglus_ios_ar          -> llvm-ar to use for the iOS cross build (or empty)
#   siglus_ios_ld          -> Mach-O linker to use for the iOS cross build (or empty)
#   siglus_ios_sdk_version -> version string of the iPhoneOS SDK (or empty)
#   siglus_ios_min_version -> deployment target shared with project.yml

SIGLUS_DEVTOOLS="${SIGLUS_DEVTOOLS:-$HOME/.devtools}"
SIGLUS_IOS_MIN_VERSION="${SIGLUS_IOS_MIN_VERSION:-14.0}"

# Keep the toolchain first in PATH, but never add the same entry twice.
siglus_prepend_path() {
  local dir="$1"
  [[ -d "$dir" ]] || return 0
  case ":${PATH}:" in
    *":${dir}:"*) ;;
    *) PATH="${dir}:${PATH}" ;;
  esac
  export PATH
}

siglus_prepend_path "$SIGLUS_DEVTOOLS/bin"
siglus_prepend_path "$SIGLUS_DEVTOOLS/swift/usr/bin"
siglus_prepend_path "$SIGLUS_DEVTOOLS/xtool-app/usr/bin"

# bindgen (through coreaudio-sys) needs a libclang it can dlopen. The system
# package usually only ships versioned sonames, while clang-sys looks for
# "libclang.so"; the Swift toolchain we install does ship it.
if [[ -z "${LIBCLANG_PATH:-}" && -f "$SIGLUS_DEVTOOLS/swift/usr/lib/libclang.so" ]]; then
  export LIBCLANG_PATH="$SIGLUS_DEVTOOLS/swift/usr/lib"
fi

siglus_xtool_bin() {
  command -v xtool 2>/dev/null || true
}

siglus_swift_bin() {
  command -v swift 2>/dev/null || true
}

# SwiftPM keeps user installed SDKs in $XDG_CONFIG_HOME/swiftpm/swift-sdks
# (default ~/.swiftpm/swift-sdks); xtool installs the Darwin SDK as
# darwin.artifactbundle there.
siglus_sdk_bundle() {
  if [[ -n "${SIGLUS_DARWIN_SDK:-}" ]]; then
    printf '%s\n' "$SIGLUS_DARWIN_SDK"
    return 0
  fi
  local base="${XDG_CONFIG_HOME:-$HOME/.config}"
  local candidate
  for candidate in \
    "$HOME/.swiftpm/swift-sdks/darwin.artifactbundle" \
    "$base/swiftpm/swift-sdks/darwin.artifactbundle"; do
    if [[ -d "$candidate" ]]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  printf '\n'
}

siglus_ios_sysroot() {
  local bundle
  bundle="$(siglus_sdk_bundle)"
  [[ -n "$bundle" ]] || return 0
  local sdk
  for sdk in \
    "$bundle/Developer/Platforms/iPhoneOS.platform/Developer/SDKs/iPhoneOS.sdk" \
    "$bundle/arm64-apple-ios/sdk/Developer/Platforms/iPhoneOS.platform/Developer/SDKs/iPhoneOS.sdk"; do
    if [[ -d "$sdk" ]]; then
      printf '%s\n' "$sdk"
      return 0
    fi
  done
  printf '\n'
}

# Prefer the clang that came out of Xcode (matches the SDK it compiles against),
# fall back to any clang on PATH.
siglus_ios_clang() {
  local bundle sdk_clang
  bundle="$(siglus_sdk_bundle)"
  if [[ -n "${SIGLUS_IOS_CLANG:-}" ]]; then
    printf '%s\n' "$SIGLUS_IOS_CLANG"
    return 0
  fi
  if [[ -n "$bundle" ]]; then
    sdk_clang="$bundle/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin/clang"
    [[ -x "$sdk_clang" ]] || sdk_clang="$bundle/toolset/bin/clang"
    if [[ -x "$sdk_clang" ]]; then
      printf '%s\n' "$sdk_clang"
      return 0
    fi
  fi
  command -v clang 2>/dev/null || true
}

siglus_ios_ar() {
  local bundle cand
  if [[ -n "${SIGLUS_IOS_AR:-}" ]]; then
    printf '%s\n' "$SIGLUS_IOS_AR"
    return 0
  fi
  bundle="$(siglus_sdk_bundle)"
  if [[ -n "$bundle" && -x "$bundle/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin/llvm-ar" ]]; then
    printf '%s\n' "$bundle/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin/llvm-ar"
    return 0
  fi
  for cand in \
    "$SIGLUS_DEVTOOLS/swift/usr/bin/llvm-ar" \
    "$(command -v llvm-ar 2>/dev/null || true)"; do
    [[ -n "$cand" && -x "$cand" ]] || continue
    printf '%s\n' "$cand"
    return 0
  done
  printf '\n'
}

# rustc links the "cdylib" siblings of our staticlib through the clang driver,
# which on Linux has no Apple ld to call. xtool ships a Mach-O lld in the SDK
# bundle and points SwiftPM at it through toolset.json; use the same one.
siglus_ios_ld() {
  local bundle cand
  if [[ -n "${SIGLUS_IOS_LD:-}" ]]; then
    printf '%s\n' "$SIGLUS_IOS_LD"
    return 0
  fi
  bundle="$(siglus_sdk_bundle)"
  for cand in \
    "${bundle:+$bundle/toolset/bin/ld64.lld}" \
    "$(command -v ld64.lld 2>/dev/null || true)"; do
    [[ -n "$cand" && -x "$cand" ]] || continue
    printf '%s\n' "$cand"
    return 0
  done
  printf '\n'
}

# ld64 wants "-platform_version <platform> <min> <sdk>"; the sdk field is a
# version number, not a path, so read it from the SDK itself.
siglus_ios_sdk_version() {
  local sdk ver=""
  sdk="$(siglus_ios_sysroot)"
  [[ -n "$sdk" ]] || return 0
  if [[ -f "$sdk/SDKSettings.json" ]]; then
    ver="$(sed -n 's/.*"Version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p; q' "$sdk/SDKSettings.json" 2>/dev/null || true)"
  fi
  if [[ -z "$ver" && -f "$sdk/SDKSettings.plist" ]] && command -v python3 >/dev/null 2>&1; then
    ver="$(python3 -c 'import plistlib,sys; print(plistlib.load(open(sys.argv[1],"rb")).get("Version",""))' "$sdk/SDKSettings.plist" 2>/dev/null || true)"
  fi
  printf '%s\n' "$ver"
}
