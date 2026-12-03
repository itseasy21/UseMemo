use std::path::Path;

use memo_litert_bridge::WorkerClient;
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
    pub cleanup_only: bool,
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

fn legacy_cleanup_overlaps_catalog(
    legacy: &ModelArtifact,
    catalog: &[ModelArtifact],
    models_dir: &Path,
) -> bool {
    legacy.files.iter().any(|legacy_file| {
        let legacy_path = legacy.local_path(models_dir, &legacy_file.filename);
        catalog.iter().any(|catalog_artifact| {
            catalog_artifact.files.iter().any(|catalog_file| {
                catalog_artifact.local_path(models_dir, &catalog_file.filename) == legacy_path
            })
        })
    })
}

#[tauri::command]
pub fn list_models(state: State<'_, AppState>) -> ModelHubResponse {
    let mut models: Vec<_> = catalog(&state.brand.manifest().model_registry, &state.hardware)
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
                cleanup_only: false,
            }
        })
        .collect();
    let cataloged = models
        .iter()
        .map(|entry| entry.artifact.id.clone())
        .collect::<std::collections::BTreeSet<_>>();
    let catalog_artifacts = models
        .iter()
        .map(|entry| entry.artifact.clone())
        .collect::<Vec<_>>();
    for artifact in crate::model_registry::legacy_slm_artifacts() {
        if cataloged.contains(&artifact.id)
            || legacy_cleanup_overlaps_catalog(
                &artifact,
                &catalog_artifacts,
                &state.paths.models_dir,
            )
            || !artifact.is_installed(&state.paths.models_dir)
        {
            continue;
        }
        let installed_bytes = artifact
            .files
            .iter()
            .filter_map(|file| {
                let path = artifact.local_path(&state.paths.models_dir, &file.filename);
                std::fs::metadata(path).ok().map(|meta| meta.len())
            })
            .sum();
        models.push(ModelStatus {
            artifact,
            installed: true,
            installed_bytes,
            cleanup_only: true,
        });
    }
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

async fn smoke_test_slm_artifact(
    artifact: &ModelArtifact,
    models_dir: &Path,
    hardware: &HardwareProfile,
) -> AppResult<()> {
    let file = artifact
        .files
        .first()
        .ok_or_else(|| AppError::Invalid("synthesis model artifact has no model file".into()))?;
    let model_path = artifact.local_path(models_dir, &file.filename);
    let program = crate::synthesis::sidecar::worker_for_model(&model_path).ok_or_else(|| {
        AppError::Invalid(
            "synthesis model passed checksum verification but the local inference worker is unavailable"
                .into(),
        )
    })?;
    let mut client = WorkerClient::spawn(&program, &[]).await.map_err(|error| {
        AppError::Invalid(format!(
            "synthesis inference worker could not be started: {error}"
        ))
    })?;
    client.hello().await.map_err(|error| {
        AppError::Invalid(format!(
            "synthesis inference worker did not answer its handshake: {error}"
        ))
    })?;
    let mode = crate::synthesis::sidecar::acceleration_mode(models_dir);
    let backend = if model_path.extension().is_some_and(|ext| ext == "litertlm") {
        if mode == "cpu" {
            "cpu".into()
        } else {
            "gpu".into()
        }
    } else {
        crate::synthesis::sidecar::requested_backend(hardware, &mode).into()
    };
    client
        .load_model(
            model_path.to_string_lossy().into_owned(),
            Some(backend),
            Some(2_048),
        )
        .await
        .map_err(|error| {
            AppError::Invalid(format!(
                "synthesis model passed checksum verification but could not be loaded: {error}"
            ))
        })?;
    let output = client
        .generate(
            "You are a concise local assistant.",
            "Reply with the word ready.",
            0.0,
            1.0,
            1,
            16,
            |_| {},
        )
        .await
        .map_err(|error| {
            AppError::Invalid(format!(
                "synthesis model loaded but inference verification failed: {error}"
            ))
        })?;
    let _ = client.shutdown().await;
    if output.trim().is_empty() {
        return Err(AppError::Invalid(
            "synthesis model verification returned no text".into(),
        ));
    }
    Ok(())
}

#[cfg(feature = "asr")]
fn exercise_asr_engine(engine: &dyn crate::asr::AsrEngine) -> AppResult<()> {
    // A short synthetic signal is enough to exercise feature extraction and
    // decoder inference. Recognition accuracy is covered by sample-audio probes.
    let samples: Vec<f32> = (0..16_000)
        .map(|index| (index as f32 * 0.07).sin() * 0.2)
        .collect();
    engine
        .transcribe_with_options(
            &samples,
            crate::asr::AsrOptions {
                language: Some("en"),
                initial_prompt: None,
            },
        )
        .map(|_| ())
}

