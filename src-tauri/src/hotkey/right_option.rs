//! Right-Option-key hotkey detector for macOS.
//!
//! macOS's standard hotkey registration (Carbon `RegisterEventHotKey`, used
//! by `tauri-plugin-global-shortcut`) doesn't accept modifier-only bindings
//! like bare right-Option. This module installs `NSEvent` monitors instead
//! — both a *global* monitor (catches events from other apps) and a *local*
//! monitor (catches events delivered to DictateAI's own windows). Together
//! they fire reliably regardless of which app has focus.
//!
//! ### State machine
//!
//! When right-Option goes down we enter `Held { cancelled: false, ... }`.
//! Any other key pressed while we're in that state flips `cancelled = true`
//! and aborts any recording started on that key-down — so right-Option
//! continues to work as a normal modifier for character input (option-L for
//! ¬, etc.). When right-Option goes up we dispatch based on cancellation
//! status and the user's hotkey_mode setting:
//!
//!   | mode    | clean release           | cancelled release |
//!   |---------|-------------------------|-------------------|
//!   | hold    | stop + run pipeline     | already aborted   |
//!   | toggle  | keep starting / stop    | already aborted   |
//!
//! In both modes, starting from idle begins recording on key-down so the
//! mic opens during the tap rather than after release. In toggle mode the
//! `"Listening..."` placeholder waits for clean release so modifier combos
//! never type into the focused field.

#![cfg(target_os = "macos")]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block::ConcreteBlock;
use objc::runtime::Object;
use objc::{class, msg_send, sel, sel_impl};
use tauri::{AppHandle, Manager};

use crate::db::settings;
use crate::hotkey::handler::{self, HotkeyState};
use crate::state::AppState;

/// `kVK_RightOption` from `<HIToolbox/Events.h>`. The left side is `0x3A`.
const KVK_RIGHT_OPTION: u16 = 0x3D;

/// `NSEventMaskFlagsChanged` = `1 << NSEventTypeFlagsChanged` = `1 << 12`.
/// `NSEventMaskKeyDown`     = `1 << NSEventTypeKeyDown`     = `1 << 10`.
const NSEVENT_MASK_FLAGS_CHANGED: u64 = 1 << 12;
const NSEVENT_MASK_KEY_DOWN: u64 = 1 << 10;
const NSEVENT_TYPE_KEY_DOWN: u64 = 10;
const NSEVENT_TYPE_FLAGS_CHANGED: u64 = 12;

/// Device-dependent right-Option flag bit (`NX_DEVICERALTKEYMASK` from
/// `<IOKit/hidsystem/IOLLEvent.h>`). Distinct from `kCGEventFlagMaskAlternate`
/// which doesn't differentiate left from right.
const RIGHT_ALT_FLAG_BIT: u64 = 0x40;

/// Held in `app.manage(...)` as Tauri-managed state so commands can start
/// and stop the monitor at runtime when the user changes their hotkey.
pub struct RightOptionMonitor {
    inner: Mutex<MonitorInner>,
}

struct MonitorInner {
    state: Arc<Mutex<MonitorState>>,
    global_handle: Option<usize>,
    local_handle: Option<usize>,
}

#[derive(Default)]
struct MonitorState {
    held: Option<HeldInfo>,
}

