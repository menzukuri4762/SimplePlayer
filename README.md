# SimplePlayer

Rust で作られた、Windows 向けの軽量・高速なメディアプレーヤーです。  
動画・音声・画像を 1 つのアプリで軽快に扱えるようにし、Windows 標準のメディアプレーヤー（および日常的な画像閲覧）を置き換えることを目指して設計しています。

UI は **Apple の Liquid Glass** の透明感・光学的なガラス表現と、**Android の Material** の軽快なモーション・波打つシークバーや直感的な操作感から着想を得て、Win32 / Direct3D 11 / Direct2D / DirectComposition およびカスタム HLSL シェーダでネイティブ実装しています。

---

## スクリーンショット

### 動画再生（Liquid Glass UI・波打つシークバー）

![SimplePlayer 動画再生画面](docs/screenshots/video.png)

### 音楽再生（アルバムアート連動アクセントカラー・リアルタイム FFT ビジュアライザ）

![SimplePlayer 音楽再生画面](docs/screenshots/audio.png)

---

## 主な特徴

- **軽量・高速なネイティブ実装**
  - Rust + Win32 / Direct3D 11 / Direct2D / DirectComposition + `libmpv`（D3D11 ハードウェアデコード）による低遅延・低負荷再生。
  - UI 非表示時や静止時の描画・透過処理を動的に最適化する「動的な透過最適化」を搭載し、背景に動きがないときの GPU 負荷を抑えます。
  - 静止画は WIC デコードと先読みキャッシュで高速に切り替え可能（ズーム・パン・オリジナルサイズ 1:1・90° 回転・左右反転・クリップボードコピー・スライドショー再生・EXIF 回転・アニメーション GIF 対応）。

- **Apple Liquid Glass × Android Material 着想の UI**
  - カスタム HLSL シェーダによる屈折・光沢・エッジ表現を備えた Liquid Glass UI（`透明` / `クリア` / `標準` / `濃いめ` の 4 段階の透け感、`ダークスモーク`、`透過オフ` を切替可能）。
  - アルバムアートから自動で主色を抽出して連動するアクセントカラー（および 6 色のプリセット）。
  - 日本語 / English の UI 言語切替、設定の JSON インポート／エクスポートに対応。
  - 再生中に波打つ Android Material 風の波形シークバー（設定でオン／オフ切替可能）。
  - 動画モードではコントロールバーの位置を上・下・左・右から選択でき、設定画面のライブプレビュー上でドラッグ＆ドロップしてボタン配置や表示／非表示を動画・音楽モード別にカスタマイズ可能。

- **音楽モード・ビジュアライザ・メタデータ**
  - 音声単体再生時は専用の音楽モードに切り替わり、アルバムアートのドラッグスワイプによる曲送り、5 種類のリアルタイム音声ビジュアライザ（バー / スペクトル / 実波形 / ミラー / ミラー FFT）を表示。
  - Windows 10 2004+ / Windows 11 のプロセス単位 WASAPI ループバックに対応し、他アプリや通知音を除外して SimplePlayer の音声のみを波形解析可能（設定でオン／オフ可）。
  - `I` キーや情報ボタンから解像度・フレームレート・コーデック・HDR/色空間・ビットレート・サンプルレート等の詳細メタデータを確認・コピー可能。

- **快適な操作と Windows 標準置き換え機能**
  - Windows システムメディアコントロール（SMTC）およびメディアキー連携（音量フライアウト・ロック画面への再生情報／ジャケット表示、設定でオン／オフ可）。
  - 単一ウィンドウ（シングルインスタンス）モード切替オプション（設定でオン／オフ可、`--new-window` で一時的に新規ウィンドウ起動も可能）。
  - 動画・静止画の 90° 回転／左右反転、音声・字幕タイミングの ±50ms 微調整、リアルタイム音量正規化（`dynaudnorm`、設定・メニューからオン／オフ可）。
  - 画面左右端のダブルタップによるスキップ、全ループ／1 曲ループ／シャッフル、フォルダ内プレイリスト表示・並び替え、1 つの操作に最大 2 つのキーを割り当てられるキーバインド設定。
  - ハードウェアデコード中の動画拡大再生時には、対応環境で NVIDIA RTX Video Super Resolution (VSR) を自動的に適用します（非対応環境や縮小再生時は通常スケーラーへ透過的にフォールバック）。
  - 管理者権限不要（HKCU）で動画・音声・画像 60 種以上の拡張子を Windows の「既定のアプリ」「プログラムから開く」へ登録・解除可能。

- **セキュリティ・プライバシー配慮**
  - ネットワーク通信やテレメトリを行わない完全ローカル動作。
  - `SetDefaultDllDirectories` と実行ファイル直下からの限定ロードによる DLL ハイジャック対策、シェル起動引数への `--` 区切り付与、libmpv 外部スクリプト／設定の無効化を実装。

---

## 既定のアプリへの登録

- **アプリ内から**: 右上の歯車アイコンまたは右クリックメニューの「設定」→「既定のアプリ」タブから登録・解除および Windows の既定のアプリ設定画面を開けます。
- **コマンドラインから**:
  - 登録: `simpleplayer.exe --register`
  - 解除: `simpleplayer.exe --unregister`

---

## ビルド方法

### 前提環境
- Windows 10 / 11 (x64)
- Rust (MSVC ツールチェーン) + Visual Studio Build Tools (C++ / Windows SDK)
- `libmpv-2.dll`（[shinchiro/mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake) 等の x64 ビルドを取得し、`vendor/mpv-dev/libmpv-2.dll` に配置）

### ビルド手順
```powershell
# テスト実行
cargo test

# ポータブル版ビルド + ZIP 生成（任意で -Installer を付与すると Inno Setup インストーラーも生成）
.\scripts\build-release.ps1 -Zip
```
ビルド成果物は `dist\portable\` に出力されます。

---

## ライセンス

SimplePlayer 本体は **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)** の下で公開されています。詳細は [LICENSE](LICENSE) を参照してください。

同梱・利用する `libmpv` / FFmpeg および各サードパーティコンポーネントのライセンス表記・対応ソースコード案内については [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt) および `licenses/` を参照してください。
