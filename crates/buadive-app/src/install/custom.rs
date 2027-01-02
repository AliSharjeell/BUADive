//! Custom speech models from Hugging Face: link parsing, GGUF/TinyASR TZF discovery, download and validation.

use super::{RANGE_THRESHOLD, atomic_replace, download_one_verified, models_folder};
use anyhow::{Context, Result, anyhow, ensure};
use buadive_core::{CustomSpeechModel, VoiceConfig};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;

const HF_API: &str = "https://huggingface.co/api";
const HF_HOST: &str = "https://huggingface.co";
const USER_AGENT: &str = concat!("BUADive/", env!("CARGO_PKG_VERSION"));

/// A parsed Hugging Face link: a model repository, optionally pinned to a revision or file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HfLink {
    pub repo: String,
    pub revision: Option<String>,
    pub file: Option<String>,
    pub dir: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelFormat {
    Gguf,
    Tzf,
}

fn model_format(path: &str) -> Option<ModelFormat> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".gguf") {
        Some(ModelFormat::Gguf)
    } else if lower.ends_with(".tzf") || lower.ends_with(".tzf.gz") {
        Some(ModelFormat::Tzf)
    } else {
        None
    }
}

/// One downloadable speech model file in a Hugging Face repository.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HfModelFile {
    pub path: String,
    pub size: u64,
    pub sha256: Option<String>,
    /// Quantization label for GGUF files, or the TinyASR format label for TZF files.
    pub label: String,
    pub recommended: bool,
}

/// The speech model files a model repository offers, pinned to one commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HfModelListing {
    pub repo: String,
    pub revision: String,
    pub name: String,
    pub gated: bool,
    pub files: Vec<HfModelFile>,
}

