# Architecture

The desktop window controls an audio service. External VST3 effects each run in their own process. Optional helpers handle speech recognition, voice synthesis and avatar motion. Sound is mono at 48 kHz and moves in hops of 480 samples, 10 ms. Nothing is downloaded, except the speech recogniser when the user asks for it.

## Distribution plan

The original code is MIT licensed. The repository includes no model, training data, SDK or plug-in binary. Keep model packages separately identifiable. Preserve each upstream license and all applicable notices, document changed files and review generated graph code individually. Before shipping a binary, inventory dependencies for its actual target and features, including native libraries and packaging. Model files and test corpora need independent redistribution review.

## DPDFNet2 product engine

`crates/dpdf` runs DPDFNet2 for 48 kHz without ONNX or any external runtime. `Engine::step` takes and returns 480 samples, 2,400 samples behind the input, and allocates nothing after `open`. It accepts one model file, checked by SHA-256 before it is read. `convert_model`, an example of this crate, writes that file from the pinned original. Keep the upstream Apache-2.0 license and a statement that the file was converted beside it.

The kernels in `math.rs` are one source, compiled for plain x86-64, AVX2 with FMA, and AVX-512. The engine picks the best set the CPU reports; `Engine::limit` selects a lower one for comparison. Fused arithmetic and the approximated gates change the last bits, so results are close to the reference, not identical. `levels`, another example, prints the time per hop for each set and the largest difference from the plain one.

The ten 256-input, 768-output matrices, most of the weights, are kept as 16-bit floats so that less memory is read every 10 ms. On open speech with noise this moves the output by at most one step of 16-bit audio, 84 dB below the signal. Everything else stays 32-bit. Cut-out values are views, not copies, and intermediate values share buffers once they are no longer needed.

Numbers too small for the normal format count as zero while the network runs, so silence costs no more than speech. The audio service and the command line tool both use this engine. The service continues inference through 500 consecutive all-zero hops (5 seconds). It then outputs silence and freezes model state until the first nonzero hop. Background noise prevents this optimization. The file tool continues inference.

A mute request latches a pending discard even if unmute arrives before the next callback. The audio thread overwrites the pending output and dry delay samples with zeros without changing queue length. This does not retract samples submitted to Windows or reset the internal history of external effects.

## Audio service

`undenoise-service` is the only owner of the route, sound choice, mute and
phase. Clients send a request and draw the status in the reply. Closing or
crashing a client does not affect audio.

The sound passes through one stage, an `undenoise_host::Effect`. Stages are
opened and used on the audio thread and always get whole 10 ms hops, however
the devices divide the sound. The model runs inside the service.

## Brightness

`undenoise-bright` runs after denoising and speech replacement, before VST3.
The service publishes eight signed control bytes as one atomic snapshot per hop.
The legacy bright command selects linked upward shift and clears custom settings.
The shape command takes on/off, pitch and resonance in tenths of a semitone,
warmth and clarity in dB, de-essing and downward compression percentages,
trim in dB and a sample ceiling in dBFS (zero disables clipping).
Bypass preserves the stored settings.

A variable-speed reader repeats or skips matched periods using a 6 ms blend.
If pitch and resonance differ, a 960-sample sine-window overlap-add stage
moves the smoothed spectral envelope by the difference, with bounded gain.
It adds 480 samples. Pitch delay varies with the signal. The remaining
filters, dynamics and sample clipper need no additional buffering.
FFT plans and work buffers are prepared before processing starts.

## Service phases

|Phase|Meaning|Leaves when|
|---|---|---|
|unset|no route chosen|a route is started|
|stopped|the user stopped, or nothing was resumed|start|
|starting|opening devices or refilling the output|audio plays, or a failure|
|running|audio reaches the output device|stop, switch or a failure|
|waiting|the chosen device is missing, lost or stalled|it returns, or stop|
|stopping|closing devices on request|they are closed|
|failed|processing or an unsupported device|start|

Mute, sound and route are kept across phases and restarts. `delivering` is
true only while running and not muted. Waiting looks for the saved device
IDs once a second and never uses another device. A device that is present
but fails is retried after 1, 2, 4 and up to 30 seconds. Processing errors
are not retried.

Requests and replies are single JSON lines on a named pipe, each request
with `"v":1`. The pipe accepts the current Windows user and the system
account, rejects remote clients and allows one service per user. Peaks are
reset by each status request, so only one client should draw meters.

Settings are replaced in one step. An unreadable or newer file is renamed
to `.bad` and reported in `settings_error`. A write failure is reported
there too and does not stop audio. Failures do not change the saved start
choice. Only start and stop requests do.

## External plug-ins

`crates/rack` runs up to eight external VST3 effects after the noise removal, each in an `undenoise-plugin` process of its own. The service and that process share one page of memory and two events. Every 10 ms the service hands over a hop and waits at most 3 ms for the result. The process works off up to eight hops in order, so a slow moment does not disturb its own history.

|What the plug-in does|What is heard|
|---|---|
|is late|this hop unchanged, delayed as the plug-in delays|
|crashes, or answers nothing for two seconds|the original until a new process is ready; a second fault within five minutes takes it out of the chain|
|refuses to start, or reports an error|the original; the status holds the reason|
|returns invalid numbers|this hop unchanged|

