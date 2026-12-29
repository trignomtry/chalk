# Call Chalk voice: Whisper and Kokoro

Call Chalk (the phone button in the Mac app) hears you with **Whisper** and answers in a
**Kokoro** voice. Both run inside the Mac app, on the Mac: no audio leaves the machine for
speech recognition or synthesis. Only the transcribed text goes to Chalk's server, as an
ordinary chat turn with `voice: true`, exactly as before.

| Direction | Model | Rust library | Runs on |
|---|---|---|---|
| Speech to text | Whisper `base.en` (whisper.cpp GGML) | [`whisper-rs`](https://crates.io/crates/whisper-rs) 0.16, `metal` feature | Apple GPU (Metal) |
| Text to speech | Kokoro-82M v1.0, fp16 ONNX, voice `af_heart` | [`loqui-kokoro`](https://crates.io/crates/loqui-kokoro) 0.4 on [`ort`](https://crates.io/crates/ort) (ONNX Runtime) | CPU |
| Text to phonemes | misaki's English G2P, no eSpeak | [`loqui-g2p`](https://crates.io/crates/loqui-g2p) 0.4 | CPU |
| Microphone | default input device | [`cpal`](https://crates.io/crates/cpal) 0.18 | |

## Models and download size

Nothing is bundled with the app or kept in git. The first call downloads the models into
`~/Library/Caches/app.chalk.mac/voice-models/`, showing “Downloading voice · N%” where the
call clock goes. Every file is pinned to a commit of its Hugging Face repository and checked
against its SHA-256 before it is used. A file that doesn't match is deleted, and the call
falls back to the WebView voice.

| File | Size | Source (pinned revision) |
|---|---|---|
| `whisper/ggml-base.en.bin` | 148.0 MB | `ggerganov/whisper.cpp` @ `5359861c` |
| `kokoro/model_fp16.onnx` | 163.2 MB | `onnx-community/Kokoro-82M-v1.0-ONNX` @ `1939ad2a` |
| `kokoro/voices/af_heart.bin` | 0.5 MB | same |
| **Total** | **≈ 312 MB** (297 MiB) | |

Why fp16: on an M1 Pro it speaks as fast as the fp32 export (325 MB), at half the download.
The int8 export (92 MB) is about 2.7× slower on the CPU, and ONNX Runtime's CoreML
provider was no faster and added ~5 s to loading.

URLs, sizes and checksums live in `app/src-tauri/src/voice/models.rs`. To change a model,
change its pin there. Deleting the folder makes the next call download it again.

Building the app downloads a prebuilt static ONNX Runtime (MIT, via `ort`) and compiles
whisper.cpp, which needs `cmake` (`brew install cmake`).

## How a call flows

1. **Start.** `voice_prepare` asks macOS for microphone access the first time (AVFoundation)
   so the system prompt appears right away, then downloads any missing file and loads both
   models, about 2.5 s on an M1 Pro. The very first load after a download is slower (18 s in
   testing), while whisper.cpp's Metal backend warms up for the first time. Kokoro speaks a warm-up word while loading. The
   models stay loaded for 10 minutes after a call, so calling back is instant.
2. **Listen.** `voice_listen { on: true }` opens the microphone. Audio is downmixed,
   resampled to 16 kHz and split into utterances by an energy endpointer that tracks room
   noise. An utterance starts after 90 ms of speech and ends after about 0.8 s of quiet.
   While you talk, Whisper re-reads the utterance about once a second for the caption
   (`voice-heard { final: false }`). When you stop, the whole utterance is transcribed once
   more and sent as final, which sends the turn. Whisper takes ~0.2 s per utterance.
3. **Speak.** Each sentence of Chalk's streamed reply goes to `voice_speak`, which returns
   a 24 kHz WAV. `tauri.js` plays it through Web Audio. Kokoro takes ~0.3 s per second of
   speech, so a short first sentence starts in about half a second. The next sentence is
   synthesized while the current one plays. The speaker button lowers the volume, as before.
4. **No echo.** The microphone is muted to the endpointer while Chalk is thinking or
   speaking, so it never hears itself.
5. **Hang up.** `voice_hang_up` closes the microphone.

Whisper's habit of inventing text on near-silence (`[BLANK_AUDIO]`, “Thanks for
watching!”) is filtered out, as are segments it marks as probably not speech.

## Where it runs

Apple-silicon Macs only. ONNX Runtime has no prebuilt library for Intel Macs, and
whisper.cpp's Metal backend targets Apple GPUs. On Intel Macs and iPhone,
`voice_available` returns false and calls keep using the WebView's `SpeechRecognition` and
`speechSynthesis`, unchanged. A Mac falls back the same way, for that call, if the download
or loading fails. If the microphone is unavailable or permission is denied, the call
switches to type-to-talk, as before, and Chalk still answers in the Kokoro voice.

The microphone permission is tied to the app's code signature. `build-mac.sh` signs with
the first valid `Apple Development` identity it finds (override with
`CHALK_CODESIGN_IDENTITY`) plus `entitlements.plist`; an ad-hoc fallback still works for a
single build, but macOS forgets the grant whenever a new ad-hoc build changes the code hash.

## Testing

```bash
cd app/src-tauri
cargo test --lib voice::                     # endpointer, resampler, filters, pins, WAV
cargo test --lib voice:: -- --ignored        # real models: Kokoro speaks, Whisper hears it back
```

The ignored test downloads the models (~312 MB): set `CHALK_VOICE_TEST_DIR` to reuse a folder.
