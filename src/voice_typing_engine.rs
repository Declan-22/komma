//! Zero-perceived-latency Voice Typing audio capture + 60-second-warm Parakeet ASR worker.
//!
//! Cold-start strategy:
//! 1. When Voice typing is enabled, `preinit_backends()` runs `transcribe_cpp::init_backends_default()`
//!    once on a background thread (0 MB VRAM, removes one-time Vulkan probe overhead).
//! 2. The instant the user presses the hotkey, mic capture starts immediately (<5ms) AND a
//!    `WarmUp` signal fires on the persistent ASR worker thread so Parakeet loads into VRAM
//!    *in parallel while the user is speaking*.
//! 3. On key release, the recorded 16 kHz mono PCM buffer is handed to the worker (which is
//!    already hot in VRAM) for a single-shot Parakeet decode (~80-150ms), then cleaned with
//!    Komma's `CompiledDictionary`.
//! 4. The loaded `Model` + `Session` stays warm for 60 seconds after the last dictation, then
//!    drops cleanly and trims the working set back to idle RAM/VRAM.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use transcribe_cpp::{Backend, Model, ModelOptions, RunOptions, Session};

use crate::audio::TARGET_SAMPLE_RATE;
use crate::dictionary::CompiledDictionary;

const IDLE_UNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
const MIN_SPEECH_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize) / 6; // ~166ms minimum
const SILENCE_RMS_THRESHOLD: f32 = 0.004;

/// Lock-free 9-bar waveform meter updated directly from the mic callback.
pub struct VoiceTypingMeter {
    bars: [AtomicU32; 9],
}

impl Default for VoiceTypingMeter {
    fn default() -> Self {
        Self {
            bars: std::array::from_fn(|_| AtomicU32::new(0.0_f32.to_bits())),
        }
    }
}

impl VoiceTypingMeter {
    pub fn reset(&self) {
        for b in &self.bars {
            b.store(0.0_f32.to_bits(), Ordering::Relaxed);
        }
    }

    pub fn push_rms(&self, rms: f32) {
        // Boost typical mic speech RMS (0.01..0.15) into a lively 0.0..1.0 visual range.
        let norm = ((rms * 7.5).powf(0.72)).clamp(0.0, 1.0);
        // Shift outer bars slightly with staggered decay + center-weighted profile so all 9 bars
        // feel organic and responsive like a real voice equalizer.
        const WEIGHTS: [f32; 9] = [0.46, 0.64, 0.80, 0.94, 1.00, 0.94, 0.80, 0.64, 0.46];
        const SMOOTH: [f32; 9] = [0.68, 0.56, 0.44, 0.34, 0.26, 0.34, 0.44, 0.56, 0.68];
        for i in 0..9 {
            let prev = f32::from_bits(self.bars[i].load(Ordering::Relaxed));
            let target = (norm * WEIGHTS[i]).clamp(0.0, 1.0);
            let next = if target > prev {
                prev * 0.25 + target * 0.75
            } else {
                prev * SMOOTH[i] + target * (1.0 - SMOOTH[i])
            };
            self.bars[i].store(next.to_bits(), Ordering::Relaxed);
        }
    }

    pub fn snapshot(&self) -> [f32; 9] {
        std::array::from_fn(|i| f32::from_bits(self.bars[i].load(Ordering::Relaxed)))
    }
}

/// Active mic-only capture handle. Dropping it stops the `cpal` stream immediately.
pub struct DictationCapture {
    _stream: Stream,
    samples: Arc<Mutex<Vec<f32>>>,
    active: Arc<AtomicBool>,
}

impl DictationCapture {
    pub fn start(
        input_device_name: Option<&str>,
        meter: Arc<VoiceTypingMeter>,
    ) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = if let Some(name) = input_device_name {
            host.input_devices()
                .ok()
                .and_then(|mut devs| {
                    devs.find(|d| {
                        d.description()
                            .map(|desc| desc.name() == name)
                            .unwrap_or(false)
                    })
                })
                .or_else(|| host.default_input_device())
        } else {
            host.default_input_device()
        }
        .ok_or_else(|| "No microphone input device found.".to_string())?;

        let supported = device
            .default_input_config()
            .map_err(|e| format!("Failed to read microphone config: {e}"))?;
        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let channels = config.channels as usize;
        let in_rate = config.sample_rate;

