use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};

use crate::audio::capture::AudioCaptureHandle;
use crate::audio::feedback;
use crate::db::settings;
use crate::error::AppResult;
use crate::paste;
use crate::processing_mode;
use crate::state::{AppState, STATE_IDLE, STATE_PROCESSING, STATE_RECORDING};

const MIN_RECORDING_DURATION_MS: u128 = 300;

/// Text typed into the focused field while we're capturing audio (toggle
/// mode only). Replaced with `PROCESSING_PLACEHOLDER` on hotkey release, and
/// then with the final rewrite once the pipeline finishes.
pub const RECORDING_PLACEHOLDER: &str = "Listening...";

/// Text shown after the user finishes speaking, while the speech + rewrite
/// pipeline is running. Replaced with the final rewrite on completion.
pub const PROCESSING_PLACEHOLDER: &str = "Rewriting...";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureReadyState {
    Pending,
    Ready,
    Failed,
}

pub struct HotkeyState {
    pub press_time: Mutex<Option<Instant>>,
    capture_ready: Mutex<Option<(Instant, tokio::sync::watch::Receiver<CaptureReadyState>)>>,
    pub audio_capture: AudioCaptureHandle,
}

impl HotkeyState {
    pub fn new() -> AppResult<Self> {
        Ok(Self {
            press_time: Mutex::new(None),
            capture_ready: Mutex::new(None),
            audio_capture: AudioCaptureHandle::new()?,
        })
    }
}

pub fn on_pressed(app: &AppHandle, hotkey_state: &HotkeyState, app_state: &AppState) {
    start_recording(app, hotkey_state, app_state, true);
}

/// Start recording immediately without typing the toggle-mode placeholder yet.
/// Used by `right_option` in toggle mode so audio capture begins on key-down
/// while deferring the `"Listening..."` placeholder until key-up confirms the
/// press wasn't a modifier combo.
pub fn on_pressed_without_placeholder(
    app: &AppHandle,
    hotkey_state: &HotkeyState,
    app_state: &AppState,
) {
    start_recording(app, hotkey_state, app_state, false);
}

fn start_recording(
    app: &AppHandle,
    hotkey_state: &HotkeyState,
    app_state: &AppState,
    with_placeholder: bool,
) {
    // Only start if we're idle
    if !app_state.is_idle() {
        return;
    }

    if let Some(message) = processing_mode::parakeet_language_error(app_state) {
        log::info!("Hotkey ignored: {}", message);
        let _ = tauri::Emitter::emit(app, "pipeline-error", message);
        return;
    }

    let Some(mode_resolution) = processing_mode::resolve(app, app_state) else {
        log::info!("Hotkey ignored: no processing mode is currently available.");
        return;
    };
    let _ = mode_resolution;

    // Record press time. `press_instant` also serves as a recording-session
    // id for the max-duration auto-stop timer below.
    let press_instant = Instant::now();
    {
        let mut press_time = hotkey_state.press_time.lock().unwrap();
        *press_time = Some(press_instant);
    }

    // Set state to recording
    app_state.set_state(STATE_RECORDING);

    // Emit state change event
    let _ = tauri::Emitter::emit(app, "state-changed", "recording");

    let (ready_watch_tx, ready_watch_rx) =
        tokio::sync::watch::channel(CaptureReadyState::Pending);
    {
        let mut ready_guard = hotkey_state.capture_ready.lock().unwrap();
        *ready_guard = Some((press_instant, ready_watch_rx));
    }

    // Start audio capture (non-blocking). When the stream is already warm,
    // `ready_rx` resolves in <1 ms; on a cold CoreAudio/TCC open (~1-2 s),
    // wait until the mic is actually live before playing the start chime or
    // typing `"Listening..."` so the user isn't prompted to speak into a closed mic.
    let ready_rx = match hotkey_state.audio_capture.start() {
        Ok(rx) => rx,
        Err(e) => {
            log::error!("Failed to start recording: {}", e);
            let _ = ready_watch_tx.send(CaptureReadyState::Failed);
            app_state.set_state(STATE_IDLE);
            let _ = tauri::Emitter::emit(app, "state-changed", "idle");
            if sound_enabled(app_state) {
                let _ = feedback::play_error();
            }
            return;
        }
    };

    let app_for_ready = app.clone();
    tauri::async_runtime::spawn(async move {
        match ready_rx.await {
            Ok(Ok(())) => {
                let _ = ready_watch_tx.send(CaptureReadyState::Ready);
                let app_state = app_for_ready.state::<AppState>();
                let hk = app_for_ready.state::<HotkeyState>();
                let same_session = *hk.press_time.lock().unwrap() == Some(press_instant);
                if app_state.is_recording() && same_session && sound_enabled(&app_state) {
                    if let Err(e) = feedback::play_start() {
                        log::error!("Failed to play start sound: {}", e);
                    }
                }
            }
            Ok(Err(e)) => {
                log::error!("Audio capture failed to open mic: {}", e);
                let _ = ready_watch_tx.send(CaptureReadyState::Failed);
                let app_state = app_for_ready.state::<AppState>();
                let hk = app_for_ready.state::<HotkeyState>();
                let same_session = *hk.press_time.lock().unwrap() == Some(press_instant);
                if app_state.is_recording() && same_session {
                    return_to_idle(&app_for_ready, &app_state);
                    let _ = tauri::Emitter::emit(&app_for_ready, "pipeline-error", e.to_string());
                    cleanup_placeholder(&app_state);
                    if sound_enabled(&app_state) {
                        let _ = feedback::play_error();
                    }
                }
            }
            Err(_) => {
                let _ = ready_watch_tx.send(CaptureReadyState::Failed);
            }
        }
    });

    // Overlap local speech model reload (~1.4s) with the user's speech when
    // the model was unloaded during idle.
    crate::pipeline::warm_for_recording(app.clone());

    // Auto-stop at the configured maximum duration so long recordings are
    // captured-and-transcribed rather than discarded on release. Scheduled
    // before the mode-dependent placeholder block below, which can return
    // early in hold mode.
    schedule_max_duration_autostop(app, app_state, press_instant);

    if with_placeholder {
        schedule_recording_placeholder(app, app_state, Duration::from_millis(200));
    }
}

