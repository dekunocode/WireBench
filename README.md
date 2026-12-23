# WireBench

日本語 | [English](README.en.md) | [简体中文](README.zh-CN.md)

**Rust + GPUI** で構築された、Windows 向けの高速・ネイティブな **Serial / TCP / VISA** 通信モニター＆計測器テストワークベンチです。

シリアル機器（COM ポート）、TCP ソケット、NI-VISA / Keysight IO Libraries などの計測器（SCPI / VISA）を単一の軽量デスクトップアプリで扱い、コマンド送信からログ解析までを最小限のマウス移動とキーボード操作で行えます。

![WireBench Dark Theme](docs/images/wirebench-dark.png)

<details>
<summary>ライトテーマ（Light Theme）のスクリーンショット</summary>

![WireBench Light Theme](docs/images/wirebench-light.png)

</details>

---

## 主な機能

### 1. Serial（シリアル通信）
- Windows SetupAPI（`SetupDiGetClassDevsW`）により、COM ポート番号とフレンドリーデバイス名（例：`COM3 — Silicon Labs CP210x...`）を自動検出・数値順ソート表示
- ボーレート（`1200`〜`921600` bps）、データビット（`5/6/7/8`）、パリティ（`None/Odd/Even`）、ストップビット（`1/2`）、フロー制御（`None` / `XON/XOFF` / `RTS/CTS`）
- 接続中のリアルタイム **DTR / RTS** 制御ライン切替（ハードウェアフロー制御時は RTS を自動保護）

### 2. TCP クライアント
- ホスト／IP アドレス＋ポート番号指定でタイムアウト付き非同期接続（UI スレッド非ブロック）
- `TCP_NODELAY` 有効化による低遅延送受信とバックグラウンド受信ループ

### 3. VISA（バージョン非依存の動的ネイティブ DLL ローダー ＋ 内蔵モック）
- **静的リンク不要・バージョン非依存**: ビルド時に VISA SDK / `.lib` を必要とせず、実行時に `libloading` でネイティブ `visa64.dll` の C API シンボル（`viOpenDefaultRM` / `viFindRsrc` / `viOpen` / `viWrite` / `viRead` 等）を動的にロードします。
- **DLL 探索優先順位**:
  1. ユーザーが UI（`Select DLL...`）または設定で指定した任意の DLL パス
  2. `%SYSTEMROOT%\System32\visa64.dll`（IVI Shared Components 標準配置）
  3. Windows レジストリ（`HKLM\SOFTWARE\IVI Foundation\VISA`、NI-VISA、Keysight / Agilent IO Libraries Suite）および標準 IVI / ベンダーパス（NI / Keysight / R&S 等）
  4. OS 標準 DLL 検索パス（`visa64.dll`）
- **DLL 未導入環境でも安全に起動**: VISA ドライバが無い PC でもクラッシュせず起動し、内蔵の **Mock VISA シミュレータ（`Mock Sim`）** に切り替えて `*IDN?` / `*RST` / `*OPC?` / `SYST:ERR?` / `MEAS:VOLT:DC?` / `MEAS:CURR:DC?` やタイムアウト・エラー応答のテストが可能です。
- **安全な計測器セッション制御**: 接続直後の自動リードを行わず、クエリ（`?`）送信後の自動リード切替、手動 `Read`、`*IDN? Check` による機種識別表示、タイムアウト変更（`500`〜`10000 ms`）に対応します。

### 4. 操作しやすいワークベンチ UI・ログインスペクタ・ショートカット（v0.3.0）
- **接続プロファイル**: Serial / TCP / VISA の接続設定・プロトコル設定・プリセット一式を名前付きプロファイルとして保存し、ヘッダーからワンクリックで切替可能。
- **カスタムコマンドプリセット ＆ `;;` 連続シーケンス**: 送信エリア上部の `Macros:` バーでプリセットを自由に追加・編集・削除可能。`*CLS ;; WAIT 150 ;; MEAS:VOLT:DC?` のように `;;` 区切りと `WAIT <ms>` を組み合わせた複数コマンドの順次実行に対応します。
- **ログインスペクタ ＆ `Δt` タイムスタンプ**: 任意のログ行をクリックすると下部にインスペクタが開き、ペイロード全文・バイト数を確認できるほか、`Copy Payload` / `Copy Line` / `To Composer` で即座に再利用できます。ツールバーの `Δt` 切替で前フレームからの経過時間表示にも対応。
- **キーボードショートカット**:
  - `Enter`（送信）、`↑` / `↓`（送信履歴 最大 100 件）、`F5`（接続 / 切断）、`Space`（プロット一時停止 / 再開）
  - `Ctrl+1` / `Ctrl+2` / `Ctrl+3`（`Log` / `Plot` / `Split` 切替）、`Ctrl+B`（サイドバー折りたたみ）、`Ctrl+F`（ログ検索）、`Ctrl+L`（ログ消去）、`Ctrl+S`（ログ保存）、`Esc`（ポップアップ・インスペクタ・カーソル解除）
- **プロトコル・表示機能**:
  - 文字コード：`UTF-8` / `ASCII` / `Shift-JIS`
  - 表示・送信モード：`Text` / `Hex`（制御コードトークン `[STX]`・`[0xFF]` 等の混在送信に対応）
  - RX デリミタ：`None` / `Auto` / `CR` / `LF` / `CRLF`（分割パケット再構成・タイムアウトフラッシュ・デリミタタグ `[CRLF]` 等表示対応）
  - TX デリミタ：`None` / `CR` / `LF` / `CRLF`
