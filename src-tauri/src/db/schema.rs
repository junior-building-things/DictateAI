use rusqlite::Connection;

use crate::error::AppResult;

pub fn run_migrations(conn: &Connection) -> AppResult<()> {
    // Migrations replay on every launch; seed vocabulary only on a fresh DB
    // so terms the user deleted don't come back.
    let fresh_vocabulary: bool = conn.query_row(
        "SELECT NOT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'vocabulary')",
        [],
        |row| row.get(0),
    )?;

    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS transcription_history (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            raw_text    TEXT NOT NULL,
            rewritten   TEXT NOT NULL,
            model_used  TEXT NOT NULL DEFAULT '',
            duration_ms INTEGER NOT NULL DEFAULT 0,
            created_at  TEXT NOT NULL DEFAULT (datetime('now')),
            favorited   INTEGER NOT NULL DEFAULT 0,
            tokens      INTEGER NOT NULL DEFAULT 0,
            cost_usd    REAL NOT NULL DEFAULT 0
        );

        CREATE INDEX IF NOT EXISTS idx_history_created_at
            ON transcription_history(created_at DESC);

        CREATE TABLE IF NOT EXISTS vocabulary (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            term        TEXT NOT NULL UNIQUE,
            phonetic    TEXT,
            definition  TEXT,
            category    TEXT DEFAULT 'general',
            use_count   INTEGER NOT NULL DEFAULT 0,
            created_at  TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at  TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE INDEX IF NOT EXISTS idx_vocabulary_term
            ON vocabulary(term);

        CREATE TABLE IF NOT EXISTS settings (
            key         TEXT PRIMARY KEY,
            value       TEXT NOT NULL,
            updated_at  TEXT NOT NULL DEFAULT (datetime('now'))
        );

        INSERT OR IGNORE INTO settings (key, value) VALUES
            ('alibaba_api_key', ''),
            ('alibaba_base_url', 'https://dashscope-intl.aliyuncs.com/compatible-mode/v1'),
            ('gemini_api_key', ''),
            ('groq_api_key', ''),
            ('cerebras_api_key', ''),
            ('rewrite_model', 'gemini-3.5-flash-lite'),
            ('rewrite_thinking_level', 'minimal'),
            ('rewrite_provider', 'Google'),
            ('rewrite_system_prompt', ''),
            ('rewrite_tone', 'neutral'),
            ('rewrite_use_vocabulary', 'true'),
            ('rewrite_use_favorites', 'false'),
            ('rewrite_remove_filler', 'true'),
            ('rewrite_remove_repeats', 'true'),
            ('rewrite_remove_corrections', 'true'),
            ('rewrite_preserve_wording', 'false'),
            ('rewrite_add_punctuation', 'true'),
            ('hotkey', 'Right Option'),
            ('hotkey_mode', 'hold'),
            ('speech_model', 'whisper-large-v3-turbo'),
            ('speech_provider', 'Groq'),
            ('speech_deepgram_api_key', ''),
            ('speech_nvidia_api_key', ''),
            ('speech_nvidia_base_url', 'http://127.0.0.1:9000'),
            ('speech_openai_api_key', ''),
            ('speech_google_api_key', ''),
            ('speech_google_project_id', ''),
            ('speech_google_region', 'us'),
            ('speech_doubao_access_token', ''),
            ('speech_doubao_app_id', ''),
            ('speech_doubao_cluster', 'byteplus_input'),
            ('language', 'en'),
            ('interface_language', 'en'),
            ('translation_language', 'same'),
            ('max_history_context', '10'),
            ('auto_copy', 'true'),
            ('auto_paste', 'true'),
            ('auto_add_vocabulary', 'true'),
            ('unload_local_model_when_idle', 'false'),
            ('sound_enabled', 'true'),
            ('max_recording_seconds', '1200');

        -- Bump the old 2-minute cap to 20 minutes for existing installs.
        -- There's no UI for this key, so a stored '120' is always the prior
        -- default rather than a deliberate user choice.
        UPDATE settings SET value = '1200'
            WHERE key = 'max_recording_seconds' AND value = '120';

        -- 'NVIDIA' is also the live provider for local Parakeet, so only
        -- migrate it when the model isn't one of the local parakeet-* ids.
        UPDATE settings SET value = 'OpenAI'
            WHERE key = 'speech_provider'
              AND (value IN ('Browser', 'Doubao', 'BytePlus')
                   OR (value = 'NVIDIA'
                       AND COALESCE((SELECT value FROM settings WHERE key = 'speech_model'), '')
                           NOT LIKE 'parakeet-%'));

        UPDATE settings SET value = 'gpt-transcribe'
            WHERE key = 'speech_model'
              AND value IN ('', 'nvidia-parakeet-tdt-0.6b-v2', 'nvidia-canary-qwen-2.5b', 'doubao-byteplus');

        -- OpenAI shuts down gpt-4o(-mini)-transcribe on 2027-02-26.
        UPDATE settings SET value = 'gpt-transcribe'
            WHERE key = 'speech_model'
              AND value IN ('gpt-4o-transcribe', 'gpt-4o-mini-transcribe');

        UPDATE settings SET value = 'nova-3'
            WHERE key = 'speech_model'
              AND value = 'deepgram-nova-3';

        UPDATE settings SET value = 'chirp_3'
            WHERE key = 'speech_model'
              AND value = 'google-chirp-3';

        -- Alibaba speech was removed; keep provider and model consistent.
        UPDATE settings SET value = 'Groq'
            WHERE key = 'speech_provider'
              AND (SELECT value FROM settings WHERE key = 'speech_model')
                  IN ('qwen3-asr-flash', 'alibaba-qwen3-asr-flash');

        UPDATE settings SET value = 'whisper-large-v3-turbo'
            WHERE key = 'speech_model'
              AND value IN ('qwen3-asr-flash', 'alibaba-qwen3-asr-flash');

        UPDATE settings SET value = 'Google'
            WHERE key = 'rewrite_provider'
              AND value = 'Local Cleanup';

        -- OpenAI shuts down gpt-5-mini / gpt-5-nano on 2026-12-11 and names
        -- GPT-6.1 Terra / GPT-6 Luna as their replacements.
        UPDATE settings SET value = 'gpt-6.1-terra'
            WHERE key = 'rewrite_model'
              AND value IN ('gpt-4o-mini', 'gpt-4.1', 'gpt-4.1-mini', 'gpt-5-mini');

        UPDATE settings SET value = 'gpt-6-luna'
            WHERE key = 'rewrite_model'
              AND value IN ('gpt-4.1-nano', 'gpt-5-nano');

        -- Groq moved its Llama models to Enterprise-only.
        UPDATE settings SET value = 'openai/gpt-oss-20b'
            WHERE key = 'rewrite_model'
              AND value = 'llama-3.1-8b-instant';

        UPDATE settings SET value = 'openai/gpt-oss-120b'
            WHERE key = 'rewrite_model'
              AND value = 'llama-3.3-70b-versatile';

        UPDATE settings SET value = 'qwen2.5-7b-instruct'
            WHERE key = 'rewrite_model'
              AND value = 'qwen3-8b';

        -- Migrate users off the bundled Llama 3.2 1B and Gemma 3 1B local
        -- rewrites (catalog entries removed). Land them on Apple Foundation
        -- Models, which is the closest in-spirit on-device replacement.
        UPDATE settings SET value = 'apple-fm-system'
            WHERE key = 'rewrite_model'
              AND value IN ('llama-3.2-1b-instruct-q4km', 'gemma-3-1b-it-q4km', 'local-llm');

        -- Speech: 'Local' provider replaced by per-vendor names. Parakeet is
        -- legacy local speech model, so the old 'Local' value implies NVIDIA.
        UPDATE settings SET value = 'NVIDIA'
            WHERE key = 'speech_provider'
              AND value = 'Local';

        -- Rewrite: 'Local' was either Apple FM or one of the now-removed
        -- llama.cpp GGUFs. Both end up at Apple now.
        UPDATE settings SET value = 'Apple'
            WHERE key = 'rewrite_provider'
              AND value = 'Local';

        -- Gemini 2.5 Flash-Lite is closed to new API users and 3.1 Flash-Lite
        -- shuts down 2027-05-07; Google names 3.5 Flash-Lite as the successor.
        UPDATE settings SET value = 'gemini-3.5-flash-lite'
            WHERE key = 'rewrite_model'
              AND value IN ('gemini-2.5-flash-lite', 'gemini-3.1-flash-lite', 'gemini-3.1-flash-lite-preview');
        ",
    )?;

    if fresh_vocabulary {
        conn.execute_batch(
            "INSERT OR IGNORE INTO vocabulary (term, phonetic, definition, category) VALUES
                ('Aeolus', 'A-less', 'An internal dashboarding tool.', 'company'),
                ('Doubao', 'Doe-bao', 'AI model and chatbot platform by ByteDance.', 'company');",
        )?;
    }

    ensure_history_favorited_column(conn)?;
    ensure_history_usage_columns(conn)?;
    ensure_history_latency_column(conn)?;

    Ok(())
}