pub fn parse_hf_link(input: &str) -> Result<HfLink> {
    let raw = input.trim();
    ensure!(!raw.is_empty(), "Paste a Hugging Face model link.");
    let without_scheme = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))
        .unwrap_or(raw);
    let without_query = without_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(without_scheme);
    let mut parts = without_query.split('/').filter(|s| !s.is_empty());
    let host = parts.next().unwrap_or("").to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    ensure!(
        host == "huggingface.co" || host == "hf.co",
        "Use a Hugging Face model link, for example https://huggingface.co/owner/model"
    );
    let owner = parts.next().unwrap_or("");
    let repo = parts.next().unwrap_or("");
    ensure!(
        !owner.is_empty() && !repo.is_empty(),
        "The link is missing the model name. Use https://huggingface.co/owner/model"
    );
    ensure!(
        !matches!(
            owner.to_ascii_lowercase().as_str(),
            "datasets" | "spaces" | "docs" | "blog" | "papers" | "settings"
        ),
        "Only Hugging Face model repositories are supported."
    );
    let repo_name = repo.strip_suffix(".git").unwrap_or(repo);
    let full_repo = format!("{owner}/{repo_name}");
    let rest: Vec<&str> = parts.collect();
    let mut link = HfLink {
        repo: full_repo,
        revision: None,
        file: None,
        dir: None,
    };
    if rest.is_empty() {
        return Ok(link);
    }
    let kind = rest[0].to_ascii_lowercase();
    match kind.as_str() {
        "tree" | "blob" | "resolve" | "raw" => {
            let revision = rest
                .get(1)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("The link is missing a revision (for example main)."))?;
            link.revision = Some(percent_decode(revision));
            let path_parts: Vec<String> = rest[2..].iter().map(|s| percent_decode(s)).collect();
            if !path_parts.is_empty() {
                let path = path_parts.join("/");
                let is_file = matches!(kind.as_str(), "blob" | "resolve" | "raw")
                    || model_format(&path.to_ascii_lowercase()).is_some();
                if is_file {
                    link.file = Some(path);
                } else {
                    link.dir = Some(path.trim_end_matches('/').to_string());
                }
            }
        }
        _ => {
            return Err(anyhow!(
                "Paste the model page link (https://huggingface.co/owner/model) or a link to a GGUF or TinyASR .tzf file in the repository."
            ));
        }
    }
    Ok(link)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_digit(bytes[i + 1]), hex_digit(bytes[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode_segment(segment: &str) -> String {
    let mut out = String::new();
    for &byte in segment.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn percent_encode_path(path: &str) -> String {
    path.split('/')
        .map(percent_encode_segment)
        .collect::<Vec<_>>()
        .join("/")
}

fn hf_token() -> Option<String> {
    ["HF_TOKEN", "HUGGING_FACE_HUB_TOKEN"]
        .iter()
        .find_map(|key| std::env::var(key).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn hf_client() -> Result<reqwest::Client> {
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(token) = hf_token() {
        let mut value = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
            .context("The Hugging Face token contains invalid characters.")?;
        value.set_sensitive(true);
        headers.insert(reqwest::header::AUTHORIZATION, value);
    }
    Ok(reqwest::Client::builder()
        .https_only(true)
        .user_agent(USER_AGENT)
        .default_headers(headers)
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(90))
        .build()?)
}

fn check_hf_status(status: reqwest::StatusCode, repo: &str) -> Result<()> {
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        anyhow::bail!(
            "Hugging Face says {repo} is gated or private. Accept its license on huggingface.co/{repo}, or set HF_TOKEN for a private model you can access."
        );
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("Model {repo} was not found on Hugging Face. Check the link.");
    }
    if !status.is_success() {
        anyhow::bail!("Hugging Face returned HTTP {status} for {repo}.");
    }
    Ok(())
}

fn next_link(header: &str) -> Option<String> {
    for part in header.split(',') {
        if part.contains("rel=\"next\"") {
            let start = part.find('<')? + 1;
            let end = part[start..].find('>')? + start;
            return Some(part[start..end].to_string());
        }
    }
    None
}

fn trusted_hf_pagination_url(next: &str) -> Result<reqwest::Url> {
    let base = reqwest::Url::parse(HF_HOST).expect("HF_HOST must be a valid URL");
    let url = base.join(next).context("Hugging Face returned an invalid pagination URL.")?;
    ensure!(
        url.scheme() == "https"
            && url.host_str().is_some_and(|host| host.eq_ignore_ascii_case("huggingface.co"))
            && url.username().is_empty()
            && url.password().is_none()
            && url.port_or_known_default() == Some(443),
        "Hugging Face returned an untrusted pagination URL."
    );
    Ok(url)
}

async fn get_json(
    client: &reqwest::Client,
    url: &str,
    repo: &str,
) -> Result<(serde_json::Value, Option<String>)> {
    let response = client
        .get(trusted_hf_pagination_url(url)?)
        .send()
        .await
        .with_context(|| format!("Could not reach Hugging Face for {repo}"))?;
    check_hf_status(response.status(), repo)?;
    let next = response
        .headers()
        .get(reqwest::header::LINK)
        .and_then(|value| value.to_str().ok())
        .and_then(next_link);
    let value = response
        .json::<serde_json::Value>()
        .await
        .context("Hugging Face returned an unexpected response.")?;
    Ok((value, next))
}

/// Reads `sha`, `id` and the gated flag from a Hugging Face model info response.
fn parse_model_info(value: &serde_json::Value) -> Result<(String, String, bool)> {
    let sha = value
        .get("sha")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("Hugging Face did not report a commit for this model."))?
        .to_string();
    let name = value
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let gated = match value.get("gated") {
        Some(serde_json::Value::Bool(flag)) => *flag,
        Some(serde_json::Value::String(text)) => {
            !text.is_empty() && !text.eq_ignore_ascii_case("false")
        }
        _ => false,
    };
    Ok((sha, name, gated))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TreeEntry {
    path: String,
    size: u64,
    sha256: Option<String>,
}

fn parse_tree_entry(value: &serde_json::Value) -> Option<TreeEntry> {
    let kind = value.get("type").and_then(|t| t.as_str()).unwrap_or("file");
    if kind != "file" {
        return None;
    }
    let path = value.get("path")?.as_str()?.to_string();
    let lfs = value.get("lfs");
    let lfs_size = lfs.and_then(|l| l.get("size")).and_then(|s| s.as_u64());
    let size = lfs_size
        .or_else(|| value.get("size").and_then(|s| s.as_u64()))
        .unwrap_or(0);
    let sha256 = lfs
        .and_then(|l| l.get("oid"))
        .and_then(|o| o.as_str())
        .filter(|oid| oid.len() == 64 && oid.chars().all(|c| c.is_ascii_hexdigit()))
        .map(str::to_string);
    Some(TreeEntry {
        path,
        size,
        sha256,
    })
}

fn parse_tree(value: &serde_json::Value) -> Vec<TreeEntry> {
    value
        .as_array()
        .map(|entries| entries.iter().filter_map(parse_tree_entry).collect())
        .unwrap_or_default()
}

const QUANTS: [&str; 16] = [
    "Q8_0", "Q6_K", "Q5_K_M", "Q5_K_S", "Q4_K_M", "Q4_K_S", "Q4_0", "Q3_K_M", "Q3_K_S",
    "Q3_K_L", "Q2_K", "IQ4_XS", "F16", "BF16", "F32", "Q8_K",
];

fn quant_label(path: &str) -> String {
    let upper = path.rsplit('/').next().unwrap_or(path).to_ascii_uppercase();
    for quant in QUANTS {
        if upper.contains(quant) {
            return quant.to_string();
        }
    }
    "GGUF".to_string()
}

fn quant_rank(path: &str) -> u8 {
    match quant_label(path).as_str() {
        "Q5_K_M" => 0,
        "Q4_K_M" => 1,
        "Q8_0" => 2,
        "Q6_K" => 3,
        "Q5_K_S" => 4,
        "Q4_K_S" => 5,
        "F16" | "BF16" => 6,
        "Q3_K_M" => 7,
        "Q8_K" => 8,
        "IQ4_XS" => 9,
        "Q3_K_L" | "Q3_K_S" => 10,
        "Q4_0" => 11,
        "Q2_K" => 12,
        "F32" => 13,
        _ => 14,
    }
}

fn is_split_gguf(name_lower: &str) -> bool {
    let Some((left, right)) = name_lower.trim_end_matches(".gguf").rsplit_once("-of-") else {
        return false;
    };
    let left_digits = left.rsplit('-').next().unwrap_or("");
    left_digits.len() >= 5
        && left_digits.chars().all(|c| c.is_ascii_digit())
        && !right.is_empty()
        && right.chars().all(|c| c.is_ascii_digit())
}

fn candidate_label(path: &str) -> String {
    let lower = path.to_ascii_lowercase();
    match model_format(&lower) {
        Some(ModelFormat::Tzf) if lower.ends_with(".tzf.gz") => "TZF.gz".to_string(),
        Some(ModelFormat::Tzf) => "TZF".to_string(),
        _ => quant_label(path),
    }
}

fn to_candidate(entry: &TreeEntry) -> HfModelFile {
    HfModelFile {
        path: entry.path.clone(),
        size: entry.size,
        sha256: entry.sha256.clone(),
        label: candidate_label(&entry.path),
        recommended: false,
    }
}

fn model_candidates(entries: &[TreeEntry], link: &HfLink) -> Result<Vec<HfModelFile>> {
    let mut files = Vec::new();
    let mut linked_entry = None;
    for entry in entries {
        let path_lower = entry.path.to_ascii_lowercase();
        if let Some(dir) = &link.dir {
            let dir_lower = dir.to_ascii_lowercase();
            if path_lower != dir_lower && !path_lower.starts_with(&format!("{dir_lower}/")) {
                continue;
            }
        }
        if let Some(file) = &link.file {
            if entry.path.eq_ignore_ascii_case(file) {
                linked_entry = Some(entry);
            }
            continue;
        }
        let name_lower = path_lower.rsplit('/').next().unwrap_or(&path_lower);
        if model_format(name_lower).is_none() || name_lower.contains("mmproj") || is_split_gguf(name_lower) {
            continue;
        }
        files.push(to_candidate(entry));
    }
    if let Some(file) = &link.file {
        let Some(entry) = linked_entry else {
            anyhow::bail!("The file {file} was not found in {}.", link.repo);
        };
        let name_lower = entry
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&entry.path)
            .to_ascii_lowercase();
        ensure!(
            model_format(&name_lower).is_some(),
            "The linked file is not a supported speech model. BUA Dive loads single-file GGUF builds and TinyASR .tzf models."
        );
        ensure!(
            !name_lower.contains("mmproj"),
            "The linked file is a vision projector (mmproj), not a speech model."
        );
        ensure!(
            !is_split_gguf(&name_lower),
            "Split GGUF files are not supported. Choose a single-file GGUF build."
        );
        files.push(to_candidate(entry));
    }
    ensure!(
        !files.is_empty(),
        "No GGUF or TinyASR TZF speech model files were found in {}. BUA Dive loads single-file GGUF builds and TinyASR .tzf models (safetensors and ONNX are not supported). Look for a GGUF or .tzf version of this model on Hugging Face.",
        link.repo
    );
    files.sort_by(|a, b| {
        quant_rank(&a.path)
            .cmp(&quant_rank(&b.path))
            .then_with(|| a.path.cmp(&b.path))
    });
    if let Some(first) = files.first_mut() {
        first.recommended = true;
    }
    Ok(files)
}

/// Resolves a Hugging Face link to the model's commit and its single-file GGUF/TZF candidates.
pub async fn list_hf_models(input: &str) -> Result<HfModelListing> {
    let link = parse_hf_link(input)?;
    let client = hf_client()?;
    let info_url = match link.revision.as_deref() {
        Some(revision) if !revision.is_empty() => format!(
            "{HF_API}/models/{}/revision/{}",
            link.repo,
            percent_encode_segment(revision)
        ),
        _ => format!("{HF_API}/models/{}", link.repo),
    };
    let (info, _) = get_json(&client, &info_url, &link.repo).await?;
    let (revision, name, gated) = parse_model_info(&info)?;
    let private = info
        .get("private")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    ensure!(
        !(gated || private) || hf_token().is_some(),
        "{} is gated or private on Hugging Face. Accept its license on huggingface.co/{}, or set HF_TOKEN for a private model you can access.",
        link.repo,
        link.repo
    );

    let mut url = format!(
        "{HF_API}/models/{}/tree/{}?recursive=true&limit=1000",
        link.repo,
        percent_encode_segment(&revision)
    );
    let mut entries = Vec::new();
    for _ in 0..20 {
        let (page, next) = get_json(&client, &url, &link.repo).await?;
        entries.extend(parse_tree(&page));
        match next {
            Some(next) => url = trusted_hf_pagination_url(&next)?.to_string(),
            None => break,
        }
    }
    let files = model_candidates(&entries, &link)?;
    Ok(HfModelListing {
        repo: link.repo.clone(),
        revision,
        name: if name.is_empty() { link.repo } else { name },
        gated,
        files,
    })
}

fn custom_models_folder() -> Result<PathBuf> {
    Ok(models_folder()?
        .parent()
        .context("Missing local application folder")?
        .join("custom-models"))
}

fn custom_model_id(repo: &str, revision: &str, path: &str) -> String {
    let repo_name = repo.rsplit('/').next().unwrap_or(repo);
    let slug: String = repo_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    let slug = slug.trim_matches(['-', '.']).to_string();
    let slug = if slug.is_empty() { "model".to_string() } else { slug };
    let mut hasher = Sha256::new();
    hasher.update(format!("{repo}@{revision}/{path}").as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    format!("{slug}-{}", &digest[..12])
}

fn sanitize_file_name(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').to_string();
    if cleaned.is_empty() {
        "model.bin".to_string()
    } else {
        cleaned
    }
}

fn verify_gguf_magic(path: &Path) -> Result<()> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)
        .with_context(|| format!("The downloaded file is missing at {}", path.display()))?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)
        .context("The downloaded file is empty or unreadable.")?;
    ensure!(
        &magic == b"GGUF",
        "The downloaded file is not a GGUF model. BUA Dive needs a GGUF build."
    );
    Ok(())
}

