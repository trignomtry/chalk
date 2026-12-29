//! Speech to text for Call Chalk: the microphone through `cpal`, an energy endpointer, and
//! Whisper (whisper.cpp via `whisper-rs`, on Metal).
//!
//! Three threads per call:
//! - capture owns the `cpal` input stream and hands mono samples on;
//! - process resamples to 16 kHz, finds where speech starts and stops, and queues audio;
//! - transcribe owns the Whisper state and turns queued audio into text.
//!
//! While someone is talking, the words so far are transcribed about once a second as a
//! caption; when they stop for ~0.8 s the whole utterance is transcribed once more and sent
//! as final. Nothing is heard while the call is not listening (Chalk thinking or speaking,
//! or muted): those samples are dropped.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

/// Whisper's input rate.
pub const RATE: usize = 16_000;
/// 30 ms analysis frames.
const FRAME: usize = RATE * 30 / 1000;
/// This many loud frames in a row start an utterance (90 ms).
const START_FRAMES: usize = 3;
/// This much quiet ends one (720 ms), about what the WebView recogniser waited.
const END_FRAMES: usize = 24;
/// Audio kept from before the start was detected, so first syllables are not clipped.
const PREROLL_FRAMES: usize = 10;
/// A caption pass about every 0.9 s of speech.
const PARTIAL_FRAMES: usize = 30;
/// Whisper hears 30 s at a time; close an utterance well before that.
const MAX_FRAMES: usize = 25_000 / 30;
/// An utterance with less voiced audio than this (240 ms) was a cough or a click.
const MIN_VOICED_FRAMES: usize = 8;
/// Quietest RMS that can count as speech, whatever the room noise.
const MIN_SPEECH_RMS: f32 = 0.006;

/// Something the listener has to tell the call.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// Words so far, while the person is still talking.
    Partial(String),
    /// The finished utterance.
    Final(String),
    /// The microphone could not be used.
    Error(String),
}

// ───────────────────────── Whisper ─────────────────────────

pub struct Stt {
    ctx: WhisperContext,
}

impl Stt {
    pub fn load(model: &Path) -> Result<Self, String> {
        whisper_rs::install_logging_hooks();
        let mut params = WhisperContextParameters::default();
        params.use_gpu(true);
        let path = model.to_str().ok_or("the Whisper model path is not UTF-8")?;
        let ctx = WhisperContext::new_with_params(path, params).map_err(|e| format!("could not load Whisper: {e}"))?;
        Ok(Self { ctx })
    }

    fn transcribe(&self, state: &mut whisper_rs::WhisperState, audio: &[f32], final_pass: bool) -> Result<Option<String>, String> {
        let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        p.set_language(Some("en"));
        p.set_n_threads(4);
        p.set_no_context(true);
        p.set_single_segment(true);
        p.set_no_timestamps(true);
        p.set_suppress_blank(true);
        p.set_suppress_nst(true);
        p.set_print_special(false);
        p.set_print_progress(false);
        p.set_print_realtime(false);
        p.set_print_timestamps(false);
        p.set_temperature(0.0);
        if !final_pass {
            // Captions are throwaway: never retry at higher temperatures for them.
            p.set_temperature_inc(0.0);
        }
        // Whisper wants at least a second; pad short clips with silence.
        let mut padded;
        let audio = if audio.len() < RATE + RATE / 10 {
            padded = audio.to_vec();
            padded.resize(RATE + RATE / 10, 0.0);
            &padded[..]
        } else {
            audio
        };
        state.full(p, audio).map_err(|e| format!("Whisper failed: {e}"))?;
        let mut text = String::new();
        let mut all_silent = true;
        for segment in state.as_iter() {
            if segment.no_speech_probability() < 0.6 {
                all_silent = false;
            }
            if let Ok(s) = segment.to_str_lossy() {
                text.push_str(&s);
            }
        }
        if all_silent {
            return Ok(None);
        }
        Ok(clean_transcript(&text))
    }
}

/// Strips what Whisper writes for non-speech (`[BLANK_AUDIO]`, `(music)`, `*laughs*`) and the
/// phrases it invents on near-silence. `None` when nothing spoken is left.
pub fn clean_transcript(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut skip_until: Option<char> = None;
    for ch in raw.chars() {
        if let Some(end) = skip_until {
            if ch == end {
                skip_until = None;
            }
            continue;
        }
        match ch {
            '[' => skip_until = Some(']'),
            '(' => skip_until = Some(')'),
            '*' => skip_until = Some('*'),
            '♪' | '♫' => {}
            _ => out.push(ch),
        }
    }
    let text = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if !text.chars().any(|c| c.is_alphanumeric()) {
        return None;
    }
    let key: String = text.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == ' ').collect();
    const INVENTED: [&str; 6] = [
        "thanks for watching",
        "thank you for watching",
        "please subscribe",
        "subtitles by the amaraorg community",
        "you",
        "bye bye",
    ];
    if INVENTED.contains(&key.trim()) {
        return None;
    }
    Some(text)
}

