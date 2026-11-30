use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::rewrite::RewriteOutcome;

const CHAT_COMPLETIONS_URL: &str = "https://api.cerebras.ai/v1/chat/completions";
const DEFAULT_MODEL: &str = "qwen-3.8-27b";

#[derive(Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
    usage: Option<TokenUsage>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatMessage,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ChatMessage {
    content: Option<String>,
}

#[derive(Deserialize, Default)]
struct TokenUsage {
    prompt_tokens: Option<u32>,
    completion_tokens: Option<u32>,
}

fn request(model: &str, system_prompt: &str, user_message: &str) -> Value {
    json!({
        "model": if model.trim().is_empty() { DEFAULT_MODEL } else { model },
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": user_message },
        ],
        "temperature": 0.2,
        // Qwen defaults to high reasoning; dictation cleanup needs none.
        "reasoning_effort": "none",
    })
}

pub async fn rewrite(
    client: &reqwest::Client,
    api_key: &str,
    model: &str,
    system_prompt: &str,
    user_message: &str,
) -> AppResult<RewriteOutcome> {
    if api_key.trim().is_empty() {
        return Err(AppError::Config(
            "Cerebras rewrite requires cerebras_api_key in settings.".into(),
        ));
    }

    let response = client
        .post(CHAT_COMPLETIONS_URL)
        .timeout(std::time::Duration::from_secs(15))
        .bearer_auth(api_key.trim())
        .json(&request(model, system_prompt, user_message))
        .send()
        .await
        .map_err(|error| AppError::Rewrite(format!("Cerebras rewrite request failed: {error}")))?;

    read_response(response).await
}

async fn read_response(response: reqwest::Response) -> AppResult<RewriteOutcome> {
    if !response.status().is_success() {
        // Do not log the response body: errors may echo prompts or credentials.
        return Err(AppError::Rewrite(format!(
            "Cerebras rewrite API returned {}. Check your API key, model access, and quota.",
            response.status()
        )));
    }
    let body = response
        .bytes()
        .await
        .map_err(|error| AppError::Rewrite(format!("Failed to read Cerebras response: {error}")))?;
    parse_response(&body)
}

fn parse_response(body: &[u8]) -> AppResult<RewriteOutcome> {
    let response: ChatCompletionResponse = serde_json::from_slice(body).map_err(|error| {
        AppError::Rewrite(format!(
            "Failed to parse Cerebras response at line {} column {}.",
            error.line(),
            error.column()
        ))
    })?;
    let choice = response
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| AppError::Rewrite("Cerebras returned no rewrite choices.".into()))?;
    if choice.finish_reason.as_deref() == Some("length") {
        return Err(AppError::Rewrite(
            "Cerebras rewrite exceeded the output limit.".into(),
        ));
    }
    let text = choice
        .message
        .content
        .unwrap_or_default()
        .trim()
        .to_string();
    if text.is_empty() {
        return Err(AppError::Rewrite(
            "Cerebras returned no rewrite text.".into(),
        ));
    }
    let usage = response.usage.unwrap_or_default();
    Ok(RewriteOutcome {
        text,
        prompt_tokens: usage.prompt_tokens.unwrap_or_default(),
        completion_tokens: usage.completion_tokens.unwrap_or_default(),
    })
}

pub async fn validate_api_key(client: &reqwest::Client, api_key: &str) -> AppResult<()> {
    rewrite(
        client,
        api_key,
        DEFAULT_MODEL,
        "Reply with exactly: OK",
        "Return OK",
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn request_uses_qwen_without_reasoning_and_preserves_prompts() {
        let body = request("", "Preserve names.", "Hello Thomas");
        assert_eq!(body["model"], DEFAULT_MODEL);
        assert_eq!(body["reasoning_effort"], "none");
        assert_eq!(body["messages"][0]["content"], "Preserve names.");
        assert_eq!(body["messages"][1]["content"], "Hello Thomas");
        assert!(body.get("include_reasoning").is_none());
    }

    #[test]
    fn reads_cleaned_text_and_usage_without_reasoning() {
        let outcome = parse_response(
            br#"{
            "choices":[{"message":{"content":" Hello. ","reasoning":"Do not paste this"}}],
            "usage":{"prompt_tokens":100,"completion_tokens":5}
        }"#,
        )
        .unwrap();
        assert_eq!(outcome.text, "Hello.");
        assert_eq!(outcome.prompt_tokens, 100);
        assert_eq!(outcome.completion_tokens, 5);
    }

    #[test]
    fn missing_or_null_usage_is_optional() {
        for body in [
            br#"{"choices":[{"message":{"content":"Hello."}}]}"#.as_slice(),
            br#"{"choices":[{"message":{"content":"Hello."}}],"usage":null}"#.as_slice(),
            br#"{"choices":[{"message":{"content":"Hello."}}],"usage":{"prompt_tokens":null,"completion_tokens":null}}"#.as_slice(),
        ] {
            assert_eq!(parse_response(body).unwrap().total_tokens(), 0);
        }
    }

    #[test]
    fn rejects_empty_truncated_or_invalid_responses() {
        for body in [
            br#"{"choices":[]}"#.as_slice(),
            br#"{"choices":[{"message":{"content":null}}]}"#.as_slice(),
            br#"{"choices":[{"message":{"content":" "}}]}"#.as_slice(),
            br#"{"choices":[{"message":{"content":"Partial"},"finish_reason":"length"}]}"#
                .as_slice(),
            b"<html>PRIVATE_TRANSCRIPT_AND_KEY</html>".as_slice(),
        ] {
            let error = parse_response(body).unwrap_err().to_string();
            assert!(!error.contains("PRIVATE_TRANSCRIPT_AND_KEY"));
        }
    }

    #[tokio::test]
    async fn missing_key_fails_before_network_access() {
        let error = rewrite(&reqwest::Client::new(), " ", DEFAULT_MODEL, "", "")
            .await
            .unwrap_err();
        assert!(matches!(error, AppError::Config(_)));
    }

    #[tokio::test]
    async fn handles_gzip_and_http_errors_without_exposing_bodies() {
        for status in [200, 401, 429] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            encoder
                .write_all(if status == 200 {
                    br#"{"choices":[{"message":{"content":"Hello."}}]}"#
                } else {
                    b"PRIVATE_TRANSCRIPT_AND_KEY"
                })
                .unwrap();
            let body = encoder.finish().unwrap();
            let headers = format!(
                "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()
            );
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                socket.read(&mut [0; 1024]).await.unwrap();
                socket.write_all(headers.as_bytes()).await.unwrap();
                socket.write_all(&body).await.unwrap();
            });
            let response = reqwest::Client::new()
                .get(format!("http://{address}"))
                .send()
                .await
                .unwrap();
            server.await.unwrap();
            let result = read_response(response).await;
            if status == 200 {
                assert_eq!(result.unwrap().text, "Hello.");
            } else {
                let error = result.unwrap_err().to_string();
                assert!(error.contains(&status.to_string()));
                assert!(!error.contains("PRIVATE_TRANSCRIPT_AND_KEY"));
            }
        }
    }
}