#[cfg(feature = "asr")]
async fn smoke_test_asr_artifact(artifact: &ModelArtifact, models_dir: &Path) -> AppResult<()> {
    let artifact = artifact.clone();
    let models_dir = models_dir.to_path_buf();
    tokio::task::spawn_blocking(move || -> AppResult<()> {
        let file = artifact
            .files
            .first()
            .ok_or_else(|| AppError::Invalid("ASR model artifact has no model file".into()))?;
        let model_path = artifact.local_path(&models_dir, &file.filename);
        let mode = crate::synthesis::sidecar::acceleration_mode(&models_dir);
        let backend = if mode == "cpu" {
            transcribe_cpp::Backend::Cpu
        } else if cfg!(target_os = "linux") {
            transcribe_cpp::Backend::Vulkan
        } else {
            transcribe_cpp::Backend::Auto
        };
        let engine = match crate::asr::TranscribeCppEngine::load_with_backend(
            &model_path,
            artifact.id.clone(),
            backend,
        ) {
            Ok(engine) => engine,
            Err(error)
                if backend != transcribe_cpp::Backend::Cpu
                    && backend != transcribe_cpp::Backend::Auto =>
            {
                tracing::warn!(error = %error, "GPU ASR verification failed; falling back to CPU");
                crate::asr::TranscribeCppEngine::load_with_backend(
                    &model_path,
                    artifact.id.clone(),
                    transcribe_cpp::Backend::Cpu,
                )?
            }
            Err(error) => return Err(error),
        };
        exercise_asr_engine(&engine)
    })
    .await
    .map_err(|error| AppError::Invalid(format!("ASR verification task failed: {error}")))?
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
    #[cfg(feature = "asr")]
    if valid && matches!(artifact.role, ModelRole::Asr | ModelRole::FallbackAsr) {
        let cached = {
            let cached = state.asr.lock().await;
            cached
                .as_ref()
                .filter(|cached| cached.model_id == artifact.id)
                .map(|cached| cached.engine.clone())
        };
        if let Some(engine) = cached {
            tokio::task::spawn_blocking(move || exercise_asr_engine(engine.as_ref()))
                .await
                .map_err(|error| {
                    AppError::Invalid(format!("ASR verification task failed: {error}"))
                })??;
        } else {
            smoke_test_asr_artifact(&artifact, &state.paths.models_dir).await?;
        }
    }
    if valid && matches!(artifact.role, ModelRole::Slm | ModelRole::ProSlm) {
        let file = artifact.files.first().ok_or_else(|| {
            AppError::Invalid("synthesis model artifact has no model file".into())
        })?;
        let model_path = artifact.local_path(&state.paths.models_dir, &file.filename);
        let active = state.synthesis.read().await.clone();
        if active.model_path() == Some(model_path.as_path()) {
            let output = active
                .generate(crate::synthesis::types::SynthesisRequest {
                    system: "You are a concise local assistant.".into(),
                    user: "Reply with the word ready.".into(),
                    temperature: 0.0,
                    top_p: 1.0,
                    top_k: 1,
                    max_output_tokens: 16,
                    grammar: None,
                })
                .await
                .map_err(|error| {
                    AppError::Invalid(format!(
                        "active synthesis model inference verification failed: {error}"
                    ))
                })?;
            if output.trim().is_empty() {
                return Err(AppError::Invalid(
                    "active synthesis model verification returned no text".into(),
                ));
            }
        } else {
            smoke_test_slm_artifact(&artifact, &state.paths.models_dir, &state.hardware).await?;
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
    let artifact = find_catalog_artifact(&state, &artifact_id)?;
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

    if matches!(artifact.role, ModelRole::Asr | ModelRole::FallbackAsr) {
        let mut cached = state.asr.lock().await;
        if cached.as_ref().is_some_and(|c| c.model_id == artifact.id) {
            *cached = None;
        }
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

fn find_catalog_artifact(state: &AppState, artifact_id: &str) -> AppResult<ModelArtifact> {
    catalog(&state.brand.manifest().model_registry, &state.hardware)
        .into_iter()
        .find(|artifact| artifact.id == artifact_id)
        .ok_or_else(|| AppError::not_found(format!("model artifact {artifact_id}")))
}

fn find_artifact(state: &AppState, artifact_id: &str) -> AppResult<ModelArtifact> {
    catalog(&state.brand.manifest().model_registry, &state.hardware)
        .into_iter()
        .chain(crate::model_registry::legacy_slm_artifacts())
        .find(|artifact| artifact.id == artifact_id)
        .ok_or_else(|| AppError::not_found(format!("model artifact {artifact_id}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_registry::ModelFile;
    use std::path::PathBuf;

    fn stage_test_artifact(
        model_path: &Path,
        repo: &str,
        role: ModelRole,
    ) -> (tempfile::TempDir, ModelArtifact, PathBuf) {
        let filename = model_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let artifact = ModelArtifact {
            id: format!("verification-{repo}"),
            role,
            repo: repo.into(),
            files: vec![ModelFile {
                filename: filename.clone(),
                size_bytes: model_path.metadata().unwrap().len(),
                sha256: "0".repeat(64),
            }],
            description: "test artifact".into(),
            min_ram_gb: 0,
            recommended: false,
            accelerator: "cpu".into(),
        };
        let temp = tempfile::tempdir().unwrap();
        let models_dir = temp.path().join("models");
        let model_dir = models_dir.join(repo);
        std::fs::create_dir_all(&model_dir).unwrap();
        let staged_model = model_dir.join(filename);
        if std::fs::hard_link(model_path, &staged_model).is_err() {
            std::fs::copy(model_path, &staged_model).unwrap();
        }
        (temp, artifact, models_dir)
    }

    fn test_artifact(id: &str, repo: &str, filename: &str) -> ModelArtifact {
        ModelArtifact {
            id: id.into(),
            role: ModelRole::Slm,
            repo: repo.into(),
            files: vec![ModelFile {
                filename: filename.into(),
                size_bytes: 1,
                sha256: "0".repeat(64),
            }],
            description: "test artifact".into(),
            min_ram_gb: 0,
            recommended: false,
            accelerator: "cpu".into(),
        }
    }

    #[test]
    fn legacy_cleanup_ignores_paths_used_by_current_catalog() {
        let repo = "bartowski/google_gemma-3-4b-it-GGUF";
        let filename = "google_gemma-3-4b-it-Q4_K_M.gguf";
        let configured = test_artifact("qwen3.5-4b", repo, filename);
        let mut legacy = test_artifact("gemma-3-4b-it", repo, filename);
        assert!(legacy_cleanup_overlaps_catalog(
            &legacy,
            std::slice::from_ref(&configured),
            Path::new("/tmp/models")
        ));
        legacy.files[0].filename = "different.gguf".into();
        assert!(!legacy_cleanup_overlaps_catalog(
            &legacy,
            std::slice::from_ref(&configured),
            Path::new("/tmp/models")
        ));
    }

    #[tokio::test]
    async fn slm_smoke_verification_runs_real_inference_when_provided() {
        let Ok(model) = std::env::var("MEMO_TEST_QWEN_MODEL") else {
            eprintln!("skipping real synthesis verification test: model path is not set");
            return;
        };
        if std::env::var_os("MEMO_LITERT_WORKER").is_none() {
            eprintln!("skipping real synthesis verification test: worker path is not set");
            return;
        }
        let model_path = Path::new(&model);
        if !model_path.is_file() {
            eprintln!("skipping real synthesis verification test: model file is missing");
            return;
        }
        let (_temp, artifact, models_dir) =
            stage_test_artifact(model_path, "test/qwen", ModelRole::Slm);
        let hardware = HardwareProfile::with_ram(16 * crate::model_registry::GIB);
        smoke_test_slm_artifact(&artifact, &models_dir, &hardware)
            .await
            .unwrap();
    }

    #[cfg(feature = "asr")]
    async fn verify_real_asr_model(environment_variable: &str) {
        let Ok(model) = std::env::var(environment_variable) else {
            eprintln!("skipping real ASR verification test: {environment_variable} is not set");
            return;
        };
        let model_path = Path::new(&model);
        if !model_path.is_file() {
            eprintln!("skipping real ASR verification test: model file is missing");
            return;
        }
        let (_temp, artifact, models_dir) =
            stage_test_artifact(model_path, "test/asr", ModelRole::Asr);
        smoke_test_asr_artifact(&artifact, &models_dir)
            .await
            .unwrap();
    }

    #[cfg(feature = "asr")]
    #[tokio::test]
    async fn whisper_smoke_verification_runs_real_inference_when_provided() {
        verify_real_asr_model("MEMO_TEST_WHISPER_MODEL").await;
    }

    #[cfg(feature = "asr")]
    #[tokio::test]
    async fn parakeet_smoke_verification_runs_real_inference_when_provided() {
        verify_real_asr_model("MEMO_TEST_PARAKEET_MODEL").await;
    }
}
