# 深度マップ_Su

AviUtl2 で、写真・動画の奥行き（深度）をAIで推定して保存し、高さマップとして使うための
プラグインとカスタムオブジェクトです。
[`Z変位_Su`](https://github.com/Suzukeh/suzuke_aviutl_scripts) と組み合わせると、写真や動画を立体的に変形できます。

- `depth_map_su.aux2`（汎用プラグイン）… 選択したオブジェクトのフレームを取得して深度を推定し、PNG連番として保存。マップ用オブジェクトを配置します。
- `depth_map_worker.exe`（推論ワーカー）… ONNX Runtime で深度推定を行う単体の実行ファイル。プラグインが起動します。
- `深度マップ_Su.obj2`（カスタムオブジェクト）… 保存済みPNG連番を時間に合わせて読み込みます。**再生中に推論はしません。**

Pythonなどの追加ランタイムは不要です。深度推定モデル（Depth Anything V2 Small）も同梱しています。
画像や解析結果を外部へ送信しません（ONNX Runtime のテレメトリも無効にしています）。

![デモ](catalog/images/Suzuke.DepthMap_Su_preview.webp)

## 必要なもの

- AviUtl2 2.1.14 以降（Windows 10 1903 以降 / 11, 64bit）
- Microsoft Visual C++ 再頒布可能パッケージ（x64）
  多くのPCには導入済みです。無い場合は解析開始時にプラグイン画面で案内が出ます。
  <https://aka.ms/vs/17/release/vc_redist.x64.exe>
- 立体化に使う場合は [`Z変位_Su.anm2`](https://github.com/Suzukeh/suzuke_aviutl_scripts)

## 導入

配布zipを展開し、フォルダー構成のままコピーします（AviUtl2 カタログからも導入できます）。

| zip内 | コピー先 |
|---|---|
| `Plugin/DepthMap_Su/`（aux2・exe・`models/`・`licenses/`） | `data/Plugin/DepthMap_Su/` |
| `Script/深度マップ_Su.obj2` | `data/Script/` 以下（例: `data/Script/DepthMap_Su/`） |

AviUtl2 を起動し、「スクリプト・プラグインの追加」ダイアログで**信頼して使用する**を選びます。

設定は `%LOCALAPPDATA%\DepthMap_Su\settings.json` に保存されます。推論ワーカーとモデルは、
未設定ならプラグインと同じフォルダーの `depth_map_worker.exe` と `models/depth-anything-v2-small.onnx` を使います。

### モデルについて

同梱のモデルは [onnx-community/depth-anything-v2-small](https://huggingface.co/onnx-community/depth-anything-v2-small)
の `onnx/model.onnx`（99,060,839 bytes、SHA-256 `afb6a5c28f3b6bf1618c6e43f02073ef9dfdc70e937502d51603e57b0a1df10c`）です。
Depth Anything V2 **Small** は Apache-2.0 です（Base / Large は非商用ライセンスのため使っていません）。
別のモデルを使う場合は、プラグイン画面の「実行環境と保存先」でパスを指定してください。

## 使い方

1. 写真・動画のオブジェクトを選びます。
2. プラグイン画面で「選択オブジェクトを対象にする」→「解析して保存」。
   編集メニューの `深度マップ_Su\選択を解析` からも実行できます。画面を閉じていても解析は進みます。
3. 完了すると保存先に `depth_000000.png` 形式の連番ができ、同じ開始位置・長さの `深度マップ_Su` オブジェクトが配置されます（「解析完了時にマップを配置」がONのとき）。
4. 元のオブジェクトに `Z変位_Su` を追加し、「高さマップ」を**別レイヤー**、「高さマップのレイヤー」を配置先レイヤーにします。
5. マップ自体を映したくないときは、`深度マップ_Su` オブジェクトの標準描画で**透明度を100**にします。透明でも `Z変位_Su` からの参照は効きます。

## 状態表示（動画には出ません）

状態はプラグイン画面と `%LOCALAPPDATA%\DepthMap_Su\status.json` にだけ出ます。

- `再解析が必要です（解析時点から入力設定が変更されています）` … 解析元の設定・位置・長さが解析時と変わりました。保存済みのマップはそのまま残ります。拡大率のように深度に影響しない項目でも表示されます（安全側の判定）。
- `保存したマップが不足しています。再解析が必要です` … PNG連番が見つかりません。
- 解析中は進捗を表示します。中止すると、マップは追加・配置されません。

速度変更などへの自動追従はしません。解析した時点の設定・期間をそのまま使います。

## 深度マップ_Su（カスタムオブジェクト）

| 項目 | 内容 |
|---|---|
| 保存フォルダー | PNG連番のフォルダー |
| 解析FPS | 数値、または `30000/1001` のような分数 |
| 解析フレーム数 | 連番の枚数 |
| 再生速度[%] | 既定100 |
| 開始位置[秒] | 既定0 |

表示する番号は `(開始位置 + obj.time × 再生速度/100) × 解析FPS` で求め、範囲外は端のフレームに固定します。
読み込みに失敗したときは透明のままにし、映像へ警告文は描きません。

## 制約

- 深度は**相対値**です。実際の距離ではありません。`Z変位_Su` の「基準」「強さ」で見た目を調整してください。
- 静止画用モデルをフレームごとに使うため、動画では奥行きが揺れることがあります。正規化はクリップ全体で共通の範囲を使い、明るさの揺れだけは抑えています。
- 解析はCPU推論です。目安は 640×360 で1フレーム約0.5秒（300フレームで約2.5分、フレーム取得を含めると約3.5分）。
- 動画の読み込みは AviUtl2 側の入力プラグイン（L-SMASH Works 等）に依存します。
- 「追加効果を含めて解析」はグループ制御の追加効果を含みません（AviUtl2 SDK の仕様）。
- 出力はRGB8のグレースケールPNG（白=手前）です。

## ビルド

Rust（stable, x86_64-pc-windows-msvc）が必要です。ONNX Runtime 1.31 の静的ライブラリは
初回ビルド時に `ort` クレートが自動で取得します。

```
cargo build --release -p depth-map-su -p depth-map-worker
cargo test --workspace
# 実モデルでの推論テスト（任意）
set DEPTH_MAP_MODEL=%LOCALAPPDATA%\DepthMap_Su\models\depth-anything-v2-small.onnx
cargo test --release -p depth-map-worker real_model
```

成果物は `target/release/depth_map_su.dll`（`depth_map_su.aux2` に改名）と `target/release/depth_map_worker.exe` です。
配布zipとカタログ用データは `py -3 tools/build_release.py --model <モデル>` で作ります（Python と `xxhash` が必要。開発時のみ）。
同梱するRustクレートのライセンス全文は `py -3 tools/gen_rust_licenses.py` で更新します。
構成と検証の記録は [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)、カタログ登録の手順は [catalog/registration.md](catalog/registration.md) にあります。

## ライセンス

MIT（[LICENSE](LICENSE)）。同梱しているサードパーティ（ONNX Runtime、Depth Anything V2 Small、Rustクレート、
埋め込みフォント）は [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) と [licenses/](licenses/) を参照してください。
説明画像の写真は CC0 です（[出典](catalog/images/CREDITS.md)）。

スクリプトの一部はAIによって作成されています。問題や改善については私の責任感に従い誠実な対応をするつもりですが、私の能力を超えて対応不能なケースが生じうることをご理解ください。
