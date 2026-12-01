//! Markdown vault exporter.
//!
//! One meeting becomes one folder:
//!
//! ```text
//! <vault>/meetings/2026-11-14-design-review-0190f3a1aaaabbbbccccddddeeeeffff/
//!   index.md
//!   shots/shot-000010-0123456789abcdef.webp
//! ```
//!
//! Frontmatter is deterministic YAML; images are referenced relatively so the
//! vault can be synced, zipped, or opened in Obsidian without rewriting links.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::brand::Brand;
use crate::error::AppResult;
use crate::screenshot::encode::encode_webp;
use crate::screenshot::paths::{relative_link, sanitize_filename};
use crate::storage::{Meeting, NoteBlock, Screenshot, SynthesisItem, TranscriptSegment};

pub struct ExportMeeting<'a> {
    pub brand: &'a Brand,
    pub meeting: &'a Meeting,
    pub notes: &'a [NoteBlock],
    pub transcript: &'a [TranscriptSegment],
    pub screenshots: &'a [Screenshot],
    pub synthesis: &'a [SynthesisItem],
    pub vault_root: &'a Path,
    pub exported_at_ms: i64,
    pub include_audio: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportOutcome {
    pub folder: String,
    pub markdown_path: String,
    pub markdown_bytes: usize,
    pub html_path: String,
    pub html_bytes: usize,
    pub copied_images: usize,
    pub copied_audio_files: usize,
    pub missing_images: Vec<String>,
}

struct PreparedImage {
    link: String,
    missing: Option<String>,
}

pub struct BatchExportIndexEntry {
    pub title: String,
    pub created_at: i64,
    pub duration_ms: i64,
    pub folder: PathBuf,
}

/// Write a small root catalog for a batch export. The file name is branded
/// so exporting into an existing Obsidian vault does not overwrite an
/// unrelated index.md.
pub fn write_batch_export_index(
    vault_root: &Path,
    entries: &[BatchExportIndexEntry],
    exported_at_ms: i64,
) -> AppResult<PathBuf> {
    let path = vault_root.join("usememo-export-index.md");
    let mut markdown = format!(
        "---\ntype: usememo-export-index\nexported_at: {}\nmeeting_count: {}\n---\n\n# UseMemo export index\n\n",
        yaml_string(&timestamp(exported_at_ms)),
        entries.len()
    );
    if entries.is_empty() {
        markdown.push_str("No meetings were exported in this batch.\n");
    } else {
        for entry in entries {
            let index_path = entry.folder.join("index.md");
            let link = relative_link(vault_root, &index_path)?;
            let title = entry
                .title
                .replace('\\', "\\\\")
                .replace('[', "\\[")
                .replace(']', "\\]")
                .replace(['\n', '\r'], " ");
            markdown.push_str(&format!(
                "- [{}]({}) · {} · {}\n",
                title,
                link,
                timestamp(entry.created_at),
                format_duration(entry.duration_ms)
            ));
        }
    }
    write_atomic(&path, markdown.as_bytes())?;
    Ok(path)
}

pub fn export_meeting(input: ExportMeeting<'_>) -> AppResult<ExportOutcome> {
    let meeting = input.meeting;
    let folder = meeting_folder(input.vault_root, meeting);
    let shots_dir = folder.join("shots");
    fs::create_dir_all(&shots_dir)?;

    let mut images = Vec::with_capacity(input.screenshots.len());
    let mut copied = 0usize;
    let mut missing = Vec::new();
    let mut used_names = BTreeSet::new();
    let mut ordered_shots: Vec<&Screenshot> = input.screenshots.iter().collect();
    ordered_shots.sort_by_key(|shot| (shot.start_ms, shot.id.as_str()));

    for shot in ordered_shots {
        let source = Path::new(&shot.file_path);
        if !source.is_file() {
            missing.push(shot.file_path.clone());
            images.push(PreparedImage {
                link: String::new(),
                missing: Some(shot.file_path.clone()),
            });
            continue;
        }
        let destination = match prepare_image(source, &shots_dir, &mut used_names) {
            Ok(destination) => destination,
            Err(error) => {
                missing.push(format!("{}: {error}", shot.file_path));
                images.push(PreparedImage {
                    link: String::new(),
                    missing: Some(shot.file_path.clone()),
                });
                continue;
            }
        };
        copied += 1;
        images.push(PreparedImage {
            link: relative_link(&folder, &destination)?,
            missing: None,
        });
    }

    let mut copied_audio_files = 0usize;
    if input.include_audio {
        let audio_dir = folder.join("audio");
        for filename in ["microphone.wav", "system.wav"] {
            let stale = audio_dir.join(filename);
            if stale.is_file() {
                fs::remove_file(stale)?;
            }
        }
        for (source, filename) in [
            (meeting.audio_file_path.as_deref(), "microphone.wav"),
            (meeting.system_audio_file_path.as_deref(), "system.wav"),
        ] {
            let Some(source) = source.map(Path::new) else {
                continue;
            };
            if !source.is_file() {
                continue;
            }
            fs::create_dir_all(&audio_dir)?;
            fs::copy(source, audio_dir.join(filename))?;
            copied_audio_files += 1;
        }
    }

    let markdown = render_markdown(&input, &images);
    let markdown_path = folder.join("index.md");
    write_atomic(&markdown_path, markdown.as_bytes())?;

    let html = render_html_document(
        &input.brand.manifest().product_name,
        &meeting.title,
        &markdown,
    );
    let html_path = folder.join("index.html");
    write_atomic(&html_path, html.as_bytes())?;

    Ok(ExportOutcome {
        folder: folder.to_string_lossy().into_owned(),
        markdown_path: markdown_path.to_string_lossy().into_owned(),
        markdown_bytes: markdown.len(),
        html_path: html_path.to_string_lossy().into_owned(),
        html_bytes: html.len(),
        copied_images: copied,
        copied_audio_files,
        missing_images: missing,
    })
}

