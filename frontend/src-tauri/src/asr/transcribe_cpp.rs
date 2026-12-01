//! transcribe.cpp backend for Whisper and Parakeet speech models.

use std::path::Path;
use std::sync::Mutex;

use transcribe_cpp::{
    Backend, Device, DeviceType, Model, ModelOptions, RunExtension, RunOptions, Session,
    SessionOptions, TimestampKind, WhisperRunOptions,
};

use crate::asr::engine::{AsrEngine, AsrOptions, AsrSegment, AsrWord};
use crate::error::{AppError, AppResult};

pub struct TranscribeCppEngine {
    session: Mutex<Session>,
    model_id: String,
    engine_id: String,
    is_whisper: bool,
}

fn preferred_device(backend: Backend) -> Option<Device> {
    if backend != Backend::Vulkan {
        return None;
    }
    let devices = transcribe_cpp::devices();
    let vendor_score = |device: &Device| {
        let text = format!("{} {}", device.description, device.name).to_lowercase();
        if text.contains("nvidia") {
            0
        } else if text.contains("amd") {
            1
        } else if text.contains("intel") {
            2
        } else {
            3
        }
    };
    devices
        .into_iter()
        .filter(|device| device.kind == "vulkan")
        .min_by_key(|device| {
            let type_score = match device.device_type {
                DeviceType::Gpu => 0,
                DeviceType::Igpu => 1,
                _ => 2,
            };
            (type_score, vendor_score(device))
        })
}

impl TranscribeCppEngine {
    pub fn load(model_path: &Path, model_id: impl Into<String>) -> AppResult<Self> {
        Self::load_with_backend(model_path, model_id, Backend::Auto)
    }

    pub fn load_with_backend(
        model_path: &Path,
        model_id: impl Into<String>,
        backend: Backend,
    ) -> AppResult<Self> {
        if !model_path.is_file() {
            return Err(AppError::Asr(format!(
                "ASR model is missing: {}",
                model_path.display()
            )));
        }

        let options = ModelOptions {
            backend,
            device: preferred_device(backend),
            ..ModelOptions::default()
        };
        let model = Model::load_with(model_path, &options)
            .map_err(|error| AppError::Asr(format!("cannot load the ASR model: {error}")))?;
        let backend = model.backend();
        let arch = model.arch();
        let is_whisper = arch.eq_ignore_ascii_case("whisper");
        let available = std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(4);
        let session_options = SessionOptions {
            n_threads: available.saturating_sub(1).clamp(1, 8) as i32,
            ..SessionOptions::default()
        };
        let session = model
            .session_with(&session_options)
            .map_err(|error| AppError::Asr(format!("cannot create the ASR session: {error}")))?;
        let model_id = model_id.into();

        tracing::info!(
            model_id = %model_id,
            backend = %backend,
            threads = session_options.n_threads,
            "loaded on-device transcribe.cpp ASR engine"
        );

        Ok(Self {
            session: Mutex::new(session),
            model_id,
            engine_id: format!("transcribe-cpp-{arch}-{backend}"),
            is_whisper,
        })
    }
}

impl AsrEngine for TranscribeCppEngine {
    fn engine_id(&self) -> &str {
        &self.engine_id
    }

    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn transcribe(
        &self,
        samples_16k: &[f32],
        language: Option<&str>,
    ) -> AppResult<Vec<AsrSegment>> {
        self.transcribe_with_options(
            samples_16k,
            AsrOptions {
                language,
                initial_prompt: None,
            },
        )
    }

    fn transcribe_with_options(
        &self,
        samples_16k: &[f32],
        options: AsrOptions<'_>,
    ) -> AppResult<Vec<AsrSegment>> {
        if samples_16k.len() < 400 {
            return Ok(Vec::new());
        }

        let mut run_options = RunOptions {
            // Whisper exposes segment/token alignment rather than word rows in
            // transcribe.cpp; requesting words makes it reject the run. Parakeet
            // does provide word rows, which the diarization splitter uses.
            timestamps: if self.is_whisper {
                TimestampKind::Segment
            } else {
                TimestampKind::Word
            },
            ..RunOptions::default()
        };
        if self.is_whisper {
            run_options.language = options.language.map(str::to_string);
            run_options.family = Some(RunExtension::Whisper(WhisperRunOptions {
                initial_prompt: options.initial_prompt.map(str::to_string),
                condition_on_prev_tokens: Some(options.initial_prompt.is_some()),
                ..WhisperRunOptions::default()
            }));
        } else {
            // Parakeet Unified EN is intentionally English-only. Keep an explicit
            // hint when the caller supplied one, but never ask this model to
            // autodetect or transcribe another language.
            run_options.language = Some(match options.language {
                Some(language)
                    if language.eq_ignore_ascii_case("en")
                        || language.to_ascii_lowercase().starts_with("en-") =>
                {
                    language.to_string()
                }
                _ => "en".to_string(),
            });
        }

        let transcript = self
            .session
            .lock()
            .map_err(|_| AppError::Asr("ASR session lock was poisoned".into()))?
            .run(samples_16k, &run_options)
            .map_err(|error| AppError::Asr(format!("transcribe.cpp inference failed: {error}")))?;

        let mut segments = transcript
            .segments
            .iter()
            .enumerate()
            .filter_map(|(index, segment)| {
                let text = segment.text.trim();
                if text.is_empty() {
                    return None;
                }
                let words = transcript
                    .words
                    .iter()
                    .filter(|word| word.seg_index == index as i32)
                    .map(|word| AsrWord {
                        start_ms: word.t0_ms,
                        end_ms: word.t1_ms.max(word.t0_ms),
                        text: word.text.clone(),
                    })
                    .collect();
                Some(AsrSegment {
                    start_ms: segment.t0_ms,
                    end_ms: segment.t1_ms.max(segment.t0_ms),
                    text: text.to_string(),
                    words,
                })
            })
            .collect::<Vec<_>>();

        if segments.is_empty() && !transcript.text.trim().is_empty() {
            let end_ms = (samples_16k.len() as i128 * 1_000 / 16_000) as i64;
            segments.push(AsrSegment {
                start_ms: 0,
                end_ms,
                text: transcript.text.trim().to_string(),
                words: Vec::new(),
            });
        }

        Ok(segments)
    }
}
