#!/usr/bin/env bash
# Build the iOS launcher IPA on this machine with xtool, instead of burning
# macOS minutes on GitHub Actions.
#
#   ./platform/scripts/build_ios_xtool_ipa.sh              # unsigned IPA -> dist/ios_xtool/
#   ./platform/scripts/build_ios_xtool_ipa.sh --sign       # sign with the logged-in Apple ID
#   ./platform/scripts/build_ios_xtool_ipa.sh --install    # sign + install over USB
#   ./platform/scripts/build_ios_xtool_ipa.sh --no-rust    # reuse the existing libgame_launcher.a
#
# Pipeline:
#   1. cross-compile crates/game_launcher as a Rust staticlib for
#      aarch64-apple-ios, using the iPhoneOS SDK that `xtool sdk install`
#      extracted (needed by coreaudio-sys/bindgen and ring/cc).
#   2. hand the archive to the SwiftPM project in platform/ios/SiglusLauncher
#      (Package.swift + xtool.yml) and let xtool link + bundle the .app.
#   3. flip the frameworks that lld hard-loaded but older iOS does not ship
#      (ios_weak_link.py) and zip it into an .ipa next to the other dist/ outputs.
#
# The .ipa stays unsigned by default, exactly like the CI artifact, so it is fed
# to Sideloadly/AltStore the same way. See platform/ios/XTOOL.md.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PLATFORM_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
ROOT_DIR="$(cd "$PLATFORM_DIR/.." && pwd)"
IOS_PKG_DIR="$PLATFORM_DIR/ios/SiglusLauncher"

# shellcheck source=ios_xtool_env.sh
source "$SCRIPT_DIR/ios_xtool_env.sh"

LAUNCHER_CARGO_PKG="${LAUNCHER_CARGO_PKG:-game_launcher}"
RUST_LIB_NAME="${RUST_LIB_NAME:-$LAUNCHER_CARGO_PKG}"   # cargo output: lib${RUST_LIB_NAME}.a
RUST_TARGET="aarch64-apple-ios"
IOS_TRIPLE="arm64-apple-ios"

DIST_DIR="$ROOT_DIR/dist/ios_xtool"
BUILD_DIR="$DIST_DIR/.work"
LIB_DIR="$IOS_PKG_DIR/Vendor/ios"
BIN_DIR="$LIB_DIR/bin"

DO_RUST=1
DO_SIGN=0
DO_INSTALL=0
XTOOL_CONFIGURATION="release"
IPA_NAME="${IPA_NAME:-SiglusLauncher.ipa}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --no-rust) DO_RUST=0; shift ;;
    --rust-only) DO_RUST=1; RUST_ONLY=1; shift ;;
    --sign) DO_SIGN=1; shift ;;
    --install) DO_SIGN=1; DO_INSTALL=1; shift ;;
    --debug) XTOOL_CONFIGURATION="debug"; shift ;;
    -h|--help)
      sed -n '2,25p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
      exit 0 ;;
    *) echo "ERROR: unknown option: $1" >&2; exit 2 ;;
  esac
done

say() { echo "[ios-xtool] $*"; }
die() { echo "[ios-xtool] ERROR: $*" >&2; exit 1; }

XT_BIN="$(siglus_xtool_bin)"
SWIFT_BIN="$(siglus_swift_bin)"
SYSROOT_SDK="$(siglus_ios_sysroot)"
IOS_CC="$(siglus_ios_clang)"
IOS_AR="$(siglus_ios_ar)"
IOS_LD="$(siglus_ios_ld)"
IOS_SDK_VERSION="$(siglus_ios_sdk_version)"

[[ -n "$XT_BIN" ]] || die "xtool not found. Run ./platform/scripts/setup_ios_xtool.sh first."
[[ -n "$SWIFT_BIN" ]] || die "swift not found. Run ./platform/scripts/setup_ios_xtool.sh --install-swift first."
[[ -n "$SYSROOT_SDK" ]] || die "iPhoneOS SDK missing. Run ./platform/scripts/setup_ios_xtool.sh --xip /path/to/Xcode*.xip"
[[ -n "$IOS_CC" ]] || die "no clang available for the iOS cross build."
[[ -n "$IOS_AR" ]] || die "no llvm-ar available for the iOS cross build."
command -v rustup >/dev/null 2>&1 || die "rustup not found"