/// Type the toggle-mode `"Listening..."` placeholder into the focused field
/// after `delay`. Best-effort: skipped when auto-paste is off, in hold mode,
/// or if recording stops before `delay` elapses.
pub fn schedule_recording_placeholder(
    app: &AppHandle,
    app_state: &AppState,
    delay: Duration,
) {
    // Type the 🎙️ recording placeholder into the focused field if
    // auto-paste is on. On hotkey release we swap it for ✏️ (processing),
    // and the pipeline replaces that with the final rewrite — or deletes
    // it on failure. Best-effort: if accessibility isn't granted or the
    // focused surface rejects input, we just skip the placeholder and let
    // the pipeline paste at the end as before.
    let auto_paste = auto_paste_enabled(app_state);
    log::info!(
        "Hotkey press: auto_paste={}, scheduling placeholder",
        auto_paste
    );
    if auto_paste {
        let is_toggle = {
            let db = app_state.db.lock().unwrap();
            settings::get(&db, "hotkey_mode")
                .map(|v| v == "toggle")
                .unwrap_or(false)
        };
        // Placeholder is toggle-mode only. In hold mode we just paste the
        // final rewrite when the pipeline finishes — no 🎙️ / ✏️ chip.
        // The OS hotkey grab blocks every userland injection strategy we
        // tried during the hold period, so the placeholder UX added no
        // value (it would only appear during the brief pipeline phase
        // anyway, which doesn't read as recording feedback).
        if !is_toggle {
            return;
        }

        let app_for_placeholder = app.clone();
        let ready_snapshot = app
            .state::<HotkeyState>()
            .capture_ready
            .lock()
            .unwrap()
            .clone();
        let expected_session = ready_snapshot.as_ref().map(|(session, _)| *session);
        tauri::async_runtime::spawn(async move {
            // Overlap the key-release settle delay with mic readiness so warm
            // opens stay instant while cold CoreAudio/TCC opens never type
            // `"Listening..."` before the mic is actually capturing.
            let ((), ready_ok) = tokio::join!(tokio::time::sleep(delay), async move {
                let Some((_, mut rx)) = ready_snapshot else {
                    return true;
                };
                loop {
                    let current = *rx.borrow();
                    match current {
                        CaptureReadyState::Ready => return true,
                        CaptureReadyState::Failed => return false,
                        CaptureReadyState::Pending => {
                            if rx.changed().await.is_err() {
                                return false;
                            }
                        }
                    }
                }
            });
            if !ready_ok {
                return;
            }
            let state = app_for_placeholder.state::<AppState>();
            let hk = app_for_placeholder.state::<HotkeyState>();
            let same_session = expected_session.is_none()
                || *hk.press_time.lock().unwrap() == expected_session;
            if !state.is_recording() || !same_session {
                return;
            }
            match paste::simulate::insert_text(RECORDING_PLACEHOLDER) {
                Ok(()) => {
                    *state.pending_placeholder.lock().unwrap() = Some(RECORDING_PLACEHOLDER);
                    log::info!(
                        "Inserted recording placeholder '{}'",
                        RECORDING_PLACEHOLDER
                    );
                    // Warm Chromium/Electron AX trees while the user speaks so
                    // placeholder deletion can verify no leading char remains.
                    #[cfg(target_os = "macos")]
                    tauri::async_runtime::spawn_blocking(|| {
                        crate::ax::enable_frontmost_app_accessibility();
                    });
                }
                Err(e) => {
                    log::warn!("Could not insert recording placeholder: {}", e);
                }
            }
        });
    } else {
        log::info!("auto_paste disabled, skipping placeholder");
    }
}


