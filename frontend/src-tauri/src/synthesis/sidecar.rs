//! Tauri adapter for the local GGUF / LiteRT synthesis worker process.
//!
//! The process (`memo-litert-worker`, built from `crates/memo-llama-worker`) is
//! spawned lazily on the first synthesis request and kept warm for the session.
//! If the binary or GGUF weights are missing, the app uses `UnavailableEngine`
//! and fails closed with an actionable Model Studio hint.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use memo_litert_bridge::WorkerClient;
use tokio::sync::Mutex;

use crate::error::{AppError, AppResult};
use crate::model_registry::{installed_slm_artifact, HardwareProfile, HardwareTier};
use crate::synthesis::orchestrator::{SynthesisEngine, TokenCallback};
use crate::synthesis::types::SynthesisRequest;

pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

pub struct SidecarEngine {
    program: PathBuf,
    model_path: PathBuf,
    backend: String,
    max_seq_len: u32,
    engine_label: String,
    client: Arc<Mutex<Option<WorkerClient>>>,
    last_activity: Arc<Mutex<Instant>>,
    reaper_active: Arc<AtomicBool>,
    is_recording: Arc<AtomicBool>,
}

impl SidecarEngine {
    pub fn new(program: PathBuf, model_path: PathBuf, backend: impl Into<String>) -> Self {
        Self::with_context_len(
            program,
            model_path,
            backend,
            16_384,
            Arc::new(AtomicBool::new(false)),
        )
    }

    pub fn with_context_len(
        program: PathBuf,
        model_path: PathBuf,
        backend: impl Into<String>,
        max_seq_len: u32,
        is_recording: Arc<AtomicBool>,
    ) -> Self {
        let is_gguf = model_path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"));
        let engine_label = if is_gguf {
            "llama-cpp-gguf".into()
        } else {
            "litert-lm-sidecar".into()
        };
        Self {
            program,
            model_path,
            backend: backend.into(),
            max_seq_len,
            engine_label,
            client: Arc::new(Mutex::new(None)),
            last_activity: Arc::new(Mutex::new(Instant::now())),
            reaper_active: Arc::new(AtomicBool::new(false)),
            is_recording,
        }
    }

    pub async fn warm(&self) -> AppResult<()> {
        self.ensure_client().await.map(|_| ())
    }

    pub async fn unload(&self) -> AppResult<()> {
        let mut guard = self.client.lock().await;
        if let Some(client) = guard.take() {
            tracing::info!(
                model = %self.model_path.display(),
                "unloading synthesis model from memory"
            );
            let _ = client.shutdown().await;
        }
        Ok(())
    }

    async fn ensure_client(&self) -> AppResult<tokio::sync::MutexGuard<'_, Option<WorkerClient>>> {
        *self.last_activity.lock().await = Instant::now();
        let mut guard = self.client.lock().await;
        if guard.is_none() {
            let mut client = WorkerClient::spawn(&self.program, &[])
                .await
                .map_err(|error| AppError::Synthesis(error.to_string()))?;
            client
                .hello()
                .await
                .map_err(|error| AppError::Synthesis(error.to_string()))?;
            client
                .load_model(
                    self.model_path.to_string_lossy().into_owned(),
                    Some(self.backend.clone()),
                    Some(self.max_seq_len),
                )
                .await
                .map_err(|error| AppError::Synthesis(error.to_string()))?;
            *guard = Some(client);
            tracing::info!(
                model = %self.model_path.display(),
                engine = %self.engine_label,
                "loaded on-device synthesis model into memory"
            );
        }

