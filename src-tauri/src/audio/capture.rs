use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::error::{AppError, AppResult};

pub const TARGET_SAMPLE_RATE: u32 = 16000;

// Pre-roll length kept in the rolling ring buffer. On hotkey press we prepend
// this much of the most recent audio to the recording so the first syllable
// isn't lost while cpal's stream was warming up (it already is — see below).
const PREROLL_MS: u32 = 400;

/// Commands sent to the audio thread
enum AudioCommand {
    Start,
    Stop(mpsc::Sender<AppResult<Vec<f32>>>),
}

/// Handle to control audio recording from any thread (Send + Sync safe).
/// Cloneable so multiple consumers (e.g. the streaming partial-transcript
/// task) can share access to the same audio thread.
#[derive(Clone)]
pub struct AudioCaptureHandle {
    cmd_tx: mpsc::Sender<AudioCommand>,
}

impl AudioCaptureHandle {
    /// Spawn a dedicated audio thread and return a handle
    pub fn new() -> AppResult<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<AudioCommand>();

        thread::spawn(move || {
            audio_thread_main(cmd_rx);
        });

        Ok(Self { cmd_tx })
    }

    pub fn start(&self) -> AppResult<()> {
        self.cmd_tx
            .send(AudioCommand::Start)
            .map_err(|_| AppError::Audio("Audio thread not running".into()))
    }

    pub fn stop(&self) -> AppResult<Vec<f32>> {
        let (result_tx, result_rx) = mpsc::channel();
        self.cmd_tx
            .send(AudioCommand::Stop(result_tx))
            .map_err(|_| AppError::Audio("Audio thread not running".into()))?;

        result_rx
            .recv()
            .map_err(|_| AppError::Audio("Audio thread did not respond".into()))?
    }
}

/// Shared state between the cpal callback thread and the command thread.
///
/// `ring` is always being written to at the device sample rate, capped at
/// `ring_cap` samples (~PREROLL_MS worth). `recording` holds samples since
/// the last `Start` and is only appended to when `is_recording` is true.
struct CaptureState {
    ring: VecDeque<f32>,
    ring_cap: usize,
    recording: Vec<f32>,
    is_recording: bool,
}

impl CaptureState {
    fn new(sample_rate: u32) -> Self {
        let ring_cap = (sample_rate as usize) * (PREROLL_MS as usize) / 1000;
        Self {
            ring: VecDeque::with_capacity(ring_cap),
            ring_cap,
            recording: Vec::new(),
            is_recording: false,
        }
    }

    fn push_mono(&mut self, samples: &[f32]) {
        for &s in samples {
            if self.ring.len() == self.ring_cap {
                self.ring.pop_front();
            }
            self.ring.push_back(s);
        }
        if self.is_recording {
            self.recording.extend_from_slice(samples);
        }
    }

    fn begin_recording(&mut self) {
        self.recording.clear();
        // Seed with the rolling pre-roll so the leading syllable lands in the
        // recording even though it was uttered before the keypress was handled.
        self.recording.extend(self.ring.iter().copied());
        self.is_recording = true;
    }

    fn end_recording(&mut self) -> Vec<f32> {
        self.is_recording = false;
        std::mem::take(&mut self.recording)
    }
}

/// How long the cpal input stream stays open after a recording ends.
///
/// An open input stream is a held microphone, and coreaudiod turns that into a
/// `PreventUserIdleSystemSleep` assertion — the Mac cannot idle-sleep while it
/// is up. This stream used to be held for the whole process lifetime, which
/// meant a machine that never slept once the user had dictated even once.
///
/// Keep the stream warm for 90 seconds after a dictation, then release it so
/// the Mac can still idle-sleep. Tearing down CoreAudio on every dictation
/// forces 6 synchronous macOS TCC code-signature checks when reopening the
/// mic, which can stall capture by 1-2 seconds and clip the start of speech.
/// Keeping the stream warm also restores the 400 ms pre-roll ring buffer.
const IDLE_STREAM_TIMEOUT: Duration = Duration::from_secs(90);