fn ensure_history_latency_column(conn: &Connection) -> AppResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(transcription_history)")?;
    let columns = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;

    if !columns.iter().any(|column| column == "latency_ms") {
        conn.execute(
            "ALTER TABLE transcription_history ADD COLUMN latency_ms INTEGER",
            [],
        )?;
    }

    if !columns.iter().any(|column| column == "latency_breakdown") {
        conn.execute(
            "ALTER TABLE transcription_history ADD COLUMN latency_breakdown TEXT",
            [],
        )?;
    }

    Ok(())
}

fn ensure_history_favorited_column(conn: &Connection) -> AppResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(transcription_history)")?;
    let columns = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;

    if !columns.iter().any(|column| column == "favorited") {
        conn.execute(
            "ALTER TABLE transcription_history ADD COLUMN favorited INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }

    Ok(())
}

/// Backfill `tokens` and `cost_usd` columns on databases created before
/// usage telemetry was added. New rows go in with non-zero values for
/// API providers; existing rows stay at 0 (we have no way to compute
/// past costs after the fact).
fn ensure_history_usage_columns(conn: &Connection) -> AppResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(transcription_history)")?;
    let columns = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;

    if !columns.iter().any(|column| column == "tokens") {
        conn.execute(
            "ALTER TABLE transcription_history ADD COLUMN tokens INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    if !columns.iter().any(|column| column == "cost_usd") {
        conn.execute(
            "ALTER TABLE transcription_history ADD COLUMN cost_usd REAL NOT NULL DEFAULT 0",
            [],
        )?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider_after_migrations(speech_model: &str) -> String {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        conn.execute(
            "UPDATE settings SET value = 'NVIDIA' WHERE key = 'speech_provider'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE settings SET value = ?1 WHERE key = 'speech_model'",
            [speech_model],
        )
        .unwrap();
        // Migrations replay on every launch.
        run_migrations(&conn).unwrap();
        conn.query_row(
            "SELECT value FROM settings WHERE key = 'speech_provider'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    }

    #[test]
    fn local_parakeet_provider_survives_relaunch() {
        assert_eq!(provider_after_migrations("parakeet-tdt-0.6b-v2-int8"), "NVIDIA");
        assert_eq!(provider_after_migrations("parakeet-tdt-0.6b-v3-int8"), "NVIDIA");
    }

    #[test]
    fn retired_alibaba_speech_migrates_without_changing_alibaba_rewrite() {
        for model in ["qwen3-asr-flash", "alibaba-qwen3-asr-flash"] {
            let conn = Connection::open_in_memory().unwrap();
            run_migrations(&conn).unwrap();
            conn.execute("UPDATE settings SET value = 'Alibaba' WHERE key IN ('speech_provider', 'rewrite_provider')", []).unwrap();
            conn.execute("UPDATE settings SET value = ?1 WHERE key = 'speech_model'", [model]).unwrap();
            conn.execute("UPDATE settings SET value = 'qwen2.5-7b-instruct' WHERE key = 'rewrite_model'", []).unwrap();
            run_migrations(&conn).unwrap();
            let get = |key: &str| -> String {
                conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0)).unwrap()
            };
            assert_eq!(get("speech_provider"), "Groq");
            assert_eq!(get("speech_model"), "whisper-large-v3-turbo");
            assert_eq!(get("rewrite_provider"), "Alibaba");
            assert_eq!(get("rewrite_model"), "qwen2.5-7b-instruct");
        }
    }

    #[test]
    fn local_whisper_selection_survives_relaunch_without_changing_defaults() {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        conn.execute("UPDATE settings SET value = 'OpenAI' WHERE key = 'speech_provider'", []).unwrap();
        conn.execute("UPDATE settings SET value = 'whisper-large-v3-turbo-local' WHERE key = 'speech_model'", []).unwrap();
        run_migrations(&conn).unwrap();
        let get = |key: &str| -> String {
            conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0)).unwrap()
        };
        assert_eq!(get("speech_model"), "whisper-large-v3-turbo-local");
        assert_eq!(get("speech_provider"), "OpenAI");
        assert_eq!(get("speech_openai_api_key"), "");
        assert_eq!(crate::pricing::speech_cost_usd("whisper-large-v3-turbo-local", 10000), 0.0);
    }

    #[test]
    fn deleted_seed_vocabulary_stays_deleted() {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        conn.execute("DELETE FROM vocabulary WHERE term = 'Aeolus'", []).unwrap();
        run_migrations(&conn).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM vocabulary WHERE term = 'Aeolus'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn retired_models_migrate_to_replacements() {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        let get = |key: &str| -> String {
            conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0)).unwrap()
        };
        for (old, new) in [
            ("gpt-5-nano", "gpt-6-luna"),
            ("gpt-5-mini", "gpt-6.1-terra"),
            ("llama-3.1-8b-instant", "openai/gpt-oss-20b"),
            ("llama-3.3-70b-versatile", "openai/gpt-oss-120b"),
            ("gemini-2.5-flash-lite", "gemini-3.5-flash-lite"),
            ("gemini-3.1-flash-lite", "gemini-3.5-flash-lite"),
        ] {
            conn.execute("UPDATE settings SET value = ?1 WHERE key = 'rewrite_model'", [old]).unwrap();
            run_migrations(&conn).unwrap();
            assert_eq!(get("rewrite_model"), new, "{}", old);
        }
        conn.execute("UPDATE settings SET value = 'gpt-4o-mini-transcribe' WHERE key = 'speech_model'", []).unwrap();
        run_migrations(&conn).unwrap();
        assert_eq!(get("speech_model"), "gpt-transcribe");
    }

    #[test]
    fn cerebras_selection_survives_relaunch_without_changing_defaults() {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        let get = |key: &str| -> String {
            conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0)).unwrap()
        };
        assert_eq!(get("rewrite_provider"), "Google");
        assert_eq!(get("cerebras_api_key"), "");
        conn.execute("UPDATE settings SET value = 'Cerebras' WHERE key = 'rewrite_provider'", []).unwrap();
        conn.execute("UPDATE settings SET value = 'qwen-3.8-27b' WHERE key = 'rewrite_model'", []).unwrap();
        run_migrations(&conn).unwrap();
        assert_eq!(get("rewrite_provider"), "Cerebras");
        assert_eq!(get("rewrite_model"), "qwen-3.8-27b");
    }

    #[test]
    fn history_round_trips_latency() {
        use crate::db::history;
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        let id = history::insert_entry(&conn, "raw", "clean", "m", 1000, 0, 0.0).unwrap();
        let (entries, _) = history::get_page(&conn, 0, 10).unwrap();
        assert_eq!(entries[0].latency_ms, None);
        assert_eq!(entries[0].latency_breakdown, None);
        history::set_latency(&conn, id, 842, None).unwrap();
        let (entries, _) = history::get_page(&conn, 0, 10).unwrap();
        assert_eq!(entries[0].latency_ms, Some(842));
        assert_eq!(entries[0].latency_breakdown, None);
    }

    #[test]
    fn history_round_trips_latency_breakdown() {
        use crate::db::history::{self, LatencyBreakdown};
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        let id = history::insert_entry(&conn, "raw", "clean", "m", 1000, 0, 0.0).unwrap();
        let breakdown = LatencyBreakdown {
            audio_preparation_ms: 2,
            speech_request_ms: 500,
            rewrite_preparation_ms: 3,
            rewrite_request_ms: 300,
            history_saving_ms: 4,
            text_delivery_ms: 30,
            other_ms: 3,
        };
        assert_eq!(breakdown.measured_ms() + breakdown.other_ms, 842);
        history::set_latency(&conn, id, 842, Some(&breakdown)).unwrap();
        run_migrations(&conn).unwrap();
        let (entries, _) = history::get_page(&conn, 0, 10).unwrap();
        assert_eq!(entries[0].latency_ms, Some(842));
        assert_eq!(entries[0].latency_breakdown, Some(breakdown));
        let json = serde_json::to_value(&entries[0]).unwrap();
        assert_eq!(json["latency_breakdown"]["speech_request_ms"], 500);
    }

    #[test]
    fn latency_breakdown_migration_preserves_legacy_history() {
        use crate::db::history;
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        let id = history::insert_entry(&conn, "raw", "clean", "m", 1000, 0, 0.0).unwrap();
        history::set_latency(&conn, id, 842, None).unwrap();
        conn.execute("ALTER TABLE transcription_history DROP COLUMN latency_breakdown", []).unwrap();
        run_migrations(&conn).unwrap();
        let (entries, _) = history::get_page(&conn, 0, 10).unwrap();
        assert_eq!(entries[0].raw_text, "raw");
        assert_eq!(entries[0].latency_ms, Some(842));
        assert_eq!(entries[0].latency_breakdown, None);
    }

    #[test]
    fn legacy_nvidia_cloud_provider_still_migrates() {
        assert_eq!(provider_after_migrations("nvidia-parakeet-tdt-0.6b-v2"), "OpenAI");
    }
}