// ───────────────────────── resampling ─────────────────────────

/// Streaming conversion to 16 kHz: each output sample is the mean of the input span it
/// covers (a box low-pass, enough for speech), linear when upsampling.
pub struct Resampler {
    step: f64,
    pos: f64,
    acc: f32,
    n: u32,
    prev: f32,
}

impl Resampler {
    pub fn new(input_rate: u32) -> Self {
        Self { step: input_rate as f64 / RATE as f64, pos: 0.0, acc: 0.0, n: 0, prev: 0.0 }
    }

    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.step >= 1.0 {
            for &x in input {
                self.acc += x;
                self.n += 1;
                self.pos += 1.0;
                if self.pos >= self.step {
                    self.pos -= self.step;
                    out.push(self.acc / self.n as f32);
                    self.acc = 0.0;
                    self.n = 0;
                }
            }
        } else {
            for &x in input {
                while self.pos < 1.0 {
                    out.push(self.prev + (x - self.prev) * self.pos as f32);
                    self.pos += self.step;
                }
                self.pos -= 1.0;
                self.prev = x;
            }
        }
    }
}

// ───────────────────────── endpointing ─────────────────────────

#[derive(Debug, PartialEq)]
pub enum Segment {
    Partial(Vec<f32>),
    Final(Vec<f32>),
}

/// Finds utterances in 16 kHz audio by loudness against a running estimate of room noise.
pub struct Endpointer {
    frame: Vec<f32>,
    preroll: VecDeque<Vec<f32>>,
    utterance: Vec<f32>,
    talking: bool,
    loud_run: usize,
    quiet_run: usize,
    voiced: usize,
    frames: usize,
    since_partial: usize,
    noise: f32,
}

impl Default for Endpointer {
    fn default() -> Self {
        Self {
            frame: Vec::with_capacity(FRAME),
            preroll: VecDeque::new(),
            utterance: Vec::new(),
            talking: false,
            loud_run: 0,
            quiet_run: 0,
            voiced: 0,
            frames: 0,
            since_partial: 0,
            noise: 0.002,
        }
    }
}

impl Endpointer {
    pub fn push(&mut self, samples: &[f32]) -> Vec<Segment> {
        let mut out = Vec::new();
        for &s in samples {
            self.frame.push(s);
            if self.frame.len() == FRAME {
                let frame = std::mem::replace(&mut self.frame, Vec::with_capacity(FRAME));
                if let Some(seg) = self.frame_done(frame) {
                    out.push(seg);
                }
            }
        }
        out
    }

    fn frame_done(&mut self, frame: Vec<f32>) -> Option<Segment> {
        let rms = (frame.iter().map(|x| x * x).sum::<f32>() / frame.len() as f32).sqrt();
        let start_level = (self.noise * 3.5).max(MIN_SPEECH_RMS);
        let keep_level = (self.noise * 2.0).max(MIN_SPEECH_RMS * 0.6);

        if !self.talking {
            // Track the room: fall quickly to quieter levels, rise slowly to louder ones.
            if rms < self.noise {
                self.noise = self.noise * 0.7 + rms * 0.3;
            } else if rms < start_level {
                self.noise = self.noise * 0.98 + rms * 0.02;
            }
            self.loud_run = if rms >= start_level { self.loud_run + 1 } else { 0 };
            self.preroll.push_back(frame);
            while self.preroll.len() > PREROLL_FRAMES {
                self.preroll.pop_front();
            }
            if self.loud_run >= START_FRAMES {
                self.talking = true;
                self.utterance = self.preroll.drain(..).flatten().collect();
                self.frames = self.utterance.len() / FRAME;
                self.voiced = self.loud_run;
                self.quiet_run = 0;
                self.since_partial = 0;
                self.loud_run = 0;
            }
            return None;
        }

        self.utterance.extend_from_slice(&frame);
        self.frames += 1;
        self.since_partial += 1;
        if rms >= keep_level {
            self.voiced += 1;
            self.quiet_run = 0;
        } else {
            self.quiet_run += 1;
        }
        if self.quiet_run >= END_FRAMES || self.frames >= MAX_FRAMES {
            return self.finish();
        }
        if self.since_partial >= PARTIAL_FRAMES {
            self.since_partial = 0;
            return Some(Segment::Partial(self.utterance.clone()));
        }
        None
    }