        let samples = Arc::new(Mutex::new(Vec::<f32>::with_capacity(
            TARGET_SAMPLE_RATE as usize * 8,
        )));
        let active = Arc::new(AtomicBool::new(true));

        let s_bg = Arc::clone(&samples);
        let a_bg = Arc::clone(&active);
        let m_bg = Arc::clone(&meter);
        let mut resampler = LinearResampler::new(in_rate, TARGET_SAMPLE_RATE);
        let mut mono_scratch = Vec::<f32>::with_capacity(4096);

        let err_fn = |err| {
            let msg = format!("{err}");
            if !msg.contains("buffer underrun or overrun") {
                eprintln!("[komma::vt::mic] stream error: {msg}");
            }
        };

        let stream = match sample_format {
            SampleFormat::F32 => device
                .build_input_stream(
                    config,
                    move |data: &[f32], _| {
                        if !a_bg.load(Ordering::Relaxed) {
                            return;
                        }
                        ingest_pcm(
                            data,
                            channels,
                            |x| x,
                            &mut mono_scratch,
                            &mut resampler,
                            &s_bg,
                            &m_bg,
                        );
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("Mic stream error: {e}"))?,
            SampleFormat::I16 => device
                .build_input_stream(
                    config,
                    move |data: &[i16], _| {
                        if !a_bg.load(Ordering::Relaxed) {
                            return;
                        }
                        ingest_pcm(
                            data,
                            channels,
                            |x| x as f32 / i16::MAX as f32,
                            &mut mono_scratch,
                            &mut resampler,
                            &s_bg,
                            &m_bg,
                        );
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("Mic stream error: {e}"))?,
            SampleFormat::U16 => device
                .build_input_stream(
                    config,
                    move |data: &[u16], _| {
                        if !a_bg.load(Ordering::Relaxed) {
                            return;
                        }
                        ingest_pcm(
                            data,
                            channels,
                            |x| (x as f32 - 32768.0) / 32768.0,
                            &mut mono_scratch,
                            &mut resampler,
                            &s_bg,
                            &m_bg,
                        );
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("Mic stream error: {e}"))?,
            SampleFormat::I32 => device
                .build_input_stream(
                    config,
                    move |data: &[i32], _| {
                        if !a_bg.load(Ordering::Relaxed) {
                            return;
                        }
                        ingest_pcm(
                            data,
                            channels,
                            |x| x as f32 / i32::MAX as f32,
                            &mut mono_scratch,
                            &mut resampler,
                            &s_bg,
                            &m_bg,
                        );
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("Mic stream error: {e}"))?,
            other => return Err(format!("Unsupported mic sample format: {other:?}")),
        };

        stream
            .play()
            .map_err(|e| format!("Failed to start microphone: {e}"))?;

        Ok(Self {
            _stream: stream,
            samples,
            active,
        })
    }

    /// Stop capturing and return all recorded 16 kHz mono PCM samples.
    pub fn finish(self) -> Vec<f32> {
        self.active.store(false, Ordering::Release);
        drop(self._stream);
        self.samples
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }

    pub fn cancel(self) {
        self.active.store(false, Ordering::Release);
        drop(self._stream);
    }
}

trait CaptureSession {
    fn finish(self) -> Vec<f32>;
    fn cancel(self);
}

impl CaptureSession for DictationCapture {
    fn finish(self) -> Vec<f32> {
        DictationCapture::finish(self)
    }

    fn cancel(self) {
        DictationCapture::cancel(self);
    }
}

enum CaptureCmd {
    Start {
        input_device_name: Option<String>,
        meter: Arc<VoiceTypingMeter>,
        reply: mpsc::Sender<Result<(), String>>,
    },
    Finish {
        reply: mpsc::Sender<Vec<f32>>,
    },
    Cancel,
}

/// Persistent dedicated OS-thread worker that owns `DictationCapture` / `cpal::Stream`
/// so audio device enumeration, stream setup, and stream teardown never block the UI thread.
#[derive(Clone)]
pub struct VoiceTypingCaptureWorker {
    tx: mpsc::Sender<CaptureCmd>,
}

impl VoiceTypingCaptureWorker {
    pub fn new() -> Self {
        Self::with_starter(|input_device_name, meter| {
            DictationCapture::start(input_device_name, meter)
        })
    }

    fn with_starter<C, F>(start_fn: F) -> Self
    where
        C: CaptureSession + 'static,
        F: Fn(Option<&str>, Arc<VoiceTypingMeter>) -> Result<C, String> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel::<CaptureCmd>();
        let _ = std::thread::Builder::new()
            .name("komma-vt-mic".into())
            .spawn(move || capture_worker_loop(rx, start_fn));
        Self { tx }
    }

    /// Non-blocking: enqueue a microphone capture start in FIFO order.
    pub fn start(
        &self,
        input_device_name: Option<String>,
        meter: Arc<VoiceTypingMeter>,
    ) -> mpsc::Receiver<Result<(), String>> {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self
            .tx
            .send(CaptureCmd::Start {
                input_device_name,
                meter,
                reply: reply_tx,
            })
            .is_err()
        {
            let (err_tx, err_rx) = mpsc::channel();
            let _ = err_tx.send(Err("Audio capture worker unavailable.".to_string()));
            return err_rx;
        }
        reply_rx
    }

    /// Non-blocking: enqueue capture teardown and receive recorded 16 kHz mono PCM samples.
    pub fn finish(&self) -> mpsc::Receiver<Vec<f32>> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let _ = self.tx.send(CaptureCmd::Finish { reply: reply_tx });
        reply_rx
    }

    /// Non-blocking: enqueue immediate cancellation and stream teardown.
    pub fn cancel(&self) {
        let _ = self.tx.send(CaptureCmd::Cancel);
    }
}

fn capture_worker_loop<C, F>(rx: mpsc::Receiver<CaptureCmd>, start_fn: F)
where
    C: CaptureSession,
    F: Fn(Option<&str>, Arc<VoiceTypingMeter>) -> Result<C, String>,
{
    let mut active: Option<C> = None;

    while let Ok(cmd) = rx.recv() {
        match cmd {
            CaptureCmd::Start {
                input_device_name,
                meter,
                reply,
            } => {
                if let Some(prev) = active.take() {
                    prev.cancel();
                }
                match start_fn(input_device_name.as_deref(), meter) {
                    Ok(capture) => {
                        active = Some(capture);
                        let _ = reply.send(Ok(()));
                    }
                    Err(err) => {
                        let _ = reply.send(Err(err));
                    }
                }
            }
            CaptureCmd::Finish { reply } => {
                let samples = active.take().map(CaptureSession::finish).unwrap_or_default();
                let _ = reply.send(samples);
            }
            CaptureCmd::Cancel => {
                if let Some(capture) = active.take() {
                    capture.cancel();
                }
            }
        }
    }

    if let Some(capture) = active.take() {
        capture.cancel();
    }
}

struct LinearResampler {
    ratio: f64,
    phase: f64,
    last: f32,
    has_last: bool,
}

impl LinearResampler {
    fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            ratio: in_rate.max(1) as f64 / out_rate.max(1) as f64,
            phase: 0.0,
            last: 0.0,
            has_last: false,
        }
    }

    fn push_mono(&mut self, mono: &[f32], out: &mut Vec<f32>) {
        if mono.is_empty() {
            return;
        }
        if (self.ratio - 1.0).abs() < 1e-4 {
            out.extend_from_slice(mono);
            self.last = *mono.last().unwrap_or(&0.0);
            self.has_last = true;
            return;
        }
        let n = mono.len();
        while self.phase < n as f64 {
            let idx = self.phase.floor() as isize;
            let frac = (self.phase - idx as f64) as f32;
            let s0 = if idx < 0 {
                if self.has_last { self.last } else { mono[0] }
            } else {
                mono[idx as usize]
            };
            let s1 = mono[((idx + 1).max(0) as usize).min(n - 1)];
            out.push(s0 + (s1 - s0) * frac);
            self.phase += self.ratio;
        }
        self.phase -= n as f64;
        self.last = mono[n - 1];
        self.has_last = true;
    }
}

