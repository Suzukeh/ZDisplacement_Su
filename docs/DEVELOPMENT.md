# 開発メモ

## 構成

| クレート | 役割 |
|---|---|
| `core` (`depth-map-core`) | ホストにも推論エンジンにも依存しない共有型。解析元の記録 `SourceSnapshot`、ジョブ契約 `JobSpec` / `WorkerResult`、設定 `Settings`、プロジェクト保存データ |
| `plugin` (`depth-map-su`) | AviUtl2 汎用プラグイン（`.aux2`）。選択の捕捉、フレーム取得、ワーカー起動、マップ配置、UI、プロジェクト保存 |
| `worker` (`depth-map-worker`) | `depth_map_worker.exe`。ONNX Runtime（静的リンク）で深度を推定し、PNG連番を書く |

`Script/深度マップ_Su.obj2` は保存済みPNG連番を時間で読むだけのカスタムオブジェクト。

## スレッドとホストAPIの規則（実機で確認済み）

- **ホストのAPIは必ず `call_edit_section` の中で呼ぶ。** `rendering_object_video` をプラグインが作ったスレッドから直接呼ぶと、本体がアクセス違反（0xc0000005）で終了した。`call_edit_section` 内（メインスレッド）からなら約1msで戻り、数ms後にイベント通知スレッドからcallbackが届く。
- ジョブは `plugin::register` で起動する駆動スレッドが100ms周期で進める。UI（eframe）は共有状態を表示するだけなので、ドックを閉じていても解析は進む。
- 終了時は駆動スレッドの停止を最大3秒待つ。メインスレッド上で無期限にjoinすると、駆動側が `call_edit_section` でメインスレッドを待っている場合に相互待ちになる。
- `open_project_file` をプラグインのスレッドから呼ぶと本体が固まった。検証でプロジェクトを開くときは起動引数で渡す。

## ワーカーとのファイル契約 v1

ジョブフォルダー（`<保存先>/map-<時刻>-<連番>/`）:

- `job.json` … `version`=1, `job_id`, `input_dir`, `output_dir`, `frame_count`, `fps_num`, `fps_den`, `source_start_frame`, `source_snapshot`, `source_hash`, `model_path`（パスは絶対パス）
- `input/frame_000000.png` … プラグインが取得したRGBAフレーム
- `progress.json` … `status`（running / completed / cancelled / error）, `stage`, `completed_frames`, `total_frames`, `message`。置き換えで更新
- `result.json` … 完了時のみ。`WorkerResult` の項目に加え `normalization_min` / `normalization_max`
- `cancel.flag` … あればワーカーが中止（終了コード2）
- `depth/depth_000000.png` … 出力（RGB8グレースケール、白=手前）

終了コード: 0=完了、2=中止、1=異常（0xC0000135 は VC++ ランタイム不足としてUIに案内）。

Windowsでは、読み手が開いている瞬間のファイル置き換えがアクセス拒否になる。ワーカーは置き換えを最大5秒再試行し、プラグインは `FILE_SHARE_DELETE` 付きで読む（長い解析で実際に失敗した）。

## 推論

- 前処理: Catmull-Rom で518×518へ縮小、ImageNet平均・分散で正規化、NCHW。
- 後処理: 出力を元サイズへ戻す。`image::imageops::resize` は f32 画素を0〜1に丸めるため、独自の分離型3次補間（PILのBICUBICと同じ係数・縮小時のカーネル拡大）を使う。
- 正規化: 全フレームの推論値を一時ファイル（`raw/*.f32`）に書き、最小・最大を求めてから8bit化する。メモリ使用量はフレーム数に比例しない。
- 旧Python版（onnxruntime 1.31 + Pillow）との比較（300フレーム）: 平均差0.19階調、最大2階調。

純Rustの `tract` 0.23 でも同じモデルが動く（出力差は最大1階調）が、1フレーム約1.0秒でONNX Runtimeの約0.43秒より遅いため採用していない。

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
- カタログの導入手順（`tools/simulate_catalog_install.py`）で新しい本体へ導入し、設定ファイル無しで同梱のワーカーとモデルが使われ、解析→配置まで完走することを確認。アンインストールで11ファイルすべて削除。

## 配布とカタログ

- `tools/build_release.py` が配布zip（`dist/DepthMap_Su-v<版>.zip`）と `catalog/*.json`（XXH3_128 入り）を同時に作る。モデルはSHA-256を照合して同梱する。
- `tools/gen_rust_licenses.py` が `licenses/rust-crates.txt` を `Cargo.lock` から作る。依存を変えたら再実行する。
- ONNX Runtime のライセンス文書（`licenses/onnxruntime-*.txt`）は PyPI の公式 `onnxruntime` 1.31.0 wheel から取得した（GitHub の `microsoft/onnxruntime` は2026-11時点で参照できなかった）。`ort` を更新してORTの版が変わったら差し替える。
- 登録手順は `catalog/registration.md`。