pub fn on_released(
    app: &AppHandle,
    hotkey_state: &HotkeyState,
    app_state: &AppState,
) -> Option<Vec<f32>> {
    // Only process if we're recording
    if !app_state.is_recording() {
        return None;
    }
    *app_state.released_at.lock().unwrap() = Some(Instant::now());

    // Check duration - ignore very short presses
    let duration = {
        let press_time = hotkey_state.press_time.lock().unwrap();
        press_time.map(|t| t.elapsed().as_millis())
    };

    if let Some(dur) = duration {
        if dur < MIN_RECORDING_DURATION_MS {
            log::info!("Press too short ({}ms), ignoring", dur);
            return_to_idle(app, app_state);
            cleanup_placeholder(app_state);
            // Still need to stop the stream
            let _ = hotkey_state.audio_capture.stop();
            return None;
        }
    }

    // Play stop sound when enabled
    if sound_enabled(app_state) {
        if let Err(e) = feedback::play_stop() {
            log::error!("Failed to play stop sound: {}", e);
        }
    }

    // Stop audio capture and get the buffer
    match hotkey_state.audio_capture.stop() {
        Ok(audio_data) => {
            if audio_data.is_empty() {
                log::warn!("No audio data captured");
                return_to_idle(app, app_state);
                cleanup_placeholder(app_state);
                if sound_enabled(app_state) {
                    let _ = feedback::play_error();
                }
                None
            } else {
                log::info!("Captured {} audio samples", audio_data.len());
                app_state.set_state(STATE_PROCESSING);
                let _ = tauri::Emitter::emit(app, "state-changed", "processing");
                // NOTE: the "Listening…" → "Rewriting…" swap used to live
                // here, but it ran synchronously which raced the still-in-
                // flight trigger-key release. macOS combined our injected
                // Shift with the still-down hotkey modifier, so select_left
                // didn't actually select — the swap just inserted text
                // before "Listening…" instead of overwriting it. The swap
                // now lives in `finalize_recording` below, gated on a
                // 200 ms settle delay (same value used at press time for
                // the same reason).
                Some(audio_data)
            }
        }
        Err(e) => {
            log::error!("Failed to stop recording: {}", e);
            return_to_idle(app, app_state);
            let _ = tauri::Emitter::emit(app, "pipeline-error", e.to_string());
            cleanup_placeholder(app_state);
            if sound_enabled(app_state) {
                let _ = feedback::play_error();
            }
            None
        }
    }
}

/// Every path back to idle must tell the UI, or its status stays on
/// "listening" and manual start refuses to run.
fn return_to_idle(app: &AppHandle, app_state: &AppState) {
    app_state.set_state(STATE_IDLE);
    let _ = tauri::Emitter::emit(app, "state-changed", "idle");
    crate::pipeline::schedule_idle_unload(app.clone());
}

fn sound_enabled(app_state: &AppState) -> bool {
    let db = app_state.db.lock().unwrap();
    settings::get(&db, "sound_enabled")
        .map(|v| v == "true")
        .unwrap_or(true)
}

