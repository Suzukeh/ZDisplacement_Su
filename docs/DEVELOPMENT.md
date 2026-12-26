# 開発メモ

このリポジトリ `ZDisplacement_Su` は、アニメーション効果 `Z変位_Su` と、深度推定プラグイン `深度マップ_Su`（旧 `DepthMap_Su` リポジトリ）を1つのパッケージにまとめたものです。
Cargo のクレート名、`depth_map_su.aux2`、設定フォルダー `%LOCALAPPDATA%\DepthMap_Su`、プラグイン表示名は既存利用者の設定を保つため、統合後も変えていません。
プラグインはワーカーとモデルを自分のフォルダー基準で探すため、配布フォルダー名（`Plugin/ZDisplacement_Su/`）は動作に影響しません。

## 構成

| クレート | 役割 |
|---|---|
| `core` (`depth-map-core`) | ホストにも推論エンジンにも依存しない共有型。解析元の記録 `SourceSnapshot`、ジョブ契約 `JobSpec` / `WorkerResult`、設定 `Settings`、プロジェクト保存データ |
| `plugin` (`depth-map-su`) | AviUtl2 汎用プラグイン（`.aux2`）。選択の捕捉、フレーム取得、ワーカー起動、マップ配置、UI、プロジェクト保存 |
| `worker` (`depth-map-worker`) | `depth_map_worker.exe`。ONNX Runtime（静的リンク）で深度を推定し、PNG連番を書く |

`Script/Z変位_Su.anm2` は単独で動く Lua のアニメーション効果（後述）。
`Script/深度マップ_Su.obj2` は保存済みPNG連番を時間で読むだけのカスタムオブジェクト。

## スレッドとホストAPIの規則（実機で確認済み）

- **ホストのAPIは必ず `call_edit_section` の中で呼ぶ。** `rendering_object_video` をプラグインが作ったスレッドから直接呼ぶと、本体がアクセス違反（0xc0000005）で終了した。`call_edit_section` 内（メインスレッド）からなら約1msで戻り、数ms後にイベント通知スレッドからcallbackが届く。
- ジョブは `plugin::register` で起動する駆動スレッドが100ms周期で進める。UI（eframe）は共有状態を表示するだけなので、ドックを閉じていても解析は進む。
- 終了時は駆動スレッドの停止を最大3秒待つ。メインスレッド上で無期限にjoinすると、駆動側が `call_edit_section` でメインスレッドを待っている場合に相互待ちになる。
- `open_project_file` をプラグインのスレッドから呼ぶと本体が固まった。検証でプロジェクトを開くときは起動引数で渡す。

## ワーカーとのファイル契約 v1

ジョブフォルダー（`<保存先>/map-<時刻>-<連番>/`）:

- `job.json` … `version`=1, `job_id`, `input_dir`, `output_dir`, `frame_count`, `fps_num`, `fps_den`, `source_start_frame`, `source_snapshot`, `source_hash`, `model_path`（パスは絶対パス）。任意項目 `device`（`cpu` / `gpu`、無ければ `cpu`）、`mode`・`video_resolution`（後述の動画用モード。無ければ標準）
- `input/frame_000000.png` … プラグインが取得したRGBAフレーム
- `progress.json` … `status`（running / completed / cancelled / error）, `stage`, `completed_frames`, `total_frames`, `message`。置き換えで更新。
  GPUの初期化・推論の失敗は `status=error`・`stage=gpu_failed` で、`message` は原因の要約。その他の異常は `stage=error`
- `result.json` … 完了時のみ。`WorkerResult` の項目に加え `normalization_min` / `normalization_max`。
  `device_used`（解析に使った装置。`job.json` の `device` と同じ）。無い結果はCPUとして読む。`mode` などモードの項目は後述（無い結果は標準）。
  CPUへ自動で切り替えていた開発中の版が書いた `fallback_reason` は、読み飛ばして書き戻さない
- `cancel.flag` … あればワーカーが中止（終了コード2）
- `depth/depth_000000.png` … 出力（RGB8グレースケール、白=手前）

終了コード: 0=完了、2=中止、1=異常（0xC0000135 は VC++ ランタイム不足としてUIに案内）。
異常終了では、ワーカーが書きかけの `raw/*.f32` と空の `raw/`・`depth/` を消し、`result.json` は作らない
（プラグインが書いた `input/` とログは残る）。

