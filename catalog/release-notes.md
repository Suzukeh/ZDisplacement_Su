## Z変位_Su v1.0.0

画像や動画の明るさ・奥行きを高さとして使い、メッシュを Z 方向へ変形して立体化する AviUtl2 用パッケージです。
アニメーション効果 `Z変位_Su` と、写真・動画の深度を AI で解析して保存する `深度マップ_Su` を1つにまとめました。

### 収録

- `Script/Z変位_Su.anm2` … メッシュを Z 方向へ変形するアニメーション効果（高さは自身の明るさ・別レイヤー・画像・動画から選択）
- `Script/深度マップ_Su.obj2` … 保存したPNG連番を時間に合わせて読むカスタムオブジェクト
- `Plugin/ZDisplacement_Su/depth_map_su.aux2` … 汎用プラグイン（選択→解析→保存→配置）
- `Plugin/ZDisplacement_Su/depth_map_worker.exe` … 推論ワーカー（ONNX Runtime 1.31 を静的リンク）
- `Plugin/ZDisplacement_Su/DirectML.dll` … GPU解析に使う Microsoft の DirectML 1.15.4 再頒布版
- `Plugin/ZDisplacement_Su/models/depth-anything-v2-small.onnx` … Depth Anything V2 Small（Apache-2.0）
- `Plugin/ZDisplacement_Su/models/vda/` … Video Depth Anything Small の ONNX 版（Apache-2.0、変換・分割・改変あり）
- `Plugin/ZDisplacement_Su/licenses/` … 同梱ソフトウェアのライセンス全文

### 主な機能

- 連続面・ブロック・ブロック(側面あり)の3つの面モード。回転とカメラ制御に追従する実際の3D頂点
- 高さマップに、自身の明るさ・別レイヤー・画像ファイル・動画ファイルを使用可能
- 選択した写真・動画オブジェクトを解析し、深度マップをPNG連番で保存。解析元と同じ位置・長さで `深度マップ_Su` を自動配置
- 再生中は保存済みの画像を読むだけ（推論しない）。29.97fps などの分数フレームレートに対応
- 解析元の設定変更を検出し、「再解析が必要」をプラグイン画面に表示（映像には出さない）
- 任意の「動画用モード（ちらつき軽減）」。32枚ずつまとめて推論し、動画の奥行きのちらつきを軽減（解像度は自動 / 294×518 / 518×924）
- 解析に使う装置を CPU（既定）と GPU（DirectML）から選択。GPUで失敗した場合は解析を止めて案内を表示し、「CPUで再実行」ボタンで解析し直せる

### 動作環境

- AviUtl2 2.1.14 以降（Windows 10 1903 以降 / 11, 64bit）
- 深度マップ_Su を使う場合は Microsoft Visual C++ 再頒布可能パッケージ（x64）

### 注意

- 深度は相対値です。実際の距離ではありません
- 動画用モードは奥行きの効きが弱くなる場合があります。`Z変位_Su` の「強さ」で調整してください。高精細はVRAM約5GBが必要です
- 標準モードの解析時間の目安は 640×360 で1フレームあたり、CPUが約0.5秒、GPU（GeForce RTX 2070 での実測）が約0.17秒です
- 同梱の `DirectML.dll` は Microsoft のソフトウェアライセンス条項に従います（Windows 上でのみ使用可）
- 本ソフトは画像や解析結果を送信しません（ONNX Runtime のテレメトリも無効にしています）。ただし、同梱の Microsoft DirectML は、Microsoft の規約に基づいて診断情報を送る場合があります
- 以前の単体版 `深度マップ_Su` の設定（`%LOCALAPPDATA%\DepthMap_Su`）はそのまま引き継がれます

詳しくは [README](https://github.com/Suzukeh/ZDisplacement_Su#readme) を参照してください。