fn auto_paste_enabled(app_state: &AppState) -> bool {
    let db = app_state.db.lock().unwrap();
    settings::get(&db, "auto_paste")
        .ok()
        .or_else(|| settings::get(&db, "auto_copy").ok())
        .map(|v| v == "true")
        .unwrap_or(true)
}

/// Run the post-recording pipeline immediately. The 200 ms settle delay and
/// `"Listening..."` → `"Rewriting..."` placeholder swap run concurrently
/// inside `pipeline::run` so Whisper starts at t=0 without waiting.
pub async fn finalize_recording(app: tauri::AppHandle, audio_data: Vec<f32>) {
    if let Err(e) = crate::pipeline::run(app, audio_data).await {
        log::error!("Pipeline failed: {}", e);
    }
}

/// Cancel an in-flight recording without going through the pipeline.
/// Used by `right_option` when the user presses another key during a
/// hold-mode recording — we don't want to transcribe the partial buffer.
pub fn abort_recording(app: &AppHandle, hotkey_state: &HotkeyState, app_state: &AppState) {
    if !app_state.is_recording() {
        return;
    }
    return_to_idle(app, app_state);
    cleanup_placeholder(app_state);
    let _ = hotkey_state.audio_capture.stop();
    log::info!("Right-Option: recording aborted (another key pressed during hold)");
}

/// Remove any leftover 🎙️ / ✏️ placeholder when we bail before
/// reaching the pipeline (short press, max duration, capture error).
fn cleanup_placeholder(app_state: &AppState) {
    if let Some(placeholder) = app_state.pending_placeholder.lock().unwrap().take() {
        // Off-thread: callers include the shortcut callback, where the chord
        // is still down and the delete waits for it to be released.
        tauri::async_runtime::spawn_blocking(move || {
            if let Err(e) = paste::simulate::delete_placeholder(placeholder) {
                log::warn!("Could not delete recording placeholder: {}", e);
            }
        });
    }
}

fn max_recording_duration_ms(app_state: &AppState) -> u128 {
    let db = app_state.db.lock().unwrap();
    settings::get(&db, "max_recording_seconds")
        .ok()
        .and_then(|v| v.parse::<u128>().ok())
        .filter(|v| *v > 0)
        .map(|v| v * 1000)
        .unwrap_or(1_200_000)
}

/// Spawn a timer that stops the active recording once it reaches the
/// configured maximum duration, then runs it through the pipeline (rather
/// than discarding it). `session` is the recording's press timestamp; the
/// timer no-ops unless that same recording is still active when it fires, so
/// a stale timer can never stop a later recording.
fn schedule_max_duration_autostop(app: &AppHandle, app_state: &AppState, session: Instant) {
    let max_ms = max_recording_duration_ms(app_state) as u64;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(max_ms)).await;

        // Resolve the stop inside a scope so the (non-Send) `State` guards are
        // dropped before the `.await` below — only the owned audio crosses it.
        let audio = {
            let app_state = app.state::<AppState>();
            let hotkey_state = app.state::<HotkeyState>();
            let same_session = *hotkey_state.press_time.lock().unwrap() == Some(session);
            if !app_state.is_recording() || !same_session {
                return;
            }
            log::info!(
                "Recording reached max duration ({}s); auto-stopping.",
                max_ms / 1000
            );
            *app_state.released_at.lock().unwrap() = Some(Instant::now());
            if sound_enabled(&app_state) {
                let _ = feedback::play_stop();
            }
            match hotkey_state.audio_capture.stop() {
                Ok(audio) if !audio.is_empty() => {
                    log::info!("Auto-stop captured {} audio samples", audio.len());
                    app_state.set_state(STATE_PROCESSING);
                    let _ = tauri::Emitter::emit(&app, "state-changed", "processing");
                    audio
                }
                Ok(_) => {
                    log::warn!("Auto-stop: no audio captured");
                    app_state.set_state(STATE_IDLE);
                    let _ = tauri::Emitter::emit(&app, "state-changed", "idle");
                    cleanup_placeholder(&app_state);
                    return;
                }
                Err(e) => {
                    log::error!("Auto-stop: failed to stop recording: {}", e);
                    app_state.set_state(STATE_IDLE);
                    let _ = tauri::Emitter::emit(&app, "state-changed", "idle");
                    let _ = tauri::Emitter::emit(&app, "pipeline-error", e.to_string());
                    cleanup_placeholder(&app_state);
                    return;
                }
            }
        };

        finalize_recording(app, audio).await;
    });
}