fn ingest_pcm<T: Copy>(
    data: &[T],
    channels: usize,
    to_f32: impl Fn(T) -> f32,
    mono: &mut Vec<f32>,
    resampler: &mut LinearResampler,
    out_buf: &Arc<Mutex<Vec<f32>>>,
    meter: &Arc<VoiceTypingMeter>,
) {
    let ch = channels.max(1);
    let frames = data.len() / ch;
    if frames == 0 {
        return;
    }
    mono.clear();
    if mono.capacity() < frames {
        mono.reserve(frames - mono.capacity());
    }
    let mut sum_sq = 0.0_f32;
    for frame in data.chunks_exact(ch) {
        let mut s = 0.0_f32;
        for &v in frame {
            s += to_f32(v);
        }
        let m = s / ch as f32;
        sum_sq += m * m;
        mono.push(m);
    }
    let rms = (sum_sq / frames as f32).sqrt();
    meter.push_rms(rms);

    if let Ok(mut guard) = out_buf.try_lock() {
        // Cap a single dictation at 120 seconds to bound memory.
        if guard.len() < TARGET_SAMPLE_RATE as usize * 120 {
            resampler.push_mono(mono, &mut guard);
        }
    }
}

/// Result produced by the background Parakeet worker for a single dictation.
#[derive(Clone, Debug)]
pub enum DictationResult {
    Text(String),
    Empty,
    Error(String),
}

