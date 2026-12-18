use std::io::{self, BufRead, Write};

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

#[derive(Deserialize)]
struct Request {
    audio: String,
    language: String,
    #[serde(default)]
    prompt: Option<String>,
}

#[derive(Serialize)]
struct Response {
    ready: bool,
    text: Option<String>,
    error: Option<String>,
}

fn decode_audio(encoded: &str) -> Result<Vec<f32>, String> {
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|_| "Invalid audio encoding")?;
    let mut reader =
        hound::WavReader::new(io::Cursor::new(bytes)).map_err(|_| "Invalid WAV audio")?;
    let spec = reader.spec();
    if spec.sample_rate != 16000
        || spec.channels != 1
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
    {
        return Err("Expected 16 kHz mono 16-bit PCM audio".into());
    }
    reader
        .samples::<i16>()
        .map(|sample| {
            sample
                .map(|value| value as f32 / 32768.0)
                .map_err(|_| "Invalid PCM sample".to_string())
        })
        .collect()
}

fn transcribe(
    state: &mut WhisperState,
    audio: &[f32],
    language: &str,
    prompt: Option<&str>,
) -> Result<String, String> {
    if audio.is_empty() {
        return Ok(String::new());
    }
    let language = language
        .split(['-', '_'])
        .next()
        .unwrap_or("en")
        .to_ascii_lowercase();
    if language.contains('\0')
        || (language != "auto" && whisper_rs::get_lang_id(&language).is_none())
    {
        return Err("Unsupported spoken language".into());
    }
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(4);
    params.set_language((language != "auto").then_some(language.as_str()));
    params.set_translate(false);
    params.set_no_context(true);
    if let Some(prompt) = prompt.map(str::trim).filter(|p| !p.is_empty()) {
        params.set_initial_prompt(prompt);
    }
    // Keep timestamp tokens enabled so whisper.cpp seeks across pauses instead
    // of jumping the full 30s chunk when the model ends a segment early.
    params.set_no_timestamps(false);
    params.set_temperature(0.0);
    params.set_temperature_inc(0.2);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    // Reuse bounded GPU work buffers; no_context prevents retaining prompt history.
    state
        .full(params, audio)
        .map_err(|error| error.to_string())?;
    let text = state
        .as_iter()
        .map(|segment| segment.to_str_lossy().map(|text| text.into_owned()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?
        .concat();
    Ok(text.trim().to_string())
}

fn respond(response: &Response) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, response)?;
    stdout.write_all(b"\n")?;
    stdout.flush()
}

fn run() -> Result<(), String> {
    let path = std::env::args_os().nth(1).ok_or("Missing model path")?;
    let mut params = WhisperContextParameters::default();
    params.flash_attn = true;
    let context =
        WhisperContext::new_with_params(path, params).map_err(|error| error.to_string())?;
    let mut state = context.create_state().map_err(|error| error.to_string())?;
    // Initialize GPU kernels as well as weights before reporting readiness.
    transcribe(&mut state, &vec![0.0; 16000], "en", None)?;
    respond(&Response {
        ready: true,
        text: None,
        error: None,
    })
    .map_err(|error| error.to_string())?;
    for line in io::stdin().lock().lines() {
        let line = line.map_err(|error| error.to_string())?;
        let result = serde_json::from_str::<Request>(&line)
            .map_err(|_| "Invalid transcription request".to_string())
            .and_then(|request| {
                decode_audio(&request.audio).and_then(|audio| {
                    transcribe(&mut state, &audio, &request.language, request.prompt.as_deref())
                })
            });
        let response = match result {
            Ok(text) => Response {
                ready: true,
                text: Some(text),
                error: None,
            },
            Err(error) => Response {
                ready: true,
                text: None,
                error: Some(error),
            },
        };
        respond(&response).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        let _ = respond(&Response {
            ready: false,
            text: None,
            error: Some(error),
        });
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_audio_without_echoing_input() {
        assert_eq!(
            decode_audio("private-audio").unwrap_err(),
            "Invalid audio encoding"
        );
        assert_eq!(
            decode_audio(&STANDARD.encode(b"not WAV")).unwrap_err(),
            "Invalid WAV audio"
        );
    }

    #[test]
    fn parses_requests_with_and_without_prompt() {
        let bare: Request =
            serde_json::from_str(r#"{"audio":"abc","language":"en"}"#).unwrap();
        assert_eq!(bare.prompt, None);
        let with_prompt: Request =
            serde_json::from_str(r#"{"audio":"abc","language":"en","prompt":"DAU, Siyuan"}"#)
                .unwrap();
        assert_eq!(with_prompt.prompt.as_deref(), Some("DAU, Siyuan"));
    }

    #[test]
    fn decodes_expected_audio_and_rejects_other_sample_rates() {
        for sample_rate in [16000, 48000] {
            let mut bytes = io::Cursor::new(Vec::new());
            let mut writer = hound::WavWriter::new(
                &mut bytes,
                hound::WavSpec {
                    channels: 1,
                    sample_rate,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                },
            )
            .unwrap();
            writer.write_sample(16384_i16).unwrap();
            writer.finalize().unwrap();
            let result = decode_audio(&STANDARD.encode(bytes.into_inner()));
            if sample_rate == 16000 {
                assert_eq!(result.unwrap(), [0.5]);
            } else {
                assert_eq!(result.unwrap_err(), "Expected 16 kHz mono 16-bit PCM audio");
            }
        }
    }
}
