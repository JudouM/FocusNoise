# FocusNoise

集中力向上のための、**つなぎ目ゼロ（完全非周期）無限ノイズ再生アプリ**です。  
**Tauri v2 + Rust ネイティブ音声（`cpal` / Windows WASAPI）** の単一ネイティブバイナリ（`FocusNoise.exe`）として動作します。

## 特徴

- **完全ネイティブ音声エンジン（凍結耐性）**: 状態管理・DSP 生成・集中タイマー・チャイム・外部 `-Play/pause` 受信のすべてを Rust 側で処理するため、ウィンドウの最小化やバックグラウンド長時間放置でも再生・停止・タイマーが止まりません。
- **完全非周期リアルタイム生成**: ループ境界が存在しないため、途切れやクリック音、繰り返し感がありません。
- **4種類の集中向けプリセット**（20ms クロスフェード切替）:
  - **ブラウンノイズ**: 深い低域で雑念を遮断
  - **ピンクノイズ**: 自然な帯域バランスで環境音や会話をマスキング
  - **ウォームフォーカス**: 高域を抑えた長時間作業向けの柔らかい音色
  - **ソフトレイン**: 非周期の緩やかな揺らぎを持つ雨音風ノイズ
- **調整 & タイマー機能**: 音量・音の明るさ（Butterworth Biquad LPF）・集中タイマー（25分 / 50分 / 90分、終了時チャイム 523.25Hz / 659.25Hz＋フェードアウト停止）。
- **デバイス自動復旧**: 再生中の出力デバイス切替・抜去・スリープ復帰時のストールから自動的に再構築します。停止後 2.5 秒でオーディオストリームを解放し、CPU 負荷ゼロになります。
- **ウィンドウ位置・サイズ復元**: マルチモニタ（左モニタの負座標含む）と DPI を考慮して前回位置を記憶・復元します。

## 必要環境

- Windows 10 / 11（WebView2 ランタイム導入済み）
- ビルド時: Rust（`x86_64-pc-windows-msvc`）

## ビルドと配置

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build.ps1
```

`cargo build --release` を実行し、生成されたバイナリをリポジトリ直下の `FocusNoise.exe` へ配置します（`FocusNoise.exe` は `.gitignore` 対象）。

### テスト

```powershell
cargo test --manifest-path src-tauri/Cargo.toml
```

### アイコン再生成（必要時）

```powershell
python scripts\gen_icons.py
```

## 使い方

- `FocusNoise.exe` をダブルクリック（コンソール非表示で起動、既に起動中の場合は既存ウィンドウを前面フォーカス）
- 互換ラッパーとして `FocusNoise.bat` も利用可能

### 外部コマンド操作

起動中の FocusNoise に対し、Windows Named Pipe（同一ログオンセッション限定・リモート接続拒否）経由で再生 / 停止を切り替えられます。

```powershell
C:\myapp\FocusNoise\FocusNoise.exe -Play/pause
```

- 表記揺れとして `/playpause`・`-play-pause`・`-toggle`・`--cmd play/pause` や先頭ハイフンなしの `Play/pause` も受け付けます。
- 未起動時や不明な引数が渡された場合、アプリを新規起動することはありません（有効なコマンドの未起動時は終了コード `0`、不明な引数は終了コード `1`）。
- 起動直後にウィンドウ内をクリックしていなくても即座に再生開始します。
- PowerShell で終了コードを厳密に確認する場合:

```powershell
(Start-Process .\FocusNoise.exe -ArgumentList '-Play/pause' -Wait -PassThru).ExitCode
(Start-Process .\FocusNoise.exe -ArgumentList '--unknown' -Wait -PassThru).ExitCode
```

### 設定ファイル

- 実行ファイルと同階層の `settings.json` を読み書きします（書込不可時のみ `%APPDATA%\FocusNoise\settings.json` へフォールバック）。
- 開発・テスト時は環境変数 `FOCUSNOISE_SETTINGS_DIR` で保存先ディレクトリを上書きできます。

### ショートカット

- `Space`: 再生 / 停止
- `↑` / `↓`: 音量調整（±5%）
