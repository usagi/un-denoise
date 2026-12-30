# U.N. DeNoise manual

[日本語](manual.ja.md)

U.N. DeNoise removes keyboard, fan and other noise from your microphone and passes your voice to call and streaming apps. Noise removal runs locally on your CPU without uploading audio. The JP Exact and English caption modes use the GPU.

## Start in 3 steps

1. Select **Set up microphone** and choose your physical mic. If you need a virtual cable, choose **Install VB-CABLE**.
2. Choose **Use cable** to select **CABLE Input**, then **Start with these**. For another device, choose **All outputs**.
3. Select **CABLE Output** as the mic in Discord, OBS or VRChat. For system defaults, see **Settings → Windows and app setup → Windows**.

Do not choose speakers as the output. Your own voice would echo loudly.

## The window

![Sending audio](images/manual-home-en.png)

<details>
<summary>Sending audio to Discord or OBS for the first time</summary>

Choose your physical microphone first. Matching device names have bracketed tags. If unsure, unplug one unused device, select **Rescan devices** and check which tag remains. Reconnect it and rescan again.

**Call setup** offers VB-CABLE (Donationware) from [VB-Audio](https://vb-audio.com/Cable/). Choosing install downloads and verifies the official package and requests administrator approval. See the [vendor’s terms and donation options](https://vb-audio.com/Services/licensing.htm). Default speakers or microphones may change. Save your work, restart Windows yourself and open DeNoise again.

Previous default names and IDs are saved locally. To restore a changed device, right-click it in Playback or Recording and set the corresponding default or communications role. After checking following restart, choose **Clear record and continue**. If one end is missing, check for disabled or renamed devices.

![VB-CABLE setup](images/manual-cable-en.png)

Choose **CABLE Input** as the DeNoise output. Select **CABLE Output** as the input in Discord's Voice & Video settings or as the Audio Input Capture device in OBS. Alternatively, for apps using defaults, set CABLE Output as both default and communications microphone in Windows Recording. Keep your usual speakers. Before going live, speak and watch the receiving meter, then mute DeNoise and check that it stops. If it keeps moving, check for a second capture of your raw microphone.

</details>

- **Heading**: **Sending voice** means audio is going to the displayed output. Check the input meter in Discord or OBS to confirm reception.
- **Round window**: the blue line is the voice that was kept, the red dots are the sound that was removed. If the line does not move, no sound comes from the microphone.
- **Denoise on / Denoise off** changes noise removal only. A star or filled circle marks the selected option. Voice shaping and VST3 settings stay in effect.
- **Mute** stops sending without disconnecting devices. Mute stays on until you press **Send my voice**, even after reconnecting or reopening the app.
- **■ Stop** stops processing. **Start** resumes processing and preserves mute.
- Press the **quality name** at bottom right and choose Rich, Mid, Simple or off. The window and controls change appearance. Off hides the live trace. Audio and control positions stay the same. Hiding the window stops drawing and fetching waveforms. Reopening it restores your chosen view.
- **×** hides the window. **Sending continues.** Click the tray icon to reopen it. Use **Stop** to stop audio processing. To close the app completely, right-click the tray icon and choose **Quit**.
- **Settings → Change microphone and output**: Your current route stays active while you choose. Use **Mute** at the top first if needed. Choose the microphone and output, then press **Switch devices**. Use **Back** or Esc to go back one step at a time and cancel. Mute stays on.

(The pictures were taken with a made-up voice and made-up devices. The load figures differ from real use.)

## Questions

### Q1. Others cannot hear me
If the heading says **Sending voice**, check that the call app uses `CABLE Output` as its microphone. If it says **No sound from the microphone**, check the mute switch of the microphone and **Settings → Privacy & security → Microphone** in Windows.

### Q2. My voice breaks up, or the PC is slow
Use the quality button to simplify the round window or turn it off. Nothing is drawn while the window is closed. If you added VST3 effects, switch them off one at a time.

### Q3. Does it remove the voices of family members or the TV?
No. Every human voice is kept, whoever it belongs to.

<details>
<summary>Details (constellation, VST3, language, automatic start, updates, files)</summary>

### Requirements
- Windows 10 or 11, 64-bit
- A microphone and a virtual cable. Windows converts microphones that do not run at 48 kHz.

### The constellation
**Features** opens the constellation. Follow the voice from the microphone to the output. Select a feature name for details. Use its switch to turn it on or off. **Set** opens setup when a feature needs a device, effect or other component.

![The constellation](images/manual-stars-en.png)

- **Remove noise**: while it is off, its calculation rests too. The delay stays the same, so you can switch it while talking.
- **Speak as another**: hears your words and says them in a voice of VOICEVOX or a similar program. While it is on, your own voice is not sent.
- **Shape voice** adjusts pitch, resonance, tone and dynamics.
- **Connect VST3**: adds up to 8 of your own VST3 effects. Instruments cannot be used.
- **Compare audio**: remembers the last 30 seconds, so you can compare what others heard with your microphone, on your own headphones. It does not change the voice that is sent.
- **Show captions**: writes down the voice you send, for streaming software and other programs. It does not change your voice. It understands Japanese or English.
- **Hum into MIDI**: turns what you sing into notes for music software or for a file. It does not change your voice.
- **U.N. Avatar link**: your avatar in U.N. Avatar moves its mouth as you talk. It does not change your voice.
- **Clean the other side**: removes the noise of the others in a call and plays them on your headphones. It is apart from the line, because it does not touch your own voice.

The bottom meters show audio and display CPU use and processing latency. Device and output buffering delays are excluded. Open Features to see an estimate including output buffering.

### Shape voice

![Independent tone controls](images/manual-tone-en.png)

1. In Quick, change pitch and resonance together. A linked slider appears when both values match. Reset both leaves EQ and dynamics intact.
2. In Tone, leave resonance at zero to change pitch alone. Leave pitch at zero to adjust resonance alone. Adjust warmth and clarity separately.
3. In Dynamics, soften sibilance and tame loud phrases. The top switch bypasses processing and keeps your settings. Compare before going live. Changes affect the outgoing voice immediately.

Pitch and resonance each span ±3 semitones. Resonance correction is approximate and depends on the voice. Pitch shifting adds roughly 10–40 ms depending on the signal. Different pitch and resonance values add another 10 ms. EQ and dynamics alone add no buffering. Levelling does not boost quiet sounds. Excess gain can cause audible clipping at the sample ceiling. Downstream VST3 effects can still change the level.

### Compare audio
1. Select **Enable 30-second history** and speak while sending. Playback does not start automatically.
2. Check **Play on**, choose headphones with **Change**, then select **Play comparison**.
3. Seek on the waveform. Switch between **A Processed** and **B Original** without moving the playhead. Select **Compare latest** to use newer audio.

![Compare audio](images/manual-replay-en.png)

Use headphones. With speakers, your microphone picks up the replay and others hear it too. The replay plays only on the device shown at **Play on**, never on the one your voice goes to.

It remembers only while this star is on and your voice is live. It does not remember while you are muted. The sound stays in the memory of this PC and is never written to a file. It is gone once you switch the star off or quit.

### Show captions
1. Choose who listens and press **Get the parts**. The download is needed once. Captions start afterwards.

   |Choice|Speech|Runs on|Load while you talk|Download|
   |---|---|---|---|---|
   |**JP Light**|Japanese|CPU|about 35% of one core, 330 MB of memory|about 65 MB|
   |**JP Exact**|Japanese|graphics chip|the graphics chip and about 25% of one core, 1 GB of video memory|about 490 MB|
   |**English**|English|graphics chip|same as JP Exact|shared with JP Exact|

   Choose **JP Light** if your game slows down, or if your graphics chip cannot be used.
2. Below the star dial, choose **OBS / API ›** → **OBS** → **Copy URL**. In OBS, select **Sources** → **+** → **Browser**, create a new source, leave Local file off and paste the URL.
3. Match the width and height to your canvas and place the source above the game. Speak and check the bottom of the preview. If blank, enable captions and refresh the browser source.

The background is transparent. Add `#text { color: #fff1a4 !important; }` to Custom CSS in OBS for pale yellow text.

**Other apps** can copy the URL from **HTTP / JSON** (GET a snapshot) or **WebSocket** (receive updates). Replace the displayed text on each update. `now` is a partial sentence that can change. `lines` holds up to four final sentences, newest last. The final sentence count `count` can reset on restart, so read the current state again on reconnect.

**UNLink subscribers** can connect locally to `undenoise-captions` on topic `captions/v1` while captions are on. Speech synthesis alone does not publish. Each live event is UTF-8 JSON.

- `{"v":1,"kind":"partial","text":"hello"}` replaces the provisional text.
- `final` commits one sentence. Repeated sentences are distinct events.
- `clear` blanks the display on withdrawal or after five seconds without an update, independent of the OBS display duration.
- Clear on disconnect too. Reconnecting does not replay old sentences. Use HTTP for a snapshot.


![Show captions](images/manual-caption-en.png)

- To change the size of the text and the seconds it stays after you stop talking, add for example `?size=64&stay=8` to the address.
- All of this happens on this PC. Your words are never written to a file, and are gone once you switch the star off or quit.
- While captions are on, other programs on this PC can read your words too. Other PCs cannot.
- Vosk comes from github.com and alphacephei.com, the Whisper model from huggingface.co. If U.N. Connect already has the same model on this PC, that one is used.
- It often gets names and gaming terms wrong.

Other programs can read JSON at `http://127.0.0.1:28650/v1/captions`, or get every change from `ws://127.0.0.1:28650/v1/live`. `now` holds the words being spoken, `lines` up to four finished sentences and `count` the number of finished sentences.

### Speak as another
Setup leaves the current route active. **Mute** first if you do not want to send your own voice during setup.

1. Press **Choose** or the switch at the top right. Pick a voice that supports your language and press **Continue**. You can select a voice while the search is still running. For VOICEVOX, COEIROINK or AivisSpeech, open the app and press **Rescan**.
2. Check **Recognition**. Recognition turns speech into text for the selected voice. JP Light uses Vosk. Press **Set up recognition** if prompted. Settings and files are shared with captions. You can cancel the download. If setup fails, check connectivity and disk space, then press **Retry**.
3. Press **Speak in this voice** or use the switch. Installing recognition alone does not start speech. If muted, verify the switch before unmuting. **Use my own voice** restores your previous audio path.

**Auto** uses the selected Windows voice’s language. Japanese uses JP Light (CPU) or keeps JP Exact if selected. English uses Whisper (GPU). If the language is unknown, recognition stays unchanged. This does not translate or detect the language you speak.

- Choosing a recognition mode here or in captions locks it manually. Existing settings from older versions start in manual mode.
- Changing a live voice immediately changes the voice you send. Auto keeps the current recognition mode until both captions and speech stop. Stop both before switching back to **Auto**. Mute first if live, as turning off the other voice restores your own voice.
- Recognition stays fixed during downloads. Check the mode afterwards and press **Auto** again if needed.

Select **Hear it**, choose headphones outside your stream and press play. The live output is excluded. When stopped, check that streaming and recording apps do not capture that output before selecting **Preview once on this shared output**. This does not change the comparison device.

![Speak as another](images/manual-speak-en.png)

|Program|Before you start|Heard after you stop talking|
|---|---|---|
|VOICEVOX, COEIROINK, AivisSpeech|open that program|about 1 second|
|VOICEPEAK|it only has to be installed|about 7 seconds|
|Voices of Windows|nothing|about 1 second|

- **If the voice stops, your own voice never comes back by itself.** Nothing is sent, and the window says **Nothing is sent**. Press **Use my own voice** to return.
- If you closed the program with the voice, open it again and it goes on by itself.
- Mute drops the sentence being said and all that wait.
- Sounds that are not words, such as laughter or singing, are not sent. Words that were misheard are sent as they were heard.
- Words and voices are made on this PC only. For VOICEPEAK alone, a sound file exists for a moment and is deleted once it is read.
- Each voice has its own terms of use. Before you stream with one, check for example whether you must show its name.
- BouyomiChan cannot be used, because it does not hand its sound to other programs.

### Hum into MIDI
1. While sending voice, press **Start humming** and sing one note at a time. The dial shows the detected output pitch. Middle C is C4 (MIDI 60). DAWs may label octaves differently.
2. Finish the last note and switch off. Drag **Drag to DAW** onto an instrument track at the desired bar. This transfers all completed notes without a virtual MIDI port.
3. If the DAW does not accept drops, choose **Save to a file** and open the .mid file in your DAW. In Fender Studio Pro 8, choose No when asked to load General MIDI sounds for notes alone. Assign an instrument for playback.

![Hum into MIDI](images/manual-tune-en.png)

- With **Major** or **Minor** and a key, notes outside that key move to the nearest one inside it.
- **Microsoft GS Wavetable Synth** plays a piano on this PC. Use headphones.
- For live input, go to **Change** → **loopMIDI website** and check [compatibility and terms](https://www.tobias-erichsen.de/software/loopmidi.html) before installing. Keep loopMIDI running and create a port with +. **Rescan**, select that port and use it as the receive port for a keyboard in your DAW. Select the keyboard as the instrument track input, arm the track and record. Avoid routing MIDI back to the same port.
- In **Fender Studio Pro 8**, drop MIDI onto an empty area of the arrangement to create a track. For live recording, use **Options → External Devices → Add → New Keyboard**, set Receive From to the virtual port and leave Send To unset. Assign an instrument to hear the recorded notes.
- It hears one note at a time, and best in a quiet room close to the microphone. Talking and other sounds make notes too, so switch it off when you do not sing.
- Muting pauses transcription. Restarting or quitting clears the notes. Dragging creates a temporary MIDI file removed on normal exit. Save the song in your DAW.

### U.N. Avatar link
1. In U.N. Avatar, enable motion input for the avatar. Set a unique **Name of the motion** (e.g. `studio/main`), save and bring the avatar on stage.
2. In **U.N. Avatar link**, leave the switch off and choose **Change** → **Key · owner**. Enter the same name without a version suffix and press **Save**.
3. Press **Pass the mouth on**. Check the mouth while speaking and again while muted. Turn the link off before changing the destination.

![U.N. Avatar link](images/manual-avatar-en.png)

<details>
<summary>Which destination should I use? Why is the mouth still?</summary>

- **Shared · owner** is the original default. All subscribers to `un-motion/frame` receive the shapes. **Key · owner** also reaches every window using that name. A key is not an access control.
- **Key · companion** requires a single dedicated subscription. Its name doubles as the companion ID. Do not enter a model or file name.
- **Local route · owner** uses a configured UNLink microphone route. Match the route name and endpoint in both apps. A missing or companion route stops mouth output without switching to shared delivery.
- Use versions that support UNMF 2 and UNLink on the same PC. Subscriber detection cannot confirm visual motion. Check the motion name, camera override and vowel or jaw shapes on the model.
- Only mouth shapes and control information are sent, never audio. The mouth follows outgoing speech, including a replacement voice. Similar vowels and noise can affect the estimate.

</details>

### Clean the other side
1. At **Received on**, choose an output that you do not normally use. That device still plays the original sound, so an output with nothing connected or a virtual cable works best.
2. At **Play on**, choose your headphones and press **Start with these**.
3. In the settings of your call app, choose the **Received on** device as the output or speaker. Once someone talks, the window says **Sound is arriving from the app** and the small moon at the lower right of the round window lights up.

![Clean the other side](images/manual-guest-en.png)

- With the star off, you still hear the others, with their noise.
- **If you quit U.N. DeNoise, you can no longer hear the others.** When you are done, press **Stop using this** and set the output of your call app back.
- Only voices are kept, so music that the others play disappears too. The sound becomes mono and arrives about 0.1 s later.
- The device that your own voice goes to cannot be used at either end.

Each VST3 effect runs as a program of its own. If an unguarded effect crashes, your voice goes on without it and the effect is started once more. If it stops again, the window tells you. It also tells you when your voice goes in and no sound comes out.

### Change your voice with a VST3 (such as Beatrice)
A VST3 effect that turns your voice into another one works too. Get one yourself. None comes with U.N. DeNoise.

1. In **Connect VST3**, press **Add VST3** and choose the `.vst3` file from its maker.
2. Switch on **Send nothing if it stops**. While the effect starts, is too slow or has stopped, silence is sent instead of your own voice.
3. Press **Open its window** and choose a voice model. There is no sound until you do.

- **Before turning off protection**: While the route is active, disabling a guarded effect, removing it, disabling the entire chain or turning off its guard mutes the microphone first. Restoring the effect leaves it muted. Check the output, voice model and guard before pressing **Send my voice**. If you change settings while stopped, check them before starting.
- It changes the voice after the noise is removed. Beatrice 2.0.0-rc.3 added about 0.04 s of delay when measured. The number in the window does not include it.
- Every voice model has its own terms. Even a voice that comes with an effect may not be allowed where you earn money, such as in a stream. Check before you use it.

### Language
The window follows the language of Windows. To change it, right-click the icon in the corner of the taskbar and choose **言語 / Language**. The change takes effect at once.

### Automatic start
Use **Settings → Launch at sign-in** or right-click the tray icon and choose **Start at sign-in**. Choose it again to turn it off. If your voice was getting through when you last quit, it starts with the same devices and mute state. No window opens then, only the icon appears. Press the icon to open the window.

### Unplugged devices
U.N. DeNoise waits for the same device and continues when it returns. It never switches to another microphone by itself.

### The warning when you first open it
If you downloaded the ZIP with a browser, Windows may say **Windows protected your PC** the first time, because this app is not digitally signed. If the file came from the [official release page](https://github.com/usagi/un-denoise/releases), press **More info**, then **Run anyway**.

### Small screens
If the screen is too small for the window, the whole window is shown slightly smaller.

### Moving to 1.0.0 and checking dropouts
End your stream and quit the old version from the tray before updating. Avoid sending two copies to the same cable. After updating, mute first, check the devices and VST3 protection, then test at the receiving app before going live. Back up your settings before rolling back.

Windows audio uses WASAPI. No ASIO adapter is included. If audio breaks up, test with only noise removal enabled and listen at the receiving end. While the service is running, open PowerShell in its folder and run `./undenoise-service.exe history > history.json` to save about one sample every five seconds for up to 24 hours. History is cleared on exit. It excludes audio and captions but includes timestamps and operating state. Review before sharing.

### Updates
1. Right-click the icon and choose **Check for updates**. UNPackageManager opens.
2. If there is an update, press the golden button. U.N. DeNoise closes and opens again as the new version. Your voice is cut off meanwhile.

If you open UNPackageManager yourself to update, press **Close and update**. If your version has no such button, first choose **Quit** on the icon. The × only closes the window, so the update would not go on.

If you see **An update was interrupted**, open UNPackageManager to recover.

### Files
`%LOCALAPPDATA%\USAGI.NETWORK\UNDeNoise\` holds the chosen devices, the mute state, the chosen voice, the settings of VST3 effects, the device for listening back, the devices for the other side, the MIDI output and key, and the parts for captions (`captions`). Your voice and words are not stored. Settings that cannot be read are kept as a `.bad` file, and the app starts afresh. If settings were reset, configure devices and voice protection again before starting. If settings cannot be saved, check folder permissions. Older settings may return after restart.

### Removing it
Turn off **Start at sign-in**, choose **Quit**, then delete the folder. To remove the settings too, delete the folder above.

### Rights
The MIT License covers our code, themes and control icons. Official logos and app icons have separate terms. You may redistribute official packages unchanged and identify the product accurately in reviews. Use your own name and icons when distributing a fork or independent build. Existing permissions remain valid. See “Official branding” in the bundled `THIRD_PARTY_NOTICES.md`.

It removes noise with the trained model of [DPDFNet](https://github.com/ceva-ip/DPDFNet) by Ceva (Apache License 2.0), converted to another file format. See `THIRD_PARTY_NOTICES.md`. Captions use [Vosk](https://alphacephei.com/vosk/) (Apache License 2.0) or the [Whisper](https://github.com/openai/whisper) model of OpenAI (MIT License). They are not included, but downloaded when you ask for them. The programs and voices for speaking as another are not included. VST is a registered trademark of Steinberg Media Technologies GmbH.

</details>