        if !self.reaper_active.swap(true, Ordering::SeqCst) {
            let client_ref = Arc::clone(&self.client);
            let last_activity_ref = Arc::clone(&self.last_activity);
            let reaper_active_ref = Arc::clone(&self.reaper_active);
            let is_recording_ref = Arc::clone(&self.is_recording);
            let model_path = self.model_path.clone();

            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(15)).await;
                    let recording = is_recording_ref.load(Ordering::SeqCst);
                    if recording {
                        continue;
                    }
                    let elapsed = {
                        let last = last_activity_ref.lock().await;
                        last.elapsed()
                    };
                    if elapsed >= DEFAULT_IDLE_TIMEOUT {
                        let mut guard = client_ref.lock().await;
                        let recording = is_recording_ref.load(Ordering::SeqCst);
                        let current_elapsed = {
                            let last = last_activity_ref.lock().await;
                            last.elapsed()
                        };
                        if !recording && current_elapsed >= DEFAULT_IDLE_TIMEOUT {
                            if let Some(client) = guard.take() {
                                tracing::info!(
                                    model = %model_path.display(),
                                    idle_secs = current_elapsed.as_secs(),
                                    "unloading idle synthesis model to release RAM and Metal GPU resources"
                                );
                                let _ = client.shutdown().await;
                            }
                            reaper_active_ref.store(false, Ordering::SeqCst);
                            break;
                        }
                    }
                }
            });
        }

        Ok(guard)
    }
}

const REASONING_OPEN: &str = "<think>";
const REASONING_CLOSE: &str = "</think>";

fn partial_suffix_len(value: &str, needle: &str) -> usize {
    let max = value.len().min(needle.len().saturating_sub(1));
    (1..=max)
        .rev()
        .find(|len| value.ends_with(&needle[..*len]))
        .unwrap_or(0)
}

#[derive(Default, PartialEq)]
enum ReasoningFilterState {
    #[default]
    Deciding,
    InReasoning,
    Visible,
}

/// Suppresses a reasoning scratchpad only when it opens the model output.
/// Later `<think>` text is passed through because it can be quoted meeting
/// content rather than model scratchpad markup.
struct ReasoningStreamFilter {
    pending: String,
    state: ReasoningFilterState,
}

impl Default for ReasoningStreamFilter {
    fn default() -> Self {
        Self {
            pending: String::new(),
            state: ReasoningFilterState::Deciding,
        }
    }
}

impl ReasoningStreamFilter {
    fn push(&mut self, delta: &str) -> String {
        if self.state == ReasoningFilterState::Visible {
            return delta.to_string();
        }

        self.pending.push_str(delta);
        let mut visible = String::new();
        loop {
            match self.state {
                ReasoningFilterState::InReasoning => {
                    if let Some(pos) = self.pending.find(REASONING_CLOSE) {
                        self.pending.drain(..pos + REASONING_CLOSE.len());
                        self.state = ReasoningFilterState::Visible;
                        continue;
                    }
                    let keep = partial_suffix_len(&self.pending, REASONING_CLOSE);
                    let end = self.pending.len() - keep;
                    self.pending.drain(..end);
                    break;
                }
                ReasoningFilterState::Visible => {
                    visible.push_str(&self.pending);
                    self.pending.clear();
                    break;
                }
                ReasoningFilterState::Deciding => {
                    let content = self.pending.trim_start();
                    if content.is_empty()
                        || (content.len() < REASONING_OPEN.len()
                            && REASONING_OPEN.starts_with(content))
                    {
                        break;
                    }

                    if content.starts_with(REASONING_OPEN) {
                        let leading = self.pending.len() - content.len();
                        self.pending.drain(..leading + REASONING_OPEN.len());
                        self.state = ReasoningFilterState::InReasoning;
                    } else {
                        self.state = ReasoningFilterState::Visible;
                    }
                }
            }
        }
        visible
    }

    fn finish(mut self) -> String {
        if self.state == ReasoningFilterState::InReasoning {
            String::new()
        } else {
            std::mem::take(&mut self.pending)
        }
    }
}

#[async_trait]
impl SynthesisEngine for SidecarEngine {
    fn engine_id(&self) -> &str {
        &self.engine_label
    }

    fn model_path(&self) -> Option<&Path> {
        Some(&self.model_path)
    }

    async fn warm(&self) -> AppResult<()> {
        self.ensure_client().await.map(|_| ())
    }

