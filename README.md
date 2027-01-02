# SimplePlayer

[English](#english) | [日本語](#日本語)

A fast, lightweight native media player for Windows written in Rust — designed to handle video, audio, and still images in a single clean app and replace the default Windows media player.

Inspired by **Apple Liquid Glass** optics and **Android Material** fluid motion, built natively with Win32, Direct3D 11, Direct2D, DirectComposition, custom HLSL shaders, `libmpv`, and WIC.

---

## Screenshots

### Video Playback (Liquid Glass UI · Wavy Playing Seekbar)

![SimplePlayer Video Playback](docs/screenshots/video.png)

### Audio Mode (Album-Matched Accent Color · Real-Time FFT Visualizer)

![SimplePlayer Audio Mode](docs/screenshots/audio.png)

---

## English

### Key Features

- **Fast, Lightweight Native Performance**
  - Built in Rust directly on Win32 / Direct3D 11 / Direct2D / DirectComposition + `libmpv` (D3D11 hardware decoding) for low latency and minimal overhead.
  - Persistent GPU shader cache (`%LOCALAPPDATA%\SimplePlayer\scache`), bounded demuxer memory, precomputed FFT/band lookup tables, lazy background workers, and **Dynamic Transparency** (skips blur recomputation on static frames) keep CPU/GPU/RAM usage low.
  - Instant still-image viewing powered by native WIC decoding + background prefetching (zoom, pan, 1:1 original size, 90° rotation, horizontal flip, clipboard copy, slideshow, EXIF orientation, and animated GIF support).

- **Apple Liquid Glass × Android Material Inspired UI**
  - Custom HLSL SM 4.0 optical glass shaders with refraction, specular highlights, and adaptive ink contrast (`Ultra Clear` / `Clear` / `Standard` / `Subtle`, plus `Dark Smoke` and `Solid` no-transparency modes).
  - **High-Refresh-Rate Animations** (native 120fps+ pacing on high-Hz displays, automatic 0Hz idle), smooth **Album Art & Accent Color Crossfade**, cursor-anchored **Smooth Zoom & Inertial Pan**, and continuous empty-state gradient animation.
  - Optional **Window Corners** setting: Windows Standard (`8px`), **Match UI (`20px` GPU-antialiased DirectComposition rounded corners)**, or Square (`0px`) — automatically squared when maximized or fullscreen.
  - Dynamic **Album Accent Color** extraction, 6 curated presets, plus a full **Custom HSV Color Picker** with live preview and HEX/HSV readout.
  - Automatic first-launch UI language detection (English by default; automatically selects Japanese when Windows UI language is Japanese, with instant switching in Settings).
  - Optional Material-style animated wavy seekbar, iOS-style **Fine Scrubbing** (`1x` / `1/2x` / `1/4x` precision by dragging away from the seekbar), customizable control bar placement (Bottom / Top / Left / Right), and a live drag-and-drop WYSIWYG layout editor separately for Video and Audio modes.
  - Organized 5-tab Settings window (`Playback` / `Audio` / `Appearance` / `Controls` / `General`) with in-app version badge, hover hint bar, automatic gray-out for mutually exclusive options, and JSON settings export/import.

- **Audiophile Audio Quality, Custom EQ & Music Mode**
  - **Bit-Perfect Output** (`DSP Bypass` or `Strict 100%` with safety pause & volume lock), selectable **WASAPI Exclusive Buffer** (`Default` / `Min` / `Safe 50ms`), **DSD Output** (`PCM` or `DoP` passthrough with automatic fallback), **Audio Output Device** dropdown list, and live **Signal Path Verification** card.
  - **SoX Audio Upsampling** (strict integer-multiple for 44.1k/48k families up to 768 kHz, or fixed 96k/192k/384k), selectable SoX filter precision (`VHQ 28-bit` / `Chebyshev` / `Ultra 33-bit`), **Gapless Playback**, **Perceptual Logarithmic Volume Curve**, anti-click **Pause/Resume/Mute Micro-Fade** (auto-bypassed in Bit-Perfect/DoP), and **ReplayGain** (`Off` / `Track` / `Album`).
  - **Full Custom EQ Studio**: 7 built-in presets, 10-band GEQ, and up to 24-band **Parametric EQ** (`PK` / `LSC` / `HSC` / `LP` / `HP`) with real-time frequency response graph, auto clip-prevention preamp, double-click 0 dB reset, and **Equalizer APO / AutoEq (`.txt`) & JSON** profile import/export.
  - **Pre-Load Per-Track Loudness Normalization (ITU-R BS.1770-4 LUFS)** with selectable target (`-14` / `-16` / `-18` / `-23 LUFS`), instant pre-load gain application from sample 0 (cache / ReplayGain tags / bounded fast scan) with zero mid-song pumping (plus legacy dynamic mode), paired with an optional **Peak Limiter (`alimiter`)** for sudden volume spikes.
  - Non-destructive **Head/Tail Silence Skip** (preserves mid-track rests; compatible with Bit-Perfect & DoP) and **Sleep Timer** with *Finish Current Track* and *Fade Out* options.
  - Optional **Separate Audio / Video Playback State** (keeps volume, mute, shuffle, loop, and playback speed independent between Music and Video modes).
  - Responsive dedicated Audio mode (`516×188` to fullscreen) with album art drag-swipe track switching, 5 real-time visualizers (`Bars` / `Spectrum` / `Waveform` / `Mirror` / `Mirror FFT`), **Process-Scoped WASAPI Loopback**, and automatic smooth dummy Mirror/Bars fallback when audio capture is unavailable (e.g., WASAPI Exclusive).
  - Press `I` or click the Info button for detailed, localized media metadata (resolution, FPS, codecs, HDR/color space, sample rate, bit depth, bitrates, live signal path, tags) with one-click copy.

- **Everyday Windows Media Replacement**
  - **One-Click Picture-in-Picture (PiP)** (`Alt+P` or top bar button), **Hold-to-Speedup** (`1.5x`–`3.0x` by holding left-click on video or holding `Space`), and **Accumulated Edge Double-Click Seek** with translucent ripple indicator (`+10s → +20s → +30s`).
  - **Video Color Adjustments** (Brightness, Contrast, Saturation, Gamma) in Settings and the context menu, plus 90° rotation, horizontal flip, and ±50ms audio/subtitle delay sync.
  - **Windows SMTC** integration (volume flyout, lock screen artwork, hardware media keys) and optional **Single Instance Mode** (`--new-window` supported for one-off extra windows).
  - Loop All / Loop One / Shuffle, sortable folder playlist panel with **Incremental Search (`Ctrl+F`)**, and dual keybinds (up to 2 keys per action).
  - Automatic **NVIDIA RTX Video Super Resolution (VSR)** when upscaling hardware-decoded video on supported GPUs (transparently falls back on other hardware).
  - Per-user (no UAC/admin required) registration of 60+ video, audio, and image extensions into Windows Default Apps and "Open With".
  - Optional in-app **GitHub Releases Updater** (disabled by default; manual "Check Now" or opt-in startup check). Verifies `SHA256SUMS.txt` + `update-manifest.json` over TLS 1.2/1.3 from official GitHub domains and performs fast EXE-only portable updates unless `libmpv-2.dll` or license files changed.

- **Privacy & Security**
  - Zero telemetry or background tracking. No network requests are ever made unless you explicitly check for updates or enable automatic update checks.
  - Hardened DLL loading (`SetDefaultDllDirectories` + executable-directory-only loading), `--` argument separation in shell associations, and external `libmpv` scripts/configs disabled.

### Register as Default App

- **In-App**: Click the gear icon (or right-click → `Settings`) → `General` tab to register/unregister and open Windows Default Apps settings.
- **Command Line**:
  - Register: `simpleplayer.exe --register`
  - Unregister: `simpleplayer.exe --unregister`

### Building from Source

#### Prerequisites
- Windows 10 / 11 (x64)
- Rust (MSVC toolchain) + Visual Studio Build Tools (C++ / Windows SDK)
- `libmpv-2.dll` (download an x64 build such as [shinchiro/mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake) and place it at `vendor/mpv-dev/libmpv-2.dll`)

#### Commands
```powershell
# Run tests
cargo test

# Build portable package + ZIP (add -Installer to also build the Inno Setup installer)
.\scripts\build-release.ps1 -Zip
```
Artifacts are written to `dist\portable\`.

### License

SimplePlayer is licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**. See [LICENSE](LICENSE) for details.

Third-party licenses (including `libmpv` / FFmpeg and corresponding source instructions) are documented in [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt) and `licenses/`.

---

## 日本語

Rust で作られた、Windows 向けの軽量・高速なメディアプレーヤーです。  
動画・音声・画像を 1 つのアプリで軽快に扱えるようにし、Windows 標準のメディアプレーヤー（および日常的な画像閲覧）を置き換えることを目指して設計しています。

UI は **Apple の Liquid Glass** の透明感・光学的なガラス表現と、**Android の Material** の軽快なモーション・波打つシークバーや直感的な操作感から着想を得て、Win32 / Direct3D 11 / Direct2D / DirectComposition およびカスタム HLSL シェーダでネイティブ実装しています。

### 主な特徴

- **軽量・高速なネイティブ実装**
  - Rust + Win32 / Direct3D 11 / Direct2D / DirectComposition + `libmpv`（D3D11 ハードウェアデコード）による低遅延・低負荷再生。
  - シェーダーキャッシュの永続化（`%LOCALAPPDATA%\SimplePlayer\scache`）、デマクサ先読み上限の最適化、FFT・帯域計算の事前 LUT 化、ワーカーの遅延初期化、および「動的な透過最適化」により CPU / GPU / メモリ負荷を最小限に抑えます。
  - 静止画は WIC デコードと先読みキャッシュで高速に切り替え可能（ズーム・パン・オリジナルサイズ 1:1・90° 回転・左右反転・クリップボードコピー・スライドショー再生・EXIF 回転・アニメーション GIF 対応）。

- **Apple Liquid Glass × Android Material 着想の UI**
  - カスタム HLSL シェーダによる屈折・光沢・エッジ表現を備えた Liquid Glass UI（`透明` / `クリア` / `標準` / `濃いめ` の 4 段階の透け感、`ダークスモーク`、`透過オフ` を切替可能）。
  - **高リフレッシュレート対応アニメーション**（高 Hz 環境で最大 120fps+、アイドル時は 0Hz）、滑らかな**アルバムアート＆アクセント色クロスフェード**、カーソル起点の**スムーズズーム＆慣性パン**、未読込み時の常時アニメーション背景に対応。
  - メインウィンドウの角丸設定に対応（Windows 標準 `8px` / UI に合わせる `20px` の DirectComposition 角丸 / 角丸なし `0px`、最大化・全画面時は自動で直角）。
  - アルバムアートから自動で主色を抽出して連動するアクセントカラー、6 色プリセット、およびリアルタイム反映の**カスタム HSV カラーピッカー**に対応。
  - 初回起動時は Windows の表示言語が日本語なら日本語、それ以外は英語を自動選択（設定から即時切替可能）。
  - 再生中に波打つ Android Material 風の波形シークバー（オン／オフ切替可能）、ドラッグ距離で精度を切り替える iOS 風**精密シーク**（`1x` / `1/2x` / `1/4x`）、コントロールバー位置の上・下・左・右切替、動画・音楽モード別のドラッグ＆ドロップ WYSIWYG レイアウト編集に対応。
  - アプリ内バージョン表記、ホバーヒントバー、排他項目の自動グレーアウトを備えた 5 タブ設定画面（`再生` / `音声` / `外観` / `操作` / `一般`）と JSON 設定インポート／エクスポート。

- **高音質再生・カスタム EQ・音楽モード**
  - **ビットパーフェクト再生**（`DSP バイパス` / `厳密 100%`・安全一時停止ガード付き）、**WASAPI 排他バッファ選択**（標準 / 最小 / 安定 50ms）、**DSD 出力**（`PCM 変換` / `DoP (WASAPI 排他)` パススルー＋自動フォールバック）、**出力デバイス一覧選択**、およびリアルタイムの**シグナルパス検証表示**を搭載。
  - **SoX 音声アップサンプリング**（44.1k/48k 系の厳密整数倍・上限最大 768kHz、または固定 96k/192k/384k）、SoX フィルタ精度選択（`VHQ 28bit` / `Chebyshev` / `Ultra 33bit`）、**ギャップレス再生**、聴感に自然な**対数音量カーブ**、クリックノイズを防ぐ**一時停止／ミュート時マイクロフェード**（ビットパーフェクト／DoP 中は自動バイパス）、**ReplayGain**（オフ / トラック / アルバム）。
  - **自由な EQ スタジオ**: 内蔵 7 プリセットに加え、10 バンド GEQ と最大 24 バンドの**パラメトリック EQ**（`PK` / `LSC` / `HSC` / `LP` / `HP`）、リアルタイム周波数応答グラフ、自動クリップ防止プリゲイン、ダブルクリック 0 dB リセット、**Equalizer APO / AutoEq（`.txt`）・JSON プロファイル読込／書出**に対応。
  - **先読み対応の曲ごと音量正規化（ITU-R BS.1770-4 LUFS）**（基準音量 `-14` / `-16` / `-18` / `-23 LUFS` 選択可。キャッシュ／ReplayGain タグ／高速先読み解析により再生 0ms から曲中変動なしで一定適用／従来の動的モードも選択可）と、突発的な大音量を抑える**爆音抑制リミッター（`alimiter`）**を搭載。
  - 曲中の無音は維持する**先頭・末尾の無音スキップ**（ビットパーフェクト／DoP 併用可）、**スリープタイマー**（曲の最後まで再生・曲末フェードアウト・元音量自動復元）、**音楽・動画モード別の再生状態分離**（音量・ミュート・シャッフル・ループ・再生速度）に対応。
  - 最小サイズ（`516×188`）から拡大・全画面まで自動最適化する音楽モード、アルバムアートスワイプ曲送り、5 種類の波形ビジュアライザ、プロセス単位 WASAPI ループバック、および排他出力等で音声取得不可時の滑らかなダミーミラー／バー自動フォールバックを備えます。
  - `I` キーや情報ボタンから日本語／英語対応の詳細メタデータ・実測シグナルパスを確認・コピー可能。

- **快適な操作と Windows 標準置き換え機能**
  - **ワンクリック PiP（ピクチャーインピクチャー）**（`Alt+P`／上部バーボタン）、**長押し倍速再生**（動画左クリック長押し・`Space` 長押しで `1.5x`〜`3.0x`）、連続スキップ積算＆半透明リプル演出（`+10s → +20s → +30s`）付きの**画面端ダブルタップシーク**に対応。
  - **映像カラー調整**（明るさ・コントラスト・彩度・ガンマ）、動画・静止画の 90° 回転／左右反転、音声・字幕タイミングの ±50ms 微調整に対応。
  - Windows システムメディアコントロール（SMTC）連携、単一ウィンドウ（シングルインスタンス）モード切替（`--new-window` 対応）。
  - 全ループ／1 曲ループ／シャッフル、**インクリメンタル検索（`Ctrl+F`）**・並び替え対応のフォルダ内プレイリストパネル、1 操作につき最大 2 キーのキーバインド設定。
  - ハードウェアデコード中の動画拡大再生時には、対応環境で NVIDIA RTX Video Super Resolution (VSR) を自動的に適用します。
  - 管理者権限不要（HKCU）で 60 種以上の拡張子を Windows の「既定のアプリ」「プログラムから開く」へ登録・解除可能。
  - GitHub Releases からのアプリ内アップデート機能を搭載（既定はオフ。TLS 1.2/1.3 + `SHA256SUMS.txt` / `update-manifest.json` 検証付きで、ポータブル版は通常 `simpleplayer.exe` 単体のみを高速取得）。

- **セキュリティ・プライバシー配慮**
  - テレメトリやバックグラウンド追跡を一切行いません。アップデート確認を行わない限りネットワーク通信はゼロです。
  - `SetDefaultDllDirectories` と実行ファイル直下限定ロードによる DLL ハイジャック対策、シェル起動引数への `--` 区切り付与、libmpv 外部スクリプト／設定の無効化を実装。

### 既定のアプリへの登録

- **アプリ内から**: 右上の歯車アイコンまたは右クリックメニューの「設定」→「一般」タブから登録・解除および Windows の既定のアプリ設定画面を開けます。
- **コマンドラインから**:
  - 登録: `simpleplayer.exe --register`
  - 解除: `simpleplayer.exe --unregister`

### ビルド方法

#### 前提環境
- Windows 10 / 11 (x64)
- Rust (MSVC ツールチェーン) + Visual Studio Build Tools (C++ / Windows SDK)
- `libmpv-2.dll`（[shinchiro/mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake) 等の x64 ビルドを取得し、`vendor/mpv-dev/libmpv-2.dll` に配置）

#### ビルド手順
```powershell
# テスト実行
cargo test

# ポータブル版ビルド + ZIP 生成（任意で -Installer を付与すると Inno Setup インストーラーも生成）
.\scripts\build-release.ps1 -Zip
```
ビルド成果物は `dist\portable\` に出力されます。

### ライセンス

SimplePlayer 本体は **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)** の下で公開されています。詳細は [LICENSE](LICENSE) を参照してください。

同梱・利用する `libmpv` / FFmpeg および各サードパーティコンポーネントのライセンス表記・対応ソースコード案内については [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt) および `licenses/` を参照してください。