pub fn meeting_id_suffix(meeting_id: &str) -> String {
    meeting_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

pub fn meeting_folder(vault_root: &Path, meeting: &Meeting) -> PathBuf {
    let date = DateTime::<Utc>::from_timestamp_millis(meeting.created_at)
        .map(|value| value.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "undated".into());
    let slug = sanitize_filename(&meeting.title, "memo");
    let id_suffix = meeting_id_suffix(&meeting.id);
    vault_root
        .join("meetings")
        .join(format!("{date}-{slug}-{id_suffix}"))
}

fn markdown_body(markdown: &str) -> &str {
    if !markdown.starts_with(
        "---
",
    ) {
        return markdown;
    }
    markdown[4..]
        .find(
            "
---
",
        )
        .map(|end| markdown[4 + end + 5..].trim_start())
        .unwrap_or(markdown)
}

fn html_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn has_url_scheme(value: &str) -> bool {
    let scheme_end = value
        .char_indices()
        .find_map(|(index, character)| match character {
            '/' | '\\' | '?' | '#' => Some(index),
            ':' => Some(index),
            _ => None,
        });
    let Some(colon) = value.find(':') else {
        return false;
    };
    if scheme_end != Some(colon) {
        return false;
    }
    let mut chars = value[..colon].chars();
    matches!(chars.next(), Some(first) if first.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn is_remote_image_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.to_ascii_lowercase().starts_with("data:") {
        return false;
    }
    has_url_scheme(trimmed) || trimmed.starts_with('/') || trimmed.starts_with('\\')
}

fn render_html_document(product_name: &str, title: &str, markdown: &str) -> String {
    use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    let mut skipping_remote_image = false;
    let parser =
        Parser::new_ext(markdown_body(markdown), options).filter_map(|event| match event {
            Event::Start(Tag::Image { dest_url, .. }) if is_remote_image_url(&dest_url) => {
                skipping_remote_image = true;
                Some(Event::Text(
                    format!("[external image omitted: {dest_url}]").into(),
                ))
            }
            Event::End(TagEnd::Image) if skipping_remote_image => {
                skipping_remote_image = false;
                None
            }
            _ if skipping_remote_image => None,
            Event::Html(raw) | Event::InlineHtml(raw) => Some(Event::Text(raw)),
            other => Some(other),
        });
    let mut body = String::new();
    pulldown_cmark::html::push_html(&mut body, parser);
    let escaped_title = html_escape(title.trim());
    let escaped_product = html_escape(product_name);
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{escaped_title} · {escaped_product}</title>
<style>
:root {{ color-scheme: light dark; }}
body {{ margin: 0 auto; max-width: 860px; padding: 48px 24px; font-family: Inter, ui-sans-serif, system-ui, sans-serif; line-height: 1.65; background: light-dark(#f8fafc, #0b1020); color: light-dark(#172033, #e5edf8); }}
main {{ border: 1px solid light-dark(#dbe3ef, #26334d); border-radius: 24px; padding: 40px; background: light-dark(white, #111a2e); }}
h1 {{ margin-top: 0; line-height: 1.15; letter-spacing: -0.03em; }}
h2 {{ margin-top: 2rem; border-top: 1px solid light-dark(#e3e9f2, #26334d); padding-top: 1.5rem; }}
table {{ width: 100%; border-collapse: collapse; font-size: 0.94rem; }}
th, td {{ border: 1px solid light-dark(#dbe3ef, #26334d); padding: 8px 10px; text-align: left; vertical-align: top; }}
img {{ display: block; max-width: 100%; height: auto; border-radius: 12px; border: 1px solid light-dark(#dbe3ef, #26334d); }}
code {{ font-family: ui-monospace, SFMono-Regular, Consolas, monospace; font-size: 0.92em; }}
footer {{ margin-top: 40px; color: light-dark(#64748b, #94a3b8); font-size: 0.86rem; }}
</style>
</head>
<body>
<main>
{body}
<footer>Exported locally by {escaped_product}. No network services are used by this document.</footer>
</main>
</body>
</html>
"#
    )
}

fn starts_with_code_fence(content: &str) -> bool {
    let trimmed = content.trim_start();
    trimmed.starts_with("```") || trimmed.starts_with("~~~")
}

fn escape_markdown_plain_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len() + 16);
    let mut paragraph_open = false;
    let mut indented_code = false;
    for (line_index, line) in text.lines().enumerate() {
        if line_index > 0 {
            escaped.push('\n');
        }
        if line.chars().all(|c| c == ' ' || c == '\t') {
            paragraph_open = false;
            continue;
        }

        let leading_spaces = line.chars().take_while(|c| *c == ' ').count();
        let indented = leading_spaces >= 4 || line.starts_with('\t');
        if indented && (!paragraph_open || indented_code) {
            indented_code = true;
            escaped.push_str(line);
            continue;
        }
        indented_code = false;

        let leading_ws = line.len() - line.trim_start().len();
        let content = &line[leading_ws..];
        let leading_digits = content.chars().take_while(|c| c.is_ascii_digit()).count();
        for (index, character) in line.chars().enumerate() {
            let inline_marker = matches!(
                character,
                '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '!' | '|' | '&'
            );
            let block_marker = index == leading_ws && matches!(character, '#' | '-' | '+' | '=');
            let ordered_marker = leading_digits > 0
                && index == leading_ws + leading_digits
                && matches!(character, '.' | ')');
            if inline_marker || block_marker || ordered_marker {
                escaped.push('\\');
            }
            escaped.push(character);
        }
        paragraph_open = true;
    }
    escaped
}

fn render_markdown(input: &ExportMeeting<'_>, images: &[PreparedImage]) -> String {
    let meeting = input.meeting;
    let manifest = input.brand.manifest();
    let mut out = String::with_capacity(4_096);
    let mut ordered_synthesis: Vec<&SynthesisItem> = input.synthesis.iter().collect();
    ordered_synthesis.sort_by_key(|item| (item.sort_order, item.id.as_str()));
    let mut ordered_notes: Vec<&NoteBlock> = input.notes.iter().collect();
    ordered_notes.sort_by_key(|note| (note.line_index, note.id.as_str()));
    let mut ordered_transcript: Vec<&TranscriptSegment> = input.transcript.iter().collect();
    ordered_transcript.sort_by_key(|segment| (segment.seq_no, segment.start_ms));
    let mut ordered_shots: Vec<&Screenshot> = input.screenshots.iter().collect();
    ordered_shots.sort_by_key(|shot| (shot.start_ms, shot.id.as_str()));

    out.push_str("---\n");
    out.push_str(&format!("title: {}\n", yaml_string(&meeting.title)));
    out.push_str(&format!("meeting_id: {}\n", yaml_string(&meeting.id)));
    out.push_str(&format!(
        "created_at: {}\n",
        yaml_string(&timestamp(meeting.created_at))
    ));
    out.push_str(&format!("duration_ms: {}\n", meeting.duration_ms.max(0)));
    out.push_str(&format!(
        "duration: {}\n",
        yaml_string(&format_duration(meeting.duration_ms))
    ));
    out.push_str(&format!("status: {}\n", yaml_string(&meeting.status)));
    out.push_str(&format!(
        "asr_model: {}\n",
        yaml_string(&meeting.asr_model_id)
    ));
    out.push_str(&format!(
        "asr_language: {}\n",
        yaml_string(&meeting.asr_language)
    ));
    out.push_str(&format!(
        "slm_model: {}\n",
        yaml_string(&meeting.slm_model_id)
    ));
    out.push_str(&format!(
        "screenshot_interval_sec: {}\n",
        meeting.screenshot_interval_sec
    ));
    out.push_str(&format!("screenshots: {}\n", input.screenshots.len()));
    out.push_str("participants:\n");
    let participants = participants(&ordered_transcript);
    if participants.is_empty() {
        out.push_str("  []\n");
    } else {
        for participant in &participants {
            out.push_str(&format!("  - {}\n", yaml_string(participant)));
        }
    }
    out.push_str(&format!("app: {}\n", yaml_string(&manifest.product_name)));
    out.push_str(&format!(
        "license: {}\n",
        yaml_string(&manifest.license_type)
    ));
    out.push_str(&format!(
        "exported_at: {}\n",
        yaml_string(&timestamp(input.exported_at_ms))
    ));
    out.push_str("---\n\n");

    out.push_str(&format!("# {}\n\n", meeting.title.trim()));
    out.push_str(&format!(
        "**Recorded:** {} · **Duration:** {} · **Status:** {}\n\n",
        timestamp(meeting.created_at),
        format_duration(meeting.duration_ms),
        meeting.status
    ));

    if !ordered_synthesis.is_empty() {
        out.push_str("## Synthesis\n\n");
        let mut rendered_kinds: BTreeSet<String> = BTreeSet::new();
        let mut section_specs: Vec<(String, String, bool)> = vec![
            ("Summary".into(), "summary".into(), false),
            ("Decisions".into(), "decision".into(), false),
            ("Action Items".into(), "action_item".into(), true),
        ];
        if let Some(tpl) = manifest.synthesis_template.as_ref() {
            for sec in &tpl.sections {
                let normalized_key = sec
                    .key
                    .trim()
                    .to_ascii_lowercase()
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                    .collect::<String>()
                    .trim_matches('_')
                    .to_string();
                if !section_specs.iter().any(|(_, k, _)| k == &normalized_key) {
                    section_specs.push((
                        sec.label.clone(),
                        normalized_key,
                        sec.kind == crate::brand::SynthesisSectionKind::Actions,
                    ));
                }
            }
        }
        for item in &ordered_synthesis {
            if !section_specs.iter().any(|(_, k, _)| k == &item.item_type) {
                let pretty = item
                    .item_type
                    .split('_')
                    .filter(|s| !s.is_empty())
                    .map(|word| {
                        let mut chars = word.chars();
                        match chars.next() {
                            Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                            None => String::new(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                section_specs.push((
                    if pretty.is_empty() {
                        item.item_type.clone()
                    } else {
                        pretty
                    },
                    item.item_type.clone(),
                    item.owner.is_some() || item.deadline.is_some(),
                ));
            }
        }

        for (label, kind, is_action_table) in section_specs {
            if !rendered_kinds.insert(kind.clone()) {
                continue;
            }
            let items: Vec<&&SynthesisItem> = ordered_synthesis
                .iter()
                .filter(|item| item.item_type == kind)
                .collect();
            if items.is_empty() {
                continue;
            }
            out.push_str(&format!("### {label}\n\n"));
            if is_action_table {
                out.push_str("| Action | Owner | Deadline | Evidence |\n");
                out.push_str("| --- | --- | --- | --- |\n");
                for item in items {
                    out.push_str(&format!(
                        "| {} | {} | {} | {} |\n",
                        table_cell(&item.content),
                        table_cell(item.owner.as_deref().unwrap_or("Unassigned")),
                        table_cell(item.deadline.as_deref().unwrap_or("Not specified")),
                        table_cell(&evidence_refs(item)),
                    ));
                }
                out.push('\n');
            } else {
                for item in items {
                    out.push_str(&format!(
                        "- {}{}\n",
                        item.content.trim(),
                        evidence_suffix(item)
                    ));
                }
                out.push('\n');
            }
        }
    }

    if !ordered_notes.is_empty() {
        out.push_str("## Notes\n\n");
        for note in ordered_notes {
            let prefix = note
                .recording_offset_ms
                .map(|offset| format!("`[{}]` ", format_timestamp(offset)));
            match note.block_type.as_str() {
                "heading" => out.push_str(&format!("### {}\n\n", note.content_md.trim())),
                "quote" => out.push_str(&format!("> {}\n\n", note.content_md.trim())),
                "bullet" => out.push_str(&format!("- {}\n", note.content_md.trim())),
                _ if prefix.is_some() && starts_with_code_fence(&note.content_md) => {
                    out.push_str(&format!(
                        "{}\n\n{}\n\n",
                        prefix.as_deref().unwrap_or(""),
                        note.content_md.trim()
                    ));
                }
                _ => out.push_str(&format!(
                    "{}{}\n\n",
                    prefix.as_deref().unwrap_or(""),
                    note.content_md.trim()
                )),
            }
        }
    }

    if !ordered_transcript.is_empty() {
        out.push_str("## Transcript\n\n");
        for segment in ordered_transcript {
            let speaker = if segment.speaker_label.trim().is_empty() {
                "Unknown speaker"
            } else {
                segment.speaker_label.trim()
            };
            out.push_str(&format!(
                "**[{}-{}] {}** · {}\n\n{}\n\n",
                format_timestamp(segment.start_ms),
                format_timestamp(segment.end_ms.max(segment.start_ms)),
                speaker,
                segment.audio_channel,
                escape_markdown_plain_text(segment.text.trim())
            ));
        }
    }

    if !ordered_shots.is_empty() {
        out.push_str("## Screenshots\n\n");
        for (index, shot) in ordered_shots.iter().enumerate() {
            out.push_str(&format!(
                "### {}-{}\n\n",
                format_timestamp(shot.start_ms),
                format_timestamp(shot.end_ms.max(shot.start_ms))
            ));
            match images.get(index).and_then(|image| image.missing.as_ref()) {
                Some(missing) => out.push_str(&format!(
                    "_Screenshot file missing: {}_\n\n",
                    missing.replace('|', "\\|")
                )),
                None => {
                    let link = images
                        .get(index)
                        .map(|image| image.link.as_str())
                        .unwrap_or_default();
                    out.push_str(&format!(
                        "![Screenshot at {}]({})\n\n",
                        format_timestamp(shot.start_ms),
                        link
                    ));
                }
            }
            if let Some(ocr) = shot.ocr_extracted_text.as_deref() {
                if !ocr.trim().is_empty() {
                    out.push_str(&format!("**OCR:** {}\n\n", ocr.trim()));
                }
            }
        }
    }

    out
}

fn prepare_image(
    source: &Path,
    shots_dir: &Path,
    used_names: &mut BTreeSet<String>,
) -> AppResult<PathBuf> {
    let stem = source
        .file_stem()
        .map(|value| sanitize_filename(&value.to_string_lossy(), "shot"))
        .unwrap_or_else(|| "shot".into());
    let mut name = format!("{stem}.webp");
    let mut suffix = 1;
    while used_names.contains(&name) {
        name = format!("{stem}-{suffix}.webp");
        suffix += 1;
    }
    used_names.insert(name.clone());
    let destination = shots_dir.join(name);
    if source == destination {
        return Ok(destination);
    }
    if source
        .extension()
        .map(|extension| extension.eq_ignore_ascii_case("webp"))
        .unwrap_or(false)
    {
        fs::copy(source, &destination)?;
    } else {
        let image = image::open(source)?;
        let rgba = image.to_rgba8();
        let bytes = encode_webp(rgba.as_raw(), rgba.width(), rgba.height(), 82.0)?;
        fs::write(&destination, bytes)?;
    }
    Ok(destination)
}

fn participants(transcript: &[&TranscriptSegment]) -> BTreeSet<String> {
    transcript
        .iter()
        .map(|segment| segment.speaker_label.trim().to_string())
        .filter(|label| !label.is_empty() && label != "Unknown speaker")
        .collect()
}

fn evidence_refs(item: &SynthesisItem) -> String {
    let refs = item.evidence_refs();
    if refs.is_empty() {
        "none".into()
    } else {
        refs.iter()
            .map(|reference| format!("`[{reference}]`"))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn evidence_suffix(item: &SynthesisItem) -> String {
    let refs = item.evidence_refs();
    if refs.is_empty() {
        String::new()
    } else {
        format!(
            " - {}",
            refs.iter()
                .map(|reference| format!("`[{reference}]`"))
                .collect::<Vec<_>>()
                .join(" ")
        )
    }
}

fn table_cell(value: &str) -> String {
    value
        .replace('|', "\\|")
        .replace(['\n', '\r'], " ")
        .trim()
        .to_string()
}

fn yaml_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
}

fn timestamp(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|value| value.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_else(|| "1970-01-01T00:00:00Z".into())
}

pub fn format_duration(ms: i64) -> String {
    let total_seconds = (ms.max(0) / 1_000) as u64;
    let hours = total_seconds / 3_600;
    let minutes = (total_seconds % 3_600) / 60;
    let seconds = total_seconds % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

fn format_timestamp(ms: i64) -> String {
    crate::synthesis::evidence::format_timestamp(ms)
}

static EXPORT_TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn write_atomic(path: &Path, contents: &[u8]) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("export");
    let sequence = EXPORT_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temporary = path.with_file_name(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        sequence
    ));
    fs::write(&temporary, contents)?;
    if fs::rename(&temporary, path).is_err() {
        let _ = fs::remove_file(path);
        fs::rename(&temporary, path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screenshot::encode::encode_webp;

    fn meeting() -> Meeting {
        Meeting {
            id: "0190f3a1-aaaa-bbbb-cccc-ddddeeeeffff".into(),
            title: "Design Review - Q4".into(),
            status: "completed".into(),
            created_at: 1_763_097_600_000,
            updated_at: 1_763_097_635_000,
            duration_ms: 35_000,
            audio_file_path: None,
            system_audio_file_path: None,
            system_audio_started_at_ms: 0,
            diarization_enabled: false,
            screenshot_interval_sec: 10,
            asr_model_id: "parakeet-tdt-0.6b-v3".into(),
            asr_language: "en".into(),
            slm_model_id: "qwen3.5-4b".into(),
            manual_notes_raw_md: String::new(),
            folder_id: None,
            is_starred: false,
        }
    }

    fn note() -> NoteBlock {
        NoteBlock {
            id: "note-1".into(),
            meeting_id: meeting().id,
            line_index: 0,
            block_type: "paragraph".into(),
            content_md: "Ship the offline build.".into(),
            recording_offset_ms: Some(12_000),
            linked_screenshot_id: None,
        }
    }

    fn segment() -> TranscriptSegment {
        TranscriptSegment {
            id: "seg-1".into(),
            meeting_id: meeting().id,
            seq_no: 0,
            start_ms: 0,
            end_ms: 8_000,
            speaker_id: Some("speaker-1".into()),
            speaker_label: "Alice".into(),
            audio_channel: "microphone".into(),
            text: "We agreed to ship the offline build on October 15th.".into(),
            is_confirmed: true,
        }
    }

    fn synthesis() -> SynthesisItem {
        SynthesisItem {
            id: "item-1".into(),
            meeting_id: meeting().id,
            item_type: "action_item".into(),
            sort_order: 0,
            content: "Send the revised deck.".into(),
            rationale: None,
            owner: Some("Alice".into()),
            deadline: Some("Not specified".into()),
            is_completed: false,
            is_user_edited: false,
            evidence_refs_json: serde_json::to_string(&["T-00:08"]).unwrap(),
        }
    }

    fn screenshot(id: &str, start_ms: i64, path: &Path) -> Screenshot {
        Screenshot {
            id: id.into(),
            meeting_id: meeting().id,
            start_ms,
            end_ms: start_ms + 10_000,
            file_path: path.to_string_lossy().into_owned(),
            width: 320,
            height: 180,
            dhash: format!("{start_ms:016x}"),
            capture_trigger: "interval".into(),
            ocr_extracted_text: None,
        }
    }

    fn write_frame(dir: &Path, name: &str, seed: u8) -> PathBuf {
        let width = 320u32;
        let height = 180u32;
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&[
                    ((x + seed as u32) % 256) as u8,
                    (y % 256) as u8,
                    seed,
                    255,
                ]);
            }
        }
        let bytes = encode_webp(&rgba, width, height, 80.0).unwrap();
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn exports_frontmatter_body_and_relative_webp_images() {
        let vault = tempfile::tempdir().unwrap();
        let source_dir = tempfile::tempdir().unwrap();
        let brand = Brand::embedded().unwrap();
        let meeting = meeting();
        let notes = vec![note()];
        let transcript = vec![segment()];
        let synthesis_items = vec![synthesis()];
        let frames = vec![
            screenshot("shot-1", 0, &write_frame(source_dir.path(), "a.webp", 1)),
            screenshot(
                "shot-2",
                10_000,
                &write_frame(source_dir.path(), "b.webp", 90),
            ),
            screenshot(
                "shot-3",
                20_000,
                &write_frame(source_dir.path(), "c.webp", 180),
            ),
            screenshot(
                "shot-4",
                30_000,
                &write_frame(source_dir.path(), "d.webp", 250),
            ),
        ];

        let outcome = export_meeting(ExportMeeting {
            brand: &brand,
            meeting: &meeting,
            notes: &notes,
            transcript: &transcript,
            screenshots: &frames,
            synthesis: &synthesis_items,
            vault_root: vault.path(),
            exported_at_ms: 1_763_097_700_000,
            include_audio: false,
        })
        .unwrap();

        assert_eq!(outcome.copied_images, 4);
        assert!(outcome.missing_images.is_empty());
        assert_eq!(
            Path::new(&outcome.markdown_path),
            Path::new(&outcome.folder).join("index.md")
        );
        let markdown = fs::read_to_string(&outcome.markdown_path).unwrap();
        assert!(markdown.starts_with("---\n"));
        assert!(markdown.contains("title: \"Design Review - Q4\""));
        assert!(markdown.contains(&format!("app: \"{}\"", brand.manifest().product_name)));
        assert!(markdown.contains("participants:\n  - \"Alice\""));
        assert!(
            markdown.contains("| Send the revised deck. | Alice | Not specified | `[T-00:08]` |")
        );
        assert!(markdown.contains("## Transcript"));
        assert!(markdown.contains("**[00:00-00:08] Alice**"));
        assert!(markdown.contains("## Screenshots"));
        assert_eq!(markdown.matches("](shots/").count(), 4);
        assert_eq!(
            Path::new(&outcome.html_path),
            Path::new(&outcome.folder).join("index.html")
        );
        let html = fs::read_to_string(&outcome.html_path).unwrap();
        assert!(html.contains("<table>"));
        assert!(html.contains("<img src=\"shots/"));
        assert!(html.contains("Exported locally by"));
        assert!(!markdown.contains(&format!(
            "{} {}",
            brand.manifest().company_name,
            env!("CARGO_PKG_VERSION")
        )));
        for line in markdown.lines().filter(|line| line.starts_with("![")) {
            let link = line.split("](").nth(1).unwrap().trim_end_matches(')');
            let path = Path::new(&outcome.folder).join(link);
            assert!(path.is_file(), "missing {}", path.display());
            let bytes = fs::read(&path).unwrap();
            assert_eq!(&bytes[8..12], b"WEBP");
        }
    }

    #[test]
    fn missing_images_are_reported_without_aborting_the_export() {
        let vault = tempfile::tempdir().unwrap();
        let source_dir = tempfile::tempdir().unwrap();
        let brand = Brand::embedded().unwrap();
        let meeting = meeting();
        let frames = vec![
            screenshot("shot-1", 0, &write_frame(source_dir.path(), "a.webp", 1)),
            screenshot("shot-2", 10_000, Path::new("/does/not/exist.webp")),
        ];
        let outcome = export_meeting(ExportMeeting {
            brand: &brand,
            meeting: &meeting,
            notes: &[],
            transcript: &[],
            screenshots: &frames,
            synthesis: &[],
            vault_root: vault.path(),
            exported_at_ms: 0,
            include_audio: false,
        })
        .unwrap();
        assert_eq!(outcome.copied_images, 1);
        assert_eq!(outcome.missing_images.len(), 1);
        let markdown = fs::read_to_string(&outcome.markdown_path).unwrap();
        assert!(markdown.contains("_Screenshot file missing: /does/not/exist.webp_"));
    }

    #[test]
    fn non_webp_sources_are_transcoded() {
        let vault = tempfile::tempdir().unwrap();
        let source_dir = tempfile::tempdir().unwrap();
        let brand = Brand::embedded().unwrap();
        let meeting = meeting();
        let png = source_dir.path().join("frame.png");
        image::RgbaImage::from_pixel(64, 48, image::Rgba([1, 2, 3, 255]))
            .save(&png)
            .unwrap();
        let frames = vec![screenshot("shot-1", 0, &png)];
        let outcome = export_meeting(ExportMeeting {
            brand: &brand,
            meeting: &meeting,
            notes: &[],
            transcript: &[],
            screenshots: &frames,
            synthesis: &[],
            vault_root: vault.path(),
            exported_at_ms: 0,
            include_audio: false,
        })
        .unwrap();
        assert_eq!(outcome.copied_images, 1);
        let markdown = fs::read_to_string(&outcome.markdown_path).unwrap();
        assert!(markdown.contains("](shots/frame.webp)"));
        let bytes = fs::read(Path::new(&outcome.folder).join("shots/frame.webp")).unwrap();
        assert_eq!(&bytes[8..12], b"WEBP");
    }

    #[test]
    fn folder_names_are_stable_and_sanitized() {
        let meeting = meeting();
        let folder = meeting_folder(Path::new("/vault"), &meeting);
        assert_eq!(
            folder,
            Path::new(
                "/vault/meetings/2025-11-14-design-review-q4-0190f3a1aaaabbbbccccddddeeeeffff"
            )
        );
    }

    #[test]
    fn html_export_escapes_embedded_markup() {
        let html = render_html_document(
            "UseMemo",
            "Unsafe <title>",
            "---\ntitle: test\n---\n\n# Hello\n\n<script>alert(1)</script>\n",
        );
        assert!(html.contains("Unsafe &lt;title&gt;"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!html.contains("<script>alert(1)</script>"));
    }

    #[test]
    fn html_export_preserves_plain_transcripts_fenced_notes_and_blocks_remote_images() {
        let vault = tempfile::tempdir().unwrap();
        let source_dir = tempfile::tempdir().unwrap();
        let brand = Brand::embedded().unwrap();
        let meeting = meeting();
        let mut fenced = note();
        fenced.content_md = "```rust\nfn render() {}\n```".into();
        let mut transcript_segment = segment();
        transcript_segment.text = "[API]: /v1".into();
        let mut remote_image = note();
        remote_image.id = "note-2".into();
        remote_image.line_index = 1;
        remote_image.content_md = "![tracking pixel](https://example.com/pixel.png)".into();
        let frames = vec![screenshot(
            "shot-1",
            0,
            &write_frame(source_dir.path(), "a.webp", 1),
        )];

        let outcome = export_meeting(ExportMeeting {
            brand: &brand,
            meeting: &meeting,
            notes: &[fenced, remote_image],
            transcript: &[transcript_segment],
            screenshots: &frames,
            synthesis: &[],
            vault_root: vault.path(),
            exported_at_ms: 0,
            include_audio: false,
        })
        .unwrap();
        let html = fs::read_to_string(&outcome.html_path).unwrap();
        assert!(html.contains("[API]: /v1"));
        assert!(html.contains("<h2>Screenshots</h2>"));
        assert!(html.contains("<img src=\"shots/"));
        assert!(html.contains("external image omitted"));
        assert!(!html.contains("<img src=\"https://example.com/pixel.png"));
    }

    #[test]
    fn indented_transcript_code_keeps_literal_backslashes() {
        let escaped = escape_markdown_plain_text("Excerpt:\n\n    C:\\tmp\\release");
        assert!(escaped.contains("    C:\\tmp\\release"));
        assert!(!escaped.contains("    C:\\\\tmp"));
        let ideographic = escape_markdown_plain_text("first\n\u{3000}\n    still prose");
        assert!(ideographic.contains("\u{3000}"));
        assert!(ideographic.contains("    still prose"));
    }

    #[test]
    fn relative_image_paths_may_contain_colons() {
        assert!(!is_remote_image_url("./assets/slide:02.png"));
        assert!(is_remote_image_url("https:\\\\example.com/pixel.png"));
    }

    #[test]
    fn atomic_writes_keep_markdown_and_html_contents_distinct() {
        let directory = tempfile::tempdir().unwrap();
        let markdown = directory.path().join("index.md");
        let html = directory.path().join("index.html");
        write_atomic(&markdown, b"markdown").unwrap();
        write_atomic(&html, b"html").unwrap();
        assert_eq!(fs::read(&markdown).unwrap(), b"markdown");
        assert_eq!(fs::read(&html).unwrap(), b"html");
    }

    #[test]
    fn durations_are_human_readable() {
        assert_eq!(format_duration(0), "00:00");
        assert_eq!(format_duration(35_000), "00:35");
        assert_eq!(format_duration(3_723_000), "01:02:03");
        assert_eq!(format_duration(-5), "00:00");
    }

    #[test]
    fn yaml_strings_are_escaped() {
        assert_eq!(
            yaml_string("a \"quote\"\nline"),
            "\"a \\\"quote\\\"\\nline\""
        );
    }

    #[test]
    fn markdown_table_cells_escape_pipes() {
        assert_eq!(table_cell("a | b\nc"), "a \\| b c");
    }
    #[test]
    fn export_can_copy_meeting_audio() {
        let source_dir = tempfile::tempdir().unwrap();
        let export_root = tempfile::tempdir().unwrap();
        let brand = Brand::embedded().unwrap();
        let mut meeting = meeting();
        let mic = source_dir.path().join("mic.wav");
        let system = source_dir.path().join("system.wav");
        fs::write(&mic, b"mic").unwrap();
        fs::write(&system, b"system").unwrap();
        meeting.audio_file_path = Some(mic.to_string_lossy().into_owned());
        meeting.system_audio_file_path = Some(system.to_string_lossy().into_owned());

        let outcome = export_meeting(ExportMeeting {
            brand: &brand,
            meeting: &meeting,
            notes: &[],
            transcript: &[],
            screenshots: &[],
            synthesis: &[],
            vault_root: export_root.path(),
            exported_at_ms: 0,
            include_audio: true,
        })
        .unwrap();

        assert_eq!(outcome.copied_audio_files, 2);
        assert!(Path::new(&outcome.folder)
            .join("audio/microphone.wav")
            .is_file());
        assert!(Path::new(&outcome.folder)
            .join("audio/system.wav")
            .is_file());

        meeting.audio_file_path = None;
        meeting.system_audio_file_path = None;
        let resaved = export_meeting(ExportMeeting {
            brand: &brand,
            meeting: &meeting,
            notes: &[],
            transcript: &[],
            screenshots: &[],
            synthesis: &[],
            vault_root: export_root.path(),
            exported_at_ms: 1,
            include_audio: true,
        })
        .unwrap();
        assert_eq!(resaved.copied_audio_files, 0);
        assert!(!Path::new(&resaved.folder)
            .join("audio/microphone.wav")
            .exists());
        assert!(!Path::new(&resaved.folder).join("audio/system.wav").exists());
    }

    #[test]
    fn batch_export_index_links_exported_meetings() {
        let root = tempfile::tempdir().unwrap();
        let folder = root
            .path()
            .join("meetings/2026-12-02-design-review-abcdef12");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("index.md"), "# meeting").unwrap();
        let path = write_batch_export_index(
            root.path(),
            &[BatchExportIndexEntry {
                title: "Design [review]".into(),
                created_at: 1_796_164_500_000,
                duration_ms: 65_000,
                folder,
            }],
            1_796_164_560_000,
        )
        .unwrap();
        let markdown = std::fs::read_to_string(path).unwrap();
        assert!(markdown.contains("meeting_count: 1"));
        assert!(markdown
            .contains(r"[Design \[review\]](meetings/2026-12-02-design-review-abcdef12/index.md)"));
        assert!(markdown.contains("01:05"));
    }
}