enum WorkerCmd {
    PreinitBackends,
    WarmUp {
        model_path: PathBuf,
    },
    Transcribe {
        model_path: PathBuf,
        samples: Vec<f32>,
        dictionary: CompiledDictionary,
        reply: mpsc::Sender<DictationResult>,
    },
    Unload,
}

/// Persistent background ASR worker with lazy-load + 60-second warm cache.
#[derive(Clone)]
pub struct VoiceTypingAsrWorker {
    tx: mpsc::Sender<WorkerCmd>,
}

impl VoiceTypingAsrWorker {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<WorkerCmd>();
        let _ = std::thread::Builder::new()
            .name("komma-vt-asr".into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || worker_loop(rx));
        Self { tx }
    }

    /// Pre-initialize Vulkan/CPU backends once on the worker thread itself (0 MB VRAM).
    pub fn preinit_backends(&self) {
        let _ = self.tx.send(WorkerCmd::PreinitBackends);
    }

    /// Kick off model loading in parallel while the user is speaking.
    pub fn warm_up(&self, model_path: PathBuf) {
        let _ = self.tx.send(WorkerCmd::WarmUp { model_path });
    }

    /// Transcribe captured 16 kHz mono PCM using the warm model + `CompiledDictionary`.
    pub fn transcribe(
        &self,
        model_path: PathBuf,
        samples: Vec<f32>,
        dictionary: CompiledDictionary,
    ) -> mpsc::Receiver<DictationResult> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let _ = self.tx.send(WorkerCmd::Transcribe {
            model_path,
            samples,
            dictionary,
            reply: reply_tx,
        });
        reply_rx
    }

    /// Immediately unload any cached model and free VRAM/RAM.
    pub fn unload(&self) {
        let _ = self.tx.send(WorkerCmd::Unload);
    }
}

struct LoadedAsr {
    path: PathBuf,
    // Drop session before model so native ggml resources tear down cleanly.
    session: Session,
    _model: Box<Model>,
}

fn load_model_and_session(model_path: &PathBuf) -> Result<LoadedAsr, String> {
    crate::transcribe::init_asr_backends();
    let is_cohere = model_path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase().contains("cohere"))
        .unwrap_or(false);
    let opts = if is_cohere {
        ModelOptions {
            backend: Backend::Cpu,
            no_mmap: true,
            ..Default::default()
        }
    } else {
        ModelOptions {
            // Avoid intermittent Windows ggml-vulkan 0xc0000005 access violations on mmap'd GGUF uploads.
            no_mmap: cfg!(target_os = "windows"),
            ..Default::default()
        }
    };
    eprintln!(
        "[komma::vt::asr] loading {} (backend={:?}, no_mmap={})",
        model_path.display(),
        opts.backend,
        opts.no_mmap
    );
    let model = Box::new(
        Model::load_with(model_path, &opts)
            .map_err(|e| format!("Failed to load ASR model: {e}"))?,
    );
    eprintln!(
        "[komma::vt::asr] loaded arch={} variant={} backend={}",
        model.arch(),
        model.variant(),
        model.backend()
    );
    let session = model
        .session()
        .map_err(|e| format!("Failed to create ASR session: {e}"))?;
    eprintln!("[komma::vt::asr] session ready");
    Ok(LoadedAsr {
        path: model_path.clone(),
        _model: model,
        session,
    })
}

