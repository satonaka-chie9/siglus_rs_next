// swift-tools-version: 6.0

import PackageDescription
import Foundation

// siglus_rs iOS launcher as an xtool / SwiftPM project.
//
// This is the Linux-friendly twin of project.yml (the XcodeGen + xcodebuild
// path used by GitHub Actions' macOS runner). Both definitions compile the very
// same Swift sources in ./SiglusLauncher, so editing an app source keeps working
// for either build:
//
//   * XcodeGen path  -> platform/scripts/package_ios_altstore_ipa.sh (needs macOS)
//   * xtool path     -> platform/scripts/build_ios_xtool_ipa.sh    (Linux or macOS)
//
// xtool treats "exactly one library product" as the app: it links that product's
// targets into the final executable, so the product name (Siglus) becomes both
// the .app folder name and CFBundleExecutable, matching PRODUCT_NAME in
// project.yml. See platform/ios/XTOOL.md.

let packageDir = URL(fileURLWithPath: #filePath).deletingLastPathComponent().path

// Rust staticlib (crate-type "staticlib" in crates/game_launcher/Cargo.toml),
// cross-compiled for aarch64-apple-ios by build_ios_xtool_ipa.sh.
// Vendor/ is git-ignored, same as the xcframework used by the Xcode build.
let rustLibDir = ProcessInfo.processInfo.environment["SIGLUS_IOS_RUST_LIB_DIR"]
    ?? "\(packageDir)/Vendor/ios"

let package = Package(
    name: "SiglusLauncher",
    platforms: [
        .iOS(.v14),
    ],
    products: [
        .library(
            name: "Siglus",
            targets: ["SiglusLauncher"]
        ),
    ],
    targets: [
        .target(
            name: "SiglusLauncher",
            path: "SiglusLauncher",
            // Assets.xcassets and LaunchScreen.storyboard need Xcode's actool /
            // ibtool, which do not exist off-macOS. The app icon is fed to xtool
            // through iconPath in xtool.yml (a loose 1024x1024 png from the same
            // catalog) and the launch screen is described by the UILaunchScreen
            // dictionary that xtool already writes into Info.plist.
            exclude: [
                "Info.plist",
                "Assets.xcassets",
                "LaunchScreen.storyboard",
            ],
            swiftSettings: [
                // The sources are written against Swift 5 (project.yml sets
                // SWIFT_VERSION 5.0); tools-version 6.0 would otherwise default
                // them to Swift 6 language mode and strict concurrency.
                .swiftLanguageMode(.v5),
            ],
            linkerSettings: [
                // The Swift side binds the engine with @_silgen_name, so no C
                // header module is needed - the archive alone resolves the
                // siglus_ios_* symbols.
                .unsafeFlags(["-L\(rustLibDir)", "-lgame_launcher"]),
                // Frameworks pulled in by the Rust archive (cpal/coreaudio-sys
                // emit cargo:rustc-link-lib=framework=... which a staticlib does
                // not carry over to a linker driven by SwiftPM).
                .linkedFramework("CoreAudio", .when(platforms: [.iOS])),
                .linkedFramework("AudioToolbox", .when(platforms: [.iOS])),
                .linkedFramework("CoreFoundation", .when(platforms: [.iOS])),
            ]
        ),
    ]
)
