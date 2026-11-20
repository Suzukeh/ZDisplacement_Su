## 深度マップ_Su v1.0.0

写真・動画の奥行き（深度）をAIで推定して保存し、`Z変位_Su` の高さマップとして使うためのプラグインです。

### 収録

- `Plugin/DepthMap_Su/depth_map_su.aux2` … 汎用プラグイン（選択→解析→保存→配置）
- `Plugin/DepthMap_Su/depth_map_worker.exe` … 推論ワーカー（ONNX Runtime 1.31 を静的リンク）
- `Plugin/DepthMap_Su/models/depth-anything-v2-small.onnx` … Depth Anything V2 Small（Apache-2.0）
- `Script/深度マップ_Su.obj2` … 保存したPNG連番を時間に合わせて読むカスタムオブジェクト
- `licenses/` … 同梱ソフトウェアのライセンス全文

### 主な機能

- 選択した写真・動画オブジェクトを解析し、深度マップをPNG連番で保存
- 解析元と同じ位置・長さで `深度マップ_Su` オブジェクトを自動配置
- 再生中は保存済みの画像を読むだけ（推論しない）
- 解析元の設定変更を検出し、「再解析が必要」をプラグイン画面に表示（映像には出さない）
- 29.97fps などの分数フレームレートに対応

### 動作環境

- AviUtl2 2.1.14 以降（Windows 10 1903 以降 / 11, 64bit）
- Microsoft Visual C++ 再頒布可能パッケージ（x64）
- 立体化には `Z変位_Su` が必要です

### 注意

- 深度は相対値です。実際の距離ではありません
- 解析はCPUで行います（640×360で1フレーム約0.5秒）
- 画像や解析結果を外部へ送信しません。ONNX Runtime のテレメトリも無効にしています

詳しくは [README](https://github.com/Suzukeh/DepthMap_Su#readme) を参照してください。
