//! OpenAI-compatible remote speech-to-text client.
//!
//! API keys are resolved from the environment at request time and are never serialized.

use anyhow::{anyhow, bail, Context, Result};
use buadive_core::CustomSttApiConfig;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde::Deserialize;
use std::str::FromStr;

#[derive(Debug, Deserialize)]
struct TranscriptionResponse {
    text: String,
}

/// Converts mono 16 kHz float PCM into a little-endian 16-bit WAV payload.
pub fn pcm16k_to_wav(samples: &[f32]) -> Vec<u8> {
    let data_len = (samples.len() as u32).saturating_mul(2);
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36u32.saturating_add(data_len)).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.extend_from_slice(&32_000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        let clamped = sample.clamp(-1.0, 1.0);
        let value = if clamped < 0.0 {
            (clamped * 32768.0).round() as i16
        } else {
            (clamped * 32767.0).round() as i16
        };
        wav.extend_from_slice(&value.to_le_bytes());
    }
    wav
}

fn validate_form_field(name: &str, value: &str) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        bail!("STT API {name} must not contain line breaks or NUL characters");
    }
    Ok(trimmed.to_string())
}

fn build_multipart_body(
    model: &str,
    language: Option<&str>,
    wav: &[u8],
) -> Result<(String, Vec<u8>)> {
    let model = validate_form_field("model", model)?;
    if model.is_empty() {
        bail!("STT API model name is empty");
    }
    let language = match language {
        Some(raw) => {
            let clean = validate_form_field("language", raw)?;
            (!clean.is_empty()).then_some(clean)
        }
        None => None,
    };

    let boundary = format!("----buadive-stt-{}", uuid::Uuid::new_v4().simple());
    let mut body = Vec::with_capacity(wav.len() + 512);
    let push_text_field = |buf: &mut Vec<u8>, field_name: &str, field_val: &str| {
        buf.extend_from_slice(b"--");
        buf.extend_from_slice(boundary.as_bytes());
        buf.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        buf.extend_from_slice(field_name.as_bytes());
        buf.extend_from_slice(b"\"\r\n\r\n");
        buf.extend_from_slice(field_val.as_bytes());
        buf.extend_from_slice(b"\r\n");
    };

    push_text_field(&mut body, "model", &model);
    if let Some(lang) = language.as_deref() {
        push_text_field(&mut body, "language", lang);
    }

    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(
        b"\r\nContent-Disposition: form-data; name=\"file\"; filename=\"utterance.wav\"\r\nContent-Type: audio/wav\r\n\r\n",
    );
    body.extend_from_slice(wav);
    body.extend_from_slice(b"\r\n--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"--\r\n");

    Ok((format!("multipart/form-data; boundary={boundary}"), body))
}

fn build_headers(config: &CustomSttApiConfig, api_key: Option<&str>) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        let value = HeaderValue::from_str(&format!("Bearer {key}"))
            .context("API key contains invalid HTTP header characters")?;
        headers.insert(AUTHORIZATION, value);
    }
    for (name, value) in &config.headers {
        let name = HeaderName::from_str(name).context("invalid custom HTTP header name")?;
        let value = HeaderValue::from_str(value).context("invalid custom HTTP header value")?;
        headers.insert(name, value);
    }
    Ok(headers)
}

/// Sends one utterance to an OpenAI-compatible transcription endpoint.
pub async fn transcribe_pcm16k(
    config: &CustomSttApiConfig,
    samples: &[f32],
) -> Result<String> {
    let env_name = config.api_key_env.trim();
    let api_key = (!env_name.is_empty())
        .then(|| std::env::var(env_name).ok())
        .flatten();
    transcribe_pcm16k_with_key(config, samples, api_key.as_deref()).await
}

async fn transcribe_pcm16k_with_key(
    config: &CustomSttApiConfig,
    samples: &[f32],
    api_key: Option<&str>,
) -> Result<String> {
    if samples.is_empty() {
        bail!("cannot transcribe an empty audio buffer");
    }
    let endpoint = reqwest::Url::parse(config.endpoint.trim())
        .context("invalid STT API endpoint URL")?;
    if !matches!(endpoint.scheme(), "http" | "https") {
        bail!("STT API endpoint must use HTTP or HTTPS");
    }

    let wav = pcm16k_to_wav(samples);
    let (content_type, body) =
        build_multipart_body(&config.model, config.language.as_deref(), &wav)?;
    let mut headers = build_headers(config, api_key)?;
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_str(&content_type).context("invalid multipart Content-Type")?,
    );

    // Never follow redirects automatically so Authorization / custom headers cannot be
    // forwarded to a different host.
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(config.timeout_secs.clamp(1, 600)))
        .build()
        .context("failed to create STT HTTP client")?;
    let response = client
        .post(endpoint)
        .headers(headers)
        .body(body)
        .send()
        .await
        .context("STT API request failed; check the endpoint and network connection")?;

    let status = response.status();
    if status.is_redirection() {
        bail!(
            "STT API returned HTTP {} redirect; configure the final transcription URL directly",
            status
        );
    }
    let response_body = response
        .text()
        .await
        .context("failed to read STT API response")?;
    if !status.is_success() {
        let detail: String = response_body.chars().take(1200).collect();
        return Err(anyhow!("STT API returned HTTP {}: {}", status, detail));
    }
    let parsed: TranscriptionResponse = serde_json::from_str(&response_body)
        .context("STT API response must be JSON with a text field")?;
    Ok(parsed.text.trim().to_string())
}

