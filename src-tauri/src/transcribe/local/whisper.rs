use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use tauri::{AppHandle, Manager};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

use super::download::{direct_file_path, WHISPER_LARGE_V3_TURBO};
use crate::db::settings;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

const WORKER_TIMEOUT: Duration = Duration::from_secs(60);
const MODEL_BYTES: u64 = 1_624_555_275;

#[derive(Deserialize)]
struct Response {
    ready: bool,
    text: Option<String>,
    error: Option<String>,
}

pub struct WhisperEngine {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl WhisperEngine {
    async fn start(model_path: &Path) -> AppResult<Self> {
        let helper = helper_path().ok_or_else(|| {
            AppError::Config(
                "Local Whisper is unavailable in this build. Install the macOS version.".into(),
            )
        })?;
        let mut child = Command::new(helper)
            .arg(model_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Native backend diagnostics must never log dictated text.
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| AppError::Config("Whisper input unavailable".into()))?;
        let output = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| AppError::Config("Whisper output unavailable".into()))?,
        );
        let mut engine = Self {
            child,
            input,
            output,
        };
        let response = timeout(WORKER_TIMEOUT, engine.read_response())
            .await
            .map_err(|_| AppError::Transcription("Local Whisper preload timed out".into()))??;
        if !response.ready {
            return Err(AppError::Transcription(
                "Local Whisper could not preload".into(),
            ));
        }
        Ok(engine)
    }

    async fn read_response(&mut self) -> AppResult<Response> {
        let mut line = String::new();
        if self.output.read_line(&mut line).await? == 0 {
            return Err(AppError::Transcription(
                "Local Whisper worker stopped".into(),
            ));
        }
        let response: Response = serde_json::from_str(&line)
            .map_err(|_| AppError::Transcription("Invalid local Whisper response".into()))?;
        if let Some(error) = &response.error {
            return Err(AppError::Transcription(error.clone()));
        }
        Ok(response)
    }

    async fn transcribe(
        &mut self,
        wav: &[u8],
        language: &str,
        prompt: Option<&str>,
    ) -> AppResult<String> {
        let mut payload = serde_json::json!({
            "audio": STANDARD.encode(wav),
            "language": language,
        });
        if let Some(prompt) = prompt.map(str::trim).filter(|p| !p.is_empty()) {
            payload["prompt"] = serde_json::Value::String(prompt.to_string());
        }
        let mut request = serde_json::to_vec(&payload)?;
        request.push(b'\n');
        self.input.write_all(&request).await?;
        self.input.flush().await?;
        self.read_response()
            .await?
            .text
            .ok_or_else(|| AppError::Transcription("Local Whisper returned no transcript".into()))
    }
}

pub fn helper_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(contents) = exe.parent().and_then(Path::parent) {
                let bundled = contents.join("Resources/binaries/whisper-helper");
                if bundled.is_file() {
                    return Some(bundled);
                }
            }
        }
        if let Some(path) = option_env!("WHISPER_HELPER_PATH") {
            let path = PathBuf::from(path);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

pub fn model_complete(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    if file
        .metadata()
        .map_or(true, |meta| meta.len() != MODEL_BYTES)
    {
        return false;
    }
    let mut magic = [0; 4];
    file.read_exact(&mut magic).is_ok() && magic == *b"lmgg"
}

fn model_path(app: &AppHandle) -> AppResult<PathBuf> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|error| AppError::Config(error.to_string()))?;
    let path = direct_file_path(&dir, &WHISPER_LARGE_V3_TURBO).unwrap();
    if !model_complete(&path) {
        return Err(AppError::Config(
            "Download OpenAI whisper-large-v3-turbo in Settings > Models first.".into(),
        ));
    }
    Ok(path)
}

pub async fn transcribe(
    app: &AppHandle,
    state: &AppState,
    wav: &[u8],
    language: &str,
    prompt: Option<&str>,
) -> AppResult<String> {
    let path = model_path(app)?;
    let mut cached = state.whisper_engine.lock().await;
    if cached
        .as_mut()
        .is_some_and(|engine| engine.child.try_wait().ok().flatten().is_some())
    {
        *cached = None;
    }
    if cached.is_none() {
        *cached = Some(WhisperEngine::start(&path).await?);
    }
    let result = timeout(
        WORKER_TIMEOUT,
        cached.as_mut().unwrap().transcribe(wav, language, prompt),
    )
    .await;
    match result {
        Ok(Ok(text)) => Ok(text),
        result => {
            // Drop kills the worker; the next run can restart after an error or timeout.
            *cached = None;
            match result {
                Ok(Err(error)) => Err(error),
                _ => Err(AppError::Transcription(
                    "Local Whisper transcription timed out".into(),
                )),
            }
        }
    }
}

pub fn ready(app: &AppHandle) -> bool {
    helper_path().is_some() && model_path(app).is_ok()
}

pub async fn prewarm(app: &AppHandle) -> AppResult<()> {
    let state = app.state::<AppState>();
    let mut cached = state.whisper_engine.lock().await;
    let selected = {
        let db = state.db.lock().unwrap();
        settings::get(&db, "speech_model").unwrap_or_default()
    };
    if selected != WHISPER_LARGE_V3_TURBO.id {
        *cached = None;
    } else if cached.is_none() {
        *cached = Some(WhisperEngine::start(&model_path(app)?).await?);
    }
    Ok(())
}

pub async fn unload_if_unselected(app: &AppHandle) {
    let state = app.state::<AppState>();
    let mut cached = state.whisper_engine.lock().await;
    let selected = {
        let db = state.db.lock().unwrap();
        settings::get(&db, "speech_model").unwrap_or_default()
    };
    if selected != WHISPER_LARGE_V3_TURBO.id {
        *cached = None;
    }
}

pub async fn unload(app: &AppHandle) {
    let state = app.state::<AppState>();
    let mut cached = state.whisper_engine.lock().await;
    if cached.take().is_some() {
        log::info!("Unloaded local Whisper worker after idle timeout");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_incomplete_model_files() {
        assert!(!model_complete(Path::new("/missing-whisper-model")));
        assert!(!model_complete(Path::new(file!())));
    }

    #[test]
    fn model_requires_expected_size_and_header() {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!(
            "dictateai-whisper-model-test-{}.bin",
            std::process::id()
        ));
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(b"lmgg").unwrap();
        assert!(!model_complete(&path));
        file.set_len(MODEL_BYTES).unwrap();
        assert!(model_complete(&path));
        drop(file);
        std::fs::remove_file(path).unwrap();
    }

    #[cfg(unix)]
    async fn fake_worker(response: &str) -> WhisperEngine {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "printf '%s\\n' \"$1\"", "worker", response])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        WhisperEngine {
            child,
            input,
            output,
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reads_worker_response_and_detects_exit() {
        let mut worker = fake_worker(r#"{"ready":true,"text":"hello","error":null}"#).await;
        assert_eq!(
            worker.read_response().await.unwrap().text.as_deref(),
            Some("hello")
        );
        assert_eq!(
            worker.read_response().await.err().unwrap().to_string(),
            "Transcription error: Local Whisper worker stopped"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn malformed_responses_do_not_echo_dictated_text() {
        let mut worker = fake_worker("invalid JSON containing private dictation").await;
        assert_eq!(
            worker.read_response().await.err().unwrap().to_string(),
            "Transcription error: Invalid local Whisper response"
        );
    }
}
