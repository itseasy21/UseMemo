use std::collections::BTreeSet;

use async_trait::async_trait;

use crate::brand::{Brand, SynthesisSectionKind};
use crate::error::AppResult;

use super::context::SynthesisContext;
use super::parse::parse_synthesis;
use super::prompt::{build_reduce_request_for_text, build_request_for_text};
use super::types::{
    SynthesisRequest, VerificationReport, VerifiedSynthesis, ITEM_ACTION, ITEM_DECISION,
};
use super::verifier::verify_with_brand;

/// Maximum context bytes (~11k tokens) sent in a single inference window before
/// automatic map-reduce windowing kicks in for multi-hour transcripts.
pub const MAX_WINDOW_CHARS: usize = 44_000;

pub type TokenCallback<'a> = &'a (dyn Fn(&str) + Send + Sync);

#[async_trait]
pub trait SynthesisEngine: Send + Sync {
    fn engine_id(&self) -> &str;
    fn model_path(&self) -> Option<&std::path::Path> {
        None
    }
    async fn warm(&self) -> AppResult<()> {
        Ok(())
    }
    async fn unload(&self) -> AppResult<()> {
        Ok(())
    }
    async fn generate(&self, request: SynthesisRequest) -> AppResult<String>;

    async fn generate_streaming(
        &self,
        request: SynthesisRequest,
        _on_token: TokenCallback<'_>,
    ) -> AppResult<String> {
        self.generate(request).await
    }
}

fn renumber_items(items: &mut [super::types::SynthesisItemDraft]) {
    let mut next_orders = std::collections::BTreeMap::<String, i64>::new();
    for item in items {
        let order = next_orders.entry(item.item_type.clone()).or_insert(0);
        item.sort_order = *order;
        *order += 1;
    }
}

fn normalize_section_key(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect::<String>()
        .trim_matches('_')
        .to_string()
}

fn section_kind(brand: &Brand, item_type: &str) -> SynthesisSectionKind {
    match item_type {
        ITEM_DECISION => return SynthesisSectionKind::Decisions,
        ITEM_ACTION => return SynthesisSectionKind::Actions,
        _ => {}
    }
    brand
        .manifest()
        .synthesis_template
        .as_ref()
        .and_then(|template| {
            template
                .sections
                .iter()
                .find(|section| normalize_section_key(&section.key) == item_type)
                .map(|section| section.kind)
        })
        .unwrap_or(SynthesisSectionKind::Bullets)
}

fn section_evidence_covered(
    extracted: &[&super::types::SynthesisItemDraft],
    reduced: &[&super::types::SynthesisItemDraft],
) -> bool {
    let reduced_evidence = reduced
        .iter()
        .flat_map(|item| item.evidence_refs.iter().cloned())
        .collect::<BTreeSet<_>>();
    extracted
        .iter()
        .flat_map(|item| item.evidence_refs.iter())
        .all(|evidence| reduced_evidence.contains(evidence))
}

/// Adopt reduction section-by-section rather than merging individual items.
/// Bullet-like sections may be pruned aggressively because that is the purpose
/// of reduction. Decision/action sections are adopted only when every extracted
/// evidence reference is still represented; otherwise the lossless extracted
/// section is kept so follow-up work cannot silently disappear or duplicate.
fn merge_reduced_sections(
    brand: &Brand,
    extracted: &[super::types::SynthesisItemDraft],
    reduced: &[super::types::SynthesisItemDraft],
) -> Vec<super::types::SynthesisItemDraft> {
    let mut section_order = Vec::<String>::new();
    for item in extracted.iter().chain(reduced.iter()) {
        if !section_order.contains(&item.item_type) {
            section_order.push(item.item_type.clone());
        }
    }

    let mut merged = Vec::new();
    for section in section_order {
        let extracted_section = extracted
            .iter()
            .filter(|item| item.item_type == section)
            .collect::<Vec<_>>();
        let reduced_section = reduced
            .iter()
            .filter(|item| item.item_type == section)
            .collect::<Vec<_>>();
        if reduced_section.is_empty() {
            merged.extend(extracted_section.into_iter().cloned());
            continue;
        }
        if extracted_section.is_empty() {
            merged.extend(reduced_section.into_iter().cloned());
            continue;
        }

        let kind = section_kind(brand, &section);
        let use_reduced = match kind {
            SynthesisSectionKind::Bullets => true,
            SynthesisSectionKind::Decisions | SynthesisSectionKind::Actions => {
                section_evidence_covered(&extracted_section, &reduced_section)
            }
        };
        let chosen = if use_reduced {
            reduced_section
        } else {
            extracted_section
        };
        merged.extend(chosen.into_iter().cloned());
    }
    renumber_items(&mut merged);
    merged
}

