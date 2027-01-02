use coranto_core::EnsembleStance;
use coranto_ensemble::{
    prepare_bounded_ensemble_diff, validate_raw_finding, EnsembleProviderError,
    EnsembleReviewRequest, RawEnsembleFinding, MAX_DIFF_PROMPT_BYTES,
};
use serde::Deserialize;

pub fn build_review_prompt(request: &EnsembleReviewRequest) -> String {
    build_review_prompt_with_mcp(request, false)
}

pub fn build_review_prompt_with_mcp(request: &EnsembleReviewRequest, mcp_enabled: bool) -> String {
    let bounded = prepare_bounded_ensemble_diff(&request.diff_text, MAX_DIFF_PROMPT_BYTES);
    let disclosure_block = bounded
        .prompt_disclosure()
        .map(|d| format!("{d}\n\n"))
        .unwrap_or_default();
    let mcp_note = if mcp_enabled {
        "Prefer calling the Coranto MCP tool `emit_ensemble_finding` for each structured finding \
         (setting `item_id`, `revision`, `provider`, `file_path`, `hunk_index`, `start_line`, `end_line`, \
         `category`, `severity`, `stance`, `title`, `rationale`, and optional evidence fields). \
         If you do not call `emit_ensemble_finding`, respond with a JSON object:\n"
    } else {
        "Respond ONLY with a JSON object of the form:\n"
    };

    format!(
        "Perform a strict read-only code review of item `{item_id}` revision `{revision}`.\n\
Do not modify files, do not run git commit/push/send-email, and do not write Signed-off-by or Tested-by.\n\
{disclosure_block}\
{mcp_note}\
{{\"findings\":[{{\"id\":\"f-1\",\"file_path\":\"path/to/file.c\",\"hunk_index\":0,\"start_line\":1,\"end_line\":1,\"category\":\"correctness\",\"severity\":\"high\",\"stance\":\"defect\",\"title\":\"short title\",\"rationale\":\"grounded explanation\",\"evidence_snippet\":null,\"evidence_symbol\":null,\"suggested_patch\":null}}]}}\n\
Allowed `stance` values: `defect`, `intentional`, `safe`, `needs_human_verification`, `style_suggestion`.\n\
If there are no findings, respond with {{\"findings\":[]}}.\n\n\
Diff:\n```diff\n{included_diff}\n```",
        item_id = request.item_id,
        revision = request.revision,
        included_diff = bounded.included_diff,
    )
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(super) enum StructuredFindingsEnvelope {
    Wrapped { findings: Vec<JsonEnsembleFinding> },
    Array(Vec<JsonEnsembleFinding>),
}

#[derive(Debug, Deserialize)]
pub(super) struct JsonEnsembleFinding {
    id: String,
    file_path: String,
    #[serde(default)]
    hunk_index: u32,
    start_line: u32,
    #[serde(default)]
    end_line: Option<u32>,
    #[serde(default = "default_category")]
    category: String,
    #[serde(default = "default_severity")]
    severity: String,
    #[serde(default = "default_stance")]
    stance: EnsembleStance,
    title: String,
    rationale: String,
    #[serde(default)]
    evidence_snippet: Option<String>,
    #[serde(default)]
    evidence_symbol: Option<String>,
    #[serde(default)]
    suggested_patch: Option<String>,
}

pub(super) fn default_category() -> String {
    "correctness".to_owned()
}

pub(super) fn default_severity() -> String {
    "medium".to_owned()
}

pub(super) fn default_stance() -> EnsembleStance {
    EnsembleStance::Defect
}

/// Parses structured JSON findings emitted by an ACP provider.
///
/// Accepts raw JSON, a Markdown code fence anywhere inside explanatory prose,
/// or a balanced JSON object/array embedded alongside prose.
pub fn parse_findings_from_response(
    provider_name: &str,
    raw_text: &str,
) -> Result<Vec<RawEnsembleFinding>, EnsembleProviderError> {
    let parsed = extract_findings_envelope(raw_text).map_err(|err| {
        EnsembleProviderError::InvalidOutput(format!(
            "provider `{provider_name}` returned non-JSON findings output: {err}"
        ))
    })?;

    let items = match parsed {
        StructuredFindingsEnvelope::Wrapped { findings } => findings,
        StructuredFindingsEnvelope::Array(findings) => findings,
    };

    let mut validated = Vec::with_capacity(items.len());
    for f in items {
        let mut raw = RawEnsembleFinding {
            id: f.id,
            provider: provider_name.to_owned(),
            file_path: f.file_path,
            hunk_index: f.hunk_index,
            start_line: f.start_line,
            end_line: f.end_line.unwrap_or(f.start_line),
            category: f.category,
            severity: f.severity,
            stance: f.stance,
            title: f.title,
            rationale: f.rationale,
            evidence_snippet: f.evidence_snippet,
            evidence_symbol: f.evidence_symbol,
            suggested_patch: f.suggested_patch,
        };
        raw.file_path = validate_raw_finding(&raw)?;
        validated.push(raw);
    }
    Ok(validated)
}

pub(super) fn extract_findings_envelope(
    raw: &str,
) -> Result<StructuredFindingsEnvelope, serde_json::Error> {
    let trimmed = raw.trim();
    // 1. Direct parse for pure JSON payloads.
    if let Ok(parsed) = serde_json::from_str::<StructuredFindingsEnvelope>(trimmed) {
        return Ok(parsed);
    }

    // 2. Scan Markdown fenced code blocks anywhere in the response (preferring last valid).
    let mut last_fenced: Option<StructuredFindingsEnvelope> = None;
    let mut search = trimmed;
    while let Some(open_idx) = search.find("```") {
        let after_open = &search[open_idx + 3..];
        let Some(nl_idx) = after_open.find('\n') else {
            break;
        };
        let lang = after_open[..nl_idx].trim();
        let body_start = &after_open[nl_idx + 1..];
        let Some(close_idx) = body_start.find("```") else {
            break;
        };
        if lang.is_empty() || lang.eq_ignore_ascii_case("json") {
            let block = body_start[..close_idx].trim();
            if let Ok(parsed) = serde_json::from_str::<StructuredFindingsEnvelope>(block) {
                last_fenced = Some(parsed);
            }
        }
        search = &body_start[close_idx + 3..];
    }
    if let Some(parsed) = last_fenced {
        return Ok(parsed);
    }

    // 3. Scan balanced JSON object/array slices embedded inside explanatory prose.
    let mut last_embedded: Option<StructuredFindingsEnvelope> = None;
    for candidate in scan_balanced_json_slices(trimmed) {
        if let Ok(parsed) = serde_json::from_str::<StructuredFindingsEnvelope>(candidate) {
            last_embedded = Some(parsed);
        }
    }
    if let Some(parsed) = last_embedded {
        return Ok(parsed);
    }

    serde_json::from_str::<StructuredFindingsEnvelope>(trimmed)
}

pub(super) fn scan_balanced_json_slices(input: &str) -> Vec<&str> {
    let mut slices = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let open = bytes[i];
        if open != b'{' && open != b'[' {
            i += 1;
            continue;
        }
        let close = if open == b'{' { b'}' } else { b']' };
        let mut depth = 0usize;
        let mut in_string = false;
        let mut escaped = false;
        let mut j = i;
        while j < bytes.len() {
            let b = bytes[j];
            if in_string {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_string = false;
                }
            } else if b == b'"' {
                in_string = true;
            } else if b == open {
                depth += 1;
            } else if b == close {
                depth -= 1;
                if depth == 0 {
                    slices.push(&input[i..=j]);
                    i = j + 1;
                    break;
                }
            }
            j += 1;
        }
        if depth != 0 {
            i += 1;
        }
    }
    slices
}
