# Models

## people.onnx

Finds the people a tracked camera sees, for the layers anchored behind them
(Designer › layer › Tracking › Behind the people).

- Model: MediaPipe Selfie Segmentation, landscape (256 × 144 RGB in, one
  person mask out), by Google.
- Source: `https://storage.googleapis.com/mediapipe-models/image_segmenter/selfie_segmenter_landscape/float16/latest/selfie_segmenter_landscape.tflite`
- Licence: Apache License 2.0 (<https://www.apache.org/licenses/LICENSE-2.0>).
- Changes: converted from TFLite to ONNX (opset 14) with tflite2onnx, adding
  the HardSwish activation and MediaPipe's `Convolution2DTransposeBias`
  operator as ONNX `ConvTranspose` with its bias. Its masks match the
  original's to within 0.0001.

Input: `input_1`, 1 × 3 × 144 × 256, RGB from 0 to 1.
Output: `segment_back`, 1 × 1 × 144 × 256, how much each point is a person (0 to 1).

## The AI — « IA »

Not in the server: the Core downloads them and chooses one (Réglages ›
Système › IA, need `people.matte` of `strata-app.toml`), Graphics runs it
(`crates/cg-server/src/people_ai.rs`, `people_matte.rs`, `people_motion.rs`)
with ONNX Runtime on the graphics card the Core gives (TensorRT in FP16 when
the Core installed it, else CUDA). Without a graphics card, a model ready,
or while it loads, the camera keeps `people.onnx` and the Cameras page says so.

- `modnet-yolox`: YOLOX-S (Megvii, Apache-2.0) finds the people (class
  person only), followed from picture to picture; MODNet (ZHKKKe,
  Apache-2.0) cuts them out, on the whole picture (960, 768 or 512 across,
  smaller while slower than the camera) or on a 320 × 384 crop around each
  person when they are small; what is outside their boxes is dropped.
- `sam2.1-tiny`: SAM 2.1 tiny (Meta, Apache-2.0; its image encoder and its
  prompt decoder, no video memory in these files) given the boxes of YOLOX
  (the one of `modnet-yolox`, which must be downloaded too).
- `maxine-aigs`: not supported yet (the camera keeps `people.onnx`).

Between two of its masks, each picture takes the newest one carried as the
picture moved (blocks compared at 240 × 135), mixed with the one before
only where nothing moves.

## Fetched on demand

Not in the server: fetched the first time a camera asks for it
(Cameras › Mask › Plate), from where its authors publish it, into
`<data>/models`, and kept only when its SHA-256 is the one below
(`crates/cg-server/src/people_models.rs`). It runs on the graphics card
only; without it, or while it is fetched, the camera keeps `people.onnx`.

### Background Matting V2 — « Plateau de référence »

- Model: Background Matting V2, MobileNetV2 HD (`onnx_mobilenetv2_hd.onnx`),
  by Shanchuan Lin et al., University of Washington.
- Source: <https://github.com/PeterL1n/BackgroundMattingV2/releases/tag/v1.0.0>;
  the same file on Hugging Face (`onnx-community/BackgroundMattingV2-hd`)
  when it cannot be reached.
- Licence: MIT.
- SHA-256: `6d6c3fbecbc330d070c3d89c7542ef476f849e7d5e7e8c914f85ba5730d744dd` (20.0 MB).

Inputs: `src` (the picture) and `bgr` (the empty set as the camera sees it
now, `crates/cg-server/src/people_plate.rs`), 1 × 3 × h × w, RGB from 0 to
1. Output used: `pha`, 1 × 1 × h × w.

### Compared, not used

On the bench of December 2026 (synthetic sequences with a known alpha, and
real footage): Robust Video Matting (GPL-3.0), BiRefNet lite matting (MIT:
not real time on an RTX 2080), MatAnyone 2 (S-Lab License 1.0,
non-commercial) and SAM2Matting (CC BY-NC-SA 4.0): the last two need the
first picture's mask and are far from real time. None is in the server; a
model under a non-commercial licence or the GPL would only be fetched
apart, on demand, with its licence shown beside the choice.