    async fn unload(&self) -> AppResult<()> {
        self.unload().await
    }

    async fn generate(&self, request: SynthesisRequest) -> AppResult<String> {
        self.generate_streaming(request, &|_| {}).await
    }

    async fn generate_streaming(
        &self,
        request: SynthesisRequest,
        on_token: TokenCallback<'_>,
    ) -> AppResult<String> {
        *self.last_activity.lock().await = Instant::now();
        let mut guard = self.ensure_client().await?;
        let client = guard
            .as_mut()
            .ok_or_else(|| AppError::Synthesis("worker client was not initialized".into()))?;
        let mut filter = ReasoningStreamFilter::default();
        let mut visible_output = String::new();
        let result = client
            .generate_with_grammar(
                &request.system,
                &request.user,
                request.temperature,
                request.top_p,
                request.top_k,
                request.max_output_tokens,
                grammar_for_worker(&self.model_path, request.grammar),
                |delta| {
                    let visible = filter.push(delta);
                    if !visible.is_empty() {
                        visible_output.push_str(&visible);
                        on_token(&visible);
                    }
                },
            )
            .await;

        let tail = filter.finish();
        if !tail.is_empty() {
            visible_output.push_str(&tail);
            on_token(&tail);
        }
        *self.last_activity.lock().await = Instant::now();

        if result.is_err() {
            // Reset broken worker handle so the next attempt respawns cleanly.
            if let Some(dead) = guard.take() {
                let _ = dead.kill().await;
            }
        }
        result
            .map(|completed_text| {
                if visible_output.is_empty() && !completed_text.is_empty() {
                    let mut completed_filter = ReasoningStreamFilter::default();
                    let mut completed_visible = completed_filter.push(&completed_text);
                    completed_visible.push_str(&completed_filter.finish());
                    if !completed_visible.is_empty() {
                        on_token(&completed_visible);
                    }
                    completed_visible
                } else {
                    visible_output
                }
            })
            .map_err(|error| AppError::Synthesis(error.to_string()))
    }
}

const LITERT_SYNTHESIS_JSON_SCHEMA: &str = r##"{
  "type": "object",
  "properties": {
    "summary": {"type": "array", "items": {"$ref": "#/definitions/item"}},
    "decisions": {"type": "array", "items": {"$ref": "#/definitions/item"}},
    "actionItems": {"type": "array", "items": {"$ref": "#/definitions/item"}}
  },
  "required": ["summary", "decisions", "actionItems"],
  "additionalProperties": {"type": "array", "items": {"$ref": "#/definitions/item"}},
  "definitions": {
    "item": {
      "type": "object",
      "properties": {
        "content": {"type": "string"},
        "rationale": {"type": ["string", "null"]},
        "owner": {"type": ["string", "null"]},
        "deadline": {"type": ["string", "null"]},
        "evidenceIds": {"type": "array", "items": {"type": "string"}, "minItems": 1}
      },
      "required": ["content", "evidenceIds"],
      "additionalProperties": false
    }
  }
}"##;

fn grammar_for_worker(model_path: &Path, grammar: Option<String>) -> Option<String> {
    let is_litert = model_path
        .extension()
        .is_some_and(|extension| extension == "litertlm");
    if !is_litert {
        return grammar;
    }
    match grammar {
        Some(grammar) if grammar.contains("::=") => Some(LITERT_SYNTHESIS_JSON_SCHEMA.to_string()),
        other => other,
    }
}

impl Drop for SidecarEngine {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.client.try_lock() {
            if let Some(client) = guard.take() {
                tauri::async_runtime::spawn(async move {
                    let _ = client.shutdown().await;
                });
            }
        }
    }
}

fn worker_candidate_names() -> Vec<String> {
    let ext = std::env::consts::EXE_SUFFIX;
    let arch = std::env::consts::ARCH;
    let os = std::env::consts::OS;
    let triple_hint = match (os, arch) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        _ => "",
    };

    let mut names = vec![format!("memo-litert-worker{ext}")];
    if !triple_hint.is_empty() {
        names.insert(1, format!("memo-litert-worker-{triple_hint}{ext}"));
    }
    names
}