- **高速ログビューア**: 仮想スクロール（`uniform_list`）＋ O(1) リングバッファ（最大 2,000 行 / 16 MiB 上限）、`RX` / `TX` / `SYS` / `ERR` フィルタ、インクリメンタル検索、自動スクロール、非同期ファイル保存（`Save`）、送受信バイトカウンタ（クリックでリセット）。
- **テーマ & 設定永続化**: Dark / Light テーマのワンクリック切替。接続設定・プロファイル・カスタムプリセット・レイアウト設定・ウィンドウ位置/サイズは `%APPDATA%\WireBench\settings.json` に自動保存されます。

### 5. オシロスコープ級リアルタイム波形プロッター / CSV ロガー / Auto-Query ポーリング（v0.2.0〜v0.3.0）
- **オプトイン波形プロッター（`Log` | `Plot` | `Split`）**: ヘッダーまたは `Ctrl+1/2/3` でリアルタイム波形グラフを表示（既定の `Log` モード＋CSV オフ時はパース・描画ゼロオーバーヘッド）。最大 16 チャンネル × 2,000 点の O(1) リングバッファ、凡例（最新値 / 最小 / 最大・クリックで表示切替）、`Pause` / `Clear` に対応。
- **オシロスコープ級解析機能（v0.3.0）**:
  - **スケールモード切替（`Auto` / `Norm` / `Stack`）**: 共通 Y 軸（`Auto`）、チャンネル別正規化（`Norm`）、独立レーン表示の **Stacked モード（`Stack`）** を切替可能。
  - **時間窓（`All` / `10s` / `30s` / `60s`）**: 表示レンジをワンクリックで切替。
  - **Cursor A/B 差分計測 ＆ ログ連動**: グラフをクリックで **Cursor A**（同時に該当時刻のログ行へジャンプ＆インスペクタ表示）、`Shift+Click` で **Cursor B** を配置し、`Δt`・換算周波数（Hz）・各チャンネルの `ΔY` をオーバーレイ表示します。
  - **ホバー計測**: 波形上のマウスホバーでクロスヘアと各チャンネルの瞬時値ツールチップを表示。
- **マルチフォーマット数値パーサー**: Arduino プロッター形式（`temp:25.4, v:3.31` / `key=value`）、フラット JSON 行（`{"temp": 25.4, "v": 3.31}`）、数値 CSV、VISA 指数表記（`+3.3012E+00` → `CH1` 等）を自動認識し、非数値テキスト・`NaN`・`Inf` を安全に無視。
- **ストリーミング CSV ロガー（`REC CSV`）**: ISO-8601 タイムスタンプ・経過秒数・動的カラム対応の `BufWriter` ストリーミング記録。停止・切断・アプリ終了時に安全にフラッシュ＆クローズ。
- **Auto-Query ポーリング**: コンポーザのコマンド（例：`MEAS:VOLT:DC?`）を選択間隔（`200ms` / `500ms` / `1s` / `2s`）で自動送信。実行中の VISA クエリと重複送信せず、切断やエラー時に自動停止します。

![WireBench Real-Time Waveform Plotter](docs/images/wirebench-plot-dark.png)

---

## 動作環境

- **OS**: Windows 10 / 11 (x64)
- **VISA 実機接続時**: NI-VISA / Keysight IO Libraries Suite / R&S VISA 等の 64-bit `visa64.dll`（未インストールでも Serial / TCP / Mock VISA は動作します）
- **ビルド環境**: Rust ツールチェーン（Edition 2024 対応・MSVC ターゲット `x86_64-pc-windows-msvc`）および Windows SDK（リソースコンパイラ `rc.exe`）

---

## ダウンロード（Windows x64）

[Releases](https://github.com/dekunocode/WireBench/releases) から `wirebench.exe` をダウンロードして、そのまま起動できます（インストール不要の単一実行ファイル）。

---

## ビルド・テスト・実行

```powershell
# ユニットテストの実行
cargo test

# 静的解析（警告ゼロチェック）
cargo clippy --all-targets -- -D warnings

# リリースビルド（アイコン・バージョン情報埋め込み済み）
cargo build --release

# 実行
.\target\release\wirebench.exe
```

---

## プロジェクト構成

```text
├── resources/            # Win32 アプリケーションアイコン・バージョン情報 (.rc / .ico)
├── docs/images/          # README 用スクリーンショット (Dark / Light)
└── src/
    ├── main.rs           # アプリ起動・ウィンドウ復元・終了時保存
    ├── settings.rs       # JSON 設定の読み書き・マルチモニタ境界検証
    ├── win32.rs          # Win32 HWND 抽出（ネイティブダイアログ親ウィンドウ連携）
    ├── plot/             # 数値パーサー・O(1) 波形リングバッファ・ストリーミング CSV ロガー・ポーリング制御
    ├── protocol/         # デリミタ再構成・制御コード/Hex パーサ・SCPI 判定・ログストア
    ├── transport/        # Serial / TCP / VISA (動的 DLL ローダー & Mock バックエンド)
    └── ui/               # GPUI メイン画面・波形プロッター・カスタム TextInput・Dark/Light テーマ
```

---

## ライセンス

This project is licensed under the **MIT License** — 詳細は [LICENSE](LICENSE) を参照してください。
