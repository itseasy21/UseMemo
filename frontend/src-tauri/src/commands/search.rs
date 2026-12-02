use std::collections::HashMap;
use std::path::Path;

use memo_litert_bridge::WorkerClient;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::error::{AppError, AppResult};
use crate::model_registry::{catalog, ModelArtifact, ModelRole};
use crate::state::AppState;
use crate::storage::{
    semantic_document_hash, Folder, NewEmbeddingChunk, SearchFilters, SearchHit, SemanticDocument,
};
use crate::synthesis::sidecar::discover_worker;

const EMBEDDING_CHUNK_CHARS: usize = 800;
const EMBEDDING_CHUNK_OVERLAP_CHARS: usize = 160;
const MAX_CHUNKS_PER_MEETING: usize = 80;
const EMBEDDING_BATCH_TEXTS: usize = 24;

fn embedding_artifact(state: &AppState) -> Option<ModelArtifact> {
    let artifacts = catalog(&state.brand.manifest().model_registry, &state.hardware);
    artifacts
        .iter()
        .find(|artifact| {
            artifact.role == ModelRole::SearchEmbedding
                && artifact.recommended
                && artifact.is_installed(&state.paths.models_dir)
        })
        .or_else(|| {
            artifacts.iter().find(|artifact| {
                artifact.role == ModelRole::SearchEmbedding
                    && artifact.is_installed(&state.paths.models_dir)
            })
        })
        .cloned()
}

fn normalize_embedding(mut vector: Vec<f32>) -> Vec<f32> {
    let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
    if norm > f32::EPSILON {
        for value in &mut vector {
            *value /= norm;
        }
    }
    vector
}

fn document_hash(document: &SemanticDocument) -> String {
    semantic_document_hash(document)
}

fn push_section_chunks(output: &mut Vec<String>, title: &str, section: &str, body: &str) {
    let normalized = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() || output.len() >= MAX_CHUNKS_PER_MEETING {
        return;
    }
    let chars: Vec<char> = normalized.chars().collect();
    let mut start = 0usize;
    while start < chars.len() && output.len() < MAX_CHUNKS_PER_MEETING {
        let mut end = (start + EMBEDDING_CHUNK_CHARS).min(chars.len());
        if end < chars.len() {
            let floor = start + (EMBEDDING_CHUNK_CHARS / 2);
            while end > floor && !chars[end - 1].is_whitespace() {
                end -= 1;
            }
            if end <= start {
                end = (start + EMBEDDING_CHUNK_CHARS).min(chars.len());
            }
        }
        let text: String = chars[start..end].iter().collect();
        output.push(format!("Meeting: {title}\n{section}: {text}"));
        if end >= chars.len() {
            break;
        }
        let overlapped = end.saturating_sub(EMBEDDING_CHUNK_OVERLAP_CHARS);
        start = if overlapped > start { overlapped } else { end };
    }
}

fn semantic_chunks(document: &SemanticDocument) -> Vec<String> {
    let mut chunks = Vec::new();
    push_section_chunks(
        &mut chunks,
        &document.title,
        "Notes",
        &document.manual_notes,
    );
    push_section_chunks(
        &mut chunks,
        &document.title,
        "Summary",
        &document.synthesis_body,
    );
    push_section_chunks(
        &mut chunks,
        &document.title,
        "Shared slides",
        &document.slide_ocr_body,
    );
    push_section_chunks(
        &mut chunks,
        &document.title,
        "Transcript",
        &document.transcript_body,
    );
    if chunks.is_empty() {
        chunks.push(format!(
            "Meeting: {}\nParticipants: {}",
            document.title, document.speaker_names
        ));
    }
    chunks
}

fn passage_text(model_id: &str, chunk: &str) -> String {
    if model_id.contains("e5") {
        format!("passage: {chunk}")
    } else {
        chunk.to_string()
    }
}

fn query_text(model_id: &str, query: &str) -> String {
    if model_id.contains("e5") {
        format!("query: {query}")
    } else {
        query.to_string()
    }
}