    fn finish(&mut self) -> Option<Segment> {
        let voiced = self.voiced;
        let mut audio = std::mem::take(&mut self.utterance);
        // Keep ~300 ms of the trailing quiet, drop the rest.
        let trailing = self.quiet_run.saturating_sub(10) * FRAME;
        audio.truncate(audio.len().saturating_sub(trailing));
        self.talking = false;
        self.quiet_run = 0;
        self.voiced = 0;
        self.frames = 0;
        self.since_partial = 0;
        (voiced >= MIN_VOICED_FRAMES).then_some(Segment::Final(audio))
    }

    /// Forget any utterance in progress.
    pub fn reset(&mut self) {
        let noise = self.noise;
        *self = Self { noise, ..Self::default() };
    }
}

// ───────────────────────── the listener ─────────────────────────

struct Shared {
    stop: AtomicBool,
    listening: AtomicBool,
    /// Bumped whenever listening turns on or off, so audio and text from before are dropped.
    generation: AtomicU64,
}

struct Job {
    audio: Vec<f32>,
    final_pass: bool,
    generation: u64,
}

pub struct Listener {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl Listener {
    /// Opens the default microphone and starts the threads. The listener starts paused.
    pub fn start(stt: Arc<Stt>, emit: impl Fn(Heard) + Send + Sync + 'static) -> Result<Self, String> {
        let emit = Arc::new(emit);
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            listening: AtomicBool::new(false),
            generation: AtomicU64::new(0),
        });
        let (sample_tx, sample_rx) = mpsc::channel::<Vec<f32>>();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, String>>(1);

