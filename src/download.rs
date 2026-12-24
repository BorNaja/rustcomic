use anyhow::{Context, Result};
use reqwest::Client;
use std::path::{Path, PathBuf};
use std::time::Duration;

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
}

impl DownloadTask {
    pub fn new(title: String, url: String, download_dir: PathBuf) -> Self {
        let filename = safe_filename(&extract_filename(&url));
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
        }
    }

    pub fn progress_percent(&self) -> f64 {
        if self.total_bytes == 0 {
            return 0.0;
        }
        (self.bytes_downloaded as f64 / self.total_bytes as f64) * 100.0
    }
}

/// Download a file from a URL to the given path
pub async fn download_file(url: &str, dest: &Path) -> Result<u64> {
    // Ensure parent directory exists
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).context("Failed to create download directory")?;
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

    let total_size = response.content_length().unwrap_or(0);
    let bytes = response.bytes().await.context("Failed to read download body")?;

    // Write to temp file first, then rename
    let temp_path = dest.with_extension("part");
    std::fs::write(&temp_path, &bytes).context("Failed to write download to disk")?;
    std::fs::rename(&temp_path, dest).context("Failed to finalize download")?;

    Ok(bytes.len() as u64)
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