struct HeldInfo {
    #[allow(dead_code)] // kept for future logging / metrics
    started_at: Instant,
    cancelled: bool,
    /// Whether this key-down started a new recording (either hold-mode or the
    /// opening tap of toggle-mode). If cancelled by another key, we abort it.
    started_on_down: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppActivity {
    Idle,
    Recording,
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DownAction {
    TrackOnly,
    StartHold,
    StartToggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpAction {
    None,
    StopAndProcess,
    ScheduleTogglePlaceholder,
    StartToggleFallback,
}

fn app_activity(app_state: &AppState) -> AppActivity {
    if app_state.is_recording() {
        AppActivity::Recording
    } else if app_state.is_idle() {
        AppActivity::Idle
    } else {
        AppActivity::Busy
    }
}

fn decide_down(
    st: &mut MonitorState,
    mode: &str,
    activity: AppActivity,
) -> Option<DownAction> {
    if st.held.is_some() {
        // Autorepeat or duplicate flagsChanged. Ignore — we're already tracking.
        return None;
    }
    let (started_on_down, action) = match (mode, activity) {
        ("hold", AppActivity::Idle) => (true, DownAction::StartHold),
        (_, AppActivity::Idle) => (true, DownAction::StartToggle),
        _ => (false, DownAction::TrackOnly),
    };
    st.held = Some(HeldInfo {
        started_at: Instant::now(),
        cancelled: false,
        started_on_down,
    });
    Some(action)
}

fn decide_cancel(st: &mut MonitorState) -> bool {
    let Some(info) = st.held.as_mut() else {
        return false;
    };
    if info.cancelled {
        return false;
    }
    info.cancelled = true;
    let should_abort = info.started_on_down;
    info.started_on_down = false;
    should_abort
}

fn decide_up(st: &mut MonitorState, mode: &str, activity: AppActivity) -> Option<(HeldInfo, UpAction)> {
    let info = st.held.take()?;
    let action = if info.cancelled {
        UpAction::None
    } else if mode == "hold" {
        if info.started_on_down {
            UpAction::StopAndProcess
        } else {
            UpAction::None
        }
    } else if info.started_on_down {
        if activity == AppActivity::Recording {
            UpAction::ScheduleTogglePlaceholder
        } else {
            UpAction::None
        }
    } else if activity == AppActivity::Recording {
        UpAction::StopAndProcess
    } else if activity == AppActivity::Idle {
        UpAction::StartToggleFallback
    } else {
        UpAction::None
    };
    Some((info, action))
}

impl Default for RightOptionMonitor {
    fn default() -> Self {
        Self {
            inner: Mutex::new(MonitorInner {
                state: Arc::new(Mutex::new(MonitorState::default())),
                global_handle: None,
                local_handle: None,
            }),
        }
    }
}

impl RightOptionMonitor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Install the monitor if it isn't already running. Idempotent.
    pub fn start(&self, app: AppHandle) {
        let mut inner = self.inner.lock().unwrap();
        if inner.global_handle.is_some() {
            return;
        }

        // Reset state — a previous run might have left us mid-press.
        *inner.state.lock().unwrap() = MonitorState::default();

        let mask = NSEVENT_MASK_FLAGS_CHANGED | NSEVENT_MASK_KEY_DOWN;
        let nsevent_class = class!(NSEvent);

        // Global monitor: events for other apps. Handler returns void.
        let state_for_global = Arc::clone(&inner.state);
        let app_for_global = app.clone();
        let global_block = ConcreteBlock::new(move |event: *mut Object| {
            handle_event(&app_for_global, &state_for_global, event);
        });
        let global_block = global_block.copy();
        let global_handle: *mut Object = unsafe {
            msg_send![nsevent_class,
                addGlobalMonitorForEventsMatchingMask: mask
                handler: &*global_block]
        };

        // Local monitor: events for our own windows. Handler returns the
        // event (or nil to swallow it). We pass through unmodified so
        // normal text input in our own UI keeps working.
        let state_for_local = Arc::clone(&inner.state);
        let app_for_local = app.clone();
        let local_block = ConcreteBlock::new(move |event: *mut Object| -> *mut Object {
            handle_event(&app_for_local, &state_for_local, event);
            event
        });
        let local_block = local_block.copy();
        let local_handle: *mut Object = unsafe {
            msg_send![nsevent_class,
                addLocalMonitorForEventsMatchingMask: mask
                handler: &*local_block]
        };

        // The blocks need to outlive `start()`. We leak them intentionally;
        // since the monitor lives for the lifetime of the app (or until
        // `stop()` removes the handlers), this is one-time leak, not a
        // per-event one. The handles themselves are stored as `usize` to
        // sidestep raw-pointer Send/Sync concerns.
        std::mem::forget(global_block);
        std::mem::forget(local_block);

        inner.global_handle = Some(global_handle as usize);
        inner.local_handle = Some(local_handle as usize);
        log::info!("Right-Option monitor: installed");
    }

    /// Tear down the monitor. Idempotent.
    pub fn stop(&self) {
        let mut inner = self.inner.lock().unwrap();
        let nsevent_class = class!(NSEvent);
        if let Some(handle) = inner.global_handle.take() {
            unsafe {
                let obj = handle as *mut Object;
                let _: () = msg_send![nsevent_class, removeMonitor: obj];
            }
        }
        if let Some(handle) = inner.local_handle.take() {
            unsafe {
                let obj = handle as *mut Object;
                let _: () = msg_send![nsevent_class, removeMonitor: obj];
            }
        }
        *inner.state.lock().unwrap() = MonitorState::default();
        log::info!("Right-Option monitor: removed");
    }
}

// Safe because we serialize access via the inner Mutex and the NSEvent
// handles are retained by AppKit; we just hold opaque references.
unsafe impl Send for RightOptionMonitor {}
unsafe impl Sync for RightOptionMonitor {}

fn handle_event(
    app: &AppHandle,
    state: &Arc<Mutex<MonitorState>>,
    event: *mut Object,
) {
    if event.is_null() {
        return;
    }

    let event_type: u64 = unsafe { msg_send![event, type] };

    if event_type == NSEVENT_TYPE_FLAGS_CHANGED {
        let keycode: u16 = unsafe { msg_send![event, keyCode] };
        if keycode == KVK_RIGHT_OPTION {
            let modifier_flags: u64 = unsafe { msg_send![event, modifierFlags] };
            let down = (modifier_flags & RIGHT_ALT_FLAG_BIT) != 0;
            if down {
                on_right_option_down(app, state);
            } else {
                on_right_option_up(app, state);
            }
        } else {
            // Some other modifier (Cmd / Shift / Ctrl / left-Option) was
            // pressed or released. If we're mid-hold, treat it as a
            // cancellation — the user is combining right-Option with
            // other modifiers, not invoking us.
            mark_cancelled(app, state);
        }
    } else if event_type == NSEVENT_TYPE_KEY_DOWN {
        // A regular (non-modifier) key was pressed. Cancellation if we're
        // mid-hold; harmless otherwise.
        mark_cancelled(app, state);
    }
}

fn on_right_option_down(app: &AppHandle, state: &Arc<Mutex<MonitorState>>) {
    let mode = hotkey_mode(app);
    let app_state = app.state::<AppState>();
    let hk = app.state::<HotkeyState>();

    let Some(action) = ({
        let mut st = state.lock().unwrap();
        decide_down(&mut st, &mode, app_activity(&app_state))
    }) else {
        return;
    };

    let started_recording = match action {
        DownAction::StartHold => {
            handler::on_pressed(app, &hk, &app_state);
            app_state.is_recording()
        }
        DownAction::StartToggle => {
            // Start capturing on key-down so the mic wakes up during the tap;
            // defer the placeholder until key-up confirms it wasn't a combo.
            handler::on_pressed_without_placeholder(app, &hk, &app_state);
            app_state.is_recording()
        }
        DownAction::TrackOnly => false,
    };

    if !started_recording && matches!(action, DownAction::StartHold | DownAction::StartToggle) {
        if let Some(info) = state.lock().unwrap().held.as_mut() {
            info.started_on_down = false;
        }
    }

    log::info!(
        "Right-Option DOWN (mode={}, started_recording={})",
        mode, started_recording
    );
}

fn on_right_option_up(app: &AppHandle, state: &Arc<Mutex<MonitorState>>) {
    let mode = hotkey_mode(app);
    let app_state = app.state::<AppState>();
    let hk = app.state::<HotkeyState>();

    let Some((info, action)) = ({
        let mut st = state.lock().unwrap();
        decide_up(&mut st, &mode, app_activity(&app_state))
    }) else {
        // Got an UP without a recorded DOWN — probably the monitor was
        // installed mid-press. Ignore.
        return;
    };

    if info.cancelled {
        // mark_cancelled already aborted the recording (if any) when the
        // other key came in; nothing more to do here.
        log::info!("Right-Option UP: cancelled (modifier-use), no trigger");
        return;
    }

    log::info!(
        "Right-Option UP (mode={}, started_on_down={}, action={:?})",
        mode,
        info.started_on_down,
        action
    );

    match action {
        UpAction::StopAndProcess => {
            if let Some(audio_data) = handler::on_released(app, &hk, &app_state) {
                let app_clone = app.clone();
                tauri::async_runtime::spawn(async move {
                    handler::finalize_recording(app_clone, audio_data).await;
                });
            }
        }
        UpAction::ScheduleTogglePlaceholder => {
            // Right-Option is already released here, so only a brief settle
            // delay is needed before typing the placeholder.
            handler::schedule_recording_placeholder(app, &app_state, Duration::from_millis(50));
        }
        UpAction::StartToggleFallback => {
            handler::on_pressed(app, &hk, &app_state);
        }
        UpAction::None => {}
    }
}

fn mark_cancelled(app: &AppHandle, state: &Arc<Mutex<MonitorState>>) {
    let should_abort = {
        let mut st = state.lock().unwrap();
        decide_cancel(&mut st)
    };
    if should_abort {
        let hk = app.state::<HotkeyState>();
        let app_state = app.state::<AppState>();
        handler::abort_recording(app, &hk, &app_state);
    }
}

fn hotkey_mode(app: &AppHandle) -> String {
    let app_state = app.state::<AppState>();
    let db = app_state.db.lock().unwrap();
    settings::get(&db, "hotkey_mode").unwrap_or_else(|_| "hold".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_starts_on_key_down_and_stops_on_second_tap() {
        let mut st = MonitorState::default();
        assert_eq!(
            decide_down(&mut st, "toggle", AppActivity::Idle),
            Some(DownAction::StartToggle)
        );
        // Duplicate flagsChanged while held is ignored.
        assert_eq!(decide_down(&mut st, "toggle", AppActivity::Recording), None);
        // Clean release keeps recording and schedules the placeholder.
        assert_eq!(
            decide_up(&mut st, "toggle", AppActivity::Recording).map(|(_, a)| a),
            Some(UpAction::ScheduleTogglePlaceholder)
        );

        // Second tap stops and processes on release.
        assert_eq!(
            decide_down(&mut st, "toggle", AppActivity::Recording),
            Some(DownAction::TrackOnly)
        );
        assert_eq!(
            decide_up(&mut st, "toggle", AppActivity::Recording).map(|(_, a)| a),
            Some(UpAction::StopAndProcess)
        );
    }

    #[test]
    fn toggle_modifier_combo_aborts_start_tap_without_affecting_active_recording() {
        let mut st = MonitorState::default();
        assert_eq!(
            decide_down(&mut st, "toggle", AppActivity::Idle),
            Some(DownAction::StartToggle)
        );
        assert!(decide_cancel(&mut st));
        assert!(!decide_cancel(&mut st));
        assert_eq!(
            decide_up(&mut st, "toggle", AppActivity::Idle).map(|(_, a)| a),
            Some(UpAction::None)
        );

        // Modifier combo while already recording must not abort or stop it.
        assert_eq!(
            decide_down(&mut st, "toggle", AppActivity::Recording),
            Some(DownAction::TrackOnly)
        );
        assert!(!decide_cancel(&mut st));
        assert_eq!(
            decide_up(&mut st, "toggle", AppActivity::Recording).map(|(_, a)| a),
            Some(UpAction::None)
        );
    }

    #[test]
    fn hold_starts_on_down_stops_on_up_and_aborts_on_cancel() {
        let mut st = MonitorState::default();
        assert_eq!(
            decide_down(&mut st, "hold", AppActivity::Idle),
            Some(DownAction::StartHold)
        );
        assert_eq!(
            decide_up(&mut st, "hold", AppActivity::Recording).map(|(_, a)| a),
            Some(UpAction::StopAndProcess)
        );

        assert_eq!(
            decide_down(&mut st, "hold", AppActivity::Idle),
            Some(DownAction::StartHold)
        );
        assert!(decide_cancel(&mut st));
        assert_eq!(
            decide_up(&mut st, "hold", AppActivity::Idle).map(|(_, a)| a),
            Some(UpAction::None)
        );
    }
}
