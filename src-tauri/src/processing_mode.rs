use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::db::settings;
use crate::state::AppState;
use crate::transcribe::local::download::{model_dir, parakeet_spec_for, LocalModelSpec};
use crate::transcribe::local::parakeet::ParakeetModelPaths;
use crate::transcribe::local::{download::WHISPER_LARGE_V3_TURBO, whisper};

/// Snapshot of whether the currently-selected speech and rewrite providers
/// have everything they need to run a dictation end-to-end. Surfaced to
/// the Dashboard so it can swap the "Tap/Hold ⌘A to dictate." headline
/// for "Configure speech/rewrite model to start dictating." when one of
/// the halves is missing a key or local model. Camel-cased on the wire to
/// match the rest of the JS API.
#[derive(Debug, Serialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct ProcessingModeStatus {
    pub speech_ready: bool,
    pub rewrite_ready: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeResolution;

/// Resolve the currently-selected Parakeet spec, if any. Returns `None` when
/// the user is on a non-Parakeet speech model.
pub fn selected_parakeet_spec(state: &AppState) -> Option<&'static LocalModelSpec> {
    let speech_model = {
        let db = state.db.lock().unwrap();
        settings::get(&db, "speech_model").unwrap_or_default()
    };
    parakeet_spec_for(&speech_model)
}

pub fn resolve(app: &AppHandle, state: &AppState) -> Option<ModeResolution> {
    let (
        speech_model,
        deepgram_api_key,
        google_api_key,
        google_project_id,
        alibaba_api_key,
        openai_api_key,
        groq_api_key,
        doubao_access_token,
        doubao_app_id,
    ) = {
        let db = state.db.lock().unwrap();
        (
            settings::get(&db, "speech_model")
                .unwrap_or_else(|_| "gpt-transcribe".to_string()),
            settings::get(&db, "speech_deepgram_api_key").unwrap_or_default(),
            settings::get(&db, "speech_google_api_key").unwrap_or_default(),
            settings::get(&db, "speech_google_project_id").unwrap_or_default(),
            settings::get(&db, "alibaba_api_key").unwrap_or_default(),
            settings::get(&db, "speech_openai_api_key").unwrap_or_default(),
            settings::get(&db, "speech_groq_api_key").unwrap_or_default(),
            settings::get(&db, "speech_doubao_access_token").unwrap_or_default(),
            settings::get(&db, "speech_doubao_app_id").unwrap_or_default(),
        )
    };

    let ready = match speech_model.as_str() {
        model if model == WHISPER_LARGE_V3_TURBO.id => whisper::ready(app),
        "nova-3" => !deepgram_api_key.trim().is_empty(),
        "gpt-transcribe" => !openai_api_key.trim().is_empty(),
        "whisper-large-v3" | "whisper-large-v3-turbo" => !groq_api_key.trim().is_empty(),
        "chirp_3" => !google_api_key.trim().is_empty() && !google_project_id.trim().is_empty(),
        "qwen3-asr-flash" => !alibaba_api_key.trim().is_empty(),
        "doubao-byteplus" => {
            !doubao_access_token.trim().is_empty() && !doubao_app_id.trim().is_empty()
        }
        other => parakeet_spec_for(other)
            .map(|spec| parakeet_spec_ready(app, spec))
            .unwrap_or(false),
    };

    ready.then_some(ModeResolution)
}

/// True when the requested Parakeet spec's model files are present on disk.
pub fn parakeet_spec_ready(app: &AppHandle, spec: &LocalModelSpec) -> bool {
    let Some(dir) = parakeet_spec_dir(app, spec) else {
        return false;
    };
    ParakeetModelPaths::new(dir).is_complete()
}

pub fn parakeet_spec_dir(
    app: &AppHandle,
    spec: &LocalModelSpec,
) -> Option<std::path::PathBuf> {
    let app_data_dir = app.path().app_data_dir().ok()?;
    Some(model_dir(&app_data_dir, spec))
}