Changing the chain while a guard is enabled can put an effect downstream of the guard with old, unprotected samples still in its delay line. On a new chain or layout change, the rack suppresses output for the sum of the reported latencies from the first guard onward and resets its transition ramp. This can cause a short gap. It cannot account for undisclosed internal buffering or an effect returning dry audio as valid output.

With `GuardPlugin`, silence takes the place of the original in every row and while the process starts, to keep the host from falling back to unprocessed voice. The guard is a flag that the audio thread reads at each hop, so it changes without a restart. A retry keeps the place in the chain, and so does a plug-in whose process cannot be started. `delivering` is false while a guarded plug-in holds the voice back for longer than single late hops. Switching a plug-in off or removing it is the user's decision and lets the original through. `swallowed` is set after two seconds in which a voice went in and nothing came out, and cleared by the first sound; it changes nothing in the sound.

A ramp of 5 ms hides every switch. The audio thread never waits for a lock, starts a process or frees memory for this; a thread per plug-in does. A job object ends all of them with the service.

The process prefers a mono layout and falls back to stereo with the same sound on both sides, returning the mean. Only the main input and output are used. A class that declares itself an instrument and not an effect is refused, because some instruments take sound but answer a voice with silence. Edits in the plug-in's window reach the sound through a queue. Settings are written one second after the last change and at the end, as `plugins/NUMBER.unplug` beside the service settings.

A plug-in runs with the rights of the user. The service starts only files that were added by a request. To leave instruments out of its list, the window loads each file in the usual VST3 folders once in an `undenoise-plugin --kind` process on a desktop that nobody sees. That process asks the factory for its classes, creates none, gets no sound and ends within 15 seconds. A file that gives no answer stays in the list. Answers are kept beside the window settings until the size or time of the file changes. `InitDll` and `ExitDll` are optional. `RestorePlugin` undoes the last removal until the service ends. A delay that a plug-in changes while running is not followed until it is started again.

## Captions

`undenoise-caption` turns the sent voice into text. The service starts it when captions are switched on, writes the sent sound and the microphone to its input, and reads one JSON line for each change from its output. It ends when its input closes, so it never outlives the service. It runs below normal priority, and the audio thread only writes to memory that it already owns. If the process stops, the voice goes on and the window offers to start it again. Muted sound never reaches it.

The user chooses who listens, with the request `CaptionBy`:

|Engine|What it is|Wrong letters, noise at 15 dB and 5 dB|One CPU core, while talking|
|---|---|---|---|
|`light`|Vosk with its small Japanese model, on the CPU|8.9%, 14.8%|35 to 40%|
|`exact`, `exact_english`|Whisper small on the graphics chip through Vulkan, for Japanese or English|5.3%, 7.3%|about 25%|

The errors were counted on 24 synthetic Japanese sentences, complete ones for Whisper. English was only tried on a few clean sentences.

Whisper runs in `vac-stt-worker-vulkan.exe`, the worker of U.N. Connect, as a child of `undenoise-caption`. It hears whole sentences. For the words so far, the same sentence is heard again at most every 0.7 seconds, and less often on a slower chip, so that at least four fifths of the time stay free for a game. Speech without a pause is cut at its quietest place after 12 to 20 seconds. The model takes about 1 GB of video memory. Without a usable graphics chip the user is told so before anything is downloaded.

No model and no part of Vosk is in this repository or in the release. `undenoise-caption fetch` downloads them over HTTPS and keeps only the files whose SHA-256 is in `src/parts.rs`. The GUI uses `PrepareSpeech` to install recognition without activating speech or captions. Voice output changes only after the user explicitly enables speech. The existing `FetchCaption` request still starts the requested feature on successful completion. A concurrent setup request cannot replace the pending action. If U.N. Connect already has the same Whisper model on this PC, that file is linked instead.

Both hear the cleaned voice with 20% of the microphone added. On synthetic Japanese voices this gave Vosk fewer wrong letters than the cleaned voice alone: 8.9% against 11.5% with noise at 15 dB, 14.8% against 19.6% at 5 dB. It rests during silence.

Programs on the same PC can read the words at `http://127.0.0.1:28650`:

|Path|Answer|
|---|---|
|`/`|a page with a clear background for streaming software; `?size=48` pixels, `?stay=5` seconds after the last word|
|`/v1/captions`|JSON: `v` is 1, `count` the finished sentences so far, `lines` the last four of them, `now` the words that may still change|
|`/v1/live`|the same JSON as a WebSocket, sent at every change|

It listens only on 127.0.0.1. Requests that name another host, or that come from a web page of another site, are refused. There is no password: any program that runs on this PC can read the words while captions are on. Nothing is written to a file.

## Another voice

`undenoise-speak` says the words of the user in a voice of VOICEVOX, AivisSpeech, COEIROINK, VOICEPEAK or Windows. The recogniser of the captions listens, one process for both uses. Without captions it is started as `undenoise-caption listen`, which offers the words to nobody else. The service passes each finished sentence on, reads the made sound and hands it to the audio thread, after noise removal and before voice shaping and VST3 effects.

