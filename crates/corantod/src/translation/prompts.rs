use coranto_core::TranslateMode;
use coranto_mcp::{sanitize_and_wrap_72_columns, strip_forbidden_trailers};

pub(super) fn describe_target_language(code: &str) -> (&str, &str) {
    match code.trim() {
        "" | "zh-CN" | "zh" | "zh-Hans" => ("zh-CN", "Simplified Chinese (简体中文)"),
        "zh-TW" | "zh-Hant" => ("zh-TW", "Traditional Chinese (繁體中文，台灣)"),
        "zh-HK" => ("zh-HK", "Traditional Chinese (繁體中文，香港)"),
        "en" | "en-US" | "en-GB" => ("en", "English"),
        "ja" | "ja-JP" => ("ja", "Japanese (日本語)"),
        "ko" | "ko-KR" => ("ko", "Korean (한국어)"),
        "fr" => ("fr", "French"),
        "de" => ("de", "German"),
        "es" => ("es", "Spanish"),
        other => (other, other),
    }
}

pub(super) fn build_prompts(
    mode: TranslateMode,
    source_text: &str,
    target_language: &str,
    context_hint: Option<&str>,
) -> (String, String, String) {
    let hint_line = context_hint
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .map(|h| format!("\nContext: {h}"))
        .unwrap_or_default();

    match mode {
        TranslateMode::Reading => {
            let (code, lang_label) = describe_target_language(target_language);
            let system = format!(
                "You are a senior software engineer translating code reviews, GitHub pull requests, and open-source mailing list discussions into natural, idiomatic {lang_label}.\n\
                 Rules:\n\
                 - Prioritize fluent, idiomatic engineering phrasing in {lang_label} — reorder clauses naturally and avoid stiff word-for-word translationese.\n\
                 - Use authentic developer terminology (for Chinese, e.g., translate 'eviction' as '淘汰/清理' not '驱逐', 'active map' as '活跃映射表' not '活动映射', 'iterations' in tests as '次运行' not '迭代'; keep widely used terms like panic, flaky, token, CI, PR, diff, lock, race natural or untranslated where appropriate).\n\
                 - Keep code identifiers, CLI flags, API/symbol names, file paths, commit hashes, @mentions, URLs, and error codes exact and untranslated.\n\
                 - Preserve Markdown formatting, inline `code`, and `>` quote markers.\n\
                 - If the input contains numbered segment tags like [[0]]...[[/0]], preserve the exact [[N]]...[[/N]] tags around each corresponding translated segment in the same order without adding, merging, or removing tags.\n\
                 - Output ONLY the translated text with no preamble, explanations, or surrounding quotes.\n\
                 - If a segment is already natural {lang_label}, keep it as-is with minimal edits."
            );
            let user = format!("{source_text}{hint_line}");
            (system, user, code.to_owned())
        }
        TranslateMode::GithubPrComment => {
            let system = "You are a senior software engineer writing a GitHub pull request review comment in natural, concise, constructive English.\n\
                 Rules:\n\
                 - Rewrite the user's draft into idiomatic English that sounds like an experienced open-source maintainer — polite, direct, and free of awkward literal phrasing.\n\
                 - Preserve Markdown formatting, code blocks, inline `code`, file paths, symbol names, and @mentions.\n\
                 - Output ONLY the translated Markdown comment with no preamble or surrounding quotes.\n\
                 - Never include Signed-off-by: or Tested-by: trailers."
                .to_owned();
            let user = format!("{source_text}{hint_line}");
            (system, user, "en".to_owned())
        }
        TranslateMode::GithubPrSummary => {
            let system = "You are a senior software engineer writing a GitHub pull request review summary in crisp, constructive, idiomatic English.\n\
                 Rules:\n\
                 - Rewrite the user's draft into clear, natural English suitable for an upstream PR review.\n\
                 - Preserve Markdown formatting, code blocks, inline `code`, file paths, symbol names, and @mentions.\n\
                 - Output ONLY the translated summary with no preamble or surrounding quotes.\n\
                 - Never include Signed-off-by: or Tested-by: trailers."
                .to_owned();
            let user = format!("{source_text}{hint_line}");
            (system, user, "en".to_owned())
        }
        TranslateMode::MailingList72Col => {
            let system = "You are a senior open-source kernel/systems maintainer writing a plain-text mailing list code review reply in clear, polite, idiomatic English.\n\
                 Rules:\n\
                 - Rewrite the user's draft into concise, natural technical English matching Linux/open-source mailing list etiquette.\n\
                 - Wrap prose lines at 72 columns.\n\
                 - Preserve any inline `>` quote markers.\n\
                 - Output ONLY the translated plain-text reply with no preamble or surrounding quotes.\n\
                 - Never include Signed-off-by: or Tested-by: trailers."
                .to_owned();
            let user = format!("{source_text}{hint_line}");
            (system, user, "en".to_owned())
        }
    }
}

pub(super) fn postprocess_translation(mode: TranslateMode, raw: &str) -> (String, bool) {
    let trimmed = raw.trim();
    match mode {
        TranslateMode::Reading => (trimmed.to_owned(), false),
        TranslateMode::GithubPrComment | TranslateMode::GithubPrSummary => {
            let (cleaned, stripped) = strip_forbidden_trailers(trimmed);
            (cleaned.trim().to_owned(), stripped)
        }
        TranslateMode::MailingList72Col => sanitize_and_wrap_72_columns(trimmed),
    }
}