        let capture = {
            let shared = shared.clone();
            let emit = emit.clone();
            std::thread::Builder::new()
                .name("chalk-voice-capture".into())
                .spawn(move || capture_thread(shared, sample_tx, ready_tx, emit))
                .map_err(|e| e.to_string())?
        };
        let input_rate = match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(rate)) => rate,
            Ok(Err(e)) => {
                let _ = capture.join();
                return Err(e);
            }
            Err(_) => {
                shared.stop.store(true, Ordering::SeqCst);
                return Err("the microphone did not open".into());
            }
        };

        // Finals queue; captions are only sent when the transcriber is free.
        let (job_tx, job_rx) = mpsc::sync_channel::<Job>(4);
        let busy = Arc::new(AtomicBool::new(false));
        let process = {
            let shared = shared.clone();
            let busy = busy.clone();
            std::thread::Builder::new()
                .name("chalk-voice-process".into())
                .spawn(move || process_thread(shared, sample_rx, job_tx, busy, input_rate))
                .map_err(|e| e.to_string())?
        };
        let transcribe = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("chalk-voice-whisper".into())
                .spawn(move || transcribe_thread(shared, stt, job_rx, busy, emit))
                .map_err(|e| e.to_string())?
        };
        Ok(Self { shared, threads: vec![capture, process, transcribe] })
    }

    pub fn set_listening(&self, on: bool) {
        if self.shared.listening.swap(on, Ordering::SeqCst) != on {
            self.shared.generation.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub fn stop(self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        for t in self.threads {
            let _ = t.join();
        }
    }
}

/// CoreAudio's input unit does not reliably show the macOS microphone prompt on its own:
/// without an explicit permission request it just hands the app silence. Ask AVFoundation
/// first and wait until the person has answered the system prompt, then open the capture stream.
#[cfg(target_os = "macos")]
pub(super) fn ensure_microphone_permission() -> Result<(), String> {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use std::sync::mpsc;

    #[link(name = "AVFoundation", kind = "framework")]
    extern "C" {
        static AVMediaTypeAudio: *const AnyObject;
    }

    const DENIED: &str = "Chalk can't hear the microphone. Allow Chalk under System Settings → Privacy & Security → Microphone.";

    let class = AnyClass::get(c"AVCaptureDevice").ok_or("AVFoundation is unavailable")?;
    let media = unsafe { &*AVMediaTypeAudio };
    // AVAuthorizationStatus: 0 notDetermined, 1 restricted, 2 denied, 3 authorized.
    let status: isize = unsafe { msg_send![class, authorizationStatusForMediaType: media] };
    match status {
        3 => return Ok(()),
        1 | 2 => return Err(DENIED.into()),
        _ => {}
    }

    let (tx, rx) = mpsc::channel::<bool>();
    let block = RcBlock::new(move |granted: Bool| {
        let _ = tx.send(granted.as_bool());
    });
    unsafe {
        let _: () = msg_send![class, requestAccessForMediaType: media, completionHandler: &*block];
    }
    match rx.recv_timeout(Duration::from_secs(120)) {
        Ok(true) => Ok(()),
        Ok(false) => Err(DENIED.into()),
        Err(_) => Err("The microphone permission request timed out.".into()),
    }
}

fn capture_thread(
    shared: Arc<Shared>,
    samples: mpsc::Sender<Vec<f32>>,
    ready: SyncSender<Result<u32, String>>,
    emit: Arc<dyn Fn(Heard) + Send + Sync>,
) {
    if let Err(e) = ensure_microphone_permission() {
        let _ = ready.send(Err(e));
        return;
    }
    let host = cpal::default_host();
    let Some(device) = host.default_input_device() else {
        let _ = ready.send(Err("No microphone is connected.".into()));
        return;
    };
    let config = match device.default_input_config() {
        Ok(c) => c,
        Err(e) => {
            let _ = ready.send(Err(format!("The microphone could not be opened: {e}")));
            return;
        }
    };
    let channels = config.channels().max(1) as usize;
    let rate = config.sample_rate();
    let format = config.sample_format();
    let stream_config: cpal::StreamConfig = config.into();
    let on_error = {
        let emit = emit.clone();
        move |e: cpal::Error| emit(Heard::Error(format!("The microphone stopped: {e}")))
    };
    fn mono<T: Copy>(data: &[T], channels: usize, to_f32: impl Fn(T) -> f32) -> Vec<f32> {
        data.chunks(channels).map(|frame| frame.iter().map(|&s| to_f32(s)).sum::<f32>() / channels as f32).collect()
    }
    let stream = match format {
        cpal::SampleFormat::F32 => {
            let tx = samples.clone();
            device.build_input_stream::<f32, _, _>(stream_config, move |d, _| { let _ = tx.send(mono(d, channels, |s| s)); }, on_error, None)
        }
        cpal::SampleFormat::I16 => {
            let tx = samples.clone();
            device.build_input_stream::<i16, _, _>(stream_config, move |d, _| { let _ = tx.send(mono(d, channels, |s| s as f32 / 32768.0)); }, on_error, None)
        }
        cpal::SampleFormat::I32 => {
            let tx = samples.clone();
            device.build_input_stream::<i32, _, _>(stream_config, move |d, _| { let _ = tx.send(mono(d, channels, |s| s as f32 / 2147483648.0)); }, on_error, None)
        }
        other => {
            let _ = ready.send(Err(format!("The microphone uses an unsupported sample format ({other:?}).")));
            return;
        }
    };
    let stream = match stream {
        Ok(s) => s,
        Err(e) => {
            let _ = ready.send(Err(format!("The microphone could not be opened: {e}")));
            return;
        }
    };
    if let Err(e) = stream.play() {
        let _ = ready.send(Err(format!("The microphone could not start: {e}")));
        return;
    }
    let _ = ready.send(Ok(rate));
    drop(samples);
    while !shared.stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(stream);
}

fn process_thread(shared: Arc<Shared>, samples: Receiver<Vec<f32>>, jobs: SyncSender<Job>, busy: Arc<AtomicBool>, input_rate: u32) {
    let mut resampler = Resampler::new(input_rate);
    let mut endpointer = Endpointer::default();
    let mut generation = shared.generation.load(Ordering::SeqCst);
    let mut buf = Vec::new();
    // macOS feeds a denied microphone as pure zeros: notice and say so.
    let mut heard_anything = false;
    let mut zero_samples: usize = 0;
    loop {
        let chunk = match samples.recv_timeout(Duration::from_millis(100)) {
            Ok(c) => c,
            Err(RecvTimeoutError::Timeout) => {
                if shared.stop.load(Ordering::SeqCst) {
                    return;
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if shared.stop.load(Ordering::SeqCst) {
            return;
        }
        let now = shared.generation.load(Ordering::SeqCst);
        if now != generation {
            generation = now;
            endpointer.reset();
        }
        if !shared.listening.load(Ordering::SeqCst) {
            continue;
        }
        if !heard_anything {
            if chunk.iter().any(|&s| s != 0.0) {
                heard_anything = true;
            } else {
                zero_samples += chunk.len();
                if zero_samples > input_rate as usize * 3 / 2 {
                    heard_anything = true; // say it once
                    let _ = jobs.try_send(Job { audio: Vec::new(), final_pass: true, generation: u64::MAX });
                }
            }
        }
        buf.clear();
        resampler.push(&chunk, &mut buf);
        for segment in endpointer.push(&buf) {
            match segment {
                Segment::Final(audio) => {
                    let _ = jobs.send(Job { audio, final_pass: true, generation });
                }
                Segment::Partial(audio) => {
                    if !busy.load(Ordering::SeqCst) {
                        match jobs.try_send(Job { audio, final_pass: false, generation }) {
                            Ok(()) | Err(TrySendError::Full(_)) => {}
                            Err(TrySendError::Disconnected(_)) => return,
                        }
                    }
                }
            }
        }
    }
}

fn transcribe_thread(shared: Arc<Shared>, stt: Arc<Stt>, jobs: Receiver<Job>, busy: Arc<AtomicBool>, emit: Arc<dyn Fn(Heard) + Send + Sync>) {
    let mut state = match stt.ctx.create_state() {
        Ok(s) => s,
        Err(e) => {
            emit(Heard::Error(format!("Whisper could not start: {e}")));
            return;
        }
    };
    loop {
        let job = match jobs.recv_timeout(Duration::from_millis(100)) {
            Ok(j) => j,
            Err(RecvTimeoutError::Timeout) => {
                if shared.stop.load(Ordering::SeqCst) {
                    return;
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if job.generation == u64::MAX {
            emit(Heard::Error("Chalk can't hear the microphone. Allow Chalk under System Settings → Privacy & Security → Microphone.".into()));
            continue;
        }
        let current = || shared.generation.load(Ordering::SeqCst) == job.generation && shared.listening.load(Ordering::SeqCst);
        if !current() {
            continue;
        }
        busy.store(true, Ordering::SeqCst);
        let result = stt.transcribe(&mut state, &job.audio, job.final_pass);
        busy.store(false, Ordering::SeqCst);
        if !current() {
            continue;
        }
        match result {
            Ok(Some(text)) => emit(if job.final_pass { Heard::Final(text) } else { Heard::Partial(text) }),
            Ok(None) => {}
            Err(e) => eprintln!("[voice] {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(seconds: f32, amp: f32) -> Vec<f32> {
        let n = (RATE as f32 * seconds) as usize;
        (0..n).map(|i| amp * (i as f32 * 2.0 * std::f32::consts::PI * 220.0 / RATE as f32).sin()).collect()
    }

    fn noise(seconds: f32, amp: f32) -> Vec<f32> {
        let n = (RATE as f32 * seconds) as usize;
        let mut x: u32 = 12345;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                amp * ((x >> 16) as f32 / 32768.0 - 1.0)
            })
            .collect()
    }

    #[test]
    fn an_utterance_between_quiet_stretches_is_one_final() {
        let mut ep = Endpointer::default();
        let mut events = ep.push(&noise(1.0, 0.002));
        events.extend(ep.push(&tone(2.0, 0.2)));
        events.extend(ep.push(&noise(1.2, 0.002)));
        let finals: Vec<_> = events.iter().filter(|e| matches!(e, Segment::Final(_))).collect();
        let partials = events.iter().filter(|e| matches!(e, Segment::Partial(_))).count();
        assert_eq!(finals.len(), 1);
        assert!(partials >= 1, "captions while talking");
        let Segment::Final(audio) = finals[0] else { unreachable!() };
        let secs = audio.len() as f32 / RATE as f32;
        assert!((2.0..2.8).contains(&secs), "utterance plus pre-roll and a little tail, got {secs}");
    }

    #[test]
    fn room_noise_and_clicks_are_not_speech() {
        let mut ep = Endpointer::default();
        assert!(ep.push(&noise(3.0, 0.004)).is_empty());
        let mut events = ep.push(&tone(0.1, 0.3));
        events.extend(ep.push(&noise(1.5, 0.004)));
        assert!(!events.iter().any(|e| matches!(e, Segment::Final(_))));
    }

    #[test]
    fn a_long_monologue_is_cut_before_whisper_runs_out_of_window() {
        let mut ep = Endpointer::default();
        let events = ep.push(&tone(27.0, 0.2));
        assert!(events.iter().any(|e| matches!(e, Segment::Final(a) if a.len() <= RATE * 26)));
    }

    #[test]
    fn resampling_keeps_duration() {
        for rate in [48_000u32, 44_100, 16_000, 8_000] {
            let mut r = Resampler::new(rate);
            let mut out = Vec::new();
            for _ in 0..10 {
                r.push(&vec![0.5; rate as usize / 10], &mut out);
            }
            assert!((out.len() as i64 - RATE as i64).abs() <= 2, "{rate}: {}", out.len());
            assert!(out.iter().all(|x| (x - 0.5).abs() < 1e-3 || *x < 0.5));
        }
    }

    /// The whole voice path on the real models: download and verify them, Kokoro says a
    /// sentence, it goes through the call's resampler and endpointer, and Whisper hears it.
    /// `CHALK_VOICE_TEST_DIR` picks the model folder (default: a temp folder).
    #[test]
    #[ignore = "downloads ~312 MB of models; run with --ignored"]
    fn kokoro_speech_round_trips_through_whisper() {
        use super::super::{models, speak::Tts};
        use std::time::Instant;

        let root = std::env::var_os("CHALK_VOICE_TEST_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("chalk-voice-models"));
        let client = reqwest::Client::new();
        let t = Instant::now();
        tauri::async_runtime::block_on(models::ensure_all(&client, &root, |_, _| {})).unwrap();
        eprintln!("models ready in {:?}", t.elapsed());
        for f in models::ALL {
            assert!(f.is_ready(&root), "{} verified", f.rel);
        }

        let t = Instant::now();
        let stt = Stt::load(&models::WHISPER_BASE_EN.path(&root)).unwrap();
        let voices = models::KOKORO_VOICE.path(&root).parent().unwrap().to_path_buf();
        let tts = Tts::load(&models::KOKORO_MODEL.path(&root), &voices, models::VOICE_ID).unwrap();
        eprintln!("models loaded in {:?}", t.elapsed());

        let sentence = "Remind me to finish my chemistry homework before Friday.";
        let t = Instant::now();
        let speech = tts.samples(sentence).unwrap();
        let seconds = speech.len() as f32 / loqui_kokoro::SAMPLE_RATE as f32;
        eprintln!("Kokoro: {seconds:.2}s of speech in {:?}", t.elapsed());
        assert!((1.5..8.0).contains(&seconds));
        assert!(!super::super::speak::wav_bytes(&speech, loqui_kokoro::SAMPLE_RATE).is_empty());

        let mut pcm = Vec::new();
        Resampler::new(loqui_kokoro::SAMPLE_RATE).push(&speech, &mut pcm);
        let mut ep = Endpointer::default();
        let mut events = ep.push(&noise(1.0, 0.001));
        events.extend(ep.push(&pcm));
        events.extend(ep.push(&noise(1.5, 0.001)));
        let finals: Vec<_> = events.into_iter().filter_map(|e| match e { Segment::Final(a) => Some(a), _ => None }).collect();
        assert_eq!(finals.len(), 1, "one utterance");

        let mut state = stt.ctx.create_state().unwrap();
        let t = Instant::now();
        let heard = stt.transcribe(&mut state, &finals[0], true).unwrap().expect("speech heard");
        eprintln!("Whisper heard {heard:?} in {:?}", t.elapsed());
        let lower = heard.to_lowercase();
        for word in ["remind", "chemistry", "homework", "friday"] {
            assert!(lower.contains(word), "{word} in {heard:?}");
        }

        // Steady state, as on the second turn of a call.
        let t = Instant::now();
        stt.transcribe(&mut state, &finals[0], true).unwrap();
        eprintln!("Whisper again: {:?}", t.elapsed());
        for text in ["Sure, I can help with that.", "Your chemistry homework is due on Friday, so let's plan two short sessions before then."] {
            let t = Instant::now();
            let s = tts.samples(text).unwrap();
            eprintln!("Kokoro again: {:.2}s of speech in {:?}", s.len() as f32 / 24_000.0, t.elapsed());
        }
    }

    #[test]
    fn transcripts_lose_non_speech_and_invented_phrases() {
        assert_eq!(clean_transcript(" [BLANK_AUDIO]"), None);
        assert_eq!(clean_transcript(" (upbeat music)"), None);
        assert_eq!(clean_transcript(" Thanks for watching!"), None);
        assert_eq!(clean_transcript(" you"), None);
        assert_eq!(clean_transcript(" *coughs* What's due   tomorrow?"), Some("What's due tomorrow?".into()));
        assert_eq!(clean_transcript(" Thank you."), Some("Thank you.".into()));
    }
}