pub(crate) async fn spawn_embedding_worker(
    state: &AppState,
    artifact: &ModelArtifact,
) -> AppResult<WorkerClient> {
    let program = discover_worker().ok_or_else(|| {
        AppError::Synthesis("local inference worker is unavailable for semantic search".into())
    })?;
    let file = artifact
        .files
        .first()
        .ok_or_else(|| AppError::Invalid("embedding artifact has no model file".into()))?;
    let model_path = artifact.local_path(&state.paths.models_dir, &file.filename);
    if !model_path.is_file() {
        return Err(AppError::NotFound(
            "installed semantic search model file is missing".into(),
        ));
    }
    let mut client = WorkerClient::spawn(Path::new(&program), &[])
        .await
        .map_err(|error| AppError::Synthesis(error.to_string()))?;
    client
        .hello()
        .await
        .map_err(|error| AppError::Synthesis(error.to_string()))?;
    client
        .load_model(
            model_path.to_string_lossy().into_owned(),
            Some("cpu".into()),
            Some(512),
        )
        .await
        .map_err(|error| AppError::Synthesis(error.to_string()))?;
    Ok(client)
}

async fn embedding_index_stale(state: &AppState, artifact: &ModelArtifact) -> AppResult<bool> {
    let documents = state.db.semantic_documents().await?;
    let existing = state.db.embedding_document_hashes(&artifact.id).await?;
    Ok(documents.into_iter().any(|document| {
        existing.get(&document.meeting_id) != Some(&semantic_document_hash(&document))
    }))
}

pub(crate) fn spawn_embedding_index_backfill(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let Some(artifact) = embedding_artifact(&state) else {
            return;
        };
        match embedding_index_stale(&state, &artifact).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                tracing::warn!(error = %error, "semantic search index freshness check failed");
                return;
            }
        }
        let mut guard = state.embedding_worker.lock().await;
        if guard
            .as_ref()
            .is_some_and(|(model_id, _)| model_id != &artifact.id)
        {
            if let Some((_, client)) = guard.take() {
                let _ = client.shutdown().await;
            }
        }
        if guard.is_none() {
            match spawn_embedding_worker(&state, &artifact).await {
                Ok(client) => *guard = Some((artifact.id.clone(), client)),
                Err(error) => {
                    tracing::warn!(error = %error, "semantic search indexing worker failed to start");
                    return;
                }
            }
        }
        let client = &mut guard.as_mut().expect("embedding worker initialized").1;
        match ensure_embedding_index(&state, &artifact, client).await {
            Ok(()) => {
                let _ = app.emit("semantic:index-ready", artifact.id.clone());
            }
            Err(error) => {
                tracing::warn!(error = %error, "semantic search indexing pass failed");
            }
        }
    });
}

fn decode_embedding(bytes: &[u8], dimensions: i64) -> Option<Vec<f32>> {
    let dimensions = usize::try_from(dimensions).ok()?;
    if bytes.len() != dimensions * 4 {
        return None;
    }
    Some(
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| f32::from_le_bytes(*chunk))
            .collect(),
    )
}

fn semantic_min_cosine(model_id: &str) -> f32 {
    if model_id.starts_with("multilingual-e5") {
        0.76
    } else {
        0.50
    }
}

fn cosine(left: &[f32], right: &[f32]) -> f32 {
    left.iter().zip(right.iter()).map(|(a, b)| a * b).sum()
}

fn html_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn snippet_from_chunk(content: &str) -> String {
    let compact = content.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = compact.chars();
    let excerpt: String = chars.by_ref().take(180).collect();
    let suffix = if chars.next().is_some() { "…" } else { "" };
    html_escape(&format!("{excerpt}{suffix}"))
}

async fn ensure_embedding_index(
    state: &AppState,
    artifact: &ModelArtifact,
    client: &mut WorkerClient,
) -> AppResult<()> {
    let documents = state.db.semantic_documents().await?;
    let existing = state.db.embedding_document_hashes(&artifact.id).await?;
    let stale: Vec<_> = documents
        .into_iter()
        .map(|document| {
            let hash = document_hash(&document);
            (document, hash)
        })
        .filter(|(document, hash)| existing.get(&document.meeting_id) != Some(hash))
        .collect();

    for (document, hash) in stale {
        let chunks = semantic_chunks(&document);
        let mut embedded = Vec::with_capacity(chunks.len());
        for batch in chunks.chunks(EMBEDDING_BATCH_TEXTS) {
            let texts = batch
                .iter()
                .map(|chunk| passage_text(&artifact.id, chunk))
                .collect();
            let vectors = client
                .embed(texts)
                .await
                .map_err(|error| AppError::Synthesis(error.to_string()))?;
            if vectors.len() != batch.len() {
                return Err(AppError::Synthesis(
                    "embedding worker returned an incomplete batch".into(),
                ));
            }
            embedded.extend(vectors.into_iter().map(normalize_embedding));
        }
        let rows: Vec<_> = chunks
            .iter()
            .zip(embedded.iter())
            .enumerate()
            .map(|(index, (content, embedding))| NewEmbeddingChunk {
                chunk_index: index as i64,
                content,
                embedding,
            })
            .collect();
        state
            .db
            .replace_embedding_chunks(&document.meeting_id, &artifact.id, &hash, &rows)
            .await?;
    }
    Ok(())
}