fn worker_loop(rx: mpsc::Receiver<WorkerCmd>) {
    let mut loaded: Option<LoadedAsr> = None;
    let run_opts = RunOptions::default();

    loop {
        let next = if loaded.is_some() {
            match rx.recv_timeout(IDLE_UNLOAD_TIMEOUT) {
                Ok(cmd) => Some(cmd),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // 60 seconds idle -> drop model & free VRAM/RAM immediately.
                    loaded = None;
                    crate::transcribe::trim_working_set();
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => None,
            }
        } else {
            rx.recv().ok()
        };

        let Some(cmd) = next else {
            break;
        };

        match cmd {
            WorkerCmd::PreinitBackends => {
                crate::transcribe::init_asr_backends();
            }
            WorkerCmd::Unload => {
                if loaded.take().is_some() {
                    crate::transcribe::trim_working_set();
                }
            }
            WorkerCmd::WarmUp { model_path } => {
                let needs_load = loaded
                    .as_ref()
                    .map(|l| l.path != model_path)
                    .unwrap_or(true);
                if needs_load {
                    loaded = None;
                    if let Ok(new_loaded) = load_model_and_session(&model_path) {
                        loaded = Some(new_loaded);
                    }
                }
            }
            WorkerCmd::Transcribe {
                model_path,
                samples,
                dictionary,
                reply,
            } => {
                let trimmed = trim_silence(&samples);
                if trimmed.len() < MIN_SPEECH_SAMPLES {
                    let _ = reply.send(DictationResult::Empty);
                    continue;
                }

                let needs_load = loaded
                    .as_ref()
                    .map(|l| l.path != model_path)
                    .unwrap_or(true);
                if needs_load {
                    loaded = None;
                    match load_model_and_session(&model_path) {
                        Ok(new_loaded) => loaded = Some(new_loaded),
                        Err(e) => {
                            let _ = reply.send(DictationResult::Error(e));
                            continue;
                        }
                    }
                }

                let Some(asr) = loaded.as_mut() else {
                    let _ = reply.send(DictationResult::Error("ASR model unavailable.".into()));
                    continue;
                };

                eprintln!("[komma::vt::asr] running decode ({} samples)", trimmed.len());
                match asr.session.run(trimmed, &run_opts) {
                    Ok(res) => {
                        eprintln!("[komma::vt::asr] decode ok");
                        let cleaned = dictionary.apply(res.text.trim());
                        let final_text = cleaned.trim().to_string();
                        if final_text.is_empty() {
                            let _ = reply.send(DictationResult::Empty);
                        } else {
                            let _ = reply.send(DictationResult::Text(final_text));
                        }
                    }
                    Err(e) => {
                        let _ = reply.send(DictationResult::Error(format!(
                            "Transcription failed: {e}"
                        )));
                    }
                }
            }
        }
    }

    drop(loaded);
    crate::transcribe::trim_working_set();
}

