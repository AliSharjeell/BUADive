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

fn build_headers(config: &CustomSttApiConfig) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    if let Ok(key) = std::env::var(&config.api_key_env) {
        if !key.trim().is_empty() {
            let value = HeaderValue::from_str(&format!("Bearer {}", key.trim()))
                .context("API key contains invalid HTTP header characters")?;
            headers.insert(AUTHORIZATION, value);
        }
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
    if samples.is_empty() {
        bail!("cannot transcribe an empty audio buffer");
    }
    let endpoint = reqwest::Url::parse(&config.endpoint).context("invalid STT API endpoint URL")?;
    if !matches!(endpoint.scheme(), "http" | "https") {
        bail!("STT API endpoint must use HTTP or HTTPS");
    }
    if config.model.trim().is_empty() {
        bail!("STT API model name is empty");
    }

    let wav = pcm16k_to_wav(samples);
    let boundary = format!(
        "----buadive-stt-{}",
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default().as_nanos()
    );
    let mut body = Vec::with_capacity(wav.len() + 512);
    let mut add_field = |name: &str, value: &str| {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    };
    add_field("model", &config.model);
    if let Some(language) = config.language.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        add_field("language", language);
    }
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"utterance.wav\"\r\nContent-Type: audio/wav\r\n\r\n").as_bytes());
    body.extend_from_slice(&wav);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(config.timeout_secs.clamp(1, 600)))
        .build()
        .context("failed to create STT HTTP client")?;
    let response = client
        .post(endpoint)
        .headers(build_headers(config)?)
        .header(CONTENT_TYPE, format!("multipart/form-data; boundary={boundary}"))
        .body(body)
        .send()
        .await
        .context("STT API request failed; check the endpoint and network connection")?;

    let status = response.status();
    let body = response.text().await.context("failed to read STT API response")?;
    if !status.is_success() {
        let detail: String = body.chars().take(1200).collect();
        return Err(anyhow!("STT API returned HTTP {}: {}", status, detail));
    }
    let parsed: TranscriptionResponse =
        serde_json::from_str(&body).context("STT API response must be JSON with a text field")?;
    Ok(parsed.text.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}


/// Checks endpoint reachability and authentication by submitting a short silent WAV.
/// Some providers return an empty transcript for silence; that is still a successful check.
pub async fn test_connection(config: &CustomSttApiConfig) -> Result<()> {
    let silence = vec![0.0_f32; 4_800];
    transcribe_pcm16k(config, &silence).await.map(|_| ())
}