fn verify_tzf_magic(path: &Path) -> Result<()> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)
        .with_context(|| format!("The downloaded file is missing at {}", path.display()))?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)
        .context("The downloaded file is empty or unreadable.")?;
    ensure!(
        &magic[..3] == b"TZF" && (b'1'..=b'7').contains(&magic[3]),
        "The downloaded file is not a TinyASR TZF model. BUA Dive needs a TinyASR .tzf build."
    );
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct GgufMeta {
    arch: String,
    name: String,
    variant: String,
}

fn gguf_read_u32(file: &mut impl std::io::Read) -> Result<u32> {
    let mut bytes = [0u8; 4];
    file.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn gguf_read_u64(file: &mut impl std::io::Read) -> Result<u64> {
    let mut bytes = [0u8; 8];
    file.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

fn gguf_read_string(file: &mut impl std::io::Read) -> Result<String> {
    let len = gguf_read_u64(file)?;
    ensure!(len <= 1 << 20, "GGUF string metadata is too large");
    let mut bytes = vec![0u8; len as usize];
    file.read_exact(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn gguf_skip_value(file: &mut std::io::BufReader<std::fs::File>, kind: u32, depth: u32) -> Result<()> {
    use std::io::{Seek, SeekFrom};
    let skip = |file: &mut std::io::BufReader<std::fs::File>, bytes: u64| -> Result<()> {
        file.seek(SeekFrom::Current(bytes as i64))?;
        Ok(())
    };
    match kind {
        0 | 1 | 7 => skip(file, 1)?,
        2 | 3 => skip(file, 2)?,
        4 | 5 | 6 => skip(file, 4)?,
        10 | 11 | 12 => skip(file, 8)?,
        8 => {
            let len = gguf_read_u64(file)?;
            skip(file, len)?;
        }
        9 => {
            ensure!(depth < 4, "GGUF arrays are nested too deeply");
            let element_kind = gguf_read_u32(file)?;
            let count = gguf_read_u64(file)?;
            let fixed = match element_kind {
                0 | 1 | 7 => Some(1u64),
                2 | 3 => Some(2),
                4 | 5 | 6 => Some(4),
                10 | 11 | 12 => Some(8),
                _ => None,
            };
            if let Some(size) = fixed {
                skip(file, size.saturating_mul(count))?;
            } else {
                for _ in 0..count {
                    gguf_skip_value(file, element_kind, depth + 1)?;
                }
            }
        }
        other => anyhow::bail!("Unknown GGUF value type {other}"),
    }
    Ok(())
}

/// Reads the first few metadata entries of a GGUF file for its architecture, name and variant.
/// Stops after the leading identity keys so tokenizer arrays are not walked.
fn read_gguf_meta(path: &Path) -> Result<GgufMeta> {
    use std::io::{BufReader, Read};
    let file = std::fs::File::open(path)
        .with_context(|| format!("The downloaded file is missing at {}", path.display()))?;
    let mut file = BufReader::new(file);
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)
        .context("The downloaded file is empty or unreadable.")?;
    ensure!(
        &magic == b"GGUF",
        "The downloaded file is not a GGUF model. BUA Dive needs a GGUF build."
    );
    let version = gguf_read_u32(&mut file)?;
    ensure!(
        (2..=3).contains(&version),
        "Unsupported GGUF version {version}. BUA Dive needs a GGUF v2 or v3 build."
    );
    let _tensor_count = gguf_read_u64(&mut file)?;
    let kv_count = gguf_read_u64(&mut file)?;
    let mut meta = GgufMeta::default();
    for _ in 0..kv_count.min(256) {
        let key = gguf_read_string(&mut file)?;
        let kind = gguf_read_u32(&mut file)?;
        if !meta.arch.is_empty()
            && !meta.name.is_empty()
            && (!meta.variant.is_empty()
                || !(key.starts_with("general.") || key.starts_with("stt.")))
        {
            break;
        }
        if kind == 8
            && matches!(
                key.as_str(),
                "general.architecture" | "general.name" | "stt.variant"
            )
        {
            let value = gguf_read_string(&mut file)?;
            match key.as_str() {
                "general.architecture" => meta.arch = value,
                "general.name" => meta.name = value,
                "stt.variant" => meta.variant = value,
                _ => {}
            }
        } else {
            gguf_skip_value(&mut file, kind, 0)?;
        }
    }
    Ok(meta)
}

async fn download_unknown_size(
    client: &reqwest::Client,
    url: &str,
    name: &str,
    sha256: Option<&str>,
    stage: &Path,
    progress: &mut (dyn FnMut(u8) + Send),
) -> Result<()> {
    let mut last_err = None;
    for attempt in 0..3 {
        let result: Result<u64> = async {
            let mut response = client.get(url).send().await?.error_for_status()?;
            let total = response.content_length();
            let mut file = tokio::fs::File::create(stage).await?;
            let mut count = 0u64;
            let mut last_pct = u8::MAX;
            while let Some(bytes) = response.chunk().await? {
                count += bytes.len() as u64;
                file.write_all(&bytes).await?;
                if let Some(total) = total.filter(|total| *total > 0) {
                    let pct = ((count * 100) / total).min(99) as u8;
                    if pct != last_pct {
                        progress(pct);
                        last_pct = pct;
                    }
                }
            }
            file.flush().await?;
            Ok(count)
        }
        .await;
        match result {
            Ok(count) => {
                if let Some(hash) = sha256 {
                    let valid =
                        super::verify_file_sha256(stage.to_path_buf(), count, Some(hash.to_string()))
                            .await?;
                    if !valid {
                        let _ = tokio::fs::remove_file(stage).await;
                        anyhow::bail!("Could not verify SHA-256 for {name}. Retry the download.");
                    }
                }
                return Ok(());
            }
            Err(error) => {
                let _ = tokio::fs::remove_file(stage).await;
                last_err = Some(error);
                tokio::time::sleep(Duration::from_millis(400 * (attempt as u64 + 1))).await;
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("failed to download {name}")))
}

async fn unpack_gz(source: &Path, dest: &Path) -> Result<()> {
    let (source, dest) = (source.to_path_buf(), dest.to_path_buf());
    tokio::task::spawn_blocking(move || -> Result<()> {
        let mut packed = flate2::read::GzDecoder::new(std::io::BufReader::new(std::fs::File::open(&source)?));
        let mut out = std::fs::File::create(&dest)?;
        std::io::copy(&mut packed, &mut out).context("unpack the downloaded TinyASR model")?;
        out.sync_data()?;
        Ok(())
    })
    .await
    .map_err(|error| anyhow!("Could not unpack the downloaded model: {error}"))??;
    Ok(())
}

async fn remove_staged(paths: &[PathBuf], dir: &Path) {
    for path in paths {
        let _ = tokio::fs::remove_file(path).await;
    }
    let _ = tokio::fs::remove_dir(dir).await;
}

/// Downloads, verifies and loads a chosen GGUF or TinyASR TZF file, then stores it in the
/// custom-model folder and points `cfg` at it. The speech runtime is installed first when it is
/// missing.
pub async fn install_custom_model(
    cfg: &mut VoiceConfig,
    listing: &HfModelListing,
    file: &HfModelFile,
    progress: impl FnMut(u8) + Send,
) -> Result<CustomSpeechModel> {
    ensure!(!file.path.is_empty(), "Choose a model file to download.");
    let Some(format) = model_format(&file.path) else {
        anyhow::bail!(
            "The chosen file is not a supported speech model. BUA Dive loads single-file GGUF builds and TinyASR .tzf models."
        );
    };
    let progress = std::sync::Mutex::new(progress);
    let runtime_ready = {
        let dll = Path::new(&cfg.transcribe_dll_path);
        let vad = Path::new(&cfg.vad_model_path);
        dll.is_file()
            && vad.is_file()
            && dll
                .parent()
                .is_some_and(|dir| super::REQUIRED.iter().all(|name| dir.join(name).is_file()))
    };
    if !runtime_ready {
        super::ensure_runtime(cfg, |p| {
            if let Ok(mut report) = progress.lock() {
                report((p as u16 * 25 / 100) as u8);
            }
        })
        .await?;
    }
    let progress_base: u16 = if runtime_ready { 0 } else { 25 };
    let progress_span: u16 = 100 - progress_base;

    let id = custom_model_id(&listing.repo, &listing.revision, &file.path);
    let dir = custom_models_folder()?.join(&id);
    tokio::fs::create_dir_all(&dir).await?;
    let original_name = sanitize_file_name(&file.path);
    let is_gz = original_name.to_ascii_lowercase().ends_with(".gz");
    let final_name = if is_gz {
        original_name[..original_name.len() - 3].to_string()
    } else {
        original_name.clone()
    };
    let dest = dir.join(&final_name);
    let stage = dir.join(format!("{original_name}.part"));
    let url = format!(
        "{HF_HOST}/{}/resolve/{}/{}",
        listing.repo,
        percent_encode_segment(&listing.revision),
        percent_encode_path(&file.path)
    );
    let client = hf_client()?;
    {
        let mut report = |p: u8| {
            if let Ok(mut report) = progress.lock() {
                report((progress_base + (p as u16 * progress_span / 100)) as u8);
            }
        };
        if file.size > 0 {
            download_one_verified(
                &client,
                &original_name,
                &url,
                file.size,
                file.sha256.as_deref(),
                &stage,
                0,
                file.size,
                RANGE_THRESHOLD,
                &mut report,
            )
            .await?;
        } else {
            download_unknown_size(
                &client,
                &url,
                &original_name,
                file.sha256.as_deref(),
                &stage,
                &mut report,
            )
            .await?;
        }
    }
    // A download tops out at 99. 100 is what says the model is now being checked.
    if let Ok(mut report) = progress.lock() {
        report(100);
    }
    let mut staged = vec![stage.clone()];
    let mut probe = stage.clone();
    if is_gz {
        let unpacked = dir.join(format!("{final_name}.unpack"));
        staged.push(unpacked.clone());
        if let Err(error) = unpack_gz(&stage, &unpacked).await {
            remove_staged(&staged, &dir).await;
            return Err(error);
        }
        let _ = tokio::fs::remove_file(&stage).await;
        probe = unpacked;
    }
    let gguf_meta = match format {
        ModelFormat::Gguf => {
            if let Err(error) = verify_gguf_magic(&probe) {
                remove_staged(&staged, &dir).await;
                return Err(error);
            }
            match read_gguf_meta(&probe) {
                Ok(meta) => Some(meta),
                Err(error) => {
                    remove_staged(&staged, &dir).await;
                    return Err(error);
                }
            }
        }
        ModelFormat::Tzf => {
            if let Err(error) = verify_tzf_magic(&probe) {
                remove_staged(&staged, &dir).await;
                return Err(error);
            }
            None
        }
    };
    let format_detail = match format {
        ModelFormat::Gguf => {
            let meta = gguf_meta.as_ref().expect("GGUF metadata");
            if meta.arch.is_empty() {
                "model architecture: unknown".to_string()
            } else if meta.variant.is_empty() {
                format!("model architecture: {}", meta.arch)
            } else {
                format!("model architecture: {} / {}", meta.arch, meta.variant)
            }
        }
        ModelFormat::Tzf => "model format: TinyASR TZF".to_string(),
    };

    let dll = PathBuf::from(&cfg.transcribe_dll_path);
    let vad = PathBuf::from(&cfg.vad_model_path);
    let probe_for_validate = probe.clone();
    let dll_for_probe = dll.clone();
    let vad_for_probe = vad.clone();
    let n_threads = cfg.n_threads;
    let use_vulkan = cfg.use_vulkan;
    let info = match tokio::task::spawn_blocking(move || {
        buadive_voice::TranscribeEngine::inspect_model(
            &dll_for_probe,
            &vad_for_probe,
            &probe_for_validate,
            n_threads,
            use_vulkan,
        )
    })
    .await
    {
        Ok(result) => result,
        Err(error) => {
            remove_staged(&staged, &dir).await;
            return Err(anyhow!("Speech model validation task failed: {error}"));
        }
    };
    let info = match info {
        Ok(info) => info,
        Err(error) => {
            remove_staged(&staged, &dir).await;
            return Err(anyhow!(
                "{error} ({format_detail}). The speech runtime in this version of BUA Dive may not support this model yet."
            ));
        }
    };
    if let Err(error) = atomic_replace(&probe, &dest).await {
        remove_staged(&staged, &dir).await;
        return Err(error.into());
    }

    let gguf_name = gguf_meta
        .as_ref()
        .map(|meta| meta.name.trim())
        .filter(|name| !name.is_empty());
    let display_name = if !info.name.trim().is_empty() {
        info.name.trim().to_string()
    } else if let Some(name) = gguf_name {
        name.to_string()
    } else {
        Path::new(&file.path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&final_name)
            .to_string()
    };
    let added_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let size = if file.size > 0 && !is_gz {
        file.size
    } else {
        std::fs::metadata(&dest).map(|meta| meta.len()).unwrap_or(file.size)
    };
    let path = dest.to_string_lossy().into_owned();
    let previous_language = cfg
        .custom_speech_models
        .iter()
        .find(|model| model.id == id || model.path.eq_ignore_ascii_case(&path))
        .and_then(|model| model.language.clone());
    let model = CustomSpeechModel {
        id,
        display_name,
        repo: listing.repo.clone(),
        revision: listing.revision.clone(),
        file: file.path.clone(),
        path,
        size,
        sha256: file.sha256.clone(),
        arch: info.arch,
        variant: info.variant,
        languages: info.languages,
        language: previous_language,
        supports_language_detect: info.supports_language_detect,
        supports_streaming: info.supports_streaming,
        max_audio_ms: info.max_audio_ms,
        added_at,
    };
    cfg.upsert_custom_speech_model(model.clone());
    cfg.stt_model_path = model.path.clone();
    cfg.enabled = true;
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::build_download_client;
    use serde_json::json;

    #[test]
    fn parses_hugging_face_model_and_file_links() {
        let repo = parse_hf_link("https://huggingface.co/handy-computer/whisper-tiny-gguf").unwrap();
        assert_eq!(repo.repo, "handy-computer/whisper-tiny-gguf");
        assert!(repo.revision.is_none() && repo.file.is_none() && repo.dir.is_none());

        let file = parse_hf_link(
            "https://huggingface.co/handy-computer/whisper-tiny-gguf/blob/main/whisper-tiny-Q8_0.gguf?download=true",
        )
        .unwrap();
        assert_eq!(file.repo, "handy-computer/whisper-tiny-gguf");
        assert_eq!(file.revision.as_deref(), Some("main"));
        assert_eq!(file.file.as_deref(), Some("whisper-tiny-Q8_0.gguf"));

        let resolve = parse_hf_link(
            "huggingface.co/org/model/resolve/abc123/gguf/model%20Q4_K_M.gguf",
        )
        .unwrap();
        assert_eq!(resolve.revision.as_deref(), Some("abc123"));
        assert_eq!(resolve.file.as_deref(), Some("gguf/model Q4_K_M.gguf"));

        let dir = parse_hf_link("https://hf.co/org/model/tree/main/gguf").unwrap();
        assert_eq!(dir.dir.as_deref(), Some("gguf"));
        assert!(dir.file.is_none());

        let tzf = parse_hf_link("https://huggingface.co/Reza2kn/Shenava-Rizeh-v1.6/blob/main/shenava-rizeh-v1.6.tzf").unwrap();
        assert_eq!(tzf.file.as_deref(), Some("shenava-rizeh-v1.6.tzf"));
        let tree_tzf = parse_hf_link("https://hf.co/org/model/tree/main/model.tzf").unwrap();
        assert_eq!(tree_tzf.file.as_deref(), Some("model.tzf"));

        assert!(parse_hf_link("https://example.com/org/model").is_err());
        assert!(parse_hf_link("https://huggingface.co/datasets/org/model").is_err());
        assert!(parse_hf_link("https://huggingface.co/org/model/settings").is_err());
        assert!(parse_hf_link("").is_err());
    }

    #[test]
    fn filters_model_candidates_and_marks_the_best_quant() {
        let tree = json!([
            {"type": "directory", "path": "gguf", "size": 0},
            {"type": "file", "path": "README.md", "size": 100},
            {"type": "file", "path": "model.safetensors", "size": 1000},
            {"type": "file", "path": "mmproj-F16.gguf", "size": 10},
            {"type": "file", "path": "model-00001-of-00002.gguf", "size": 10},
            {"type": "file", "path": "model-Q4_K_M.gguf", "size": 400, "lfs": {"oid": "a".repeat(64), "size": 400}},
            {"type": "file", "path": "model-Q8_0.gguf", "size": 800, "lfs": {"oid": "b".repeat(64), "size": 800}},
            {"type": "file", "path": "model-Q5_K_M.gguf", "size": 500}
        ]);
        let link = parse_hf_link("https://huggingface.co/org/model").unwrap();
        let files = model_candidates(&parse_tree(&tree), &link).unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].path, "model-Q5_K_M.gguf");
        assert!(files[0].recommended);
        assert_eq!(files[0].label, "Q5_K_M");
        assert_eq!(files[0].sha256, None);
        assert_eq!(files[1].path, "model-Q4_K_M.gguf");
        assert_eq!(files[1].sha256.as_deref(), Some("a".repeat(64).as_str()));
        assert!(!files[1].recommended);
        assert_eq!(files[2].path, "model-Q8_0.gguf");
        assert_eq!(files[2].label, "Q8_0");

        let dir_link = parse_hf_link("https://huggingface.co/org/model/tree/main/gguf").unwrap();
        let dir_tree = json!([
            {"type": "file", "path": "other/model-Q4_K_M.gguf", "size": 1},
            {"type": "file", "path": "gguf/model-Q8_0.gguf", "size": 2}
        ]);
        let files = model_candidates(&parse_tree(&dir_tree), &dir_link).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "gguf/model-Q8_0.gguf");

        let tzf_tree = json!([
            {"type": "file", "path": "README.md", "size": 100},
            {"type": "file", "path": "silero_vad.onnx", "size": 2204103},
            {"type": "file", "path": "lm/shenava-fa-wiki-4gram.bin", "size": 989127623},
            {"type": "file", "path": "shenava-rizeh-v1.6.tzf", "size": 34619127},
            {"type": "file", "path": "other/model.tzf.gz", "size": 30000000}
        ]);
        let tzf_link = parse_hf_link("https://huggingface.co/Reza2kn/Shenava-Rizeh-v1.6").unwrap();
        let files = model_candidates(&parse_tree(&tzf_tree), &tzf_link).unwrap();
        assert_eq!(files.len(), 2);
        assert!(files.iter().any(|f| f.path == "shenava-rizeh-v1.6.tzf" && f.label == "TZF"));
        assert!(files.iter().any(|f| f.path == "other/model.tzf.gz" && f.label == "TZF.gz"));
        assert_eq!(files.iter().filter(|f| f.recommended).count(), 1);
    }

    #[test]
    fn linked_file_must_exist_and_be_supported() {
        let tree = parse_tree(&json!([
            {"type": "file", "path": "model.safetensors", "size": 1},
            {"type": "file", "path": "model.onnx", "size": 1},
            {"type": "file", "path": "model-Q4_K_M.gguf", "size": 2},
            {"type": "file", "path": "model-00001-of-00002.gguf", "size": 3},
            {"type": "file", "path": "mmproj-Q8_0.gguf", "size": 4},
            {"type": "file", "path": "shenava-rizeh-v1.6.tzf", "size": 5}
        ]));
        let file_link = |path: &str| {
            parse_hf_link(&format!(
                "https://huggingface.co/org/model/blob/main/{path}"
            ))
            .unwrap()
        };
        let picked = model_candidates(&tree, &file_link("model-Q4_K_M.gguf")).unwrap();
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].path, "model-Q4_K_M.gguf");
        let picked = model_candidates(&tree, &file_link("shenava-rizeh-v1.6.tzf")).unwrap();
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].label, "TZF");
        assert!(model_candidates(&tree, &file_link("missing.gguf")).is_err());
        assert!(model_candidates(&tree, &file_link("model.safetensors")).is_err());
        assert!(model_candidates(&tree, &file_link("model.onnx")).is_err());
        assert!(model_candidates(&tree, &file_link("model-00001-of-00002.gguf")).is_err());
        assert!(model_candidates(&tree, &file_link("mmproj-Q8_0.gguf")).is_err());
    }

    #[test]
    fn repo_without_supported_models_explains_the_limit() {
        let tree = parse_tree(&json!([
            {"type": "file", "path": "model.safetensors", "size": 1},
            {"type": "file", "path": "config.json", "size": 1}
        ]));
        let link = parse_hf_link("https://huggingface.co/openai/whisper-tiny").unwrap();
        let error = model_candidates(&tree, &link).unwrap_err().to_string();
        assert!(error.contains("No GGUF or TinyASR TZF"), "{error}");
        assert!(error.contains("safetensors"), "{error}");
    }

    #[test]
    fn reads_model_info_and_pagination_links() {
        let info = json!({"id": "org/model", "sha": "abc123", "gated": false, "private": false});
        assert_eq!(
            parse_model_info(&info).unwrap(),
            ("abc123".into(), "org/model".into(), false)
        );
        let gated = json!({"id": "org/model", "sha": "def456", "gated": "manual"});
        assert_eq!(
            parse_model_info(&gated).unwrap(),
            ("def456".into(), "org/model".into(), true)
        );
        assert!(parse_model_info(&json!({"id": "org/model"})).is_err());
        assert_eq!(
            next_link("<https://huggingface.co/api/models/o/m/tree/sha?cursor=next>; rel=\"next\", <https://x>; rel=\"prev\""),
            Some("https://huggingface.co/api/models/o/m/tree/sha?cursor=next".into())
        );
        assert_eq!(next_link("<https://x>; rel=\"prev\""), None);
    }

    #[test]
    fn pagination_urls_are_restricted_to_the_trusted_https_origin() {
        let relative = trusted_hf_pagination_url("/api/models/org/model/tree/sha?cursor=next").unwrap();
        assert_eq!(
            relative.as_str(),
            "https://huggingface.co/api/models/org/model/tree/sha?cursor=next"
        );
        for untrusted in [
            "https://evil.example/api/models/org/model/tree/sha",
            "https://huggingface.co.evil.example/api/models/org/model/tree/sha",
            "http://huggingface.co/api/models/org/model/tree/sha",
            "//evil.example/api/models/org/model/tree/sha",
            "https://user@huggingface.co/api/models/org/model/tree/sha",
            "https://huggingface.co:444/api/models/org/model/tree/sha",
        ] {
            assert!(
                trusted_hf_pagination_url(untrusted).is_err(),
                "should reject {untrusted}"
            );
        }
    }

    #[test]
    fn ids_and_file_names_are_safe_and_stable() {
        let id = custom_model_id("handy-computer/whisper-tiny-gguf", "abc123", "whisper-tiny-Q8_0.gguf");
        assert_eq!(
            id,
            custom_model_id("handy-computer/whisper-tiny-gguf", "abc123", "whisper-tiny-Q8_0.gguf")
        );
        assert!(id.starts_with("whisper-tiny-gguf-"));
        assert_ne!(id, custom_model_id("handy-computer/whisper-tiny-gguf", "abc123", "other.gguf"));
        assert_eq!(sanitize_file_name("gguf/model Q4_K_M.gguf"), "model_Q4_K_M.gguf");
        assert_eq!(sanitize_file_name("../secret.gguf"), "secret.gguf");
        assert_eq!(sanitize_file_name(".."), "model.bin");
        assert_eq!(sanitize_file_name("shenava/shenava-rizeh-v1.6.tzf"), "shenava-rizeh-v1.6.tzf");
        assert!(is_split_gguf("model-00001-of-00002.gguf"));
        assert!(!is_split_gguf("model-Q4_K_M.gguf"));
        assert_eq!(quant_label("model-Q4_K_M.gguf"), "Q4_K_M");
        assert_eq!(quant_label("model.gguf"), "GGUF");
        assert_eq!(candidate_label("shenava-rizeh-v1.6.tzf"), "TZF");
        assert_eq!(candidate_label("model.tzf.gz"), "TZF.gz");
        assert_eq!(candidate_label("model-Q4_K_M.gguf"), "Q4_K_M");
        assert_eq!(model_format("model.TZF"), Some(ModelFormat::Tzf));
        assert_eq!(model_format("model.tzf.gz"), Some(ModelFormat::Tzf));
        assert_eq!(model_format("model.gguf"), Some(ModelFormat::Gguf));
        assert_eq!(model_format("model.safetensors"), None);
        assert_eq!(percent_encode_path("gguf/model Q4.gguf"), "gguf/model%20Q4.gguf");
    }

    #[tokio::test]
    async fn unknown_size_download_verifies_hash_and_cleans_up_on_mismatch() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let payload = b"GGUFpayload".to_vec();
        let server_payload = payload.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf).await;
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    server_payload.len()
                );
                socket.write_all(header.as_bytes()).await.unwrap();
                socket.write_all(&server_payload).await.unwrap();
            }
        });
        let client = build_download_client(false).unwrap();
        let dir = std::env::temp_dir().join(format!("buadive-custom-{}", buadive_core::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let stage = dir.join("model.gguf.part");
        let url = format!("http://{addr}/model.gguf");
        let mut progress = |_: u8| {};
        download_unknown_size(&client, &url, "model.gguf", None, &stage, &mut progress)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&stage).unwrap(), payload);

        let bad = dir.join("bad.gguf.part");
        let error = download_unknown_size(
            &client,
            &url,
            "bad.gguf",
            Some(&"0".repeat(64)),
            &bad,
            &mut progress,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("SHA-256"), "{error}");
        assert!(!bad.exists());
        server.await.unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn wav_samples(path: &str) -> Vec<f32> {
        let bytes = std::fs::read(path).unwrap();
        let data_start = bytes
            .windows(4)
            .position(|window| window == b"data")
            .expect("WAV data chunk")
            + 8;
        bytes[data_start..]
            .chunks_exact(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0)
            .collect()
    }

    fn transcribe_custom_wav(
        dll: &str,
        vad: &str,
        model_path: &str,
        language: Option<&str>,
        wav: &str,
    ) -> (Option<String>, String) {
        let samples = wav_samples(wav);
        let mut engine = buadive_voice::TranscribeEngine::load_custom(
            Path::new(dll),
            Path::new(vad),
            Path::new(model_path),
            2,
            false,
            language,
        )
        .unwrap();
        let active = engine.active_language();
        engine.begin_stream().unwrap();
        for chunk in samples.chunks(512) {
            let _ = engine.feed_voiced(chunk, true).unwrap();
        }
        let text = engine.finalize().unwrap();
        (active, text)
    }

    #[tokio::test]
    #[ignore = "Downloads a real GGUF from Hugging Face; set BUADIVE_TEST_TRANSCRIBE_DLL and BUADIVE_TEST_VAD"]
    async fn downloads_and_validates_a_hugging_face_gguf() {
        let dll = std::env::var("BUADIVE_TEST_TRANSCRIBE_DLL")
            .expect("BUADIVE_TEST_TRANSCRIBE_DLL");
        let vad = std::env::var("BUADIVE_TEST_VAD").expect("BUADIVE_TEST_VAD");
        let link = std::env::var("BUADIVE_TEST_HF_LINK").unwrap_or_else(|_| {
            "https://huggingface.co/handy-computer/whisper-tiny-gguf".to_string()
        });
        let listing = list_hf_models(&link).await.unwrap();
        assert!(!listing.revision.is_empty());
        let file = listing
            .files
            .iter()
            .find(|file| file.label == "Q8_0")
            .or_else(|| listing.files.first())
            .cloned()
            .expect("GGUF candidate");
        let mut cfg = VoiceConfig::default();
        cfg.transcribe_dll_path = dll.clone();
        cfg.vad_model_path = vad.clone();
        cfg.stt_model_path.clear();
        cfg.custom_speech_models.clear();
        let mut progress = |p: u8| {
            if p % 25 == 0 {
                println!("{p}%");
            }
        };
        let model = install_custom_model(&mut cfg, &listing, &file, &mut progress)
            .await
            .unwrap();
        println!("{model:?}");
        assert!(Path::new(&model.path).is_file());
        assert!(!model.arch.is_empty(), "runtime reports the architecture");
        assert_eq!(cfg.stt_model_path, model.path);
        assert_eq!(cfg.custom_speech_models.len(), 1);
        if let Ok(wav) = std::env::var("BUADIVE_TEST_WAV") {
            let language = std::env::var("BUADIVE_TEST_LANGUAGE").ok();
            let (active, text) = transcribe_custom_wav(
                &dll,
                &vad,
                &model.path,
                language.as_deref(),
                &wav,
            );
            assert_eq!(active, language);
            println!("Transcribed: {text}");
            assert!(!text.trim().is_empty(), "expected speech text");
        }
        if let Ok(dir) = custom_models_folder() {
            let _ = std::fs::remove_dir_all(dir.join(&model.id));
        }
    }

    #[tokio::test]
    #[ignore = "Downloads a real TinyASR TZF model from Hugging Face; set BUADIVE_TEST_TRANSCRIBE_DLL and BUADIVE_TEST_VAD"]
    async fn downloads_and_validates_a_hugging_face_tzf() {
        let dll = std::env::var("BUADIVE_TEST_TRANSCRIBE_DLL")
            .expect("BUADIVE_TEST_TRANSCRIBE_DLL");
        let vad = std::env::var("BUADIVE_TEST_VAD").expect("BUADIVE_TEST_VAD");
        let link = std::env::var("BUADIVE_TEST_HF_TZF_LINK").unwrap_or_else(|_| {
            "https://huggingface.co/Reza2kn/Shenava-Rizeh-v1.6".to_string()
        });
        let listing = list_hf_models(&link).await.unwrap();
        assert!(!listing.revision.is_empty());
        let file = listing
            .files
            .iter()
            .find(|file| file.path.to_ascii_lowercase().ends_with(".tzf"))
            .cloned()
            .expect("TZF candidate");
        let mut cfg = VoiceConfig::default();
        cfg.transcribe_dll_path = dll.clone();
        cfg.vad_model_path = vad.clone();
        cfg.stt_model_path.clear();
        cfg.custom_speech_models.clear();
        let mut progress = |p: u8| {
            if p % 25 == 0 {
                println!("{p}%");
            }
        };
        let model = install_custom_model(&mut cfg, &listing, &file, &mut progress)
            .await
            .unwrap();
        println!("{model:?}");
        assert!(Path::new(&model.path).is_file());
        assert_eq!(model.arch, "tinyasr");
        assert!(model.variant.starts_with("TZF"), "{}", model.variant);
        assert!(
            model.languages.iter().any(|l| l.eq_ignore_ascii_case("fa")),
            "{:?}",
            model.languages
        );
        assert!(model.path.to_ascii_lowercase().ends_with(".tzf"));
        assert_eq!(cfg.stt_model_path, model.path);
        assert_eq!(cfg.custom_speech_models.len(), 1);
        if let Ok(wav) = std::env::var("BUADIVE_TEST_WAV") {
            let language = std::env::var("BUADIVE_TEST_LANGUAGE")
                .ok()
                .filter(|code| !code.trim().is_empty());
            let (active, text) = transcribe_custom_wav(
                &dll,
                &vad,
                &model.path,
                language.as_deref(),
                &wav,
            );
            assert_eq!(active, language);
            println!("Transcribed: {text}");
            assert!(!text.trim().is_empty(), "expected speech text");
        }
        if let Ok(dir) = custom_models_folder() {
            let _ = std::fs::remove_dir_all(dir.join(&model.id));
        }
    }

    #[tokio::test]
    async fn unpacks_a_gzipped_tzf_download() {
        use flate2::Compression;
        use flate2::write::GzEncoder;
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("buadive-gz-{}", buadive_core::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let packed = dir.join("model.tzf.gz.part");
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"TZF3payload").unwrap();
        std::fs::write(&packed, encoder.finish().unwrap()).unwrap();
        let unpacked = dir.join("model.tzf");
        unpack_gz(&packed, &unpacked).await.unwrap();
        assert_eq!(std::fs::read(&unpacked).unwrap(), b"TZF3payload");
        verify_tzf_magic(&unpacked).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn gguf_bytes(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(&(entries.len() as u64).to_le_bytes());
        for (key, value) in entries {
            bytes.extend_from_slice(&(key.len() as u64).to_le_bytes());
            bytes.extend_from_slice(key.as_bytes());
            bytes.extend_from_slice(&8u32.to_le_bytes());
            bytes.extend_from_slice(&(value.len() as u64).to_le_bytes());
            bytes.extend_from_slice(value.as_bytes());
        }
        bytes
    }

    #[test]
    fn reads_gguf_identity_metadata_and_skips_arrays() {
        let dir = std::env::temp_dir().join(format!("buadive-gguf-{}", buadive_core::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("model.gguf");
        std::fs::write(
            &good,
            gguf_bytes(&[
                ("general.architecture", "whisper"),
                ("general.name", "Whisper Tiny"),
                ("stt.variant", "tiny"),
            ]),
        )
        .unwrap();
        assert_eq!(
            read_gguf_meta(&good).unwrap(),
            GgufMeta {
                arch: "whisper".into(),
                name: "Whisper Tiny".into(),
                variant: "tiny".into()
            }
        );

        let mut with_array = Vec::new();
        with_array.extend_from_slice(b"GGUF");
        with_array.extend_from_slice(&3u32.to_le_bytes());
        with_array.extend_from_slice(&0u64.to_le_bytes());
        with_array.extend_from_slice(&3u64.to_le_bytes());
        with_array.extend_from_slice(&18u64.to_le_bytes());
        with_array.extend_from_slice(b"tokenizer.ggml.tok");
        with_array.extend_from_slice(&9u32.to_le_bytes());
        with_array.extend_from_slice(&8u32.to_le_bytes());
        with_array.extend_from_slice(&2u64.to_le_bytes());
        for token in ["hello", "world"] {
            with_array.extend_from_slice(&(token.len() as u64).to_le_bytes());
            with_array.extend_from_slice(token.as_bytes());
        }
        for (key, value) in [("general.architecture", "qwen3-asr"), ("general.name", "Qwen3")] {
            with_array.extend_from_slice(&(key.len() as u64).to_le_bytes());
            with_array.extend_from_slice(key.as_bytes());
            with_array.extend_from_slice(&8u32.to_le_bytes());
            with_array.extend_from_slice(&(value.len() as u64).to_le_bytes());
            with_array.extend_from_slice(value.as_bytes());
        }
        let array_file = dir.join("array.gguf");
        std::fs::write(&array_file, with_array).unwrap();
        let meta = read_gguf_meta(&array_file).unwrap();
        assert_eq!(meta.arch, "qwen3-asr");
        assert_eq!(meta.name, "Qwen3");

        let bad = dir.join("bad.gguf");
        std::fs::write(&bad, b"safetensors").unwrap();
        assert!(read_gguf_meta(&bad).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn gguf_magic_is_required() {
        let dir = std::env::temp_dir().join(format!("buadive-magic-{}", buadive_core::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.gguf");
        std::fs::write(&good, b"GGUFrest").unwrap();
        verify_gguf_magic(&good).unwrap();
        let bad = dir.join("bad.gguf");
        std::fs::write(&bad, b"safetensors").unwrap();
        assert!(verify_gguf_magic(&bad).is_err());
        let good_tzf = dir.join("good.tzf");
        std::fs::write(&good_tzf, b"TZF3rest").unwrap();
        verify_tzf_magic(&good_tzf).unwrap();
        let bad_tzf = dir.join("bad.tzf");
        std::fs::write(&bad_tzf, b"GGUFrest").unwrap();
        assert!(verify_tzf_magic(&bad_tzf).is_err());
        let bad_version = dir.join("old.tzf");
        std::fs::write(&bad_version, b"TZF9rest").unwrap();
        assert!(verify_tzf_magic(&bad_version).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