async fn semantic_search(
    state: &AppState,
    query: &str,
    filters: &SearchFilters,
) -> AppResult<Vec<(usize, SearchHit)>> {
    let Some(artifact) = embedding_artifact(state) else {
        return Ok(Vec::new());
    };
    let Ok(mut guard) = state.embedding_worker.try_lock() else {
        // A prior search is already indexing or embedding. Return FTS-only results
        // instead of queuing one full-vault indexing pass per keystroke.
        return Ok(Vec::new());
    };
    if guard
        .as_ref()
        .is_some_and(|(model_id, _)| model_id != &artifact.id)
    {
        if let Some((_, client)) = guard.take() {
            let _ = client.shutdown().await;
        }
    }
    if guard.is_none() {
        let client = spawn_embedding_worker(state, &artifact).await?;
        *guard = Some((artifact.id.clone(), client));
    }
    let client = &mut guard.as_mut().expect("embedding worker initialized").1;
    ensure_embedding_index(state, &artifact, client).await?;
    let mut vectors = client
        .embed(vec![query_text(&artifact.id, query)])
        .await
        .map_err(|error| AppError::Synthesis(error.to_string()))?;
    let Some(query_vector) = vectors.pop() else {
        return Ok(Vec::new());
    };
    let query_vector = normalize_embedding(query_vector);
    let chunks = state.db.embedding_chunks(&artifact.id).await?;
    let mut best_by_meeting: HashMap<String, (f32, String, String, Option<String>)> =
        HashMap::new();
    for chunk in chunks {
        if filters
            .meeting_id
            .as_ref()
            .is_some_and(|meeting_id| meeting_id != &chunk.meeting_id)
        {
            continue;
        }
        if filters
            .folder_id
            .as_ref()
            .is_some_and(|folder_id| Some(folder_id) != chunk.folder_id.as_ref())
        {
            continue;
        }
        let Some(vector) = decode_embedding(&chunk.embedding, chunk.dimensions) else {
            continue;
        };
        let score = cosine(&query_vector, &vector);
        if score < semantic_min_cosine(&artifact.id) {
            continue;
        }
        let entry = best_by_meeting.entry(chunk.meeting_id.clone()).or_insert((
            score,
            chunk.title.clone(),
            chunk.content.clone(),
            chunk.folder_id.clone(),
        ));
        if score > entry.0 {
            *entry = (score, chunk.title, chunk.content, chunk.folder_id);
        }
    }
    let mut ordered: Vec<_> = best_by_meeting.into_iter().collect();
    ordered.sort_by(|a, b| b.1 .0.total_cmp(&a.1 .0));
    Ok(ordered
        .into_iter()
        .take(50)
        .enumerate()
        .map(
            |(position, (meeting_id, (_score, title, content, _folder)))| {
                (
                    position,
                    SearchHit {
                        meeting_id,
                        title,
                        snippet: snippet_from_chunk(&content),
                        rank: 0.0,
                    },
                )
            },
        )
        .collect())
}

fn merge_hybrid_hits(
    fts_hits: Vec<SearchHit>,
    semantic_hits: Vec<(usize, SearchHit)>,
    limit: usize,
) -> Vec<SearchHit> {
    let mut merged: HashMap<String, (SearchHit, f64)> = HashMap::new();
    for (position, hit) in fts_hits.into_iter().enumerate() {
        merged.insert(
            hit.meeting_id.clone(),
            (hit, 1.0 / (60.0 + position as f64 + 1.0)),
        );
    }
    for (position, hit) in semantic_hits {
        let semantic_score = 1.0 / (60.0 + position as f64 + 1.0);
        merged
            .entry(hit.meeting_id.clone())
            .and_modify(|(existing, score)| {
                *score += semantic_score;
                if existing.snippet.is_empty() && !hit.snippet.is_empty() {
                    existing.snippet = hit.snippet.clone();
                }
            })
            .or_insert((hit, semantic_score));
    }
    let mut hits: Vec<_> = merged
        .into_values()
        .map(|(mut hit, score)| {
            hit.rank = -score;
            hit
        })
        .collect();
    hits.sort_by(|a, b| a.rank.total_cmp(&b.rank));
    hits.truncate(limit);
    hits
}