/// Checks endpoint reachability and authentication by submitting a short silent WAV.
/// Some providers return an empty transcript for silence; that is still a successful check.
pub async fn test_connection(config: &CustomSttApiConfig) -> Result<()> {
    let silence = vec![0.0_f32; 4_800];
    transcribe_pcm16k(config, &silence).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn read_http_request(socket: &mut tokio::net::TcpStream) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let mut expected_total = None;
        loop {
            let n = socket.read(&mut tmp).await.unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if expected_total.is_none() {
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..pos]);
                    let cl = head
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    expected_total = Some(pos + 4 + cl);
                }
            }
            if let Some(total) = expected_total {
                if buf.len() >= total {
                    break;
                }
            }
        }
        buf
    }

    #[test]
    fn wav_header_has_expected_pcm_format() {
        let wav = pcm16k_to_wav(&[0.0, 1.0, -1.0]);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 1);
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 6);
        assert_eq!(wav.len(), 50);
    }

    #[test]
    fn wav_clamps_out_of_range_samples() {
        let wav = pcm16k_to_wav(&[2.0, -2.0]);
        assert_eq!(i16::from_le_bytes([wav[44], wav[45]]), i16::MAX);
        assert_eq!(i16::from_le_bytes([wav[46], wav[47]]), i16::MIN);
    }

    #[test]
    fn multipart_rejects_crlf_injection_and_formats_fields() {
        assert!(build_multipart_body("whisper-1\r\n--bad", None, b"RIFF").is_err());
        assert!(build_multipart_body("whisper-1", Some("en\n--bad"), b"RIFF").is_err());

        let (ct, body) = build_multipart_body("whisper-1", Some("en"), b"RIFFdata").unwrap();
        let boundary = ct.strip_prefix("multipart/form-data; boundary=").unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains(&format!("--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nwhisper-1\r\n")));
        assert!(text.contains(&format!("--{boundary}\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\nen\r\n")));
        assert!(text.contains("filename=\"utterance.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFFdata\r\n"));
        assert!(text.ends_with(&format!("--{boundary}--\r\n")));
    }

    #[tokio::test]
    async fn transcribes_over_local_http_with_auth_headers_and_refuses_redirects() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut sock).await;
            let req_str = String::from_utf8_lossy(&req);
            assert!(req_str.contains("authorization: Bearer secret-stt-token") || req_str.contains("Authorization: Bearer secret-stt-token"));
            assert!(req_str.to_ascii_lowercase().contains("x-custom-test: yes"));
            assert!(req_str.contains("name=\"model\"\r\n\r\nwhisper-1\r\n"));
            assert!(req_str.contains("name=\"language\"\r\n\r\nen\r\n"));
            assert!(req_str.contains("RIFF"));
            let body = r#"{"text":"  open youtube  "}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();

            // Second request: server replies with a redirect — client must NOT follow it.
            let (mut sock2, _) = listener.accept().await.unwrap();
            let _ = read_http_request(&mut sock2).await;
            sock2
                .write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:9/leak\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        });

        let mut cfg = CustomSttApiConfig {
            endpoint: format!("http://{addr}/v1/audio/transcriptions"),
            model: "whisper-1".into(),
            language: Some("en".into()),
            api_key_env: "BUADIVE_TEST_UNUSED".into(),
            timeout_secs: 10,
            headers: std::collections::BTreeMap::from([(
                "X-Custom-Test".into(),
                "yes".into(),
            )]),
        };
        let transcript =
            transcribe_pcm16k_with_key(&cfg, &[0.0_f32; 1600], Some("secret-stt-token"))
                .await
                .unwrap();
        assert_eq!(transcript, "open youtube");

        cfg.language = None;
        let err = transcribe_pcm16k_with_key(&cfg, &[0.0_f32; 1600], Some("secret-stt-token"))
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("redirect"), "{err:#}");

        server.await.unwrap();
    }
}