The rule is that the own voice never passes while another one is wanted. The switch in the audio thread depends on the request of the user only, not on the state of any process, and is set before a device is opened. If the recogniser, the program with the voice or `undenoise-speak` fails, silence is sent and the window says so. Only the request `Speak` with `on` false brings the own voice back. Muting and stopping drop every sentence that was not said yet.

Sentences that have to wait are said together, because VOICEPEAK takes 5 to 7 seconds for each start, whatever the length. A program that does not answer is asked again every 3 seconds. Programs with an HTTP interface are asked at 127.0.0.1 only: VOICEVOX at port 50021, COEIROINK at 50032, AivisSpeech at 10101. VOICEPEAK can only write a file, which is deleted as soon as it is read. All sound is brought to 48 kHz and the same loudness.

From the end of speech until the sound is there, 0.65 to 0.75 seconds were measured with a voice of Windows, for both recognisers. Most of that is the pause that ends a sentence. COEIROINK adds 0.1 to 0.4 seconds.

## A hummed tune

`crates/tune` turns the microphone into notes, in the service on a thread of its own that exists only while the star is on. The audio thread writes the microphone to memory for it, and to nothing if it is off. It hears the microphone before noise removal, because the model takes humming for noise and removes nearly all of it.

Every 10 ms the pitch is found where the sound resembles itself most, between 65 and 1000 Hz at 12 kHz. A note begins once the pitch has stood still, about 50 to 80 ms after the voice. A slide, vibrato and singing slightly off pitch do not begin another one. With synthetic singing, 96 to 100 % of the notes were right in quiet and with noise 15 dB below the voice, and 64 to 96 % at 5 dB. The load was 0.02 % of one core.

Notes go to a MIDI output of Windows, found by its name on channel 1, or only stay in memory, at most 5000 of them. `SaveTune` writes them as a Standard MIDI File of format 0 at 120 beats a minute. Dragging requests the same export on the service link. The desktop offers the completed temporary file through a copy-only Windows Shell drag. A cancelled export is discarded. A dropped file stays available until desktop shutdown so a DAW can finish importing it. The dial uses the outgoing MIDI key (60 = C4), including transposition. A note that has begun always ends: on mute, on stop, when the star goes off, and before another output or octave is used. An output that is missing or in use is asked again every 3 seconds. The drivers are never called on the audio thread or under a lock that it or a request needs.

## The mouth for an avatar

`crates/lips` takes the shape of the mouth from the sound that is sent, in the service on a thread of its own that exists only while the star is on. It is the estimate of U.N. Motion: the spectrum against references for the five vowels, every 10 ms, without a neural network. Noise removal comes first, so steady noise does not open the mouth. With synthetic voices, the right vowel led in 55 to 74 % of the open frames, and in 57 to 73 % with noise 5 dB below the voice. Without noise removal, noise alone opened the mouth a third of the time. The load is 0.05 % of one core.

`undenoise-mouth` passes the shape on every 20 ms as a frame of UNMF 2.0.0. A separate process owns the local UNLink session and handles receiver discovery. The service writes 8 bytes for each shape to its input and it answers with one line when an app comes or goes. It ends when its input closes. It meets the other apps in a local session for the same Windows user.

The optional v1 setting `avatar_target` defaults to `{"kind":"shared"}`. While off, use `avatar shared` or `avatar owner|companion|local KEY`, then `avatar on`. The request is `avatar_to` with a tagged target. Dedicated session keys replace the base key before UNMF versioning. A companion subject ID equals its single dedicated base key. A key scopes delivery, not authorization.

The explicit local mode uses un-motion-frame-link 0.1.0 with the owner Voice channel. It resolves the exact key from UNLink routes-v1.json, refuses routes with subject_id, and never falls back to a session. It reports readiness without claiming receipt. A separate test place cannot bind a configured route. On shutdown it requests release of Voice. Receiver-side expiry also matters for abrupt disconnects.

During silence the frames go on with a closed mouth, marked as silent or muted. Without a running voice nothing is sent, so another source can take over. If the process fails, the voice goes on and the window says so. `serve --place NAME` meets the others at another place, for trials.

## Desktop window

The window is a client of the audio service in its own process. It sends
requests and draws only returned states, so a failed window does not stop
audio. One thread talks to the pipe, one owns the notification icon, and
the main thread draws. A second start opens the first window.

While the window is visible, the desktop requests live samples at a target
of 60 Hz when audio is running, unmuted and the trace is enabled. Each reply
also carries status. Otherwise it polls status at 4 Hz, or 1 Hz when hidden.
Hiding the window stops sample requests and releases both cached images.
The service stops copying samples within one second of the last request.
Audio interruptions remain in the diagnostic counters and never override
the selected display quality. The background and dial are cached separately
from controls so a meter update need not redraw the gradients.

The curve is the analytic signal of the sent sound: radius is amplitude
and angle is phase. The dots are the delay-matched input minus the sent
sound. A note lights only for clearly periodic sound from 70 to 400 Hz.