#[tauri::command]
pub async fn search(
    state: State<'_, AppState>,
    query: String,
    filters: Option<SearchFilters>,
) -> AppResult<Vec<SearchHit>> {
    let filters = filters.unwrap_or_default();
    let limit = filters.limit.unwrap_or(25).clamp(1, 100) as usize;
    let fts_hits = state.db.search(&query, filters.clone()).await?;
    match semantic_search(&state, &query, &filters).await {
        Ok(semantic_hits) if !semantic_hits.is_empty() => {
            Ok(merge_hybrid_hits(fts_hits, semantic_hits, limit))
        }
        Ok(_) => Ok(fts_hits),
        Err(error) => {
            tracing::warn!(error = %error, "semantic search unavailable; returning FTS results");
            Ok(fts_hits)
        }
    }
}

#[tauri::command]
pub async fn rebuild_search_index(state: State<'_, AppState>) -> AppResult<()> {
    state.db.rebuild_search_index().await
}

#[tauri::command]
pub async fn create_folder(
    state: State<'_, AppState>,
    name: String,
    parent_id: Option<String>,
) -> AppResult<Folder> {
    state.db.create_folder(&name, parent_id.as_deref()).await
}

#[tauri::command]
pub async fn rename_folder(
    state: State<'_, AppState>,
    folder_id: String,
    name: String,
) -> AppResult<Folder> {
    state.db.rename_folder(&folder_id, &name).await
}

#[tauri::command]
pub async fn delete_folder(state: State<'_, AppState>, folder_id: String) -> AppResult<()> {
    state.db.delete_folder(&folder_id).await
}

