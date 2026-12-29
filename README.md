# U.N. DeNoise

Windows x64 向けのマイク処理アプリです。雑音除去には DPDFNet2 を使い、音声をクラウドへ送信しません。

- **OBS・Discord で話す** — 常駐する VST3 ホストでマイクの雑音を CPU だけで抑え、必要に応じてエフェクトを加えます。通話・配信アプリへ渡すには仮想オーディオケーブルを別途導入してください。
- **鼻歌を DAW に取り込む** — 「鼻歌を MIDI に」で単音のメロディーを歌い、採譜を止めて「DAW へドラッグ」を楽器トラックにドロップします。仮想 MIDI ポートは不要です。

1.0.0 は WASAPI 対応、ASIO 非対応です。CPU 負荷と遅延は機器や設定によって変わります。字幕の「日本語 高精度」と「英語」には GPU と別途ダウンロードするモデルが必要です。

[日本語の取扱説明書](docs/manual.ja.md) · [English manual](docs/manual.en.md) · [1.0.0](docs/releases/1.0.0.md)

![マイクから仮想ケーブルへ送信中](docs/images/manual-home.png)

## 最初の通話まで

1. Windows 用 ZIP をフォルダーごと展開し、`undenoise-desktop.exe` を開く。仮想ケーブルは別途用意する。
2. マイクと出口を選ぶ。VB-CABLE なら出口は **CABLE Input**。スピーカーを選ぶとハウリングするおそれがある。
3. **これで始める** を押し、Discord や OBS の入力を **CABLE Output** にする。受信側のメーターで届いていることを確認する。

**× で閉じても送信は続く。** 一時的に切るにはミュート、処理を止めるには停止、アプリを終了するには通知領域のアイコンから終了を選ぶ。

## Windows desktop host

- **Talk in OBS or Discord.** The resident VST3 host runs microphone noise suppression on the CPU and can apply your effects. Install a virtual audio cable separately to route the result to your streaming or chat app.
- **Turn humming into MIDI.** Hum a single-note melody, stop transcription, then drop **Drag to DAW** onto an instrument track. No virtual MIDI port is needed for this workflow.

Version 1.0.0 supports WASAPI only. ASIO is not supported. CPU use and latency depend on your hardware and settings. High-accuracy Japanese and English captions require a GPU and a separate model download.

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
official UNPM 2.12.0 Windows ZIP, the reviewed model file and the reviewed GPU
worker of U.N. Connect. The SHA-256 of each is checked. `--rehearsal` marks a local trial.

~~~sh
cargo run -p xtask --locked --offline -- make-unpm-package --rehearsal --version 1.0.0 --model dpdfnet2-48k.unmodel --whisper vac-stt-worker-vulkan.exe --manager-zip un-packagemanager-2.12.0-windows-x86_64.zip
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

### 開発版の診断履歴 / Diagnostic history in development builds

`undenoise-service history` は起動中のサービスから約5秒ごとの数値を JSON で取り出す。最大17,280件（約24時間）をメモリ内に保持し、終了で消去する。必要な場合だけ終了前にファイルへリダイレクトする。音声、字幕、機器名、パスは含まない。時刻と稼働状態は含むので共有前に確認する。1.0.0 から利用できる。

Run `undenoise-service history` before quitting to export up to 17,280 samples from the running service. The in-memory history covers about 24 hours at five-second intervals. It includes timestamps and operating state, but excludes audio, text, device identities and paths. Review it before sharing. Available since 1.0.0.

- One-core CPU percent is `100 × Δcpu_ms / Δelapsed_ms` for the service and workers. The desktop and Windows audio engine are separate.
- `peak_hop_us` measures the slowest processor call in the interval. `over_10ms` counts calls longer than one hop, not confirmed dropouts. Input discontinuities, output refills and recovery attempts are session counters. The counters can reset on reconnect.
- `delay` and the two `queued` values are DSP, internal and post-submit endpoint frames at 48 kHz. They exclude downstream cable and receiver latency. `safe_buffer` indicates an expanded target after a refill. The first return attempt follows 30 seconds, with longer waits after repeated refills.

開発試験でサービス起動前に `UNDENOISE_CAPTURE_RESERVE_MS=80` を指定すると、マイクや仮想ケーブルの入力で読み出しが遅れた場合に備え、80 ms 分の受信容量を要求する。入力周期や再生側の設定は変えない。機器が要求を拒否する場合は変数を解除し、サービスを再起動すると通常の37 msに戻る。

開発試験用の出力周期はサービス起動前に環境変数 `UNDENOISE_RENDER_PERIOD` でフレーム数または `auto` を指定する。`auto` は接続時に機器が許す5 ms以上で最短の周期を選ぶ。既定周期を短縮できない場合や要求が通らない場合は通常の共有モードを使う。実行中に周期を切り替える機能はない。未設定時は従来の共有モード。共有周期の変更は同じ機器を使う他のアプリにも影響しうるため、配信中の変更は避ける。

For isolated tests, set `UNDENOISE_CAPTURE_RESERVE_MS=80` before starting the service to request 80 ms of microphone or virtual cable capture capacity for delayed reads. This leaves the engine period, loopback and render settings unchanged. If the device rejects the request, unset it and restart to restore the usual 37 ms request.

For isolated tests, set `UNDENOISE_RENDER_PERIOD` before starting the service to request a shared render period in frames (1–480, e.g. 240 for 5 ms). Alternatively, `auto` selects the shortest supported period of at least 5 ms (up to 480 frames) at connection time, only if shorter than the default. It does not switch periods midstream. This may affect other clients on that endpoint. Only a matching 48 kHz stereo float mix is eligible. A rejected request falls back to ordinary shared mode. Check `period_frames` (zero for ordinary mode) and `period_error` (unsigned HRESULT). Remove the variable and restart to revert.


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