say "xtool    : $XT_BIN ($("$XT_BIN" --version | head -1))"
say "swift    : $SWIFT_BIN ($("$SWIFT_BIN" --version | head -1))"
say "sysroot  : $SYSROOT_SDK"
say "clang    : $IOS_CC"
say "llvm-ar  : $IOS_AR"
if [[ -n "${LIBCLANG_PATH:-}" ]]; then say "libclang : $LIBCLANG_PATH"; fi

mkdir -p "$LIB_DIR" "$BIN_DIR" "$DIST_DIR" "$BUILD_DIR"

# ---------------------------------------------------------------------------
# 1. Rust staticlib for aarch64-apple-ios
# ---------------------------------------------------------------------------
if (( DO_RUST )); then
  say "checking out the Rust iOS target"
  rustup target add "$RUST_TARGET" >/dev/null 2>&1 || true

  # cc-rs and bindgen only take one compiler each, so wrap clang with the flags
  # they would otherwise ask xcrun for. -arch is dropped because our -target
  # already pins arm64 + iOS and Linux clang rejects -arch.
  #
  # Link steps need two more things Linux clang cannot infer: the Mach-O linker
  # (xtool's lld, since there is no Apple ld here) and -platform_version, which
  # ld64 requires alongside -arch. Compiles (-c/-S/-E) skip both.
  LINK_ARGS=()
  if [[ -n "$IOS_LD" ]]; then
    LINK_ARGS+=("-fuse-ld=$IOS_LD")
  else
    say "WARNING: no ld64.lld found; Rust cdylib link steps may fail"
  fi
  if [[ -n "$IOS_SDK_VERSION" ]]; then
    LINK_ARGS+=("-arch" "arm64" "-Wl,-platform_version,ios,${SIGLUS_IOS_MIN_VERSION},${IOS_SDK_VERSION}")
  else
    say "WARNING: could not read the iPhoneOS SDK version; falling back to clang's own platform flags"
  fi
  LINK_ARGS_SNIPPET=""
  if ((${#LINK_ARGS[@]})); then
    LINK_ARGS_SNIPPET="$(printf '%q ' "${LINK_ARGS[@]}")"
  fi
  CC_WRAPPER="$BIN_DIR/${IOS_TRIPLE}-clang"
  cat > "$CC_WRAPPER" <<EOF
#!/usr/bin/env bash
set -euo pipefail
args=()
link=1
while [[ \$# -gt 0 ]]; do
  case "\$1" in
    -arch) shift 2 ;;
    -arch=*) shift ;;
    -c|-S|-E|-fsyntax-only|--version|-print-*) link=0; args+=("\$1"); shift ;;
    *) args+=("\$1"); shift ;;
  esac
done
extra=()
if (( link )); then
  extra=($LINK_ARGS_SNIPPET)
fi
exec "$IOS_CC" -target "$IOS_TRIPLE$SIGLUS_IOS_MIN_VERSION" -isysroot "$SYSROOT_SDK" \\
  \${extra[@]+"\${extra[@]}"} \${args[@]+"\${args[@]}"}
EOF
  chmod +x "$CC_WRAPPER"

  export CC_aarch64_apple_ios="$CC_WRAPPER"
  export CXX_aarch64_apple_ios="$CC_WRAPPER"
  # Rust's own linker is a separate setting from CC_*. na_wmv_player,
  # siglus_scene_vm and game_launcher all declare the "cdylib" crate-type, so
  # cargo links iOS dylibs even though the launcher output we want is a
  # staticlib; without this rustc calls the host "cc" and dies on the
  # Apple-only "-target arm64-apple-ios..." it passes.
  export CARGO_TARGET_AARCH64_APPLE_IOS_LINKER="$CC_WRAPPER"
  export AR_aarch64_apple_ios="$IOS_AR"
  RANLIB_CAND="${IOS_AR%-ar}-ranlib"
  if [[ -x "$RANLIB_CAND" ]]; then export RANLIB_aarch64_apple_ios="$RANLIB_CAND"; fi
  # cc-rs consults SDKROOT / IPHONEOS_DEPLOYMENT_TARGET when it resolves an
  # Apple SDK on its own; keep both pointing at the extracted iPhoneOS SDK.
  export SDKROOT="$SYSROOT_SDK"
  export IPHONEOS_DEPLOYMENT_TARGET="$SIGLUS_IOS_MIN_VERSION"
  # coreaudio-sys generates its bindings with libclang. It has a first-class
  # override for the SDK location, plus the generic bindgen clang args for good
  # measure; both need the same sysroot that cc-rs gets from SDKROOT.
  export COREAUDIO_SDK_PATH="$SYSROOT_SDK"
  export BINDGEN_EXTRA_CLANG_ARGS_AARCH64_APPLE_IOS="-target ${IOS_TRIPLE}${SIGLUS_IOS_MIN_VERSION} -isysroot ${SYSROOT_SDK}"
  export BINDGEN_EXTRA_CLANG_ARGS="$BINDGEN_EXTRA_CLANG_ARGS_AARCH64_APPLE_IOS"

  say "building lib${RUST_LIB_NAME}.a for $RUST_TARGET (release)"
  pushd "$ROOT_DIR" >/dev/null
  cargo build --release -p "$LAUNCHER_CARGO_PKG" --target "$RUST_TARGET"
  popd >/dev/null

  RUST_A="$ROOT_DIR/target/$RUST_TARGET/release/lib${RUST_LIB_NAME}.a"
  [[ -f "$RUST_A" ]] || die "cargo did not produce $RUST_A"
  cp -f "$RUST_A" "$LIB_DIR/lib${RUST_LIB_NAME}.a"
  say "installed $LIB_DIR/lib${RUST_LIB_NAME}.a ($(du -h "$LIB_DIR/lib${RUST_LIB_NAME}.a" | cut -f1))"
fi

[[ -f "$LIB_DIR/lib${RUST_LIB_NAME}.a" ]] || die \
  "missing $LIB_DIR/lib${RUST_LIB_NAME}.a - run without --no-rust (or --rust-only) first."

# App icon: xtool copies a loose png into the bundle root and points
# CFBundleIconFile at it, so reuse the catalog's 1024pt image under a plain name
# ("~" idiom suffixes are not resolved for loose bundle resources).
ICON_SRC="$IOS_PKG_DIR/SiglusLauncher/Assets.xcassets/AppIcon.appiconset/AppIcon~ios-marketing.png"
if [[ -f "$ICON_SRC" ]]; then
  cp -f "$ICON_SRC" "$LIB_DIR/AppIcon.png"
  say "icon      : $LIB_DIR/AppIcon.png"
else
  say "WARNING: no app icon at $ICON_SRC; the bundle will ship without one"
fi

if [[ -n "${RUST_ONLY:-}" ]]; then
  say "--rust-only: stopping before the Swift build"
  exit 0
fi

# ---------------------------------------------------------------------------
# 2. Swift sources -> .app -> .ipa, through xtool
# ---------------------------------------------------------------------------
XTOOL_ARGS=(dev build --configuration "$XTOOL_CONFIGURATION" --ipa)
if (( DO_SIGN )); then
  XTOOL_ARGS+=(--sign)
else
  say "building unsigned (add --sign for Apple ID signing, --install to also deploy)"
fi

say "running: xtool ${XTOOL_ARGS[*]}"
pushd "$IOS_PKG_DIR" >/dev/null
"$XT_BIN" "${XTOOL_ARGS[@]}"
popd >/dev/null

# ---------------------------------------------------------------------------
# 3. Collect the artifact, and make autolinked-only frameworks optional
# ---------------------------------------------------------------------------
BUILT_IPA=""
for cand in "$IOS_PKG_DIR/xtool/"*.ipa; do
  [[ -f "$cand" ]] || continue
  if [[ -z "$BUILT_IPA" || "$cand" -nt "$BUILT_IPA" ]]; then BUILT_IPA="$cand"; fi
done
[[ -n "$BUILT_IPA" ]] || die "xtool did not leave an .ipa in $IOS_PKG_DIR/xtool/"

OUT_IPA="$DIST_DIR/$IPA_NAME"

# lld does not implement Apple's automatic weak linking or the $ld$previous$
# directives in the SDK's .tbd files, so the binary hard-loads frameworks that
# only exist on newer iOS (SwiftUICore, split out of SwiftUI in iOS 17, is the
# one that kills the app on iOS 16 before main() runs). Flipping those load
# commands to LC_LOAD_WEAK_DYLIB is a 4-byte header edit, which also invalidates
# a code signature, so it only runs on the unsigned artifact: TrollStore,
# Sideloadly and AltServer all sign at install time anyway.
# A weak load is only half of it: dyld still aborts on a *strong* symbol
# reference into the library it skipped ("Symbol not found", termination domain
# dyld code 4), so ios_weak_link.py also clears the weak_import bit of the
# imports that belong to a weakened library. SIGLUS_IOS_WEAK_ALL_IMPORTS=1
# weakens every import, which is the blunt version to reach for when an old
# device still complains about one symbol.
WEAK_LINK="$SCRIPT_DIR/ios_weak_link.py"
WEAK_ARGS=()
if [[ -n "${SIGLUS_IOS_WEAK_ALL_IMPORTS:-}" ]]; then
  WEAK_ARGS+=("--all-imports-weak")
fi
if (( DO_SIGN )); then
  say "skipping the weak-link patch because --sign already signed the binary"
  say "  (older iPhones may abort at launch on a missing framework; see platform/ios/XTOOL.md)"
elif [[ -n "${SIGLUS_IOS_NO_WEAKLINK:-}" ]]; then
  say "SIGLUS_IOS_NO_WEAKLINK is set, shipping the binary as lld linked it"
else
  UNPACK="$BUILD_DIR/weaklink"
  rm -rf "$UNPACK" "$OUT_IPA"
  mkdir -p "$UNPACK"
  unzip -q "$BUILT_IPA" -d "$UNPACK"
  APP_DIR="$(find "$UNPACK/Payload" -maxdepth 1 -name '*.app' -type d | head -1)"
  [[ -n "$APP_DIR" ]] || die "no .app inside $BUILT_IPA"
  EXE="$(python3 -c 'import plistlib,sys; print(plistlib.load(open(sys.argv[1],"rb"))["CFBundleExecutable"])' "$APP_DIR/Info.plist")"
  [[ -x "$APP_DIR/$EXE" ]] || die "CFBundleExecutable '$EXE' is not in $APP_DIR"
  say "weak-linking $APP_DIR/$EXE"
  python3 "$WEAK_LINK" "$APP_DIR/$EXE" --apply "${WEAK_ARGS[@]}"
  # zip the Payload the way iTunes/TrollStore expect: stored paths under Payload/
  pushd "$UNPACK" >/dev/null
  zip -r -X -q "$OUT_IPA" Payload
  popd >/dev/null
  rm -rf "$UNPACK"
fi

if [[ ! -f "$OUT_IPA" ]]; then
  cp -f "$BUILT_IPA" "$OUT_IPA"
fi
say "OK: $OUT_IPA ($(du -h "$OUT_IPA" | cut -f1))"

if (( DO_INSTALL )); then
  command -v idevice_id >/dev/null 2>&1 || say "WARNING: libimobiledevice not found; cannot talk to the device"
  say "installing onto the connected device (unplug/replug and trust if prompted)"
  "$XT_BIN" install "$OUT_IPA"
fi

say "next: import $OUT_IPA in Sideloadly/AltStore, or rerun with --install to deploy directly"
