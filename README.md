# U.N. DeNoise

Windows x64 向けの常駐マイク処理アプリ。DPDFNet2 で雑音を CPU 上で抑え、VST3 エフェクトを通した声を通話や配信に使える。雑音除去に GPU やクラウドは不要。

[日本語の取扱説明書](docs/manual.ja.md) · [English manual](docs/manual.en.md) · [1.0.0-beta.1](docs/releases/1.0.0-beta.1.md)

![マイクから仮想ケーブルへ送信中](docs/images/manual-home.png)

## 最初の通話まで

1. Windows 用 ZIP をフォルダーごと展開し、`undenoise-desktop.exe` を開く。仮想ケーブルは別途用意する。
2. マイクと出口を選ぶ。VB-CABLE なら出口は **CABLE Input**。スピーカーを選ぶとハウリングするおそれがある。
3. **これで始める** を押し、Discord や OBS の入力を **CABLE Output** にする。受信側のメーターで届いていることを確認する。

**× で閉じても送信は続く。** 一時的に切るにはミュート、処理を止めるには停止、アプリを終了するには通知領域のアイコンから終了を選ぶ。

## Windows desktop host

U.N. DeNoise is a resident Windows x64 microphone processor. DPDFNet2 runs locally on the CPU. You can add VST3 effects, monitor your voice, generate captions or send MIDI and avatar motion. Some caption modes use a GPU and require a separate model download.

Extract the entire ZIP and open `undenoise-desktop.exe`. Choose your microphone and a dedicated virtual cable (sold or distributed separately). For VB-CABLE, send to **CABLE Input** and select **CABLE Output** in your call or streaming app. Check that app's meter before going live. Avoid speakers to prevent feedback.

**Closing the window keeps audio running.** Mute before switching devices. Use Stop to disconnect or exit from the tray menu. Denoise off leaves the other effects active.

## Build and test

