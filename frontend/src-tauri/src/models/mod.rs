//! Resumable model downloads with SHA-256 verification, per-artifact write
//! serialization, and clean cancellation that preserves `.part` files for HTTP
//! Range resume.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::fs::OpenOptions as TokioOpenOptions;
use tokio::io::AsyncWriteExt;
use tokio::sync::{watch, Mutex};

use crate::error::{AppError, AppResult};
use crate::model_registry::{safe_model_filename, ModelArtifact, ModelFile};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadPhase {
    Downloading,
    Verifying,
    Complete,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    pub artifact_id: String,
    pub filename: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: f32,
    pub phase: DownloadPhase,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadReport {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    pub resumed_from: u64,
}

const DOWNLOAD_HEADROOM_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone)]
pub struct ModelDownloader {
    client: reqwest::Client,
    base_url: String,
    models_dir: PathBuf,
    locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    cancellations: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
}

impl ModelDownloader {
    pub fn new(base_url: impl Into<String>, models_dir: impl Into<PathBuf>) -> AppResult<Self> {
        let base_url = base_url.into();
        if !(base_url.starts_with("https://") || base_url.starts_with("http://127.0.0.1")) {
            return Err(AppError::Download(
                "model downloads require HTTPS (or loopback for tests)".into(),
            ));
        }
        let client = reqwest::Client::builder()
            .user_agent(concat!("memo-model-downloader/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
            models_dir: models_dir.into(),
            locks: Arc::new(Mutex::new(HashMap::new())),
            cancellations: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn models_dir(&self) -> &Path {
        &self.models_dir
    }

    /// Request cancellation of an in-flight download for `artifact_id`.
    /// Returns `true` if an active download was signaled.
    pub async fn cancel(&self, artifact_id: &str) -> bool {
        let map = self.cancellations.lock().await;
        if let Some(tx) = map.get(artifact_id) {
            let _ = tx.send(true);
            return true;
        }
        false
    }

    async fn artifact_lock(&self, key: &str) -> Arc<Mutex<()>> {
        let mut map = self.locks.lock().await;
        Arc::clone(
            map.entry(key.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    pub async fn download<F>(
        &self,
        artifact: &ModelArtifact,
        file: &ModelFile,
        mut on_progress: F,
    ) -> AppResult<DownloadReport>
    where
        F: FnMut(DownloadProgress),
    {
        if std::env::var("MEMO_FORCE_AIRGAP_NO_DOWNLOAD").as_deref() == Ok("1") {
            return Err(AppError::Download(
                "network model downloads are disabled by strict air-gap policy; pre-stage verified files into the models directory".into(),
            ));
        }

        let filename = safe_model_filename(&file.filename)?;
        if file.size_bytes == 0 {
            return Err(AppError::Download(
                "model file has zero expected size".into(),
            ));
        }

        // Serialize concurrent downloads targeting the same `(artifact, file)` so
        // two overlapping requests can never interleave writes into `.part`.
        let lock_key = format!("{}:{filename}", artifact.id);
        let file_mutex = self.artifact_lock(&lock_key).await;
        let _file_guard = file_mutex.lock().await;

        let destination = artifact.local_path(&self.models_dir, filename);
        if destination.is_file()
            && fs::metadata(&destination)
                .map(|meta| meta.len() == file.size_bytes)
                .unwrap_or(false)
        {
            let dest_for_hash = destination.clone();
            if let Ok(Ok(digest)) =
                tokio::task::spawn_blocking(move || sha256_file(&dest_for_hash)).await
            {
                if file.sha256.eq_ignore_ascii_case(&digest) {
                    on_progress(progress(
                        artifact,
                        file,
                        file.size_bytes,
                        DownloadPhase::Complete,
                    ));
                    return Ok(DownloadReport {
                        path: destination.to_string_lossy().into_owned(),
                        bytes: file.size_bytes,
                        sha256: digest,
                        resumed_from: file.size_bytes,
                    });
                }
            }
        }

        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }

        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        {
            self.cancellations
                .lock()
                .await
                .insert(artifact.id.clone(), cancel_tx);
        }

        let outcome = self
            .download_locked(
                artifact,
                file,
                filename,
                &destination,
                &mut cancel_rx,
                &mut on_progress,
            )
            .await;

        self.cancellations.lock().await.remove(&artifact.id);
        outcome
    }

    async fn download_locked<F>(
        &self,
        artifact: &ModelArtifact,
        file: &ModelFile,
        filename: &str,
        destination: &Path,
        cancel_rx: &mut watch::Receiver<bool>,
        on_progress: &mut F,
    ) -> AppResult<DownloadReport>
    where
        F: FnMut(DownloadProgress),
    {
        let part = partial_path(destination);
        let mut existing = fs::metadata(&part).map(|meta| meta.len()).unwrap_or(0);
        let mut restart_reclaimable = 0;
        if existing > file.size_bytes {
            fs::remove_file(&part)?;
            existing = 0;
        }

        let url = artifact.download_url(&self.base_url, filename);
        let mut request = self.client.get(&url);
        if existing > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={existing}-"));
        }
        let response = request.send().await?;
        let status = response.status();
        let resumed = existing > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT;
        if !resumed {
            if status != reqwest::StatusCode::OK {
                return Err(AppError::Download(format!(
                    "model download failed with HTTP {status}"
                )));
            }
            restart_reclaimable = existing;
            existing = 0;
        }
        if let Some(content_length) = response.content_length() {
            let expected = existing + content_length;
            if expected != file.size_bytes {
                return Err(AppError::Download(format!(
                    "size mismatch for {filename}: expected {}, server reports {expected}",
                    file.size_bytes
                )));
            }
        }

        if let Some(parent) = destination.parent() {
            ensure_download_space(
                parent,
                file.size_bytes.saturating_sub(existing),
                filename,
                restart_reclaimable,
            )?;
        }

        let mut output = if resumed {
            TokioOpenOptions::new().append(true).open(&part).await?
        } else {
            TokioOpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&part)
                .await?
        };
        let mut downloaded = existing;
        on_progress(progress(
            artifact,
            file,
            downloaded,
            DownloadPhase::Downloading,
        ));
        let mut stream = response.bytes_stream();

        loop {
            tokio::select! {
                changed = cancel_rx.changed() => {
                    if changed.is_ok() && *cancel_rx.borrow() {
                        let _ = output.flush().await;
                        return Err(AppError::Download(format!(
                            "download of {} cancelled ({downloaded}/{} bytes saved for resume)",
                            artifact.id, file.size_bytes
                        )));
                    }
                }
                next_chunk = stream.next() => {
                    let Some(chunk) = next_chunk else {
                        break;
                    };
                    let chunk = chunk?;
                    output.write_all(&chunk).await?;
                    downloaded = downloaded.saturating_add(chunk.len() as u64);
                    if downloaded > file.size_bytes {
                        drop(output);
                        let _ = fs::remove_file(&part);
                        return Err(AppError::Download(format!(
                            "{filename} exceeded its declared {}-byte size",
                            file.size_bytes
                        )));
                    }
                    on_progress(progress(
                        artifact,
                        file,
                        downloaded,
                        DownloadPhase::Downloading,
                    ));
                }
            }
        }

        output.flush().await?;
        drop(output);

        if downloaded != file.size_bytes {
            return Err(AppError::Download(format!(
                "incomplete download for {filename}: {downloaded}/{} bytes",
                file.size_bytes
            )));
        }

        on_progress(progress(
            artifact,
            file,
            downloaded,
            DownloadPhase::Verifying,
        ));
        let part_for_hash = part.clone();
        let digest = tokio::task::spawn_blocking(move || sha256_file(&part_for_hash))
            .await
            .map_err(|error| AppError::Download(format!("hash task failed: {error}")))??;

        if !file.sha256.eq_ignore_ascii_case(&digest) {
            let _ = fs::remove_file(&part);
            return Err(AppError::Download(format!(
                "SHA-256 mismatch for {filename}: expected {}, got {digest}",
                file.sha256
            )));
        }
        if destination.exists() {
            fs::remove_file(destination)?;
        }
        fs::rename(&part, destination)?;
        on_progress(progress(
            artifact,
            file,
            downloaded,
            DownloadPhase::Complete,
        ));

        Ok(DownloadReport {
            path: destination.to_string_lossy().into_owned(),
            bytes: downloaded,
            sha256: digest,
            resumed_from: if resumed { existing } else { 0 },
        })
    }

    pub async fn download_artifact<F>(
        &self,
        artifact: &ModelArtifact,
        mut on_progress: F,
    ) -> AppResult<Vec<DownloadReport>>
    where
        F: FnMut(DownloadProgress),
    {
        let mut reports = Vec::with_capacity(artifact.files.len());
        for file in &artifact.files {
            let report = self.download(artifact, file, &mut on_progress).await?;
            reports.push(report);
        }
        Ok(reports)
    }
}

fn ensure_download_space(
    directory: &Path,
    download_bytes: u64,
    filename: &str,
    reclaimable_bytes: u64,
) -> AppResult<()> {
    let required = download_bytes.saturating_add(DOWNLOAD_HEADROOM_BYTES);
    let available = fs2::available_space(directory)?.saturating_add(reclaimable_bytes);
    if available < required {
        return Err(AppError::Download(format!(
            "not enough free disk space for {filename}: need {} ({} download plus {} safety margin), but only {} is available",
            format_bytes(required),
            format_bytes(download_bytes),
            format_bytes(DOWNLOAD_HEADROOM_BYTES),
            format_bytes(available)
        )));
    }
    Ok(())
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn partial_path(destination: &Path) -> PathBuf {
    let filename = destination
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "model".into());
    destination.with_file_name(format!("{filename}.part"))
}

pub fn sha256_file(path: &Path) -> AppResult<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_digest(hasher.finalize().as_slice()))
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_digest(hasher.finalize().as_slice())
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn progress(
    artifact: &ModelArtifact,
    file: &ModelFile,
    downloaded: u64,
    phase: DownloadPhase,
) -> DownloadProgress {
    DownloadProgress {
        artifact_id: artifact.id.clone(),
        filename: file.filename.clone(),
        downloaded_bytes: downloaded,
        total_bytes: file.size_bytes,
        percent: if file.size_bytes == 0 {
            0.0
        } else {
            (downloaded as f64 / file.size_bytes as f64 * 100.0) as f32
        },
        phase,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_registry::ModelRole;
    use std::io::Write as _;
    use std::net::TcpListener;

    fn artifact(size: u64, sha: String) -> ModelArtifact {
        ModelArtifact {
            id: "test-model".into(),
            role: ModelRole::Asr,
            repo: "test/model".into(),
            files: vec![ModelFile {
                filename: "weights.bin".into(),
                size_bytes: size,
                sha256: sha,
            }],
            description: "test".into(),
            min_ram_gb: 0,
            recommended: false,
            accelerator: "cpu".into(),
        }
    }

    fn serve_once(body: Vec<u8>, resume_from: usize) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let read = socket.read(&mut request).unwrap();
            let request = String::from_utf8_lossy(&request[..read]).to_string();
            let range = request
                .lines()
                .find(|line| line.to_ascii_lowercase().starts_with("range:"))
                .map(|line| line.trim().to_string())
                .unwrap_or_default();
            let (status, payload) = if range.is_empty() {
                ("200 OK", body.clone())
            } else {
                assert_eq!(
                    range.to_ascii_lowercase(),
                    format!("range: bytes={resume_from}-"),
                    "{request}"
                );
                ("206 Partial Content", body[resume_from..].to_vec())
            };
            let header = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Range: bytes {resume_from}-{}/{}\r\nConnection: close\r\n\r\n",
                payload.len(),
                body.len().saturating_sub(1),
                body.len()
            );
            socket.write_all(header.as_bytes()).unwrap();
            socket.write_all(&payload).unwrap();
            range
        });
        (format!("http://{address}"), handle)
    }

    #[tokio::test]
    async fn downloads_verifies_and_reports_complete() {
        let body = vec![7u8; 32 * 1024];
        let (base, server) = serve_once(body.clone(), 0);
        let dir = tempfile::tempdir().unwrap();
        let downloader = ModelDownloader::new(base, dir.path()).unwrap();
        let artifact = artifact(body.len() as u64, sha256_bytes(&body));
        let mut phases = Vec::new();
        let report = downloader
            .download(&artifact, &artifact.files[0], |update| {
                phases.push(update.phase)
            })
            .await
            .unwrap();
        server.join().unwrap();
        assert_eq!(report.bytes, body.len() as u64);
        assert_eq!(report.resumed_from, 0);
        assert_eq!(fs::read(&report.path).unwrap(), body);
        assert!(phases.contains(&DownloadPhase::Downloading));
        assert!(phases.contains(&DownloadPhase::Verifying));
        assert_eq!(phases.last(), Some(&DownloadPhase::Complete));
        assert!(!partial_path(Path::new(&report.path)).exists());
    }

    #[tokio::test]
    async fn concurrent_identical_downloads_serialize_and_short_circuit_after_verification() {
        let body = vec![5u8; 16 * 1024];
        // Only ONE HTTP connection is served - the second concurrent caller must
        // wait on the per-artifact lock and then see the verified file on disk!
        let (base, server) = serve_once(body.clone(), 0);
        let dir = tempfile::tempdir().unwrap();
        let downloader = ModelDownloader::new(base, dir.path()).unwrap();
        let model = artifact(body.len() as u64, sha256_bytes(&body));

        let d1 = downloader.clone();
        let m1 = model.clone();
        let d2 = downloader.clone();
        let m2 = model.clone();

        let (r1, r2) = tokio::join!(
            d1.download(&m1, &m1.files[0], |_| {}),
            d2.download(&m2, &m2.files[0], |_| {})
        );
        server.join().unwrap();
        assert_eq!(r1.unwrap().bytes, body.len() as u64);
        assert_eq!(r2.unwrap().bytes, body.len() as u64);
    }

    #[tokio::test]
    async fn resumes_a_partial_file_with_a_range_request() {
        let body = vec![9u8; 40 * 1024];
        let resume_from = 12 * 1024;
        let (base, server) = serve_once(body.clone(), resume_from);
        let dir = tempfile::tempdir().unwrap();
        let artifact = artifact(body.len() as u64, sha256_bytes(&body));
        let destination = artifact.local_path(dir.path(), "weights.bin");
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::write(partial_path(&destination), &body[..resume_from]).unwrap();

        let downloader = ModelDownloader::new(base, dir.path()).unwrap();
        let report = downloader
            .download(&artifact, &artifact.files[0], |_| {})
            .await
            .unwrap();
        server.join().unwrap();
        assert_eq!(report.resumed_from, resume_from as u64);
        assert_eq!(fs::read(&report.path).unwrap(), body);
    }

    #[tokio::test]
    async fn rejects_a_hash_mismatch_and_removes_the_partial() {
        let body = vec![3u8; 8 * 1024];
        let (base, server) = serve_once(body.clone(), 0);
        let dir = tempfile::tempdir().unwrap();
        let artifact = artifact(body.len() as u64, "00".repeat(32));
        let downloader = ModelDownloader::new(base, dir.path()).unwrap();
        let error = downloader
            .download(&artifact, &artifact.files[0], |_| {})
            .await
            .unwrap_err();
        server.join().unwrap();
        assert!(error.to_string().contains("SHA-256 mismatch"));
        let destination = artifact.local_path(dir.path(), "weights.bin");
        assert!(!destination.exists());
        assert!(!partial_path(&destination).exists());
    }

    #[test]
    fn refuses_non_https_endpoints_except_loopback() {
        assert!(ModelDownloader::new("http://example.com", "/tmp/models").is_err());
        assert!(ModelDownloader::new("https://huggingface.co", "/tmp/models").is_ok());
        assert!(ModelDownloader::new("http://127.0.0.1:9999", "/tmp/models").is_ok());
    }

    #[test]
    fn disk_space_preflight_rejects_impossible_downloads() {
        let dir = tempfile::tempdir().unwrap();
        let error = ensure_download_space(dir.path(), u64::MAX / 2, "weights.bin", 0).unwrap_err();
        assert!(error.to_string().contains("not enough free disk space"));
    }

    #[test]
    fn byte_formatting_is_human_readable() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MiB");
    }

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_bytes(b"hello"),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }

    #[tokio::test]
    async fn refuses_path_traversal_filenames() {
        let dir = tempfile::tempdir().unwrap();
        let mut model = artifact(1, "11".repeat(32));
        model.files[0].filename = "../escape.bin".into();
        let downloader = ModelDownloader::new("https://example.com", dir.path()).unwrap();
        let error = downloader
            .download(&model, &model.files[0], |_| {})
            .await
            .unwrap_err();
        assert!(error.to_string().contains("filename"));
    }
}
