//! JSON answers of text models.
//!
//! Small models wrap their JSON in prose or code fences, so the first balanced
//! value counts. An unusable answer gets one retry that names the problem.

use ferripost_core::{AppError, ProtectedMailClass};
use ferripost_db::DbHandle;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::providers::{LlmRequest, LlmResult, LlmUsage};
use crate::tasks::ResolvedTask;

/// The first balanced JSON object or array, whichever starts first. Brackets
/// inside string literals do not count.
pub fn extract_json_slice(text: &str) -> Option<&str> {
    let start = text.find(['{', '['])?;
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    for (index, byte) in text.bytes().enumerate().skip(start) {
        if in_string {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return text.get(start..=index);
                }
            }
            _ => {}
        }
    }
    None
}

static TRAILING_COMMA: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r",(\s*[}\]])").expect("valid regex"));

/// Parses the first JSON value of a model answer. Trailing commas, the usual
/// slip of small models, are tolerated.
pub fn parse_json_loose(text: &str) -> Result<Value, AppError> {
    let slice = extract_json_slice(text).ok_or(AppError::InvalidInput)?;
    serde_json::from_str(slice)
        .or_else(|_| serde_json::from_str(&TRAILING_COMMA.replace_all(slice, "$1")))
        .map_err(|_| AppError::InvalidInput)
}

/// Why an answer holds no complete JSON value, told to the model on the retry.
fn answer_issue(result: &LlmResult) -> Option<&'static str> {
    let truncated = result.finish_reason.as_deref() == Some("length");
    if result.text.trim().is_empty() {
        return Some(if result.reasoning_chars > 0 {
            "only reasoning, no answer"
        } else if truncated {
            "empty and cut off at the token limit"
        } else {
            "empty answer"
        });
    }
    if extract_json_slice(&result.text).is_some() {
        None
    } else if truncated {
        Some("cut off at the token limit, no complete JSON")
    } else {
        Some("no JSON")
    }
}

/// One prompt that expects JSON.
#[derive(Clone, Copy, Debug)]
pub struct JsonPrompt<'a> {
    pub system: &'a str,
    pub user: &'a str,
    pub class: ProtectedMailClass,
    pub max_tokens: u32,
}

/// Asks for JSON and lets `parse` check it. A second unusable answer is
/// [`AppError::InvalidInput`]; transport errors pass through unchanged.
pub async fn complete_json<T>(
    db: &DbHandle,
    task: &ResolvedTask,
    prompt: JsonPrompt<'_>,
    parse: impl Fn(&Value) -> Result<T, &'static str>,
    cancel: &CancellationToken,
) -> Result<(T, LlmUsage), AppError> {
    let mut total = LlmUsage::default();
    let mut issue = "";
    for attempt in 0..2 {
        let user = if attempt == 0 {
            prompt.user.to_owned()
        } else {
            format!(
                "{}\n\nYour last answer was invalid ({issue}). Reply exactly according to the schema.",
                prompt.user
            )
        };
        let mut request = LlmRequest::single(&task.model, prompt.system, &user);
        request.json = true;
        request.temperature = Some(0.1);
        request.max_tokens = Some(prompt.max_tokens);
        let result = task
            .client
            .complete(&request, task.context(prompt.class), cancel)
            .await?;
        task.log_usage(db, result.usage)?;
        total = total.combined(result.usage);
        issue = match answer_issue(&result) {
            Some(issue) => issue,
            None => match parse_json_loose(&result.text) {
                Ok(value) => match parse(&value) {
                    Ok(value) => return Ok((value, total)),
                    Err(issue) => issue,
                },
                Err(_) => "unreadable JSON",
            },
        };
    }
    Err(AppError::InvalidInput)
}
