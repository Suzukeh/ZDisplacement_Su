"""Video Depth Anything Small（動画用モード）の ONNX を書き出す（開発用。利用者には不要）。

  python tools/export_vda_onnx.py --repo <公式リポジトリのclone> \
      --weights <video_depth_anything_vits.pth> --out <出力フォルダー> [--update-manifest]

入力は版を固定する（違えば中止する）:
  - https://github.com/DepthAnything/Video-Depth-Anything の commit 4f5ae23（コード Apache-2.0）
  - Small の重み video_depth_anything_vits.pth（Apache-2.0。Base/Large は CC BY-NC なので使わない）

出力は 4形状（高さx幅）× 3分割のグラフと、全グラフで共有する外部データ vda_s_weights.bin。
  enc3     : image[1,3,H,W]      -> r1, r2, l3, l4   （フレーム毎）
  temporal : l3[32], l4[32]      -> p3[32]           （32枚の窓毎）
  decoder  : p3[1], r2[1], r1[1] -> depth[1,H,W]     （フレーム毎）

公式の実装からの変更（計算結果は同じ。THIRD_PARTY_LICENSES.md にも記載する）:
  1. ViT の位置埋め込みを、入力形状ごとの定数にする（実行時の補間を無くす）
  2. 時間方向の注意の baddbmm(empty, ...) を matmul に置き換える
  3. ONNX へ変換して3分割し、重みを外部データにまとめる

確認した版: Python 3.12 / torch 2.15.0 (CPU) / onnx 1.23.2 / einops。
書き出し結果の SHA-256 は tools/vda_models.json に固定し、build_release.py が照合する。
版を変えると出力のハッシュが変わるので、精度を確認してから --update-manifest する。
"""
from __future__ import annotations
import argparse, hashlib, json, subprocess, sys, tempfile
from pathlib import Path

sys.dont_write_bytecode = True

COMMIT = "4f5ae23172ba60fd7bc11ef671cca678842c7072"
WEIGHTS_SHA256 = "13379300b739e659f076a59d52e9801bd8d38c541a7e71f73bbca4dcfb013609"
# 高さ x 幅。横長・縦長それぞれの標準（短辺294）と高精細（短辺518）。
SHAPES = [(294, 518), (518, 294), (518, 924), (924, 518)]
KINDS = ("enc3", "temporal", "decoder")
WEIGHTS_BIN = "vda_s_weights.bin"
MANIFEST = Path(__file__).resolve().parent / "vda_models.json"


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def graph_name(kind: str, height: int, width: int) -> str:
    return f"vda_s_{kind}_{height}x{width}.onnx"


def check_inputs(repo: Path, weights: Path) -> None:
    def git(*args: str) -> str:
        return subprocess.run(["git", "-C", str(repo), *args], check=True,
                              capture_output=True, text=True).stdout.strip()

    if git("rev-parse", "HEAD") != COMMIT:
        raise SystemExit(f"公式リポジトリの commit が {COMMIT} ではありません")
    if git("status", "--porcelain", "--untracked-files=no"):
        raise SystemExit("公式リポジトリに変更があります")
    if sha256(weights) != WEIGHTS_SHA256:
        raise SystemExit(f"重みの SHA-256 が一致しません: {weights}")


def export_shape(weights: Path, height: int, width: int, out: Path) -> None:
    import torch
    import torch.nn.functional as F
    from video_depth_anything.motion_module.attention import CrossAttention
    from video_depth_anything.video_depth import VideoDepthAnything

    def attention(self, query, key, value, attention_mask=None):
        assert attention_mask is None and not self.upcast_attention and not self.upcast_softmax
        probs = (torch.matmul(query, key.transpose(-1, -2)) * self.scale).softmax(dim=-1)
        return self.reshape_batch_dim_to_heads(torch.matmul(probs, value))

    CrossAttention._attention = attention

    model = VideoDepthAnything(encoder="vits", features=64, out_channels=[48, 96, 192, 384])
    model.load_state_dict(torch.load(weights, map_location="cpu", weights_only=True), strict=True)
    model.eval()
    vit, head = model.pretrained, model.head
    ph, pw = height // 14, width // 14
    r2_size = (ph * 2, pw * 2)

    with torch.no_grad():
        captured, original = {}, vit.interpolate_pos_encoding

        def capture(x, w, h):
            captured["pos"] = original(x, w, h).clone()
            return captured["pos"]

        vit.interpolate_pos_encoding = capture
        vit.get_intermediate_layers(torch.zeros(1, 3, height, width), [2, 5, 8, 11],
                                    return_class_token=True)
        vit.interpolate_pos_encoding = lambda x, w, h: captured["pos"]

    class Encoder(torch.nn.Module):
        def __init__(self):
            super().__init__()
            self.vit, self.head = vit, head

        def forward(self, image):
            feats = self.vit.get_intermediate_layers(image, [2, 5, 8, 11], return_class_token=True)
            layers = []
            for i, feature in enumerate(feats):
                x = feature[0].permute(0, 2, 1).reshape((1, 384, ph, pw))
                layers.append(self.head.resize_layers[i](self.head.projects[i](x)))
            s = self.head.scratch
            return s.layer1_rn(layers[0]), s.layer2_rn(layers[1]), layers[2], layers[3]

    def motion(i, x):
        y, _ = head.motion_modules[i](x.unflatten(0, (1, 32)).permute(0, 2, 1, 3, 4),
                                      None, None, None)
        return y.permute(0, 2, 1, 3, 4).flatten(0, 1)

    class Temporal(torch.nn.Module):
        def __init__(self):
            super().__init__()
            self.head = head

        def forward(self, l3, l4):
            s = self.head.scratch
            l3, l4 = motion(0, l3), motion(1, l4)
            r3, r4 = s.layer3_rn(l3), s.layer4_rn(l4)
            p4 = motion(2, s.refinenet4(r4, size=r3.shape[2:]))
            return motion(3, s.refinenet3(p4, r3, size=r2_size))

    class Decoder(torch.nn.Module):
        def __init__(self):
            super().__init__()
            self.head = head

        def forward(self, p3, r2, r1):
            s = self.head.scratch
            p1 = s.refinenet1(s.refinenet2(p3, r2, size=r1.shape[2:]), r1)
            x = F.interpolate(s.output_conv1(p1), (height, width), mode="bilinear",
                              align_corners=True)
            d = s.output_conv2(x)
            d = F.interpolate(d, size=(height, width), mode="bilinear", align_corners=True)
            return F.relu(d).squeeze(1)

    def export(module, inputs, kind, input_names, output_names):
        torch.onnx.export(module.eval(), inputs, str(out / graph_name(kind, height, width)),
                          input_names=input_names, output_names=output_names,
                          opset_version=17, dynamo=False)

    with torch.no_grad():
        image = torch.zeros(1, 3, height, width)
        r1, r2, l3, l4 = Encoder().eval()(image)
        assert tuple(r2.shape[2:]) == r2_size, (r2.shape, r2_size)
        export(Encoder(), (image,), "enc3", ["image"], ["r1", "r2", "l3", "l4"])
        export(Temporal(), (l3.repeat(32, 1, 1, 1), l4.repeat(32, 1, 1, 1)), "temporal",
               ["l3", "l4"], ["p3"])
        export(Decoder(), (torch.zeros(1, 64, *r2_size), r2, r1), "decoder",
               ["p3", "r2", "r1"], ["depth"])


