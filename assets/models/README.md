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

## Fetched on demand

Not in the server: fetched the first time a camera asks for them
(Camera tracking › Cut out › Method), from where their authors publish them,
into `<data>/models`, and kept only when their SHA-256 is the one below
(`crates/cg-server/src/people_models.rs`). They run on the graphics card
only; without it, or while they are fetched, the camera keeps `people.onnx`.

### MODNet — « IA fine »

- Model: MODNet, photographic portrait matting (`modnet_photographic_portrait_matting.onnx`),
  by Zhanghan Ke et al.
- Source: the official repository's model folder (Google Drive,
  <https://github.com/ZHKKKe/MODNet>, file `1IxxExwrUe4_yQnlEx389tmQI8luX7z5m`);
  the same file on Hugging Face (`DavG25/modnet-pretrained-models`) when it
  cannot be reached.
- Licence: Apache License 2.0.
- SHA-256: `07c308cf0fc7e6e8b2065a12ed7fc07e1de8febb7dc7839d7b7f15dd66584df9` (25.9 MB).

Input: `input`, 1 × 3 × h × w (sides multiples of 32; run at 960 × 544,
768 × 448 or 512 × 288, smaller while it is slower than the camera), RGB
from −1 to 1. Output: 1 × 1 × h × w, the alpha matte.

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