/// Locate a bundled or workspace-built worker binary.
pub fn discover_worker() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("MEMO_LITERT_WORKER") {
        let path = PathBuf::from(explicit);
        return path.is_file().then_some(path);
    }

    let names = worker_candidate_names();

    if let Ok(executable) = std::env::current_exe() {
        if let Some(directory) = executable.parent() {
            for candidate in &names {
                let path = directory.join(candidate);
                if path.is_file() {
                    return Some(path);
                }
            }
            // During `cargo test` the test binary sits in `target/debug/deps/`,
            // while `memo-litert-worker` sits one directory up in `target/debug/`.
            if let Some(parent_dir) = directory.parent() {
                for candidate in &names {
                    let path = parent_dir.join(candidate);
                    if path.is_file() {
                        return Some(path);
                    }
                }
            }
        }
    }

    // Fallback to workspace target directories during `tauri dev`.
    if let Ok(manifest_dir) = std::env::var("CARGO_MANIFEST_DIR") {
        let ws_root = Path::new(&manifest_dir).join("../..");
        for profile in ["release", "debug"] {
            for candidate in &names {
                let path = ws_root.join("target").join(profile).join(candidate);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
    }

    None
}

/// Locate the LiteRT-LM worker used for `.litertlm` synthesis artifacts.
pub fn discover_litert_lm_worker() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("MEMO_LITERT_LM_WORKER") {
        let path = PathBuf::from(explicit);
        return path.is_file().then_some(path);
    }
    let ext = std::env::consts::EXE_SUFFIX;
    let arch = std::env::consts::ARCH;
    let os = std::env::consts::OS;
    let triple_hint = match (os, arch) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        _ => "",
    };
    let mut names = vec![
        format!("litert-lm-worker{ext}"),
        format!("memo-litert-lm-worker{ext}"),
    ];
    if !triple_hint.is_empty() {
        names.insert(0, format!("litert-lm-worker-{triple_hint}{ext}"));
    }
    let search_dirs = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.to_path_buf()))
        .into_iter()
        .collect::<Vec<_>>();
    for directory in search_dirs {
        for candidate in &names {
            let path = directory.join(candidate);
            if path.is_file() {
                return Some(path);
            }
        }
        if let Some(parent) = directory.parent() {
            for candidate in &names {
                let path = parent.join(candidate);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
    }
    if let Ok(manifest_dir) = std::env::var("CARGO_MANIFEST_DIR") {
        let ws_root = Path::new(&manifest_dir).join("../..");
        for profile in ["release", "debug"] {
            for candidate in &names {
                let path = ws_root.join("target").join(profile).join(candidate);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
    }
    None
}

pub(crate) fn worker_for_model(model_path: &Path) -> Option<PathBuf> {
    if model_path.extension().is_some_and(|ext| ext == "litertlm") {
        discover_litert_lm_worker()
    } else {
        discover_worker()
    }
}

fn acceleration_file(models_dir: &Path) -> PathBuf {
    models_dir
        .parent()
        .unwrap_or(models_dir)
        .join("acceleration.txt")
}

pub fn acceleration_mode(models_dir: &Path) -> String {
    std::fs::read_to_string(acceleration_file(models_dir))
        .ok()
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| matches!(value.as_str(), "auto" | "cpu" | "gpu"))
        .unwrap_or_else(|| "auto".into())
}

pub fn set_acceleration_mode(models_dir: &Path, mode: &str) -> Result<String, String> {
    let normalized = mode.trim().to_ascii_lowercase();
    if !matches!(normalized.as_str(), "auto" | "cpu" | "gpu") {
        return Err("acceleration mode must be auto, cpu, or gpu".into());
    }
    std::fs::write(acceleration_file(models_dir), format!("{normalized}\n"))
        .map_err(|error| format!("could not save acceleration preference: {error}"))?;
    Ok(normalized)
}

pub(crate) fn requested_backend(hardware: &HardwareProfile, mode: &str) -> &'static str {
    if mode == "cpu" {
        return "cpu";
    }
    if hardware.metal {
        return "gpu";
    }
    match mode {
        "gpu" => "gpu",
        _ if hardware.vulkan && hardware.gpu_backend == "vulkan" => "gpu",
        _ => "cpu",
    }
}

pub fn sidecar_from_brand(
    brand: &crate::brand::Brand,
    models_dir: &Path,
    hardware: &HardwareProfile,
    is_recording: Option<Arc<AtomicBool>>,
) -> Option<Arc<dyn SynthesisEngine>> {
    sidecar_for_model(brand, models_dir, hardware, None, is_recording)
}

pub fn sidecar_for_model(
    brand: &crate::brand::Brand,
    models_dir: &Path,
    hardware: &HardwareProfile,
    preferred_model_id: Option<&str>,
    is_recording: Option<Arc<AtomicBool>>,
) -> Option<Arc<dyn SynthesisEngine>> {
    let artifact = installed_slm_artifact(
        &brand.manifest().model_registry,
        models_dir,
        hardware,
        preferred_model_id,
    )?;
    let file = artifact.files.first()?;
    let model_path = artifact.local_path(models_dir, &file.filename);
    if !model_path.is_file() {
        return None;
    }
    let program = worker_for_model(&model_path)?;
    let backend = requested_backend(hardware, &acceleration_mode(models_dir)).to_string();
    let max_seq_len = if hardware.tier == HardwareTier::High {
        16_384
    } else {
        8_192
    };
    Some(Arc::new(SidecarEngine::with_context_len(
        program,
        model_path,
        backend,
        max_seq_len,
        is_recording.unwrap_or_else(|| Arc::new(AtomicBool::new(false))),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasoning_stream_filter_hides_split_scratchpad_tokens() {
        let mut filter = ReasoningStreamFilter::default();
        let mut visible = String::new();
        for delta in ["<th", "ink>secret", " chain</th", "ink>", "answer"] {
            visible.push_str(&filter.push(delta));
        }
        visible.push_str(&filter.finish());
        assert_eq!(visible, "answer");
    }

    #[test]
    fn reasoning_stream_filter_preserves_normal_text() {
        let mut filter = ReasoningStreamFilter::default();
        let mut visible = filter.push("plain answer");
        visible.push_str(&filter.finish());
        assert_eq!(visible, "plain answer");
    }

    #[test]
    fn reasoning_stream_filter_preserves_literal_tags_after_output_starts() {
        let mut filter = ReasoningStreamFilter::default();
        let mut visible = String::new();
        for delta in ["The note quotes ", "<think>", "literally", "</think>", "."] {
            visible.push_str(&filter.push(delta));
        }
        visible.push_str(&filter.finish());
        assert_eq!(visible, "The note quotes <think>literally</think>.");
    }

    #[test]
    fn reasoning_stream_filter_preserves_unmatched_literal_tag_after_output_starts() {
        let mut filter = ReasoningStreamFilter::default();
        let mut visible = String::new();
        for delta in ["JSON example: ", "<think>", " remains text"] {
            visible.push_str(&filter.push(delta));
        }
        visible.push_str(&filter.finish());
        assert_eq!(visible, "JSON example: <think> remains text");
    }

    #[tokio::test]
    async fn real_qwen_sidecar_generates_chat_and_structured_json_when_provided() {
        let (Ok(worker), Ok(model)) = (
            std::env::var("MEMO_LITERT_WORKER"),
            std::env::var("MEMO_TEST_QWEN_MODEL"),
        ) else {
            eprintln!("skipping real sidecar test: worker or model path is not set");
            return;
        };
        if !Path::new(&worker).is_file() || !Path::new(&model).is_file() {
            eprintln!("skipping real sidecar test: worker or model file is missing");
            return;
        }

        let engine = SidecarEngine::with_context_len(
            PathBuf::from(worker),
            PathBuf::from(model),
            "cpu",
            4_096,
            Arc::new(AtomicBool::new(false)),
        );
        let streamed = Arc::new(std::sync::Mutex::new(String::new()));
        let streamed_ref = Arc::clone(&streamed);
        let on_token = move |delta: &str| {
            streamed_ref.lock().unwrap().push_str(delta);
        };

        let answer = engine
            .generate_streaming(
                SynthesisRequest {
                    system: "You answer only using the supplied meeting transcript. Be concise."
                        .into(),
                    user: "Transcript: Alex said the project deadline is Friday and he will send the pricing proposal tomorrow morning.\nQuestion: What will Alex send, and when?".into(),
                    temperature: 0.1,
                    top_p: 0.9,
                    top_k: 40,
                    max_output_tokens: 96,
                    grammar: None,
                },
                &on_token,
            )
            .await
            .unwrap();
        assert!(!answer.contains("<think>"));
        assert!(answer.to_ascii_lowercase().contains("pricing proposal"));

        streamed.lock().unwrap().clear();
        let raw_json = engine
            .generate_streaming(
                SynthesisRequest {
                    system: "You extract meeting facts as strict JSON. Use only evidence ids T-00:01.".into(),
                    user: "CONTEXT DOCUMENT\n---\n[T-00:01] Alex said the project deadline is Friday and he will send the pricing proposal tomorrow morning.\n---\nReturn the JSON object now.".into(),
                    temperature: 0.0,
                    top_p: 1.0,
                    top_k: 1,
                    max_output_tokens: 512,
                    grammar: Some(crate::synthesis::types::JSON_OBJECT_GBNF.into()),
                },
                &on_token,
            )
            .await
            .unwrap();
        assert!(!raw_json.contains("<think>"));
        crate::synthesis::parse::parse_synthesis(&raw_json).unwrap();
        assert!(!streamed.lock().unwrap().contains("<think>"));
        engine.unload().await.unwrap();
    }

    #[test]
    fn cpu_preference_wins_over_metal() {
        let mut hardware = HardwareProfile::with_ram(16 * crate::model_registry::GIB);
        hardware.metal = true;
        assert_eq!(requested_backend(&hardware, "cpu"), "cpu");
    }

    #[test]
    fn auto_uses_vulkan_only_when_runtime_and_build_support_it() {
        let mut hardware = HardwareProfile::with_ram(16 * crate::model_registry::GIB);
        hardware.metal = false;
        hardware.vulkan = true;
        hardware.gpu_backend = "vulkan".into();
        assert_eq!(requested_backend(&hardware, "auto"), "gpu");

        hardware.gpu_backend = "cpu-only".into();
        assert_eq!(requested_backend(&hardware, "auto"), "cpu");
    }

    #[test]
    fn auto_uses_metal_on_apple_silicon() {
        let mut hardware = HardwareProfile::with_ram(16 * crate::model_registry::GIB);
        hardware.metal = true;
        hardware.gpu_backend = "metal".into();
        assert_eq!(requested_backend(&hardware, "auto"), "gpu");
    }

    #[test]
    fn engine_id_reflects_gguf_or_litert_extension() {
        let gguf = SidecarEngine::new(
            PathBuf::from("/nope"),
            PathBuf::from("/models/qwen.gguf"),
            "gpu",
        );
        assert_eq!(gguf.engine_id(), "llama-cpp-gguf");

        let litert = SidecarEngine::new(
            PathBuf::from("/nope"),
            PathBuf::from("/models/gemma.litertlm"),
            "cpu",
        );
        assert_eq!(litert.engine_id(), "litert-lm-sidecar");
    }

    #[test]
    fn worker_discovery_returns_existing_file_when_found() {
        if let Some(found) = discover_worker() {
            assert!(found.is_file());
        }
    }
}