Windowsでは、読み手が開いている瞬間のファイル置き換えがアクセス拒否になる。ワーカーは置き換えを最大5秒再試行し、プラグインは `FILE_SHARE_DELETE` 付きで読む（長い解析で実際に失敗した）。

## 推論

- 前処理: Catmull-Rom で518×518へ縮小、ImageNet平均・分散で正規化、NCHW。
- 後処理: 出力を元サイズへ戻す。`image::imageops::resize` は f32 画素を0〜1に丸めるため、独自の分離型3次補間（PILのBICUBICと同じ係数・縮小時のカーネル拡大）を使う。
- 正規化: 全フレームの推論値を一時ファイル（`raw/*.f32`）に書き、最小・最大を求めてから8bit化する。メモリ使用量はフレーム数に比例しない。
- 旧Python版（onnxruntime 1.31 + Pillow）との比較（300フレーム）: 平均差0.19階調、最大2階調。

純Rustの `tract` 0.23 でも同じモデルが動く（出力差は最大1階調）が、1フレーム約1.0秒でONNX Runtimeの約0.43秒より遅いため採用していない。

## GPU（DirectML）

- 設定 `Settings.device`（既定 `cpu`）をプラグインが `job.json` の `device` に渡す。
- GPUの読み込み失敗と推論失敗は、**CPUへ切り替えずに**解析を止める（`GpuFailure` → `stage=gpu_failed`、終了コード1）。
  GPUを指定した解析の結果にCPUの処理が黙って混ざらないようにし、所要時間が大きく変わる再実行は利用者が選ぶ。
- プラグインは `gpu_failed` を受けると、原因の要約とCPUでの再実行を勧める文を状態表示（`status.json`）に出し、
  **CPUで再実行** ボタンを表示する（装置の設定を `cpu` にして同じ対象を `start` し直す）。
  案内文は `core` の `gpu_failure_guide`。新しい対象の指定・解析の開始・プロジェクトの読み込みで取り下げる。
- ワーカーのプロセス自体が落ちた場合や、極端に遅くなるだけの場合（VRAM不足）は、この判定の対象外。
- GPU指定のモデル読み込み中の失敗はすべてGPUの失敗として扱う。モデルファイルの破損などが原因でもGPUの案内になり、
  CPUで再実行した時に本来のエラーが出る。
- `error_on_failure()` を付ける。付けないと、`ort` はEPの登録失敗を無視して黙ってCPUで動く。
- DirectML EP はメモリパターンと並列実行に非対応なので、両方を無効にする。
- ONNX Runtime の environment は1プロセスに1つしか作れないため、共有する。
- 指定が無ければ高性能側のGPUを選ぶ。環境変数 `DEPTH_MAP_DML_DEVICE_ID` でアダプター番号を固定でき、
  存在しない番号（例 `99`）を指定するとGPUの失敗を再現できる。AviUtl2 から起動する場合も環境変数は引き継がれる。
- `device_used=gpu` は「DirectML EP を登録したセッションで完走した」という意味。形状計算などの一部のノードは
  ONNX Runtime がCPUに割り当てる（同梱モデルのプロファイルで、DirectML 2598 回・CPU 342 回のノード実行）。
- ONNX Runtime のエラー文はANSI（日本語環境ではCP932）で文字化けするため、理由は読める位置までを記録する。
  画面の案内では、さらに先頭のビルド元パス・アドレスを省き、160字までにする（`progress.json` は省かない）。

### DirectML.dll を同梱する理由

`ort` が取得する x86_64 Windows の静的ライブラリは、`directml` feature の有無に関係なく `+directml` 版で、
exeは以前から `DirectML.dll` を読み込み時にインポートしている。feature で増えるのはRust側のEP登録コードで、
exeの増分は約21KB、インポートするDLLの一覧は変わらない。