/// Full pipeline: deterministic prompt -> local engine -> strict JSON parse ->
/// deterministic anti-hallucination verification.
pub async fn synthesize(
    brand: &Brand,
    context: &SynthesisContext,
    engine: &dyn SynthesisEngine,
) -> AppResult<VerifiedSynthesis> {
    synthesize_streaming(brand, context, engine, &|_| {}).await
}

pub async fn synthesize_streaming(
    brand: &Brand,
    context: &SynthesisContext,
    engine: &dyn SynthesisEngine,
    on_token: TokenCallback<'_>,
) -> AppResult<VerifiedSynthesis> {
    let windows = context.windowed_texts(MAX_WINDOW_CHARS);
    if windows.len() <= 1 {
        let request = build_request_for_text(brand, &context.text);
        let raw = engine.generate_streaming(request, on_token).await?;
        let parsed = parse_synthesis(&raw)?;
        return Ok(verify_with_brand(Some(brand), parsed, &context.index));
    }

    let mut combined_items = Vec::new();
    let mut combined_report = VerificationReport::default();
    let mut seen_keys: BTreeSet<(String, String)> = BTreeSet::new();

    for window_text in &windows {
        let request = build_request_for_text(brand, window_text);
        let raw = engine.generate_streaming(request, on_token).await?;
        let parsed = parse_synthesis(&raw)?;
        let chunk_verified = verify_with_brand(Some(brand), parsed, &context.index);
        combined_report.merge(&chunk_verified.report);

        for mut item in chunk_verified.items {
            let dedup_key = (item.item_type.clone(), item.content.trim().to_lowercase());
            if seen_keys.insert(dedup_key) {
                item.sort_order = combined_items
                    .iter()
                    .filter(|existing: &&super::types::SynthesisItemDraft| {
                        existing.item_type == item.item_type
                    })
                    .count() as i64;
                combined_items.push(item);
            }
        }
    }

    if combined_items.len() > 1 {
        if let Ok(candidate_json) = serde_json::to_string_pretty(&combined_items) {
            let reduce_request = build_reduce_request_for_text(brand, &candidate_json);
            match engine.generate_streaming(reduce_request, on_token).await {
                Ok(raw) => match parse_synthesis(&raw) {
                    Ok(parsed) => {
                        let reduced = verify_with_brand(Some(brand), parsed, &context.index);
                        if !reduced.items.is_empty() {
                            let merged =
                                merge_reduced_sections(brand, &combined_items, &reduced.items);
                            combined_report.merge(&reduced.report);
                            combined_report.kept_items = merged.len();
                            return Ok(VerifiedSynthesis {
                                items: merged,
                                report: combined_report,
                            });
                        }
                    }
                    Err(error) => {
                        tracing::warn!(error = %error, "summary reduction output was not valid JSON; keeping extracted items")
                    }
                },
                Err(error) => {
                    tracing::warn!(error = %error, "summary reduction failed; keeping extracted items")
                }
            }
        }
    }

    combined_report.kept_items = combined_items.len();
    Ok(VerifiedSynthesis {
        items: combined_items,
        report: combined_report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Meeting, NoteBlock, TranscriptSegment};

    struct StaticEngine(String);

    #[async_trait]
    impl SynthesisEngine for StaticEngine {
        fn engine_id(&self) -> &str {
            "static"
        }

        async fn generate(&self, _request: SynthesisRequest) -> AppResult<String> {
            Ok(self.0.clone())
        }
    }

    fn context() -> SynthesisContext {
        let meeting = Meeting {
            id: "m".into(),
            title: "Q3".into(),
            status: "completed".into(),
            created_at: 0,
            updated_at: 0,
            duration_ms: 600_000,
            audio_file_path: None,
            system_audio_file_path: None,
            system_audio_started_at_ms: 0,
            diarization_enabled: false,
            screenshot_interval_sec: 10,
            asr_model_id: "a".into(),
            asr_language: "auto".into(),
            slm_model_id: "s".into(),
            manual_notes_raw_md: String::new(),
            folder_id: None,
            is_starred: false,
        };
        let notes = vec![NoteBlock {
            id: "n".into(),
            meeting_id: "m".into(),
            line_index: 1,
            block_type: "paragraph".into(),
            content_md: "Launch moved to October 15.".into(),
            recording_offset_ms: Some(45_000),
            linked_screenshot_id: None,
        }];
        let transcript = vec![TranscriptSegment {
            id: "t".into(),
            meeting_id: "m".into(),
            seq_no: 1,
            start_ms: 40_000,
            end_ms: 52_000,
            speaker_id: None,
            speaker_label: "Sarah".into(),
            audio_channel: "system".into(),
            text: "We need to push the Q3 launch date to October 15th.".into(),
            is_confirmed: true,
        }];
        crate::synthesis::context::build_context(&meeting, &notes, &transcript, &[], &[])
    }

    #[tokio::test]
    async fn pipeline_verifies_model_output_end_to_end() {
        let engine = StaticEngine(
            r#"{"summary":[{"content":"Launch moved to October 15th.","evidenceIds":["T-00:40"]}],"decisions":[],"actionItems":[{"content":"Book the room","owner":"Bob","deadline":"Next Friday","evidenceIds":["T-00:40"]}]}"#.into(),
        );
        let brand = Brand::embedded().unwrap();
        let verified = synthesize(&brand, &context(), &engine).await.unwrap();
        assert_eq!(verified.summary().len(), 1);
        assert_eq!(
            verified.action_items()[0].owner.as_deref(),
            Some("Unassigned")
        );
        assert_eq!(
            verified.action_items()[0].deadline.as_deref(),
            Some("Not specified")
        );
    }

    struct ReducingEngine;

    #[async_trait]
    impl SynthesisEngine for ReducingEngine {
        fn engine_id(&self) -> &str {
            "reducing"
        }

        async fn generate(&self, request: SynthesisRequest) -> AppResult<String> {
            if request.user.contains("GROUNDED CANDIDATE FACTS JSON") {
                return Ok(r#"{"summary":[{"content":"Reduced abstractive meeting brief.","evidenceIds":["T-00:40"]}],"decisions":[],"actionItems":[]}"#.into());
            }
            if request.user.contains("second unique decision") {
                return Ok(r#"{"summary":[{"content":"Second window fact.","evidenceIds":["T-00:40"]}],"decisions":[],"actionItems":[]}"#.into());
            }
            Ok(r#"{"summary":[{"content":"First window fact.","evidenceIds":["T-00:40"]}],"decisions":[],"actionItems":[{"content":"Book the launch room","evidenceIds":["T-00:40"]}]}"#.into())
        }
    }

    fn long_context() -> SynthesisContext {
        let mut meeting_context = context();
        let padding = "padding ".repeat(3000);
        meeting_context.transcript_lines = vec![
            format!("[T-00:40] Alex: first unique fact {padding}"),
            format!("[T-00:40] Sam: second unique decision {padding}"),
        ];
        meeting_context.text = meeting_context.transcript_lines.join("\n");
        meeting_context
    }

    #[tokio::test]
    async fn multi_window_pipeline_runs_a_final_reduction_pass() {
        let brand = Brand::embedded().unwrap();
        let verified = synthesize(&brand, &long_context(), &ReducingEngine)
            .await
            .unwrap();
        assert_eq!(verified.summary().len(), 1);
        assert_eq!(
            verified.summary()[0].content,
            "Reduced abstractive meeting brief."
        );
        assert_eq!(verified.action_items().len(), 1);
        assert_eq!(verified.action_items()[0].content, "Book the launch room");
    }

    #[tokio::test]
    async fn unparseable_model_output_is_an_error_not_an_empty_success() {
        let engine = StaticEngine("nothing useful".into());
        let brand = Brand::embedded().unwrap();
        assert!(synthesize(&brand, &context(), &engine).await.is_err());
    }
}
