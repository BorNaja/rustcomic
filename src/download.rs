use anyhow::{Context, Result};
use futures_util::StreamExt;
use reqwest::Client;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

#[derive(Debug, Clone, PartialEq)]
pub enum DownloadStatus {
    Pending,
    Downloading,
    Completed,
    Failed,
    Cancelled,
}

impl std::fmt::Display for DownloadStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DownloadStatus::Pending => write!(f, "Pending"),
            DownloadStatus::Downloading => write!(f, "Downloading"),
            DownloadStatus::Completed => write!(f, "Completed"),
            DownloadStatus::Failed => write!(f, "Failed"),
            DownloadStatus::Cancelled => write!(f, "Cancelled"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SourceType {
    Direct,
    Mediafire,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct DownloadTask {
    pub title: String,
    pub url: String,
    pub file_path: PathBuf,
    pub status: DownloadStatus,
    pub bytes_downloaded: u64,
    pub total_bytes: u64,
    pub error: Option<String>,
    pub cancelled: bool,
    pub source_type: SourceType,
}

impl DownloadTask {
    pub fn new(title: String, url: String, download_dir: PathBuf, source_type: SourceType) -> Self {
        let filename = if source_type == SourceType::Mediafire {
            format!("mediafire_link_{}.txt", title.chars().filter(|c| c.is_alphanumeric()).collect::<String>())
        } else {
            safe_filename(&extract_filename(&url))
        };
        let file_path = download_dir.join(&filename);

        Self {
            title,
            url,
            file_path,
            status: DownloadStatus::Pending,
            bytes_downloaded: 0,
            total_bytes: 0,
            error: None,
            cancelled: false,
            source_type,
        }
    }

    pub fn progress_percent(&self) -> f64 {
        if self.total_bytes == 0 {
            return 0.0;
        }
        (self.bytes_downloaded as f64 / self.total_bytes as f64) * 100.0
    }

    pub fn is_mediafire(&self) -> bool {
        self.source_type == SourceType::Mediafire
    }
}

/// Download a file from a URL to the given path with streaming
pub async fn download_file(url: &str, dest: &Path) -> Result<u64> {
    // Ensure parent directory exists
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .context("Failed to create download directory")?;
    }

    let client = Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(300))
        .build()?;

    let response = client
        .get(url)
        .send()
        .await
        .context("Failed to start download")?;

    if !response.status().is_success() {
        anyhow::bail!("HTTP {} for {}", response.status(), url);
    }

    let _total_size = response.content_length().unwrap_or(0);

    // Create temp file for atomic download
    let temp_path = dest.with_extension("part");
    let mut file = tokio::fs::File::create(&temp_path)
        .await
        .context("Failed to create temp file")?;

    // Stream download with progress
    let mut downloaded: u64 = 0;
    let mut stream = response.bytes_stream();

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("Error while downloading chunk")?;
        file.write_all(&chunk)
            .await
            .context("Failed to write chunk to file")?;
        downloaded += chunk.len() as u64;
    }

    file.flush().await?;
    drop(file);

    // Atomically rename temp file to final destination
    tokio::fs::rename(&temp_path, dest)
        .await
        .context("Failed to finalize download")?;

    Ok(downloaded)
}

/// Download using aria2c if available (for better performance)
pub async fn download_with_aria2c(url: &str, dest: &Path) -> Result<u64> {
    if !is_aria2c_available() {
        anyhow::bail!("aria2c is not available");
    }

    // Ensure parent directory exists
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .context("Failed to create download directory")?;
    }

    let output = tokio::process::Command::new("aria2c")
        .arg("--console-log-level=warn")
        .arg("--summary-interval=0")
        .arg("-d")
        .arg(dest.parent().unwrap())
        .arg("-o")
        .arg(dest.file_name().unwrap())
        .arg(url)
        .output()
        .await
        .context("Failed to execute aria2c")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("aria2c failed: {}", stderr);
    }

    // Get file size
    let metadata = tokio::fs::metadata(dest)
        .await
        .context("Failed to get file metadata")?;

    Ok(metadata.len())
}

/// Extract filename from a URL
fn extract_filename(url: &str) -> String {
    url.rsplit('/')
        .next()
        .unwrap_or("download")
        .split('?')
        .next()
        .unwrap_or("download")
        .to_string()
}

/// Sanitize a filename by removing invalid characters
pub fn safe_filename(name: &str) -> String {
    let decoded = urlencoding::decode(name).unwrap_or_else(|_| name.into());
    let re = regex::Regex::new(r#"[\\/:*?"<>|]"#).unwrap();
    let sanitized = re.replace_all(&decoded, "").to_string();
    if sanitized.is_empty() {
        "download".to_string()
    } else {
        sanitized
    }
}

/// Check if aria2c is available on the system
pub fn is_aria2c_available() -> bool {
    std::process::Command::new("aria2c")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Format bytes into human-readable string
pub fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;

    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.2} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.2} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} B", bytes)
    }
}