The source tree excludes model weights. The Windows ZIP includes the converted noise model and helper programs. Source builds use [U.N. Motion Frame 2.0.0](https://crates.io/crates/un-motion-frame/2.0.0) and un-link-session 0.1.0 from crates.io. Version 1.x is incompatible.

The desktop uses [U.N. Art Design 0.4.0](https://crates.io/crates/un-artdesign-theme/0.4.0) with the `denoise` feature for surface and control colors. Signal colors and rendering remain local to DeNoise. The Windows package includes attribution in `THIRD_PARTY_NOTICES.md`.

Use Rust 1.100 or a compatible stable toolchain. Fetch locked dependencies once before building offline. Cargo does not fetch a model.

~~~sh
cargo fetch --locked
cargo test --workspace --locked --offline
cargo build --workspace --release --locked --offline
~~~

### Try the interface without a microphone

Run these in separate terminals after building the workspace. Use a unique pipe name and a fresh absolute settings path for the trial.

~~~sh
cargo run --release --locked --offline -p undenoise-service --example synthetic -- undenoise-trial
target/release/undenoise-desktop.exe --pipe undenoise-trial --settings ABSOLUTE_PATH_TO_TRIAL_JSON
~~~

### Local package

This builds the ZIP for UNPackageManager from the locked dependencies. It
downloads and publishes nothing. It needs `extrude-licenses` 2.1.0, the
official UNPM 2.10.0 Windows ZIP, the reviewed model file and the reviewed GPU
worker of U.N. Connect. The SHA-256 of each is checked. `--rehearsal` marks a local trial.

~~~sh
cargo run -p xtask --locked --offline -- make-unpm-package --rehearsal --version 1.0.0-beta.1 --model dpdfnet2-48k.unmodel --whisper vac-stt-worker-vulkan.exe --manager-zip un-packagemanager-2.10.0-windows-x86_64.zip
~~~

The weights are not part of this repository. The package adds them together
with [their licence and the note of changes](licenses/DPDFNet.md).

### Headless audio service

`undenoise-service` owns the route, mute state and settings. The window
above starts it when needed. It also works alone. It cleans the sound with
`dpdfnet2-48k.unmodel` beside the program, or with the file given by
`--processor`.

~~~sh
undenoise-service serve --processor ABSOLUTE_PATH_TO_MODEL
undenoise-service devices
undenoise-service start INPUT_ID OUTPUT_ID
undenoise-service mute on
undenoise-service status
undenoise-service diagnostics
undenoise-service quit
~~~

For a shareable snapshot, use `diagnostics` instead of `status`. It prints JSON to stdout without audio, captions, device names, file paths, plug-in names or free-form errors. It does not upload or save the report. Input gaps count capture flags, not missing samples. CPU time is cumulative in milliseconds, not a percentage. Processing delay excludes devices. Plug-ins appear in chain order. A late hop is 10 ms and may be silenced by a guard.

For offline Windows regression tests run `./tools/test-audio.ps1` in PowerShell from the repository root. Use `-Model` with the reviewed converted file to check silence recovery and `-Wet` with at least two seconds of active, synthetic mono 48 kHz f32 output from the rack's `try_plugin` example to exercise the render queue. Optional inputs are local files. The test does not open a sound device.

No device is opened before a start request. `serve --resume` reopens the
saved route only if it was left running. If a device disappears the
service waits for that same device and keeps the mute state. See the
[service design](docs/architecture.md#audio-service).

## Clean a recording

`undenoise` runs the same noise removal on a file. It is a tool for checks and is not part of the package.

~~~sh
cargo run --release --locked --offline -p undenoise-cli -- denoise input.wav output.wav --model dpdfnet2-48k.unmodel
~~~

Without `--model` it uses `dpdfnet2-48k.unmodel` beside the program. Input is 48 kHz mono: PCM16 or IEEE float32 WAV, or headerless little-endian float32 (`.f32`), finite and within [-1, 1]. Output is PCM16 WAV or `.f32`, has the length of the input and is aligned with it. Existing files are not overwritten. Whole files are kept in memory. PCM16 output saturates and the number of clipped samples is reported.

## The model file

`dpdfnet2-48k.unmodel` holds the weights of [this DPDFNet2 file](https://huggingface.co/Ceva-IP/DPDFNet/blob/dd6818d00f50c836fed43a6243ebe49116de5964/onnx/dpdfnet2_48khz_hr.onnx) in a form that needs no ONNX runtime. Only that original, checked by SHA-256, is converted:

~~~sh
cargo run --release --locked --offline -p undenoise-dpdf --example convert_model -- dpdfnet2_48khz_hr.onnx dpdfnet2-48k.unmodel
~~~

## Compare renders

~~~sh
undenoise compare ref.f32 out.f32
~~~

Compare aligned non-empty finite .f32 streams. The report includes the sample count, zero-based first difference, peak absolute error and RMS error. Signed zeros compare equal. Exit code 0 means success, 1 means a comparison mismatch and 2 indicates an error. A comparison does not measure intelligibility.

## Scope and licenses

- [Architecture](docs/architecture.md)
- [Research highlights and limitations](docs/research.md)

自作のコード、テーマ、操作用アイコンは MIT です。公式ロゴとアプリアイコンは別管理です。公式版の無改変再配布や事実に即した製品紹介は可能です。派生版の配布には独自の名前とアイコンをお使いください。既存の許諾は維持されます。[ブランド利用条件](licenses/branding.md)

The MIT License covers our code, themes and control icons. Official logos and app icons have separate terms. You may redistribute official packages unchanged and identify the product accurately in reviews. Use your own name and icons when distributing a fork or independent build. Existing permissions remain valid. See the [MIT license](LICENSE) and [brand terms](licenses/branding.md).

- The [DPDFNet model](https://huggingface.co/Ceva-IP/DPDFNet) carries separate Apache-2.0 terms. This source tree excludes model files, voice recordings and training data. External dependencies retain their own licenses.