/// Trim leading/trailing near-silence while keeping 160ms of edge padding
/// so opening/closing consonants are never clipped.
fn trim_silence(samples: &[f32]) -> &[f32] {
    if samples.is_empty() {
        return samples;
    }
    let frame = 320; // 20ms @ 16 kHz
    let pad = 2560; // 160ms @ 16 kHz
    let mut first_active = None;
    let mut last_active = 0usize;

    for (i, chunk) in samples.chunks(frame).enumerate() {
        let rms = (chunk.iter().map(|&s| s * s).sum::<f32>() / chunk.len() as f32).sqrt();
        if rms >= SILENCE_RMS_THRESHOLD {
            let start = i * frame;
            if first_active.is_none() {
                first_active = Some(start);
            }
            last_active = (start + chunk.len()).min(samples.len());
        }
    }

    let Some(start) = first_active else {
        return &[];
    };
    let s = start.saturating_sub(pad);
    let e = (last_active + pad).min(samples.len());
    &samples[s..e]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct FakeCapture {
        id: usize,
        samples: Vec<f32>,
        log: Arc<Mutex<Vec<String>>>,
        active_count: Arc<AtomicUsize>,
    }

    impl CaptureSession for FakeCapture {
        fn finish(self) -> Vec<f32> {
            self.active_count.fetch_sub(1, Ordering::SeqCst);
            self.log
                .lock()
                .unwrap()
                .push(format!("finish:{}", self.id));
            self.samples
        }

        fn cancel(self) {
            self.active_count.fetch_sub(1, Ordering::SeqCst);
            self.log
                .lock()
                .unwrap()
                .push(format!("cancel:{}", self.id));
        }
    }

    #[test]
    fn capture_worker_executes_start_finish_and_cancel_in_fifo_order() {
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let active_count = Arc::new(AtomicUsize::new(0));
        let next_id = Arc::new(AtomicUsize::new(0));

        let log_bg = Arc::clone(&log);
        let active_bg = Arc::clone(&active_count);
        let next_id_bg = Arc::clone(&next_id);

        let worker = VoiceTypingCaptureWorker::with_starter(move |device, _meter| {
            let id = next_id_bg.fetch_add(1, Ordering::SeqCst) + 1;
            active_bg.fetch_add(1, Ordering::SeqCst);
            log_bg
                .lock()
                .unwrap()
                .push(format!("start:{id}:{}", device.unwrap_or("default")));
            Ok(FakeCapture {
                id,
                samples: vec![id as f32; 4],
                log: Arc::clone(&log_bg),
                active_count: Arc::clone(&active_bg),
            })
        });

        let meter = Arc::new(VoiceTypingMeter::default());

        // Rapid HoldStart -> HoldRelease
        let start1 = worker.start(Some("Mic A".into()), Arc::clone(&meter));
        let finish1 = worker.finish();
        assert_eq!(start1.recv().unwrap(), Ok(()));
        assert_eq!(finish1.recv().unwrap(), vec![1.0; 4]);

        // Rapid HoldStart -> Cancel -> HoldStart -> Finish
        let start2 = worker.start(None, Arc::clone(&meter));
        worker.cancel();
        let start3 = worker.start(Some("Mic B".into()), Arc::clone(&meter));
        let finish3 = worker.finish();

        assert_eq!(start2.recv().unwrap(), Ok(()));
        assert_eq!(start3.recv().unwrap(), Ok(()));
        assert_eq!(finish3.recv().unwrap(), vec![3.0; 4]);
        assert_eq!(active_count.load(Ordering::SeqCst), 0);

        assert_eq!(
            *log.lock().unwrap(),
            vec![
                "start:1:Mic A",
                "finish:1",
                "start:2:default",
                "cancel:2",
                "start:3:Mic B",
                "finish:3",
            ]
        );
    }

    #[test]
    fn capture_worker_cancels_previous_stream_on_overlapping_start_and_handles_errors() {
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let active_count = Arc::new(AtomicUsize::new(0));
        let next_id = Arc::new(AtomicUsize::new(0));

        let log_bg = Arc::clone(&log);
        let active_bg = Arc::clone(&active_count);
        let next_id_bg = Arc::clone(&next_id);

        let worker = VoiceTypingCaptureWorker::with_starter(move |device, _meter| {
            if device == Some("broken") {
                log_bg.lock().unwrap().push("start:err".into());
                return Err("No mic".into());
            }
            let id = next_id_bg.fetch_add(1, Ordering::SeqCst) + 1;
            active_bg.fetch_add(1, Ordering::SeqCst);
            log_bg.lock().unwrap().push(format!("start:{id}"));
            Ok(FakeCapture {
                id,
                samples: vec![0.5; 2],
                log: Arc::clone(&log_bg),
                active_count: Arc::clone(&active_bg),
            })
        });

        let meter = Arc::new(VoiceTypingMeter::default());

        // Start 1, then overlapping Start 2 without finishing 1 -> 1 must be cancelled.
        let s1 = worker.start(None, Arc::clone(&meter));
        let s2 = worker.start(Some("broken".into()), Arc::clone(&meter));
        let f_after_err = worker.finish();

        assert_eq!(s1.recv().unwrap(), Ok(()));
        assert_eq!(s2.recv().unwrap(), Err("No mic".to_string()));
        assert!(f_after_err.recv().unwrap().is_empty());
        assert_eq!(active_count.load(Ordering::SeqCst), 0);
        assert_eq!(
            *log.lock().unwrap(),
            vec!["start:1", "cancel:1", "start:err"]
        );
    }
}