/// Runs on a dedicated thread — owns the cpal stream (which is !Send on macOS).
/// The stream is opened on the first `Start` and closed again after
/// `IDLE_STREAM_TIMEOUT` with no recording, which releases the microphone and
/// lets the system idle-sleep.
#[allow(unused_assignments)]
fn audio_thread_main(cmd_rx: mpsc::Receiver<AudioCommand>) {
    let mut state: Option<Arc<Mutex<CaptureState>>> = None;
    let mut active_stream: Option<cpal::Stream> = None;
    let mut active_device_name: Option<String> = None;
    let mut stream_errored: Option<Arc<AtomicBool>> = None;
    let mut device_sample_rate: u32 = TARGET_SAMPLE_RATE;
    // `Some(t)` whenever a stream is open with no recording in flight — `t`
    // is when the idle countdown started.
    let mut idle_since: Option<Instant> = None;
    // Why the last `Start` couldn't open the mic. `start()` doesn't wait for
    // a reply (it runs on the hotkey path), so the failure is reported by
    // the matching `Stop` instead of being swallowed.
    let mut open_error: Option<String> = None;

    loop {
        // With no stream open there's nothing to release, so block forever.
        // With one open, wait only as long as the idle budget has left.
        let cmd = match idle_since {
            Some(since) => {
                let remaining = IDLE_STREAM_TIMEOUT.saturating_sub(since.elapsed());
                match cmd_rx.recv_timeout(remaining) {
                    Ok(cmd) => cmd,
                    Err(RecvTimeoutError::Timeout) => {
                        // Dropping the stream is what releases the device.
                        active_stream = None;
                        state = None;
                        active_device_name = None;
                        stream_errored = None;
                        idle_since = None;
                        log::info!(
                            "Audio stream closed after {}s idle; microphone released",
                            IDLE_STREAM_TIMEOUT.as_secs()
                        );
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            None => match cmd_rx.recv() {
                Ok(cmd) => cmd,
                Err(_) => break,
            },
        };

        match cmd {
            AudioCommand::Start => {
                idle_since = None;
                open_error = None;
                // Reopen if the kept-warm stream errored or the system default
                // input device changed (e.g. AirPods connected/disconnected).
                if active_stream.is_some() {
                    let errored = stream_errored
                        .as_ref()
                        .is_some_and(|flag| flag.load(Ordering::Relaxed));
                    let current_device = default_input_device_name();
                    let device_changed = current_device.is_some()
                        && active_device_name.is_some()
                        && current_device != active_device_name;
                    if errored || device_changed {
                        log::info!(
                            "Reopening audio stream (errored={}, device_changed={})",
                            errored,
                            device_changed
                        );
                        active_stream = None;
                        state = None;
                        active_device_name = None;
                        stream_errored = None;
                    }
                }
                if active_stream.is_none() {
                    match create_input_stream() {
                        Ok((stream, sample_rate, new_state, device_name, errored_flag)) => {
                            device_sample_rate = sample_rate;
                            if let Err(e) = stream.play() {
                                log::error!("Failed to play stream: {}", e);
                                open_error = Some(e.to_string());
                                continue;
                            }
                            state = Some(new_state);
                            active_stream = Some(stream);
                            active_device_name = Some(device_name);
                            stream_errored = Some(errored_flag);
                            log::info!(
                                "Audio stream opened (device rate: {}Hz, preroll: {}ms)",
                                sample_rate,
                                PREROLL_MS
                            );
                        }
                        Err(e) => {
                            log::error!("Failed to create input stream: {}", e);
                            open_error = Some(e.to_string());
                            continue;
                        }
                    }
                }

                if let Some(s) = state.as_ref() {
                    let mut guard = s.lock().unwrap();
                    guard.begin_recording();
                }
                log::info!("Recording started");
            }
            AudioCommand::Stop(result_tx) => {
                if let Some(e) = open_error.take() {
                    let _ = result_tx.send(Err(AppError::Audio(format!(
                        "Couldn't open the microphone: {}",
                        e
                    ))));
                    continue;
                }
                let samples = state
                    .as_ref()
                    .map(|s| s.lock().unwrap().end_recording())
                    .unwrap_or_default();

                log::info!(
                    "Recording stopped: {} samples at {}Hz",
                    samples.len(),
                    device_sample_rate
                );

                let result = if device_sample_rate != TARGET_SAMPLE_RATE && !samples.is_empty() {
                    match resample(&samples, device_sample_rate, TARGET_SAMPLE_RATE) {
                        Ok(resampled) => {
                            log::info!("Resampled to {} samples at 16kHz", resampled.len());
                            Ok(resampled)
                        }
                        Err(e) => Err(e),
                    }
                } else {
                    Ok(samples)
                };

                // Start the countdown that releases the mic if no further
                // recording arrives.
                idle_since = Some(Instant::now());
                let _ = result_tx.send(result);
            }
        }
    }
}

fn default_input_device_name() -> Option<String> {
    cpal::default_host()
        .default_input_device()
        .and_then(|device| device.name().ok())
}

fn create_input_stream() -> AppResult<(
    cpal::Stream,
    u32,
    Arc<Mutex<CaptureState>>,
    String,
    Arc<AtomicBool>,
)> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| AppError::Audio("No input device available".into()))?;

    let device_name = device.name().unwrap_or_else(|_| "unknown".into());
    log::info!("Using input device: {}", device_name);

    let config = device
        .default_input_config()
        .map_err(|e| AppError::Audio(format!("Failed to get input config: {}", e)))?;

    let sample_rate = config.sample_rate().0;
    let channels = config.channels() as usize;
    let sample_format = config.sample_format();

    log::info!(
        "Audio config: {}Hz, {} channels, format={:?}",
        sample_rate,
        channels,
        sample_format
    );

    let state = Arc::new(Mutex::new(CaptureState::new(sample_rate)));
    let errored = Arc::new(AtomicBool::new(false));
    let errored_cb = Arc::clone(&errored);
    let err_fn = move |err: cpal::StreamError| {
        errored_cb.store(true, Ordering::Relaxed);
        log::error!("Audio stream error: {}", err);
    };

    let stream = match sample_format {
        cpal::SampleFormat::F32 => {
            let state_cb = Arc::clone(&state);
            device
                .build_input_stream(
                    &config.into(),
                    move |data: &[f32], _: &cpal::InputCallbackInfo| {
                        let mono: Vec<f32> = data.iter().step_by(channels).copied().collect();
                        state_cb.lock().unwrap().push_mono(&mono);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| AppError::Audio(format!("Failed to build stream: {}", e)))?
        }
        cpal::SampleFormat::I16 => {
            let state_cb = Arc::clone(&state);
            device
                .build_input_stream(
                    &config.into(),
                    move |data: &[i16], _: &cpal::InputCallbackInfo| {
                        let mono: Vec<f32> = data
                            .iter()
                            .step_by(channels)
                            .map(|&s| s as f32 / i16::MAX as f32)
                            .collect();
                        state_cb.lock().unwrap().push_mono(&mono);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| AppError::Audio(format!("Failed to build stream: {}", e)))?
        }
        format => {
            return Err(AppError::Audio(format!(
                "Unsupported sample format: {:?}",
                format
            )));
        }
    };

    Ok((stream, sample_rate, state, device_name, errored))
}

pub fn resample(input: &[f32], from_rate: u32, to_rate: u32) -> AppResult<Vec<f32>> {
    use rubato::{FftFixedIn, Resampler};

    let chunk_size = 1024;
    let sub_chunks = 2;
    let mut resampler = FftFixedIn::<f32>::new(
        from_rate as usize,
        to_rate as usize,
        chunk_size,
        sub_chunks,
        1,
    )
    .map_err(|e| AppError::Audio(format!("Failed to create resampler: {}", e)))?;

    let mut output = Vec::new();
    let mut pos = 0;

    while pos + chunk_size <= input.len() {
        let chunk = &input[pos..pos + chunk_size];
        let result = resampler
            .process(&[chunk], None)
            .map_err(|e| AppError::Audio(format!("Resample error: {}", e)))?;
        output.extend_from_slice(&result[0]);
        pos += chunk_size;
    }

    // Handle remaining samples by padding with zeros
    if pos < input.len() {
        let mut last_chunk = vec![0.0f32; chunk_size];
        let remaining = &input[pos..];
        last_chunk[..remaining.len()].copy_from_slice(remaining);
        let result = resampler
            .process(&[&last_chunk], None)
            .map_err(|e| AppError::Audio(format!("Resample error: {}", e)))?;
        let expected = (remaining.len() as f64 * to_rate as f64 / from_rate as f64) as usize;
        let take = expected.min(result[0].len());
        output.extend_from_slice(&result[0][..take]);
    }

    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_state_prepends_preroll_samples_on_begin_recording() {
        let mut state = CaptureState::new(1000); // 400-sample ring for 400 ms pre-roll
        let warmup: Vec<f32> = (0..500).map(|i| i as f32).collect();
        state.push_mono(&warmup);
        state.begin_recording();
        state.push_mono(&[500.0, 501.0]);
        let captured = state.end_recording();
        assert_eq!(captured.len(), 402);
        assert_eq!(captured[0], 100.0);
        assert_eq!(captured[399], 499.0);
        assert_eq!(captured[400], 500.0);
        assert_eq!(captured[401], 501.0);
    }
}