/// Whether the currently-selected rewrite provider has the credential /
/// availability it needs to run. Apple FM is treated as always-ready here
/// (we let it fall back at run-time if the helper isn't built or the OS
/// model is downloading) — the Dashboard's intent is "the user has to do
/// something in Settings", and there's nothing the user can configure for
/// Apple FM from Settings other than picking it.
fn rewrite_ready(state: &AppState) -> bool {
    let (provider, openai_key, gemini_key, groq_key, cerebras_key, alibaba_key) = {
        let db = state.db.lock().unwrap();
        (
            settings::get(&db, "rewrite_provider").unwrap_or_default(),
            settings::get(&db, "speech_openai_api_key").unwrap_or_default(),
            settings::get(&db, "gemini_api_key").unwrap_or_default(),
            settings::get(&db, "groq_api_key").unwrap_or_default(),
            settings::get(&db, "cerebras_api_key").unwrap_or_default(),
            settings::get(&db, "alibaba_api_key").unwrap_or_default(),
        )
    };
    match provider.as_str() {
        "OpenAI" => !openai_key.trim().is_empty(),
        "Google" => !gemini_key.trim().is_empty(),
        "Groq" => !groq_key.trim().is_empty(),
        "Cerebras" => !cerebras_key.trim().is_empty(),
        "Alibaba" => !alibaba_key.trim().is_empty(),
        // Apple FM and the legacy "Local" path — assume ready; the pipeline
        // already falls back to raw text if Apple FM can't run, so the
        // Dashboard doesn't need to gate the hero on Apple-FM availability.
        _ => true,
    }
}

/// Why the selected Parakeet model can't transcribe the spoken language, if
/// it can't. v2 is English-only; v3 covers 25 European languages but not
/// Chinese. Fed the wrong language, both emit garbled Latin-script text.
pub fn parakeet_language_error(state: &AppState) -> Option<String> {
    let (speech_model, language) = {
        let db = state.db.lock().unwrap();
        (
            settings::get(&db, "speech_model").unwrap_or_default(),
            settings::get(&db, "language").unwrap_or_else(|_| "en".into()),
        )
    };
    let supported: &[&str] = match speech_model.as_str() {
        "parakeet-tdt-0.6b-v2-int8" => &["en"],
        "parakeet-tdt-0.6b-v3-int8" => &[
            "bg", "cs", "da", "de", "el", "en", "es", "et", "fi", "fr", "hr", "hu", "it",
            "lt", "lv", "mt", "nl", "pl", "pt", "ro", "ru", "sk", "sl", "sv", "uk",
        ],
        _ => return None,
    };
    let base = language.split(['-', '_']).next().unwrap_or("").to_lowercase();
    if supported.contains(&base.as_str()) {
        None
    } else {
        Some(format!(
            "{} can't transcribe the selected spoken language ({}). Pick another speech model in Settings.",
            speech_model, language
        ))
    }
}

/// Combined status snapshot for the Dashboard.
pub fn status(app: &AppHandle, state: &AppState) -> ProcessingModeStatus {
    ProcessingModeStatus {
        speech_ready: resolve(app, state).is_some() && parakeet_language_error(state).is_none(),
        rewrite_ready: rewrite_ready(state),
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;

    #[test]
    fn cerebras_requires_its_own_key() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::schema::run_migrations(&db).unwrap();
        settings::set(&db, "rewrite_provider", "Cerebras").unwrap();
        settings::set(&db, "groq_api_key", "test-groq-key").unwrap();
        let state = AppState::new(db);
        assert!(!rewrite_ready(&state));
        settings::set(&state.db.lock().unwrap(), "cerebras_api_key", "test-cerebras-key").unwrap();
        assert!(rewrite_ready(&state));
        settings::set(&state.db.lock().unwrap(), "cerebras_api_key", " ").unwrap();
        assert!(!rewrite_ready(&state));
    }
}
