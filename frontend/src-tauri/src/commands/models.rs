use serde::Serialize;
use tauri::{AppHandle, State};

use crate::error::{AppError, AppResult};
use crate::events;
use crate::model_registry::{catalog, HardwareProfile, ModelArtifact, ModelRole};
use crate::models::{DownloadProgress, DownloadReport};
use crate::state::AppState;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelStatus {
    pub artifact: ModelArtifact,
    pub installed: bool,
    pub installed_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelHubResponse {
    pub hardware: HardwareProfile,
    pub acceleration_mode: String,
    pub available_bytes: u64,
    pub models: Vec<ModelStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFileVerificationStatus {
    Valid,
    Missing,
    SizeMismatch,
    HashMismatch,
    Unreadable,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFileVerification {
    pub filename: String,
    pub status: ModelFileVerificationStatus,
    pub expected_bytes: u64,
    pub actual_bytes: u64,
    pub expected_sha256: String,
    pub actual_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelVerificationReport {
    pub artifact_id: String,
    pub valid: bool,
    pub removed_bytes: u64,
    pub files: Vec<ModelFileVerification>,
}

#[tauri::command]
pub fn list_models(state: State<'_, AppState>) -> ModelHubResponse {
    let models = catalog(&state.brand.manifest().model_registry, &state.hardware)
        .into_iter()
        .map(|artifact| {
            let installed = artifact.is_installed(&state.paths.models_dir);
            let installed_bytes = artifact
                .files
                .iter()
                .filter_map(|file| {
                    let path = artifact.local_path(&state.paths.models_dir, &file.filename);
                    std::fs::metadata(path).ok().map(|meta| meta.len())
                })
                .sum();
            ModelStatus {
                artifact,
                installed,
                installed_bytes,
            }
        })
        .collect();
    let mode = crate::synthesis::sidecar::acceleration_mode(&state.paths.models_dir);
    let mut hardware = state.hardware.clone();
    if mode == "cpu" {
        hardware.accelerator = if hardware.arch == "aarch64" {
            "CPU · ARM NEON".into()
        } else {
            "CPU · AVX2".into()
        };
    }
    ModelHubResponse {
        hardware,
        acceleration_mode: mode,
        available_bytes: fs2::available_space(&state.paths.models_dir).unwrap_or(0),
        models,
    }
}

#[tauri::command]
pub async fn verify_model(
    state: State<'_, AppState>,
    artifact_id: String,
) -> AppResult<ModelVerificationReport> {
    let artifact = find_artifact(&state, &artifact_id)?;
    let mut files = Vec::with_capacity(artifact.files.len());

    for file in &artifact.files {
        let path = artifact.local_path(&state.paths.models_dir, &file.filename);
        let actual_bytes = std::fs::metadata(&path)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        if !path.is_file() {
            files.push(ModelFileVerification {
                filename: file.filename.clone(),
                status: ModelFileVerificationStatus::Missing,
                expected_bytes: file.size_bytes,
                actual_bytes,
                expected_sha256: file.sha256.clone(),
                actual_sha256: None,
            });
            continue;
        }
        if actual_bytes != file.size_bytes {
            files.push(ModelFileVerification {
                filename: file.filename.clone(),
                status: ModelFileVerificationStatus::SizeMismatch,
                expected_bytes: file.size_bytes,
                actual_bytes,
                expected_sha256: file.sha256.clone(),
                actual_sha256: None,
            });
            continue;
        }

        let hash_path = path.clone();
        let digest = tokio::task::spawn_blocking(move || crate::models::sha256_file(&hash_path))
            .await
            .map_err(|error| {
                AppError::Invalid(format!("model verification task failed: {error}"))
            })?;
        let (status, actual_sha256) = match digest {
            Ok(digest) if digest.eq_ignore_ascii_case(&file.sha256) => {
                (ModelFileVerificationStatus::Valid, Some(digest))
            }
            Ok(digest) => (ModelFileVerificationStatus::HashMismatch, Some(digest)),
            Err(_) => (ModelFileVerificationStatus::Unreadable, None),
        };
        files.push(ModelFileVerification {
            filename: file.filename.clone(),
            status,
            expected_bytes: file.size_bytes,
            actual_bytes,
            expected_sha256: file.sha256.clone(),
            actual_sha256,
        });
    }

    let valid = files
        .iter()
        .all(|file| file.status == ModelFileVerificationStatus::Valid);
    if valid && artifact.role == ModelRole::SearchEmbedding {
        let mut client = super::search::spawn_embedding_worker(&state, &artifact)
            .await
            .map_err(|error| {
                AppError::Invalid(format!(
                    "semantic search model passed checksum verification but could not be loaded: {error}"
                ))
            })?;
        let embeddings = client
            .embed(vec!["passage: local model verification".into()])
            .await
            .map_err(|error| {
                AppError::Invalid(format!(
                    "semantic search model loaded but inference verification failed: {error}"
                ))
            })?;
        let _ = client.shutdown().await;
        if embeddings.first().is_none_or(|vector| vector.is_empty()) {
            return Err(AppError::Invalid(
                "semantic search model verification returned no embedding".into(),
            ));
        }
    }
    if valid && artifact.role == ModelRole::SlideOcr {
        let artifact = artifact.clone();
        let models_dir = state.paths.models_dir.clone();
        tokio::task::spawn_blocking(move || -> AppResult<()> {
            let engine = crate::screenshot::ocr::default_ocr_engine(Some(artifact), models_dir);
            let image =
                image::load_from_memory(include_bytes!("../../ocr-smoke-test.png"))?.to_rgba8();
            let text = engine.recognize_rgba(image.width(), image.height(), image.as_raw())?;
            if !text.to_lowercase().contains("budget approved") {
                return Err(AppError::Invalid(format!(
                    "slide OCR model loaded but verification text was not recognized (got: {})",
                    if text.trim().is_empty() {
                        "no text"
                    } else {
                        text.trim()
                    }
                )));
            }
            Ok(())
        })
        .await
        .map_err(|error| {
            AppError::Invalid(format!("slide OCR verification task failed: {error}"))
        })??;
    }
    let mut removed_bytes = 0u64;
    if !valid {
        for file in &artifact.files {
            let verification = files
                .iter()
                .find(|entry| entry.filename == file.filename)
                .expect("every artifact file is verified");
            if matches!(
                verification.status,
                ModelFileVerificationStatus::Valid | ModelFileVerificationStatus::Unreadable
            ) {
                continue;
            }
            let path = artifact.local_path(&state.paths.models_dir, &file.filename);
            if path.is_file() {
                removed_bytes = removed_bytes.saturating_add(verification.actual_bytes);
                std::fs::remove_file(path)?;
            }
        }
    }
    Ok(ModelVerificationReport {
        artifact_id,
        valid,
        removed_bytes,
        files,
    })
}

#[tauri::command]
pub async fn set_acceleration_mode(state: State<'_, AppState>, mode: String) -> AppResult<String> {
    let saved = crate::synthesis::sidecar::set_acceleration_mode(&state.paths.models_dir, &mode)
        .map_err(AppError::Invalid)?;
    state.asr.lock().await.take();
    let engine_id = state.refresh_synthesis_engine(None).await;
    tracing::info!(mode = %saved, engine_id = %engine_id, "updated acceleration preference");
    Ok(saved)
}

#[tauri::command]
pub fn probe_hardware(state: State<'_, AppState>) -> HardwareProfile {
    state.hardware.clone()
}

#[tauri::command]
pub async fn download_model(
    app: AppHandle,
    state: State<'_, AppState>,
    artifact_id: String,
) -> AppResult<Vec<DownloadReport>> {
    if state.brand.manifest().features.air_gapped_enforcement
        && std::env::var("MEMO_STRICT_AIRGAP").as_deref() == Ok("1")
    {
        return Err(AppError::Download(
            "strict air-gapped policy is active: stage SHA-256 verified weights in your local models directory instead of downloading over HTTPS"
                .into(),
        ));
    }
    let artifact = find_artifact(&state, &artifact_id)?;
    let mut reports = Vec::with_capacity(artifact.files.len());
    for file in &artifact.files {
        let report = state
            .models
            .download(&artifact, file, |progress: DownloadProgress| {
                let _ = events::emit(&app, events::MODELS_DOWNLOAD_PROGRESS, progress);
            })
            .await?;
        reports.push(report);
    }

    if artifact.role == ModelRole::SearchEmbedding {
        super::search::spawn_embedding_index_backfill(&app);
    }

    if matches!(artifact.role, ModelRole::Slm | ModelRole::ProSlm) {
        let engine_id = state.refresh_synthesis_engine(Some(&artifact.id)).await;
        tracing::info!(
            artifact_id = %artifact.id,
            engine_id = %engine_id,
            "hot-swapped synthesis engine after model installation"
        );
    }

    Ok(reports)
}

#[tauri::command]
pub async fn cancel_model_download(
    state: State<'_, AppState>,
    artifact_id: String,
) -> AppResult<bool> {
    Ok(state.models.cancel(&artifact_id).await)
}

#[tauri::command]
pub async fn delete_model(state: State<'_, AppState>, artifact_id: String) -> AppResult<u64> {
    let artifact = find_artifact(&state, &artifact_id)?;
    let _ = state.models.cancel(&artifact_id).await;
    if artifact.role == ModelRole::SearchEmbedding {
        let mut worker = state.embedding_worker.lock().await;
        if worker
            .as_ref()
            .is_some_and(|(model_id, _)| model_id == &artifact.id)
        {
            if let Some((_, client)) = worker.take() {
                let _ = client.shutdown().await;
            }
        }
    }
    let mut removed = 0u64;
    for file in &artifact.files {
        let path = artifact.local_path(&state.paths.models_dir, &file.filename);
        if !path.starts_with(&state.paths.models_dir) {
            return Err(AppError::Invalid(
                "model path escapes the models directory".into(),
            ));
        }
        if path.is_file() {
            removed += std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
            std::fs::remove_file(&path)?;
        }
        let partial = crate::models::partial_path(&path);
        if partial.is_file() {
            std::fs::remove_file(&partial)?;
        }
    }

    match artifact.role {
        ModelRole::Asr | ModelRole::FallbackAsr => {
            let mut cached = state.asr.lock().await;
            if cached.as_ref().is_some_and(|c| c.model_id == artifact.id) {
                *cached = None;
            }
        }
        ModelRole::Slm | ModelRole::ProSlm => {
            let engine_id = state.refresh_synthesis_engine(None).await;
            tracing::info!(
                artifact_id = %artifact.id,
                engine_id = %engine_id,
                "refreshed synthesis engine after deleting model"
            );
        }
        ModelRole::SlideOcr => {
            state.ocr.read().await.reset();
        }
        ModelRole::SearchEmbedding
        | ModelRole::DiarizationSegmentation
        | ModelRole::SpeakerEmbedding => {}
    }

    Ok(removed)
}

#[tauri::command]
pub async fn unload_models(state: State<'_, AppState>) -> AppResult<()> {
    state.unload_active_models().await;
    Ok(())
}

fn find_artifact(state: &AppState, artifact_id: &str) -> AppResult<ModelArtifact> {
    catalog(&state.brand.manifest().model_registry, &state.hardware)
        .into_iter()
        .find(|artifact| artifact.id == artifact_id)
        .ok_or_else(|| AppError::not_found(format!("model artifact {artifact_id}")))
}
