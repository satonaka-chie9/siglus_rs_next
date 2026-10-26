# xtool で iOS 版をビルドする（macOS ランナーを使わない IPA 生成）

GitHub Actions の macOS ランナーは無料枠でも **1 分 = 10 分** として消費されるため、
`ios (ipa only)` ジョブを毎回回すとすぐに枠を使い切ります。
このドキュメントの手順では、そのビルドを **Linux の手元** で行うための導線を紹介します
（[xtool](https://github.com/xtool-org/xtool) は SwiftPM のプロジェクトから iOS アプリを
ビルド・署名・実機インストールまでできる、クロスプラットフォームな Xcode 代替ツールです）。

既存の macOS 向けビルド（`platform/scripts/package_ios_altstore_ipa.sh` と
`platform/ios/SiglusLauncher/project.yml`）はそのまま残っており、
**Swift のソースは両方のビルドで共通**です。日常ビルドは xtool、
リリース用や検証用に GitHub Actions（タグ or 手動 dispatch）を使う、という運用を想定しています。

---

## 1. 追加されたもの

| パス | 役割 |
| --- | --- |
| `platform/ios/SiglusLauncher/Package.swift` | 既存の `SiglusLauncher/` ソースフォルダをそのまま使う SwiftPM 定義。1 つの library 製品（`Siglus`）がアプリ本体 |
| `platform/ios/SiglusLauncher/xtool.yml` | bundleID・Info.plist オーバーレイ・アイコンを xtool に渡す設定 |
| `platform/ios/SiglusLauncher/xtool-config/Info.plist` | xtool が自動生成する Info.plist に上書きするキー（Files 共有・横画面など） |
| `platform/scripts/ios_xtool_env.sh` | xtool / Swift / iPhoneOS SDK の場所を探す共通ヘルパー（sudo 不要、`~/.devtools` 前提） |
| `platform/scripts/setup_ios_xtool.sh` | xtool と Swift ツールチェーンの導入、SDK の展開、状態チェック |
| `platform/scripts/build_ios_xtool_ipa.sh` | Rust クロスビルド → xtool でリンク → weak link パッチ → `dist/ios_xtool/SiglusLauncher.ipa` |
| `platform/scripts/ios_weak_link.py` | lld が必須リンクにした「新しい iOS にしかないフレームワーク」を weak リンクにし、そのライブラリ宛のシンボル参照も `weak_import` に書き換える（古い端末での起動落ち対策） |

ビルドの流れは次の 3 段構成です。

1. `crates/game_launcher` を `aarch64-apple-ios` の staticlib としてクロスビルドし、
   `platform/ios/SiglusLauncher/Vendor/ios/libgame_launcher.a` に置く
2. `xtool dev build` が Swift をコンパイルし、上の `.a` とリンクして `.app` → `.ipa` に固める
3. `ios_weak_link.py` で `.app` 内の実行ファイルを調整し、`Payload/` ごと zip 直して `dist/` に出す

`Package.swift` はソースをフォルダごと拾うので、`.swift` ファイルの追加・削除は
どちらも（Xcode 版・xtool 版）自動的に反映されます。手作業の同期は不要です。

---

## 2. 前提条件

- このリポジトリがビルドできること（`rustup` / `cargo`）
- **Swift 6.4 系ツールチェーン**（`setup_ios_xtool.sh --install-swift` で `~/.devtools/swift` に入ります / ダウンロード約 1.1 GB、展開後 4 GB 前後）
- **Xcode 27.1 の `Xcode_27.1.xip`** — ここだけは自動化できません。
  <https://developer.apple.com/download/all/?q=Xcode> をブラウザで開き、Apple ID でログインして
  ダウンロードしてください（`curl` は認証のため使えません）。xtool はこの中から
  iPhoneOS SDK を取り出して使います。**ディスクに余裕が必要**です: `.xip` 本体が 10 GB 超、
  `--slim` SDK の展開先が 4 GB 前後なので、`xtool sdk install` が終わったら
  `.xip` を消す前提で 15 GB 以上の空きを見ておいてください
  （このマシンは現在 23 GB 空き／`~/.devtools` の Swift で 4.7 GB 使用中）
- 実機に直接インストールする場合だけ追加で: USB 接続できる iPhone、`usbmuxd`
  （このマシンでは導入済み。導入時は `sudo apt-get install usbmuxd libimobiledevice-utils`）
- 署名する場合だけ追加で: Apple ID（無料アカウントで可、`xtool auth login`）
  **無署名 IPA を作るだけであればログインは不要です**

---

## 3. セットアップ

```bash
# xtool 本体（AppImage を展開するだけ。sudo 不要）と状態確認
./platform/scripts/setup_ios_xtool.sh

# Swift ツールチェーンも入れる
./platform/scripts/setup_ios_xtool.sh --install-swift

# ダウンロードした Xcode.xip から iPhoneOS SDK を展開（--slim が disk 節約向き）
./platform/scripts/setup_ios_xtool.sh --xip ~/Downloads/Xcode_27.1.xip

# 署名して実機に入れる運用にするなら、ここで一度だけログイン
./platform/scripts/setup_ios_xtool.sh --login
```

`setup_ios_xtool.sh --check` は現在の状態を一覧表示します。xtool が SDK をどこに見ているかは
`xtool sdk status` でも確認できます（既定の配置先は `~/.swiftpm/swift-sdks/darwin.artifactbundle`）。

スクリプトは実行のたびに `~/.devtools/bin` と `~/.devtools/swift/usr/bin` を PATH に足します。
`xtool` を直接叩きたいときは、先に自分で PATH を渡してください。

```bash
export PATH="$HOME/.devtools/bin:$HOME/.devtools/swift/usr/bin:$PATH"
cd platform/ios/SiglusLauncher && xtool dev build --configuration release --ipa
```

Rust 側の iOS ターゲット（`rustup target add aarch64-apple-ios`）はセットアップスクリプトが
不足を検測して自動で入れます。

---

## 4. ビルド

```bash
# 無署名 IPA（CI が出していたものと同じ扱い）
./platform/scripts/build_ios_xtool_ipa.sh

# Apple ID で署名した上で、USB 接続中の iPhone にインストールまで
./platform/scripts/build_ios_xtool_ipa.sh --install

# Rust は作り直さず、Swift だけ再ビルド
./platform/scripts/build_ios_xtool_ipa.sh --no-rust
```

成果物は `dist/ios_xtool/SiglusLauncher.ipa` です。
ビルド済み `.app` と中間物（Rust の `.a`、`AppIcon.png`）は
`platform/ios/SiglusLauncher/xtool/` と `Vendor/ios/` に置かれ、いずれも gitignore 済みです。

CI 時代と同じ名前のファイルになるので、従来どおり **Sideloadly / AltStore に放り込んで署名**
できます。逆に `--sign` を使えば xtool が Apple Developer Services 経由で署名・投入まで行い、
Sideloadly は不要になります。

### ビルド中に何が起きているか（Linux 特有の部分）

Rust の依存クレート（`na_wmv_player` / `siglus_scene_vm` / `game_launcher`）は
`crate-type` に `cdylib` も宣言しているので、cargo は iOS 向けの実行可能ライブラリ link も行います。
Linux の clang には Apple の `ld` が無いので、`build_ios_xtool_ipa.sh` が
`Vendor/ios/bin/arm64-apple-ios-clang` に小さなラッパを生成し、それを
`CC_aarch64_apple_ios`（cc-rs 用）と `CARGO_TARGET_AARCH64_APPLE_IOS_LINKER`（rustc の link 用）
の両方に向けます。ラッパの仕事は 3 つ:

- `-target arm64-apple-ios<min>` と `-isysroot <iPhoneOS.sdk>` を常に付与（`xcrun` が無い環境対策）
- `-fuse-ld=<darwin.artifactbundle>/toolset/bin/ld64.lld` で xtool 同梱の Mach-O リンカを使う
  （SwiftPM 側は同じリンカを `toolset.json` 経由で使っています）
- リンク時のみ `-arch arm64 -Wl,-platform_version,ios,<min>,<sdkVersion>` を追加
  （`ld64.lld` は `-platform_version` を必須とします。`<sdkVersion>` は SDK の `SDKSettings.json` から読みます）

`ld64.lld: warning: This version of lld does not support linking for platform iOS` は
このリンカが常に出する警告で、成果物には影響しません。

### なぜ weak link パッチが要るか（古い iOS で即落ちる問題）

Apple の ld64 は「デプロイターゲットより後に導入されたフレームワーク」を
**自動的に weak リンク**にし、SDK の `.tbd` に書かれた `$ld$previous$` 指示で
古い OS 側のフレームワークにシンボルを張り替えます。xtool が同梱する `ld64.lld`
にはこの機能が無いので、`import SwiftUI` 由来の autolink が
`SwiftUICore.framework`（**iOS 17 で SwiftUI から分離**）を必須リンクとして書き込み、
iOS 16 以下の端末では `main()` に到達する前に dyld が落されていました。

```
Library not loaded: /System/Library/Frameworks/SwiftUICore.framework/SwiftUICore
Reason: tried: ... (no such file)         # 落ちる端末: iPhone 8 / iOS 16.7.16
```

`ios_weak_link.py` は `LC_LOAD_DYLIB`（0x0000000c）を `LC_LOAD_WEAK_DYLIB`
（0x80000018）に書き換えます。ファイルサイズもシンボル順序も変わらない 4 バイトの
書換えなので、**署名前**に行う必要があります（署名はヘッダを含むため）。
既定では `KNOWN_OPTIONAL`（現状は `SwiftUICore`）だけを weak にします。

ただそれだけでは起動は通りません。ロードを weak にすると dyld はそのライブラリを
**読み込まない**決断をしますが、そのライブラリ宛の**強いシンボル参照**は残ったままだと
「Library missing」の代わりに `Symbol not found`（launchd の終了理由だと
`domain:dyld(6) code:4`、クラッシュログの `termination.indicator` だと `Symbol missing`）で
やはり `main()` の前で落ちます。ld64 はこの対も自動的にやるので、本スクリプトも
**weak にした（または既に weak の）ライブラリ宛の import を `weak_import` ビット込みで
書き換えます**（chained fixups の imports エントリは 1 語 4 バイト、
`lib_ordinal:8 / weak_import:1 / name_offset:23` なので、これもその場書換えで
サイズ不変）。実際 IPA には `SwiftUICore` 宛の
`_$ss5NeverO7SwiftUI4ViewACWP` など 3 件がこの経路で weak になります。

```bash
# 報告だけ（出来上がった IPA を調べて、何が変わるか一覧）
unzip -o dist/ios_xtool/SiglusLauncher.ipa -d /tmp/ipa
python3 platform/scripts/ios_weak_link.py /tmp/ipa/Payload/Siglus.app/Siglus
# シンボル名 → ライブラリの対応表を見る（dyld が探せなかったシンボルを特定する）
python3 platform/scripts/ios_weak_link.py <実行ファイル> --list-imports
# 追加で weak にしたいフレームワーク/ライブラリ
python3 platform/scripts/ios_weak_link.py <実行ファイル> --apply --also-weak AVFAudio
# ライブラリを絞らずに import を名前指定で weak にする
python3 platform/scripts/ios_weak_link.py <実行ファイル> --apply --weak-symbols '_$s7SwiftUI*'
# シンボル参照が 0 件のロードを全部 weak にする（攻めた設定・古い端末向け）
python3 platform/scripts/ios_weak_link.py <実行ファイル> --apply --all-zero-binds
# 全 import を weak にする（最終手段。見つからないシンボルは NULL 解決になり、
# `if #available` の保護なしで呼ぶと実行時に落ちる）
SIGLUS_IOS_WEAK_ALL_IMPORTS=1 ./platform/scripts/build_ios_xtool_ipa.sh --no-rust
```

で調整できます。ビルド時に自動で走るため、普段は意識しなくて OK です。
無効化するなら `SIGLUS_IOS_NO_WEAKLINK=1`、`--sign` 指定時は（署名を壊さないように）
自動的にスキップされます。

---

## 5. Xcode ビルドとの差分（重要）

Linux には `actool` / `ibtool` / `xcodebuild` が無いため、次の点は macOS 版と作りが違います。
いずれも見た目の差だけで、エンジンの挙動には関係しません。

- **`Assets.xcassets` は使われません。** アプリには含まれている
  `AppIcon.appiconset/AppIcon~ios-marketing.png`（1024×1024）をビルドスクリプトが
  `Vendor/ios/AppIcon.png` としてコピーし、xtool の `iconPath` で渡しています。
  （バンドル直下のリソースでは `~ipad` のような idiom サフィックスが解決されないため、
  ファイル名は `~` を含まない形にしています）
- **`LaunchScreen.storyboard` は使われません。** xtool が既定で書き込む
  `UILaunchScreen` 空辞書が代わりに効きます（起動直後の画面は無地になります）
- **Info.plist は `$(...)` ビルド変数を使えない**ため、`xtool-config/Info.plist` に
  上書きしたいキーだけを列挙しています（`UIFileSharingEnabled`、
  `LSSupportsOpeningDocumentsInPlace`、横画面固定など）
- **シミュレータスライスは作りません。** xtool の既定ターゲットは arm64 実機
  （`arm64-apple-ios`）だけで、Rust 側もデバイス用の `.a` しか用意しません
- Rust 側の C ABI は `@_silgen_name` で直接バインドされているため、
  xcframework / ブリッジングヘッダは不要です（`Package.swift` はリンクだけ行います）
- **実機が要求される OS バージョンは Info.plist より少し高くなることがあります。**
  手元で生成した IPA は `MinimumOSVersion` が `14.0`（`project.yml` と同じ）だった一方、
  実行ファイルの `LC_BUILD_VERSION` は `minos 15.0` でした（SwiftPM / xtool 側の下限）。
  確認は
  `~/.devtools/swift/usr/bin/llvm-objdump --macho --private-headers <app 内の実行ファイル>`。
  iOS 14 相当の古い端末で動く必要があるなら、この経路では確認をとってください

### 無料 Apple ID で `--sign` / `--install` を使う場合の制約

- bundleID に `XTL-<アカウントID>.` プレフィックスが付きます（無料アカウントは同一 bundleID を
  2 アカウントで使えないため）。Files 共有で使う Documents はアプリごとに見えるので、
  bundleID が変わると既存のセーブデータとは別扱いになります
- 署名の有効期間は **7 日間**。過ぎたら再ビルド＆再インストールが必要です
- 登録できるデバイス数は無料アカウントで **3 台**（7 日ごとに消えるわけではありません）
- 有料 Developer Program（年 $99）ならプレフィックスなし・1 年間有効になります

---

## 6. つまずいたとき

| 症状 | 対処 |
| --- | --- |
| `failed to find tool "xcrun"` | ビルドスクリプトは `SDKROOT` と clang ラッパで回避しています。手で `cargo build --target aarch64-apple-ios` を実行したときにこのエラーが出るなら、必ず `./platform/scripts/build_ios_xtool_ipa.sh` 経由でビルドしてください |
| `'AudioUnit/AudioUnit.h' file not found` などヘッダが見つからない | iPhoneOS SDK が未導入、または `xtool sdk install` が失敗しています。`setup_ios_xtool.sh --check` の `iPhoneOS.sdk` 行を確認 |
| `No Darwin SDK configured` | `setup_ios_xtool.sh --xip ...` を実行。SDK を別の場所に置く場合は `SIGLUS_DARWIN_SDK=/path/to/darwin.artifactbundle` で上書きできます |
| `ld: cannot find -lgame_launcher` | Rust の staticlib が未生成です。`--no-rust` を外して（または `--rust-only` で先に）`Vendor/ios/libgame_launcher.a` を作ってください。配置先を変える場合は `Package.swift` が読む `SIGLUS_IOS_RUST_LIB_DIR` を使えます |
| `cc: error: unrecognized command-line option '-target'` | rustc の link にホストの GNU `cc` が選ばれています。`build_ios_xtool_ipa.sh` が設定する `CARGO_TARGET_AARCH64_APPLE_IOS_LINKER`（clang ラッパ）を通しているか確認し、手動で `cargo build --target aarch64-apple-ios` していないか見てください |
| `unrecognised emulation mode: llvm` / `ld64.lld: error: must specify -platform_version` | Mach-O リンカか `-platform_version` が足りない状態です。`setup_ios_xtool.sh --check` で SDK があるか、`SIGLUS_IOS_LD` で ld64.lld を明示できるかを確認 |
| `Could not find Package.swift in this directory` | `xtool` はパッケージ直下で実行する必要があります。スクリプトではなく手動実行している場合、`cd platform/ios/SiglusLauncher` 后再試行 |
| libclang が見つからない（bindgen 失敗） | Swift ツールチェーン由来の `LIBCLANG_PATH`（`~/.devtools/swift/usr/lib`）を使うよう `ios_xtool_env.sh` が設定しています。システム側で用意する場合は `apt install libclang-dev` のあと `LIBCLANG_PATH` を指定してください |
| デバイスが認識されない | `idevice_id -l` で UDID が見えるか確認。iPhone 側の「このコンピュータを信頼」を再度承認し、ケーブルを差し直してください |
| 入るのに起動直後に落ちる | クラッシュログを見ると大体 dyld です。USB 接続した上で `idevicecrashreport -k -f Siglus /tmp/ioscrash`（`-k` は端末から消さない）→ `Siglus-*.ips` の `termination` を見る。`indicator: Library missing`（`code 1`）なら `ios_weak_link.py` の対象追加、`code 4` / `Symbol missing` なら weak link だけでは足りないケースで、`--list-imports` でシンボルとライブラリの対応を確かめた上で `--weak-symbols` か `SIGLUS_IOS_WEAK_ALL_IMPORTS=1` を試す。それでも直らない時だけ「端末の iOS が古すぎる（CI ビルドが必要）」扱いにする |
| クラッシュログが USB で取れない | `idevicecrashreport` が見るディレクトリは画面ロック中は更新されません。画面を unlocked にしたままもう一度起動→数十秒待って取得。それでも古い分しか来ない場合は、ReportCrash が間引きしている可能性があるので Filza 等で `/var/mobile/Library/Logs/CrashReporter` を直接確認する |
| Swift の型エラー（例: `cannot convert value of type 'Set<UITouch>?' to expected argument type 'Array<UITouch>?'`） | ローカル SDK は iPhoneOS 27.1 で、CI ランナーの Xcode とほぼ同等です。同じエラーは CI にも出るので、`UIEvent.allTouches` は `Set<UITouch>?` を返す（配列ではない）など、SDK の宣言に合わせて直してください |

ビルドで使われる環境変数（`CC_aarch64_apple_ios`、`SDKROOT`、`IPHONEOS_DEPLOYMENT_TARGET`、
`COREAUDIO_SDK_PATH`、`BINDGEN_EXTRA_CLANG_ARGS_*`）はすべて
`build_ios_xtool_ipa.sh` が生成する clang ラッパ（`Vendor/ios/bin/arm64-apple-ios-clang`）と
ともに設定されます。 deployment target を変えたい場合は `SIGLUS_IOS_MIN_VERSION=15.0` で
上書きできます（`project.yml` / `Package.swift` の指定と揃えてください）。

---

## 7. GitHub Actions 側の変更

`ios (ipa only)` ジョブは **タグ push と手動 dispatch だけ** が走るようになり、
ブランチ push・PR ではスキップされます。

- `Run workflow`（Actions → Build Artifacts → Run workflow）の `scope` は既定で `ios-only`。
  この場合 macOS ランナーのジョブは iOS だけ、他のプラットフォームは走りません
- `scope: all` で従来どおり全プラットフォームをビルドします
- タグ（`v*`）push 時は従来どおり iOS も含めてリリースに同梱されます
- プリリリース（非タグ push）は IPA を待たずに他の成果物だけで公開されます
  （存在しないアーティファクトはアップロード対象から自動で除外）