#[tauri::command]
pub async fn list_folders(state: State<'_, AppState>) -> AppResult<Vec<Folder>> {
    state.db.list_folders().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semantic_chunks_are_bounded_and_include_context() {
        let document = SemanticDocument {
            meeting_id: "m1".into(),
            title: "Pricing review".into(),
            manual_notes: String::new(),
            transcript_body: "pricing packaging margin ".repeat(300),
            synthesis_body: "decision summary".into(),
            slide_ocr_body: String::new(),
            speaker_names: "A B".into(),
        };
        let chunks = semantic_chunks(&document);
        assert!(chunks.len() > 1);
        assert!(chunks.len() <= MAX_CHUNKS_PER_MEETING);
        assert!(chunks[0].contains("Meeting: Pricing review"));
        assert!(chunks.iter().any(|chunk| chunk.contains("Transcript:")));
    }

    #[test]
    fn semantic_chunks_prioritize_summary_and_slides_before_long_transcript() {
        let document = SemanticDocument {
            meeting_id: "m1".into(),
            title: "Review".into(),
            manual_notes: String::new(),
            transcript_body: "transcript details ".repeat(8_000),
            synthesis_body: "important decision summary".into(),
            slide_ocr_body: "roadmap slide text".into(),
            speaker_names: String::new(),
        };
        let chunks = semantic_chunks(&document);
        assert_eq!(chunks.len(), MAX_CHUNKS_PER_MEETING);
        assert!(chunks
            .iter()
            .any(|chunk| chunk.contains("important decision summary")));
        assert!(chunks
            .iter()
            .any(|chunk| chunk.contains("roadmap slide text")));
    }

    #[test]
    fn hybrid_merge_preserves_fts_and_adds_semantic_only() {
        let fts = vec![SearchHit {
            meeting_id: "exact".into(),
            title: "Exact".into(),
            snippet: "exact".into(),
            rank: 1.0,
        }];
        let semantic = vec![(
            0,
            SearchHit {
                meeting_id: "semantic".into(),
                title: "Semantic".into(),
                snippet: "semantic".into(),
                rank: 0.0,
            },
        )];
        let merged = merge_hybrid_hits(fts, semantic, 10);
        assert_eq!(merged.len(), 2);
        assert!(merged.iter().any(|hit| hit.meeting_id == "exact"));
        assert!(merged.iter().any(|hit| hit.meeting_id == "semantic"));
    }

    #[cfg(unix)]
    struct NoopCapture;

    #[cfg(unix)]
    impl crate::screenshot::capture::ScreenCapture for NoopCapture {
        fn capture(&self) -> AppResult<crate::screenshot::capture::CapturedFrame> {
            Err(AppError::Capture("not used in search tests".into()))
        }

        fn is_supported(&self) -> bool {
            false
        }
    }

    #[cfg(unix)]
    struct NoopOcr;

    #[cfg(unix)]
    impl crate::screenshot::ocr::OcrEngine for NoopOcr {
        fn engine_id(&self) -> &str {
            "noop"
        }

        fn recognize_rgba(&self, _width: u32, _height: u32, _rgba: &[u8]) -> AppResult<String> {
            Ok(String::new())
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn semantic_search_end_to_end_with_real_model_when_provided() {
        let Ok(model_source) = std::env::var("MEMO_TEST_E5_MODEL") else {
            eprintln!("skipping real embedding test: MEMO_TEST_E5_MODEL is not set");
            return;
        };
        if discover_worker().is_none() {
            eprintln!("skipping real embedding test: memo-litert-worker is not built");
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let brand = crate::brand::Brand::embedded().unwrap();
        let paths = crate::brand::BrandPaths::from_roots(
            brand.manifest(),
            temp.path().join("data"),
            temp.path().join("cache"),
        );
        paths.ensure().unwrap();
        let artifact = catalog(
            &brand.manifest().model_registry,
            &crate::model_registry::HardwareProfile::detect(),
        )
        .into_iter()
        .find(|artifact| artifact.id == "multilingual-e5-small")
        .unwrap();
        let file = &artifact.files[0];
        let destination = artifact.local_path(&paths.models_dir, &file.filename);
        std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
        if std::fs::hard_link(&model_source, &destination).is_err() {
            std::fs::copy(&model_source, &destination).unwrap();
        }

        let db = crate::storage::Database::connect(&paths.db_path)
            .await
            .unwrap();
        let pricing = db
            .create_meeting(crate::storage::CreateMeetingInput {
                title: Some("Pricing review".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        db.insert_transcript_segment(
            &pricing.id,
            crate::storage::NewTranscriptSegment {
                seq_no: 1,
                start_ms: 0,
                end_ms: 1000,
                speaker_label: "You".into(),
                audio_channel: "mic".into(),
                text:
                    "We approved a twelve percent enterprise price increase starting next quarter."
                        .into(),
                is_confirmed: true,
            },
        )
        .await
        .unwrap();
        let operations = db
            .create_meeting(crate::storage::CreateMeetingInput {
                title: Some("Office operations".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        db.insert_transcript_segment(
            &operations.id,
            crate::storage::NewTranscriptSegment {
                seq_no: 1,
                start_ms: 0,
                end_ms: 1000,
                speaker_label: "You".into(),
                audio_channel: "mic".into(),
                text: "The team discussed coffee machine maintenance and office snacks.".into(),
                is_confirmed: true,
            },
        )
        .await
        .unwrap();

        let state = AppState {
            brand,
            paths,
            db,
            models: crate::models::ModelDownloader::new(
                "https://huggingface.co",
                temp.path().join("models"),
            )
            .unwrap(),
            hardware: crate::model_registry::HardwareProfile::detect(),
            capture: std::sync::Arc::new(NoopCapture),
            ocr: tokio::sync::RwLock::new(std::sync::Arc::new(NoopOcr)),
            synthesis: tokio::sync::RwLock::new(std::sync::Arc::new(
                crate::state::UnavailableEngine,
            )),
            embedding_worker: tokio::sync::Mutex::new(None),
            capture_lease: crate::screenshot::policy::CaptureLease::new(),
            backup_lock: tokio::sync::Mutex::new(()),
            recording: tokio::sync::Mutex::new(None),
            is_recording: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            transcribing: tokio::sync::Mutex::new(()),
            asr_cancelled: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            asr: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
            asr_reaper_active: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            recovered_sessions: 0,
        };

        let hits = semantic_search(
            &state,
            "What cost adjustment was authorized?",
            &SearchFilters::default(),
        )
        .await
        .unwrap();
        assert!(!hits.is_empty(), "semantic search returned no hits");
        assert_eq!(hits[0].1.meeting_id, pricing.id);
        assert!(hits[0].1.snippet.contains("price increase"));
    }

    #[test]
    fn embedding_bytes_roundtrip() {
        let values = [1.0f32, -2.5, 3.25];
        let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(decode_embedding(&bytes, 3), Some(values.to_vec()));
        assert_eq!(decode_embedding(&bytes, 2), None);
    }
}