def share_weights(source: Path, out: Path) -> None:
    """全グラフの大きなテンソルを1つの外部データにまとめる（内容が同じものは1回だけ書く）。"""
    import onnx
    from onnx import numpy_helper

    seen: dict[bytes, tuple[int, int]] = {}
    offset = 0
    blob = out / WEIGHTS_BIN
    with open(blob, "wb") as stream:
        for height, width in SHAPES:
            for kind in KINDS:
                name = graph_name(kind, height, width)
                model = onnx.load(str(source / name))
                # 書き出し元の情報（作業環境のパスを含みうる）を残さない。
                model.doc_string = ""
                del model.metadata_props[:]
                for node in model.graph.node:
                    node.doc_string = ""
                    del node.metadata_props[:]
                tensors = list(model.graph.initializer)
                tensors += [a.t for n in model.graph.node if n.op_type == "Constant"
                            for a in n.attribute if a.name == "value"]
                for tensor in tensors:
                    raw = tensor.raw_data or numpy_helper.to_array(tensor).tobytes()
                    if len(raw) < 4096:
                        continue
                    key = hashlib.sha256(raw).digest()
                    if key not in seen:
                        padding = -offset % 4096
                        stream.write(b"\0" * padding)
                        offset += padding
                        stream.write(raw)
                        seen[key] = (offset, len(raw))
                        offset += len(raw)
                    at, length = seen[key]
                    tensor.ClearField("raw_data")
                    tensor.ClearField("float_data")
                    del tensor.external_data[:]
                    for k, v in (("location", WEIGHTS_BIN), ("offset", str(at)),
                                 ("length", str(length))):
                        entry = tensor.external_data.add()
                        entry.key, entry.value = k, v
                    tensor.data_location = onnx.TensorProto.EXTERNAL
                onnx.save(model, str(out / name))
    for height, width in SHAPES:
        for kind in KINDS:
            onnx.checker.check_model(str(out / graph_name(kind, height, width)))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--repo", required=True, type=Path)
    parser.add_argument("--weights", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--update-manifest", action="store_true")
    args = parser.parse_args()
    check_inputs(args.repo, args.weights)
    sys.path.insert(0, str(args.repo.resolve()))
    args.out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as temp:
        for height, width in SHAPES:
            print(f"export {height}x{width}", flush=True)
            export_shape(args.weights, height, width, Path(temp))
        share_weights(Path(temp), args.out)

    names = [graph_name(k, h, w) for h, w in SHAPES for k in KINDS] + [WEIGHTS_BIN]
    manifest = {
        "source_commit": COMMIT,
        "weights_sha256": WEIGHTS_SHA256,
        "files": {n: sha256(args.out / n) for n in sorted(names)},
    }
    total = sum((args.out / n).stat().st_size for n in names)
    print(f"{len(names)} files, {total:,} bytes")
    if args.update_manifest:
        MANIFEST.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        print(f"manifest updated: {MANIFEST.name}")
    elif MANIFEST.exists():
        pinned = json.loads(MANIFEST.read_text(encoding="utf-8"))["files"]
        changed = [n for n in manifest["files"] if pinned.get(n) != manifest["files"][n]]
        print("manifest と一致" if not changed else f"manifest と不一致: {changed}")
        return 1 if changed else 0
    return 0


if __name__ == "__main__":
    sys.exit(main())
