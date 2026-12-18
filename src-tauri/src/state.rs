use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use rusqlite::Connection;

use crate::rewrite::local_llm::LocalLlmEngine;
use crate::transcribe::local::parakeet::ParakeetEngine;
use crate::transcribe::local::whisper::WhisperEngine;

pub const STATE_IDLE: u8 = 0;
pub const STATE_RECORDING: u8 = 1;
pub const STATE_PROCESSING: u8 = 2;

pub struct AppState {
    pub db: Mutex<Connection>,
    pub http_client: reqwest::Client,
    pub recording_state: AtomicU8,
    pub run_generation: AtomicU64,
    /// Monotonic counter invalidating older idle-unload timers whenever a new
    /// recording starts, finishes, or the idle-unload preference changes.
    pub model_idle_generation: AtomicU64,
    /// Lazily-loaded local Parakeet engine. ~300 MB of ONNX weights, so we
    /// load once on first use and reuse across pipeline runs. Keyed by
    /// `LocalModelSpec.id` so switching between v2 and v3 invalidates the
    /// cache.
    pub parakeet_engine: Mutex<Option<(String, Arc<ParakeetEngine>)>>,
    /// One persistent native worker, preloaded only while local Whisper is selected.
    pub whisper_engine: tokio::sync::Mutex<Option<WhisperEngine>>,
    /// Lazily-loaded local LLM (llama.cpp). Keyed by `LocalModelSpec.id` so
    /// the cache is invalidated when the user switches between e.g. Llama 3.2
    /// and Gemma 3.
    pub local_llm: Mutex<Option<(String, Arc<LocalLlmEngine>)>>,
    /// Grapheme-count of the placeholder emoji (🎙️ at record-start, swapped
    /// to ✏️ on hotkey release) that the handler typed into the focused
    /// text field. Consumed by the pipeline deliver step (replaced with the
    /// final rewrite) or the pipeline outer cleanup (deleted on failure /
    /// empty rewrite). Always 1 in practice — kept as a usize for future
    /// flexibility if we go back to a multi-grapheme placeholder.
    pub pending_placeholder: Mutex<Option<usize>>,
    /// When the user ended the recording (hotkey release, second toggle
    /// press, manual stop or max-duration auto-stop). The pipeline measures
    /// release-to-text latency from here once the text is delivered.
    pub released_at: Mutex<Option<std::time::Instant>>,
}

impl AppState {
    pub fn new(db: Connection) -> Self {
        Self {
            db: Mutex::new(db),
            http_client: reqwest::Client::new(),
            recording_state: AtomicU8::new(STATE_IDLE),
            run_generation: AtomicU64::new(0),
            model_idle_generation: AtomicU64::new(0),
            parakeet_engine: Mutex::new(None),
            whisper_engine: tokio::sync::Mutex::new(None),
            local_llm: Mutex::new(None),
            pending_placeholder: Mutex::new(None),
            released_at: Mutex::new(None),
        }
    }

    pub fn get_state(&self) -> u8 {
        self.recording_state.load(Ordering::Relaxed)
    }

    pub fn set_state(&self, state: u8) {
        self.recording_state.store(state, Ordering::Relaxed);
    }

    pub fn is_idle(&self) -> bool {
        self.get_state() == STATE_IDLE
    }

    pub fn is_recording(&self) -> bool {
        self.get_state() == STATE_RECORDING
    }

    pub fn begin_processing_run(&self) -> u64 {
        self.run_generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn cancel_current_run(&self) {
        self.run_generation.fetch_add(1, Ordering::SeqCst);
    }

    pub fn is_run_current(&self, run_id: u64) -> bool {
        self.run_generation.load(Ordering::SeqCst) == run_id
    }

    pub fn bump_model_idle_generation(&self) -> u64 {
        self.model_idle_generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn is_model_idle_generation(&self, generation: u64) -> bool {
        self.model_idle_generation.load(Ordering::SeqCst) == generation
    }
}
