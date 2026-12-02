use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use serde::Serialize;
use tauri::State;

use crate::commands::meetings::{audio_capabilities_for, AudioCapabilities};
use crate::error::{AppError, AppResult};
use crate::logging::{active_log_dir, read_recent_logs};
use crate::model_registry::{catalog, HardwareProfile};
use crate::state::AppState;
use crate::storage::VaultCounts;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelDiagnostic {
    pub id: String,
    pub repo: String,
    pub installed: bool,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsBundle {
    pub generated_at: String,
    pub brand_id: String,
    pub product_name: String,
    pub bundle_identifier: String,
    pub override_applied: bool,
    pub synthesis_engine_id: String,
    pub hardware: HardwareProfile,
    pub audio_capabilities: AudioCapabilities,
    pub models: Vec<ModelDiagnostic>,
    pub vault_counts: VaultCounts,
    pub recovered_sessions_on_boot: usize,
    pub logs_dir: String,
    pub recent_logs: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportDiagnosticsOutcome {
    pub path: String,
    pub bytes: u64,
    pub log_lines: usize,
}

async fn collect_bundle(state: &AppState, log_limit: usize) -> AppResult<DiagnosticsBundle> {
    let manifest = state.brand.manifest();
    let models = catalog(&manifest.model_registry, &state.hardware)
        .into_iter()
        .map(|artifact| ModelDiagnostic {
            installed: artifact.is_installed(&state.paths.models_dir),
            total_bytes: artifact.total_bytes(),
            id: artifact.id,
            repo: artifact.repo,
        })
        .collect();
    let synthesis_engine_id = state.synthesis.read().await.engine_id().to_string();
    let vault_counts = state.db.vault_counts().await?;
    let logs_dir = active_log_dir(&state.paths.cache_dir);
    let recent_logs = read_recent_logs(&state.paths.cache_dir, log_limit);

    Ok(DiagnosticsBundle {
        generated_at: Utc::now().to_rfc3339(),
        brand_id: manifest.brand_id.clone(),
        product_name: manifest.product_name.clone(),
        bundle_identifier: manifest.bundle_identifier.clone(),
        override_applied: state.brand.override_applied(),
        synthesis_engine_id,
        hardware: state.hardware.clone(),
        audio_capabilities: audio_capabilities_for(state),
        models,
        vault_counts,
        recovered_sessions_on_boot: state.recovered_sessions,
        logs_dir: logs_dir.to_string_lossy().into_owned(),
        recent_logs,
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemCheck {
    pub id: String,
    pub label: String,
    pub status: String,
    pub detail: String,
}

fn check(id: &str, label: &str, status: &str, detail: impl Into<String>) -> SystemCheck {
    SystemCheck {
        id: id.into(),
        label: label.into(),
        status: status.into(),
        detail: detail.into(),
    }
}

/// Run passive local readiness checks. These checks intentionally avoid meeting
/// text, window titles, device names, and microphone audio so the result remains
/// safe to include in a support conversation.
#[tauri::command]
pub async fn run_system_check(state: State<'_, AppState>) -> AppResult<Vec<SystemCheck>> {
    let mut checks = Vec::new();

    match state.db.vault_counts().await {
        Ok(counts) => {
            let integrity = state.db.quick_check().await;
            let (status, integrity_detail) = match integrity {
                Ok(rows) if rows.iter().all(|row| row == "ok") => (
                    "pass",
                    " SQLite structural integrity check passed.".to_string(),
                ),
                Ok(rows) => (
                    "fail",
                    format!(
                        " SQLite structural integrity check reported {} issue(s).",
                        rows.len()
                    ),
                ),
                Err(error) => (
                    "fail",
                    format!(" SQLite structural integrity check failed: {error}"),
                ),
            };
            checks.push(check(
                "vault-database",
                "Vault database",
                status,
                format!(
                    "Database responds; {} meetings and {} transcript segments are indexed.{}",
                    counts.meetings, counts.transcript_segments, integrity_detail
                ),
            ));
        }
        Err(error) => checks.push(check(
            "vault-database",
            "Vault database",
            "fail",
            format!("Database check failed: {error}"),
        )),
    }

    match state.db.media_file_references().await {
        Ok(references) => {
            let media_root = state.paths.media_dir.clone();
            let integrity = tokio::task::spawn_blocking(move || {
                let canonical_root = std::fs::canonicalize(&media_root).ok();
                let mut missing = 0usize;
                let mut outside = 0usize;
                for raw in &references {
                    let path = PathBuf::from(raw);
                    if !path.is_file() {
                        missing += 1;
                    }
                    if let (Some(root), Ok(canonical)) =
                        (&canonical_root, std::fs::canonicalize(&path))
                    {
                        if !canonical.starts_with(root) {
                            outside += 1;
                        }
                    }
                }
                (references.len(), missing, outside)
            })
            .await
            .map_err(|error| {
                AppError::Invalid(format!("media integrity check panicked: {error}"))
            })?;
            let (total, missing, outside) = integrity;
            let status = if missing > 0 || outside > 0 {
                "warn"
            } else {
                "pass"
            };
            let detail = if total == 0 {
                "No retained audio or screenshot files are referenced yet.".to_string()
            } else if missing == 0 && outside == 0 {
                format!("{total} referenced media file(s) are present inside the vault.")
            } else {
                format!(
                    "{missing} of {total} referenced media file(s) are missing; {outside} resolve outside the vault."
                )
            };
            checks.push(check("media-files", "Media files", status, detail));
        }
        Err(error) => checks.push(check(
            "media-files",
            "Media files",
            "fail",
            format!("Media reference check failed: {error}"),
        )),
    }

    let exports_dir = state.paths.exports_dir.clone();
    let export_check = tokio::task::spawn_blocking(move || -> AppResult<()> {
        std::fs::create_dir_all(&exports_dir)?;
        let probe = exports_dir.join(format!(".system-check-{}", std::process::id()));
        std::fs::write(&probe, b"ok")?;
        std::fs::remove_file(&probe)?;
        Ok(())
    })
    .await
    .map_err(|error| AppError::Invalid(format!("system storage check panicked: {error}")))?;
    match export_check {
        Ok(()) => checks.push(check(
            "export-storage",
            "Export storage",
            "pass",
            "Export directory is writable.",
        )),
        Err(error) => checks.push(check(
            "export-storage",
            "Export storage",
            "fail",
            format!("Export directory is not writable: {error}"),
        )),
    }

    let capabilities = audio_capabilities_for(&state);
    if capabilities.system_audio {
        let permission_detail = if capabilities.system_audio_permission_required
            && !capabilities.system_audio_permission_granted
        {
            " Permission is not granted yet."
        } else {
            ""
        };
        checks.push(check(
            "system-audio",
            "System audio",
            if capabilities.system_audio_permission_required
                && !capabilities.system_audio_permission_granted
            {
                "warn"
            } else {
                "pass"
            },
            format!(
                "{} capture is available.{}",
                capabilities
                    .system_backend
                    .as_deref()
                    .unwrap_or("System audio"),
                permission_detail
            ),
        ));
    } else {
        checks.push(check(
            "system-audio",
            "System audio",
            "warn",
            "System audio capture is unavailable on this platform or build; microphone recording still works.",
        ));
    }

    let capture = Arc::clone(&state.capture);
    let device_check = tokio::task::spawn_blocking(move || {
        let microphones =
            memo_audio_capture::microphone::list_input_device_info().unwrap_or_default();
        let visual = capture.list_targets().map(|targets| targets.len());
        (microphones.len(), visual)
    })
    .await
    .map_err(|error| AppError::Invalid(format!("device check panicked: {error}")))?;
    let (microphone_count, visual_result) = device_check;

    checks.push(check(
        "microphone-devices",
        "Microphone",
        if microphone_count > 0 { "pass" } else { "warn" },
        if microphone_count > 0 {
            format!("{microphone_count} input device(s) detected. Run the signal test to confirm audible input.")
        } else {
            "No microphone input devices were detected.".to_string()
        },
    ));

    if cfg!(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux"
    )) {
        match visual_result {
            Ok(0) => checks.push(check(
                "meeting-window-capture",
                "Meeting window capture",
                "warn",
                "No capturable windows are visible right now. Open the meeting window before recording.",
            )),
            Ok(count) => checks.push(check(
                "meeting-window-capture",
                "Meeting window capture",
                "pass",
                format!("{count} capturable window target(s) are visible; automatic capture still selects only recognized meeting windows."),
            )),
            Err(error) => checks.push(check(
                "meeting-window-capture",
                "Meeting window capture",
                "warn",
                format!("Window capture could not be enumerated: {error}"),
            )),
        }
    } else {
        checks.push(check(
            "meeting-window-capture",
            "Meeting window capture",
            "warn",
            "Meeting window capture is not part of the mobile capture path.",
        ));
    }

    let catalog = catalog(&state.brand.manifest().model_registry, &state.hardware);
    let complete = catalog
        .iter()
        .filter(|artifact| artifact.is_installed(&state.paths.models_dir))
        .count();
    checks.push(check(
        "local-models",
        "Local models",
        if complete > 0 { "pass" } else { "warn" },
        format!(
            "{complete} of {} catalog models are fully downloaded on this device.",
            catalog.len()
        ),
    ));

    Ok(checks)
}

#[tauri::command]
pub async fn get_diagnostics_summary(state: State<'_, AppState>) -> AppResult<DiagnosticsBundle> {
    collect_bundle(&state, 100).await
}

/// Write a sanitized offline support bundle JSON containing zero meeting text,
/// notes, or transcripts so B2B deployments can share diagnostics safely.
#[tauri::command]
pub async fn export_diagnostics(
    state: State<'_, AppState>,
    destination_dir: Option<String>,
) -> AppResult<ExportDiagnosticsOutcome> {
    let bundle = collect_bundle(&state, 500).await?;
    let log_lines = bundle.recent_logs.len();
    let out_dir = destination_dir
        .filter(|dir| !dir.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| state.paths.exports_dir.join("diagnostics"));

    let serialized = serde_json::to_vec_pretty(&bundle)?;
    let filename = format!(
        "{}-diagnostics-{}.json",
        state.brand.manifest().brand_id,
        Utc::now().format("%Y%m%d-%H%M%S")
    );
    let target = out_dir.join(filename);
    let write_target = target.clone();
    let bytes = serialized.len() as u64;
    tokio::task::spawn_blocking(move || -> AppResult<()> {
        std::fs::create_dir_all(&out_dir)?;
        std::fs::write(&write_target, serialized)?;
        Ok(())
    })
    .await
    .map_err(|error| {
        crate::error::AppError::Invalid(format!("diagnostics write task failed: {error}"))
    })??;

    tracing::info!(path = %target.display(), bytes, "exported sanitized diagnostics bundle");
    Ok(ExportDiagnosticsOutcome {
        path: target.to_string_lossy().into_owned(),
        bytes,
        log_lines,
    })
}
