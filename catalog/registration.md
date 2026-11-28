# AviUtl2 カタログ登録用メモ

登録先は [AviUtl2 カタログ](https://github.com/Neosku/aviutl2-catalog-data)、ID は **`Suzuke.ZDisplacement_Su`**。
登録（送信）はユーザーがカタログ本体の「パッケージ登録」画面から行う。

## ファイル

| ファイル | 形 | 用途 |
|---|---|---|
| `Suzuke.ZDisplacement_Su.gui-import.json` | 配列 | 登録画面の **JSON入力** に貼る（主経路）。`installer.source.direct` を `null` にしてある |
| `Suzuke.ZDisplacement_Su.index.json` | 配列 | `index.json` へ直接追記する場合 |
| `Suzuke.ZDisplacement_Su.json` | 単一オブジェクト | 確認用（そのままは貼れない） |
| `images/Suzuke.ZDisplacement_Su_thumbnail.webp` | 206×206 アニメーションWebP | サムネイル |
| `images/Suzuke.ZDisplacement_Su_preview.webp` | 1280×720 アニメーションWebP | 説明画像 |
| `notes.json` | — | 概要・タグ（`tools/build_release.py` が読む） |

JSONと配布zipは `tools/build_release.py` が同時に作る。手で書き換えない。

## 公開の手順（未実施）

1. 配布物を作る: `py -3 tools/build_release.py --model <depth-anything-v2-small.onnx> --vda-dir <tools/export_vda_onnx.py の出力先>`
   → `dist/ZDisplacement_Su-v1.0.0.zip` と `catalog/*.json`（XXH3_128 入り）
2. コミットを push する
3. GitHub でリリース `v1.0.0` を作り、zip を添付する（本文は `catalog/release-notes.md`）
   ファイル名はカタログの `pattern`（`^ZDisplacement_Su-v.*\.zip$`）に一致させる
4. カタログの「パッケージ登録」→ JSON入力に `Suzuke.ZDisplacement_Su.gui-import.json` を貼る
5. サムネイル・説明画像をアップロードし、「テスト」で取得と導入手順を確認して送信する

## 導入先

- `{pluginsDir}/ZDisplacement_Su/` … aux2・ワーカー・README・ライセンス、`models/`（動画用モードは `models/vda/`）にモデル、`licenses/` にライセンス全文
- `{scriptsDir}/ZDisplacement_Su/` に `Z変位_Su.anm2` と `深度マップ_Su.obj2`

プラグインは、設定が無ければ同じフォルダーの `depth_map_worker.exe` と `models/` のモデルを使う。
導入手順は `tools/simulate_catalog_install.py <AviUtl2フォルダー>` で再現できる（統合版で、新しい本体への導入・アンインストール・再導入と、導入先のプラグインでの解析→配置を確認済み）。

## 補足

- 種別は利用の中心が `Z変位_Su.anm2`（アニメーション効果）のため `スクリプト`。深度マップ_Su の `.aux2` も同じパッケージに含む。
- `description` は GitHub の README（raw）を参照する。
- 依存（`dependencies`）は空。Z変位_Su と深度マップ_Su は同じパッケージに入れてある。
- 旧 `深度マップ_Su`（`DepthMap_Su` リポジトリ）は統合前の単体版。プラグイン内部の名前（`depth_map_su.aux2`、設定フォルダー `%LOCALAPPDATA%\DepthMap_Su`）は互換のため変えていない。
- 配布zipは約106MB（モデル99MB）。既存の `azurite.DepthMapFilter` も同じモデルを同梱している。
- バージョン更新時は `Cargo.toml` の `workspace.package.version` を上げ、build_release.py を実行する。
  過去版の `version[]` は JSON に手で残す（スクリプトは最新版だけを書く）。
