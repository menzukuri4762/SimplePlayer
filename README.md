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
  - Optional **Window Corners** setting: Windows Standard (`8px`), **Match UI (`20px` GPU-antialiased DirectComposition rounded corners)**, or Square (`0px`) — automatically squared when maximized or fullscreen.
  - Dynamic **Album Accent Color** extraction plus 6 curated accent presets.
  - Automatic first-launch UI language detection (English by default; automatically selects Japanese when Windows UI language is Japanese, with instant switching in Settings).
  - Optional Material-style animated wavy seekbar, customizable control bar placement (Bottom / Top / Left / Right), and a live drag-and-drop WYSIWYG layout editor separately for Video and Audio modes.
  - Organized 5-tab Settings window (`Playback` / `Audio` / `Appearance` / `Controls` / `General`) with JSON settings export/import.

- **Audiophile Audio Quality & Music Mode**
  - High-precision **SoX resampling** (`audio-swresample-o=resampler=soxr,precision=28`), **Gapless audio playback**, **ReplayGain** (`Off` / `Track` / `Album` with clip prevention), optional **WASAPI Exclusive Mode** (bit-perfect DAC output), **Audio Output Device** switcher, **Equalizer presets** (Flat / Bass / Vocal / Treble / Rock / Classical / Night), and real-time **Loudness Normalization** (`dynaudnorm`).
  - Responsive dedicated Audio mode that smoothly adapts from compact mini-player (`516×188`) to full window / fullscreen, featuring album art drag-swipe track switching and 5 real-time visualizers (`Bars` / `Spectrum` / `Waveform` / `Mirror` / `Mirror FFT`).
  - Windows 10 2004+ / Windows 11 **Process-Scoped WASAPI Loopback** captures only SimplePlayer's audio for the visualizer, ignoring system notifications and other apps (toggleable).
  - Press `I` or click the Info button for detailed, localized media metadata (resolution, FPS, codecs, HDR/color space, sample rate, bit depth, bitrates, tags) with one-click copy.

- **Everyday Windows Media Replacement**
  - **Video Color Adjustments** (Brightness, Contrast, Saturation, Gamma) in Settings and the context menu, plus 90° rotation, horizontal flip, and ±50ms audio/subtitle delay sync.
  - **Windows SMTC** integration (volume flyout, lock screen artwork, hardware media keys) and optional **Single Instance Mode** (`--new-window` supported for one-off extra windows).
  - Double-click left/right screen edges to skip, Loop All / Loop One / Shuffle, sortable folder playlist panel, and dual keybinds (up to 2 keys per action).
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
  - メインウィンドウの角丸設定に対応（Windows 標準 `8px` / UI に合わせる `20px` の DirectComposition 角丸 / 角丸なし `0px`、最大化・全画面時は自動で直角）。
  - アルバムアートから自動で主色を抽出して連動するアクセントカラー（および 6 色のプリセット）。
  - 初回起動時は Windows の表示言語が日本語なら日本語、それ以外は英語を自動選択（設定から即時切替可能）。
  - 再生中に波打つ Android Material 風の波形シークバー（オン／オフ切替可能）、コントロールバー位置の上・下・左・右切替、動画・音楽モード別のドラッグ＆ドロップ WYSIWYG レイアウト編集に対応。
  - 見通し良く整理された 5 タブ設定画面（`再生` / `音声` / `外観` / `操作` / `一般`）と JSON 設定インポート／エクスポート。

- **高音質再生・音楽モード・ビジュアライザ**
  - 高精度 **SoX リサンプリング**（`precision=28`）、**ギャップレス再生**、**ReplayGain**（オフ / トラック / アルバム・クリッピング防止）、**WASAPI 排他モード**（ビットパーフェクト出力）、**出力デバイス切替**、**イコライザプリセット**（フラット / 重低音 / ボーカル / 高音重視 / ロック / クラシック / ナイト）、リアルタイム**音量正規化**（`dynaudnorm`）を搭載。
  - 最小サイズ（`516×188`）から拡大・全画面までウィンドウサイズに応じて配置を自動最適化する音楽モード、アルバムアートスワイプによる曲送り、5 種類のリアルタイム波形ビジュアライザ（バー / スペクトル / 実波形 / ミラー / ミラー FFT）を備えます。
  - Windows 10 2004+ / Windows 11 のプロセス単位 WASAPI ループバックに対応し、他アプリや通知音を除外して SimplePlayer の音声のみを波形解析可能（オン／オフ可）。
  - `I` キーや情報ボタンから日本語／英語対応の詳細メタデータを確認・コピー可能。

- **快適な操作と Windows 標準置き換え機能**
  - **映像カラー調整**（明るさ・コントラスト・彩度・ガンマ）、動画・静止画の 90° 回転／左右反転、音声・字幕タイミングの ±50ms 微調整に対応。
  - Windows システムメディアコントロール（SMTC）連携、単一ウィンドウ（シングルインスタンス）モード切替（`--new-window` 対応）。
  - 画面左右端ダブルタップスキップ、全ループ／1 曲ループ／シャッフル、フォルダ内プレイリスト表示・並び替え、1 操作につき最大 2 キーのキーバインド設定。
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