OSに入っている `DirectML.dll`（System32）の版はOSで異なる
（[版の一覧](https://learn.microsoft.com/en-us/windows/ai/directml/dml-version-history)）。
同梱モデルを ONNX Runtime 1.31 で動かした実測（Windows 11、RTX 2070。古い版は公式NuGetの再頒布版をexeの隣に置いて模擬）:

| DirectML | 同じ版をOSに含むもの | 結果 |
|---|---|---|
| 1.4.0 | （Windows 10 の 1.0 / 1.1 より新しい版） | EPの登録に失敗（`0x887A0004`） |
| 1.8.0 | Windows 11 22H2 | 最初の推論で `FusedMatMulActivation` が失敗（`0x80070057`） |
| 1.15.4（再頒布版） | — | 成功 |
| 1.15.5（検証機の System32） | — | 成功 |

OSの版に頼るとGPUが使えないPCがあるため、再頒布版 1.15.4 をexeの隣に同梱する。
再頒布は `licenses/DirectML-LICENSE.txt` の 1(a) に基づく。CPUで解析する場合も、同梱のDLLが読み込まれる。

### 実測（640×360・300フレーム、RTX 2070 / 16スレッド、配布構成のexe）

| 装置 | 総時間 | CPUとの出力差（8bit） |
|---|---|---|
| CPU | 146.0秒 | — （GPU対応前のワーカーの出力と完全一致） |
| GPU | 52.2秒 | 平均0.0002、最大1（異なる画素値は0.022%） |

推論だけの時間は、CPUが約0.41〜0.45秒、GPUは2回目以降が約0.065秒（初回は約0.5秒、ドライバーのキャッシュが無い最初の実行は約3秒）。
生の深度値の最大絶対差は約7e-6（値域は約2.2〜4.9）。

## 動画用モード（Video Depth Anything Small）

任意の解析モード。既定の標準モード（Depth Anything V2 Small）の処理と出力は変えていない
（v1.0.0 のワーカーと、640×360の8フレームでPNGと正規化範囲がCPU・GPUともバイト一致）。

### 構成

| 部品 | 内容 |
|---|---|
| `tools/export_vda_onnx.py` | 公式 commit `4f5ae23` と Small 重みの SHA-256 を固定して ONNX を書き出す（開発時のみ Python）。出力の SHA-256 は `tools/vda_models.json` に固定し、`build_release.py --vda-dir` が照合する |
| `models/vda/` | 4形状（294×518 / 518×294 / 518×924 / 924×518、高さ×幅）× 3分割の ONNX と共有外部データ `vda_s_weights.bin`。13ファイル 125.6MB |
| `worker/src/vda.rs` | 窓分割、前処理、整列、重なり補間、パーセンタイル正規化、形状と解像度の決定、ジョブ実行 |
| `worker/src/vram.rs` | 解像度「自動」用の空き専用VRAMの取得 |

3分割は、`enc3`（フレーム毎、出力 `r1` `r2` `l3` `l4`）→ `temporal`（`l3`・`l4` の32枚 → `p3`）→
`decoder`（フレーム毎）。隣の窓と共有する10枚のエンコーダ出力は使い回す。

### 処理の決定事項

- 窓は32枚、22枚ずつ進める。2つ目以降の窓の先頭10枚は前の窓の `[0,12,24..31]`。先頭2枚を最初の窓の0番目と直前の窓の12番目に最小二乗で合わせて scale / shift を求め、重なり8枚を線形補間する（公式 `infer_video_depth` と同じ）。短いクリップは末尾フレームで埋める。
- 前処理は公式と同じく OpenCV の `INTER_CUBIC` 相当（a=-0.75、縮小でもカーネルを広げない）で、形状へ引き伸ばす。16:9 以外も同じ（横長・縦長の形状を向きで選ぶ。正方形は横長）。
- **整列はモデル解像度で行い、最後に元の大きさへ拡大する**（公式は拡大してから整列）。作業ファイルが小さく、長さに依らずメモリがほぼ一定になる。
- 正規化はクリップ全体の0.5%・99.5%点。65,536区間の度数分布で求める。
- カット検出での整列リセットは、誤検出の害が大きいので入れない。ドリフト補正も不要（試作の評価）。
- GPUで失敗した場合は、標準モードと同じくエラーで止める。入力の不備（欠け・サイズ違い）はGPUの失敗にしない。CPUで再実行すると、解像度が自動ならCPU向け（標準）になる。
- 中止はエンコーダ・デコーダの1枚ごとに確認する（時間処理の1回の実行中は中断しない）。
- `job.json` の任意項目 `mode`（`standard` / `video`）・`video_resolution`（`auto` / `standard` / `high`）。無ければ標準。動画用モードの `model_path` は `vda_s_weights.bin` で、グラフは同じフォルダーから読む。
  `result.json` には `mode`、動画用では `resolution`（自動を解決した値）・`model_input`（`[高さ,幅]`）、空きVRAMを調べた場合の `vram_free_mb` を記録する。`model_sha256` は重みファイルの値。
- `settings.json` の任意項目 `mode`・`video_resolution`・`video_model`。無い旧設定はそのまま読める。

### 空きVRAMの取得

DXGI の `QueryVideoMemoryInfo` は自プロセスの割り当て枠で、他のアプリの使用量を反映しないため使わない。
DirectML と同じアダプター（高性能側、または `DEPTH_MAP_DML_DEVICE_ID`）の `DedicatedVideoMemory` から、
性能カウンター `\GPU Adapter Memory(luid_…_phys_0)\Dedicated Usage`（システム全体の使用量）を引く。
RTX 2070（8GB）で 6608 MiB、同時点の `nvidia-smi` の空きは 6616 MiB。6GiB以上なら高精細。取得できなければ標準。

### 検証

- 単体テスト（`worker/tests/vda_tests.rs`、16件）: 窓分割、最小二乗、整列、重なり補間、OpenCV・torch の補間との一致、パーセンタイル、形状と解像度の決定、偽モデルでのジョブ全体（完了・GPUの失敗・中止・入力エラー）。期待値は公式の `utils/util.py` と OpenCV 5.1 で作った。
- 試作（Python、公式の整列と一致確認済み）との比較（`real_video_model_matches_the_prototype`、640×360の64フレーム）:

| 解像度 | 装置 | 最大差 | 平均差 | 出力レンジ |
|---|---|---|---|---|
| 294×518 | CPU | 0.003985 | 0.0000165 | 5.05 |
| 294×518 | GPU | 0.003983 | 0.0000161 | 5.05 |
| 518×924 | CPU / GPU | 0.044841 | 0.000095 | 6.38 |

  518×924 の差は整列の解像度の違いだけで生じる（Python 同士で整列の解像度だけを変えた比較が最大 0.044841 で一致）。
- 縦長の2形状は、公式 PyTorch の1窓との最大差が 518×294 で 0.00063（レンジ6.69）、924×518 で 0.0012（レンジ7.68）。
- ワーカーexeの直接実行（RTX 2070）: 標準・高精細、縦長・4:3・1:1・1フレーム、中止（終了コード2）を確認。

64フレーム（640×360、読み込みと画像の読み書きを含む）の実測:

| 解像度 / 装置 | 所要 | メモリ |
|---|---|---|
| 標準 / GPU | 5.5秒 | 専用VRAM +1.45GB |
| 高精細 / GPU | 12.7秒 | 専用VRAM +4.95GB |
| 標準 / CPU | 17.4秒 | ピークRAM 1.84GB |
| 高精細 / CPU | 72.1秒 | ピークRAM 6.19GB |

### 実機確認（`tools/verify_live.py`）

```
py -3 tools/verify_live.py --aviutl2 <検証用AviUtl2> --image <静止画> --video <動画> --out <出力先> [--lwinput <lwinput.aui2>]
```

導入先を上書きし、組み合わせごとに本体を起動・終了して `summary.json` / `summary.md` を書く。
指定フォルダーの実行ファイルから起動したプロセスだけを操作する。`--only video-gpu-high` で高精細も確認できる。

2026-11-29、AviUtl2 **2.1.20**（配布ページの最新版と一致）の検証用本体で実行し、12件すべてOK
（`result.json` の mode・解像度・装置が指定どおり、配置を確認、本体ログの ERROR 0行、プロセス残り無し、本体は終了コード0）。
素材は 640×360 の静止画（40フレーム）と動画（オブジェクト長81フレーム。素材は60フレーム）。解析秒はフレーム取得を含む。

| 組み合わせ | 解決した解像度 | 静止画40枚の解析 | 動画81枚の解析 |
|---|---|---|---|
| 標準 / CPU | - | 25.3秒 | 46.9秒 |
| 標準 / GPU | - | 12.6秒 | 20.7秒 |
| 動画用 / CPU / 自動 | 標準 | 15.8秒 | 28.8秒 |
| 動画用 / CPU / 標準 | 標準 | 15.6秒 | 28.4秒 |
| 動画用 / GPU / 自動 | 高精細（空き約6.4GiB） | 12.8秒 | 22.8秒 |
| 動画用 / GPU / 標準 | 標準 | 7.9秒 | 13.7秒 |

別に `--only video-gpu-high --video-frames 60` で高精細の指定も確認した（60枚、17.3秒、OK）。

GPUの失敗でCPUへ切り替えない挙動に変えた後、同じ日・同じ本体で、静止画40枚と動画60枚について
通常の6組と `standard-gpu-fail`・`video-gpu-fail`（組み合わせは計16件）がすべてOK。`*-gpu-fail` では、
`status.json` に「GPUでの解析に失敗しました（DirectML を初期化できません: 887A0002）。…」が出て、
失敗したジョブは `progress.json` が `gpu_failed`、`result.json`・`raw/`・`depth/` が無いこと、
`retry_cpu`（「CPUで再実行」ボタンと同じ処理）で解析と配置まで完走することを確認した。
ボタンの見た目とマウス操作、GPUの推論途中の失敗の実機再現は未確認（推論途中の失敗は偽モデルのテストのみ）。

この確認で `verify_live.py` 側の注意点が2つ分かった。本体への `WM_CLOSE` は主ウィンドウだけに送る
（子画面や内部の窓にも送ると終了しなかった）。本体のファイルログは既定（`FileLogLevel=4`）では
ERROR が出たときだけ作られる。

### 弱点と未確認

- 正規化がクリップ全体で共通のため、ショット間で値が大きく違うクリップでは1フレームの階調幅が縮む（試作の評価で news クリップは現行の約55%）。
- ちらつき軽減の評価（実写4本で現行の約1/2〜1/3）は試作で行ったもので、製品版の出力で再評価はしていない（上の比較で出力の一致は確認）。
- AMD・Intel のGPU、VRAMが少ないGPU、複数GPU、Windows 10 は未確認。
- プラグイン画面のモード選択は、実際の画面を目視していない（selftest は `settings.json` でモードを指定する）。README の画面画像は選択欄を追加する前のもの。

## 検証用ビルド

`--features depth-map-su/selftest` を付けると、設定フォルダーの `selftest_plan.json` に書いた手順を起動時に自動実行する（配布ビルドには付けない）。

主な手順: `add_media:<path>|len=N`, `wait_object:L,F`, `target_at:L,F`, `start`, `wait_idle:N`, `cancel`, `check`, `status`, `set_item:L,F,効果,項目,値`, `save_project:<path>`, `wait_ticks:N`, `dump`, `probe:{obj|scene}_{thread|edit}`。
結果は `selftest_result.json`、配置の読み戻しは `selftest_objects.json` に出る。`DEPTHMAP_SETTINGS_DIR` で設定フォルダーを差し替えられる。

## 実機検証の記録（AviUtl2 2.1.14）

- 画像10フレーム: 取得→推論→保存→配置。中止、再解析判定、プロジェクト保存→再読込。
- 29.97fps・300フレームの動画: 取得フレームが元動画と全地点で一致。`深度マップ_Su` が0〜299の14地点で正しい番号を表示。
- `Z変位_Su` の別レイヤー／画像ファイル／動画ファイル参照を実描画。マップの透明度100でも参照が効く。
- Rustワーカー: 検証用本体で取得→推論→保存→配置まで完走。旧設定（Pythonワーカー）からの自動切り替えを確認。
- 保存フォルダーのパスに `/` と `\` が混在すると、AviUtl2 の画像読み込みが 0x8007007B で失敗し、マップが透明になった（それを参照する `Z変位_Su` も何も描かない）。プラグイン側（`folder_value`）と obj2 側の両方で `\` にそろえるよう修正し、混在パスでも描画されることを確認。
- 統合前の単体版: カタログの導入手順（`tools/simulate_catalog_install.py`）で新しい本体へ導入し、設定ファイル無しで同梱のワーカーとモデルが使われ、解析→配置まで完走することを確認。アンインストールで11ファイルすべて削除。統合後の導入・削除の確認は下の「Z変位_Su との統合」を参照。

## GPU対応の実機検証（AviUtl2 2.1.14）

検証用本体へカタログ手順で導入し、`settings.json` の `device` を `cpu` / `gpu` にして画像5フレームの解析→配置を確認。
`result.json` の `device_used` は指定どおりで、状態表示にも装置名が出た。プラグイン画面の選択欄の見た目と操作は未確認
（設定ファイルを直接書き換えて検証した）。GPU失敗時の挙動はその後変えた（上の「GPU（DirectML）」を参照）。

## 対象の指定と終了処理（実機で確認、AviUtl2 2.1.20）

配布版を実際のマウス操作で動かして見つけた不具合と修正。それまでの実機検証は selftest の `target_at` で対象を決め、
終了は強制停止していたため、どれも検出できていなかった。

### クリックで選んだオブジェクトを解析できない

- 原因: 通常クリックは「オブジェクト設定ウィンドウの対象（フォーカス）」を変えるだけで、`get_selected_objects`（複数選択用）は0件になる。
- 修正: `core::pick_target`。選択が1件ならそれ、0件ならフォーカス、2件以上はエラー。
- 右クリックしたオブジェクトは、メニューを実行している間だけ「選択」に入る（フォーカスは変わらない）。
  駆動スレッドで後から読むと消えていて、フォーカス中の別のオブジェクトを取ってしまうため、
  `register_object_menu` のコールバック内で対象を確定してから渡す。

### 解析した後、本体を閉じてもプロセスが残る

- 原因: Drop で呼んでいた `EDIT.wait_rendering_task()` が、本体の終了処理中は戻らない。解析（フレーム取得）を
  一度でも実行すると、閉じるたびに残った。
- 修正: ホストの待機をやめ、このプラグインが出した未完了の要求だけを最大3秒待つ（`core::pending`）。

### 本体を閉じると `Unexpected ClientToScreen failure` で egui スレッドが panic する

- 原因: 本体は `UninitializePlugin`（Drop）より先に自分の窓を壊し、子である egui の窓も一緒に壊れる。
  別スレッドで描画中の winit が、壊れた窓に `ClientToScreen` を呼ぶ（起動して閉じるだけの10回中4回）。
  `aviutl2-eframe` 0.50.0 の終了処理は Drop からしか始まらないため間に合わない（0.52.1 も `lib.rs` は同じ）。
- 修正: `plugin/src/detach.rs`。ホストの入れ物（`aviutl2Manager`）を監視し、`WM_DESTROY` で egui の窓を
  先に切り離す。窓が別の入れ物へ移されていた場合は何もしない。egui 側は、終了が始まったら共有状態のロックを待たない。
- あわせて、この時点で推論ワーカーを止める。AviUtl2-MCP ブリッジがある検証用本体では、Drop まで待つと
  推論の完了まで本体が残った（60フレームで約30秒。ブリッジを外すと約2秒）。理由は未調査。

### 確認した内容（配布版）

- クリック→対象→解析して保存→配置→閉じる: CPU と GPU で1回ずつ。残プロセス無し、ログの ERROR 無し。
- 解析完了後・フレーム取得中・推論中に閉じる: 残プロセス無し、panic 無し、約3秒で終了。
- 起動して閉じる（画面の表示・非表示を各5回）: panic 無し。
- 保存確認で「キャンセル」しても解析は続く。右クリックメニューは右クリックした側が対象になる。
- 未確認: 複数選択中のエラー表示（自動操作で複数選択を作れなかった。判定は単体テストのみ）、編集メニューからの実行。

## 配布とカタログ

- `tools/build_release.py` が配布zip（`dist/ZDisplacement_Su-v<版>.zip`）と `catalog/*.json`（XXH3_128 入り）を同時に作る。モデルはSHA-256を照合して同梱する。
  動画用モードの ONNX は `--vda-dir` で `tools/export_vda_onnx.py` の出力先を指定する（`tools/vda_models.json` と照合）。
  ライセンスと改変の表示は `licenses/Video-Depth-Anything-NOTICE.txt` と `THIRD_PARTY_LICENSES.md`。
- `tools/gen_rust_licenses.py` が `licenses/rust-crates.txt` を `Cargo.lock` から作る。依存を変えたら再実行する。
- `DirectML.dll` はビルドで `target/release/` に置かれるものを、SHA-256を照合して同梱する（NuGet `Microsoft.AI.DirectML` 1.15.4 と同一）。
  `licenses/DirectML-*.txt` は同じパッケージの `LICENSE.txt` と `ThirdPartyNotices.txt`。更新判定のハッシュにもDLLを含める。
- ONNX Runtime のライセンス文書（`licenses/onnxruntime-*.txt`）は PyPI の公式 `onnxruntime` 1.31.0 wheel から取得した（GitHub の `microsoft/onnxruntime` は2026-11時点で参照できなかった）。`ort` を更新してORTの版が変わったら差し替える。
- 配布ビルドは `build_release.py` が rustc の `--remap-path-prefix` でCargoホーム・rustupホーム・リポジトリのパスを `/cargo`・`/rustup`・`/src` に置き換えてからビルドする（Windowsのユーザー名を含む絶対パスをバイナリに残さない）。パスは実行環境から組み立て、`.cargo/config.toml` には書かない。
- 登録手順は `catalog/registration.md`。

## ビルド手順・同梱モデル詳細

### ビルド

Z変位_Su は `Script/Z変位_Su.anm2` だけで動作し、ビルドは不要です。
深度マップ_Su のプラグインとワーカーには Rust（stable, x86_64-pc-windows-msvc）が必要です。ONNX Runtime 1.31 の静的ライブラリは
初回ビルド時に `ort` クレートが自動で取得します。同時に `DirectML.dll` が `target/release/` にコピーされます。

```
cargo build --release -p depth-map-su -p depth-map-worker
cargo test --workspace
# 実モデルでの推論テスト（任意。GPUがあればCPUとの一致も確認）
set DEPTH_MAP_MODEL=%LOCALAPPDATA%\DepthMap_Su\models\depth-anything-v2-small.onnx
cargo test --release -p depth-map-worker real_model
# 動画用モードの ONNX を書き出す（Python / torch / onnx。版は tools/export_vda_onnx.py を参照）
py -3 tools/export_vda_onnx.py --repo <Video-Depth-Anything の clone> --weights <video_depth_anything_vits.pth> --out <出力先>
# 導入から解析・配置までの実機確認（検証用の本体を指定。引数は --help）
py -3 tools/verify_live.py --aviutl2 <検証用AviUtl2> --image <静止画> --video <動画> --out <出力先>
# Z変位_Su のLuaJIT回帰テスト（AviUtl2 本体のフォルダーを指定）
set AVIUTL2_DIR=<AviUtl2のフォルダー>
py -3 tests/z_displacement/test_script.py
```

成果物は `target/release/depth_map_su.dll`（`depth_map_su.aux2` に改名）、`target/release/depth_map_worker.exe`、
`target/release/DirectML.dll`（exeと同じフォルダーに置く）です。
配布zipとカタログ用データは `py -3 tools/build_release.py --model <モデル> --vda-dir <書き出し先>` で作ります（Python と `xxhash` が必要。開発時のみ）。
同梱するRustクレートのライセンス全文は `py -3 tools/gen_rust_licenses.py` で更新します。

### 同梱モデル詳細

- **標準モード**: [onnx-community/depth-anything-v2-small](https://huggingface.co/onnx-community/depth-anything-v2-small)
  の `onnx/model.onnx`（99,060,839 bytes、SHA-256 `afb6a5c28f3b6bf1618c6e43f02073ef9dfdc70e937502d51603e57b0a1df10c`、Apache-2.0）。
  未設定時はプラグインと同じフォルダーの `models/depth-anything-v2-small.onnx` を使う（差し替え時は「実行環境と保存先」で指定。GPU動作確認済みは同梱モデルのみ）。
- **動画用モード**: [Video Depth Anything](https://github.com/DepthAnything/Video-Depth-Anything)（commit `4f5ae23`）の
  Small（`video_depth_anything_vits.pth`、Apache-2.0）。
  同梱の `models/vda/` は、公式の重みを ONNX に変換して3分割し、計算結果を変えない2点の改変
  （位置埋め込みの定数化、時間注意の行列積の書き換え）を加えたもの（`THIRD_PARTY_LICENSES.md` 参照）。
  未設定時は `models/vda/vda_s_weights.bin`（同じフォルダーの `.onnx` と一組）を使う。別の動画モデルへの差し替えには非対応。
- 旧 `深度マップ_Su` 単体版の設定（`%LOCALAPPDATA%\DepthMap_Su\settings.json`）はそのまま引き継ぐ。

### 検証の範囲（全体まとめ）

- AviUtl2 2.1.14 で基本機能を確認し、クリックでの対象指定・解析して配置・終了処理は 2.1.20 でも確認済み。
- 動画ファイル出力、異なる本体バージョン、他作者の直接描画系効果との組み合わせは未検証。
- 動画用モードの実写4本での評価（ちらつき指標は標準モードのおよそ 1/2〜1/3）は開発時の試作によるもので、素材により変動する。
- 進捗の枚数は22枚ずつまとめて進み、解析中は変換前の値を保存先に一時的に書く（高精細で1フレーム約2MB、標準で約0.6MB。完了時に削除）。
- CPUとGPU（DirectML）の出力差は、640×360の300フレームで8bit階調差が平均0.0002、最大1（単体推論は1フレーム約0.065秒、前後処理はCPU）。

## Z変位_Su（`Script/Z変位_Su.anm2`）の設計と検証

画像や文字の明るさを高さとして、メッシュを Z 方向へ変形するアニメーション効果。`obj.drawpoly` に頂点 Z 付きのポリゴンを渡すので、標準描画の回転・カメラ制御に追従する。
UTF-8 BOMなし・CRLF（`.gitattributes` で固定）。追加DLLやPythonは使わない。

### 設計判断

- **`obj.getpixel(..., "rgb")` を使う。** RGBAの4値を返す正式な指定は `"rgb"` で、`"rgba"` はAPI資料に無く、指定すると描画が消えた（最初の版の不具合の原因）。
- **縮小描画によるマップ生成は使わない。** 元画像の格子頂点（連続面）／セル中心（ブロック）を直接サンプリングする。縮小フィルタによる座標・透明度・高さのずれを避けるため。UV式が正しくても、縮小描画のフィルタで高さマップの画素値が変わる場合があった。
- **連続面は正規化UV付きの三角形リストで描く。** 非平面になり得る四角形は、本体の仕様上正しく描画されないため。
- **マップぼかしは格子上のα重み付きガウスぼかし。** 元画像のサイズ・色・輪郭は変えない。
- **「後続効果を先に適用」（既定ON）。** 最終段で framebuffer へ直接 `obj.drawpoly` するため、後続フィルタは実行されない（本体API資料）。そこで `obj.effect()` で元画像へ後続処理を先に適用してから3D描画する。3D変形後の後処理ではない。
- **描画時のLuaエラーでもカリング設定を復元し、元のエラーを再送出する。**
- **外部の高さマップ。** 別レイヤー・画像ファイル・動画ファイルを高さの参照元にできる。高さだけを外部から受け取り、元画像のRGBAは `obj.getpixeldata` / `obj.putpixeldata` で保持して復元する。透明判定は元画像のαで行う。

### 検証（AviUtl2 2.1.14）

- LuaJIT回帰テスト14件（`tests/z_displacement/test_script.py`）: 三角形、透明画像、ぼかし、強さ0、正負の高さ、後続処理、状態保存、Luaエラー時の復元、外部マップの高さ取得と元画像RGBAの保持、面モード3種×分割数1／192など。AviUtl2 同梱の `luaJIT.dll` を使うため、環境変数 `AVIUTL2_DIR` に本体のフォルダーを指定する。
- 独立した検証用本体での全体プレビュー55ケース（面モード3種、文字・画像、1×1／192×192、強さ±2000、基準0/100、ぼかし、裏面、半透明、透明スキップ、カメラ移動、0→30→0フレーム）に成功。
- 輝度ランプの画素読み戻し34点（1／2／4分割の格子頂点・セル中心）を期待値と照合。縮小描画のUV式だけでは不十分だったため、この実測を回帰検証に加えた。
- 別レイヤー参照の実描画: 深度PNGを並べたレイヤーを高さマップに指定し、自身マップ・別レイヤーマップで描画結果が異なることを確認。
- 画像ファイル・動画ファイル参照の実描画: 深度PNGと深度動画（29.97fps）を指定して描画し、動画参照では時間とともに変位が変わることを確認。
- 検証中の本体ログにエラー・警告なし。
- 未検証: 動画ファイル出力、異なる本体バージョン、他作者の直接描画系効果との組み合わせ。

実機検証のスクリプト（MCPブリッジとffmpegが必要な `verify.py` など）は個人環境に依存するため、このリポジトリには含めていない。回帰テストだけを `tests/z_displacement/` に置いた。

## Z変位_Su との統合

- 旧 `深度マップ_Su`（`DepthMap_Su`）と `Z変位_Su` を `ZDisplacement_Su` として1つのカタログパッケージ（ID `Suzuke.ZDisplacement_Su`、種別 `スクリプト`）にした。
- 導入先: `{pluginsDir}/ZDisplacement_Su/`（aux2・exe・`DirectML.dll`・README・ライセンス・`models/`・`licenses/`）、`{scriptsDir}/ZDisplacement_Su/`（`Z変位_Su.anm2`・`深度マップ_Su.obj2`）。更新判定のハッシュは aux2・exe・`DirectML.dll`・モデル・anm2・obj2。
