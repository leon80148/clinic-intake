use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;

use crate::privacy::verify_de_identified;
use crate::types::IntakeStep2Question;

static FORBIDDEN_LAB_UNIT_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\d+(?:\.\d+)?\s*(?:%|％|mg/dL|U/L|mL/min|mmHg|g/dL|mmol/L)").unwrap()
});
static FORBIDDEN_DATE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?:\d{2,4}[年/.-])?\d{1,2}月\d{1,2}日|\d{1,4}[/.-]\d{1,2}[/.-]\d{1,2}|\d{1,2}/\d{1,2}",
    )
    .unwrap()
});
static FORBIDDEN_LAB_TERM_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i-u:\b(?:HbA1c|eGFR|LDL|HDL|GOT|GPT|AST|ALT|TSH|Cr|Creatinine)\b)").unwrap()
});
static FORBIDDEN_DIAGNOSTIC_TONE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"確診|您患有|您得了|建議服用|請立刻服藥|應開立").unwrap());

/// 第 2 頁 AI 出題隱私與安全後處理守門員（對齊 ADR-020 §4）
pub fn validate_step2_questions(
    raw: &Value,
    patient_name: Option<&str>,
) -> Result<Vec<IntakeStep2Question>, String> {
    let list = raw
        .get("questions")
        .and_then(Value::as_array)
        .ok_or_else(|| "Output missing questions array".to_string())?;

    if !(2..=4).contains(&list.len()) {
        return Err("Question count must be between 2 and 4".into());
    }

    let mut normalized = Vec::with_capacity(list.len());

    for (i, item) in list.iter().enumerate() {
        let obj = item
            .as_object()
            .ok_or_else(|| format!("Question {i} is not an object"))?;

        let prompt = obj
            .get("prompt")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if prompt.is_empty() || prompt.chars().count() > 60 {
            return Err(format!("Question {i} prompt length invalid"));
        }

        let question_type = match obj.get("type").and_then(Value::as_str) {
            Some("multi_choice") => "multi_choice".to_string(),
            _ => "single_choice".to_string(),
        };

        let options: Vec<String> = obj
            .get("options")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();

        if !(2..=6).contains(&options.len()) {
            return Err(format!("Question {i} options count invalid"));
        }

        let mut visible_text = prompt.to_string();
        for o in &options {
            visible_text.push(' ');
            visible_text.push_str(o);
        }

        if FORBIDDEN_LAB_UNIT_RE.is_match(&visible_text) {
            return Err("Question leaks numeric lab value/unit".into());
        }
        if FORBIDDEN_DATE_RE.is_match(&visible_text) {
            return Err("Question leaks concrete date".into());
        }
        if FORBIDDEN_LAB_TERM_RE.is_match(&visible_text) {
            return Err("Question leaks raw lab marker name".into());
        }
        if FORBIDDEN_DIAGNOSTIC_TONE_RE.is_match(&visible_text) {
            return Err("Question uses diagnostic or prescriptive wording".into());
        }

        let phi = verify_de_identified(&visible_text, patient_name);
        if !phi.safe {
            return Err(format!(
                "Question failed PHI guard: {}",
                phi.violations.join(", ")
            ));
        }

        let clinical_purpose = obj
            .get("clinicalPurpose")
            .and_then(Value::as_str)
            .map(|s| s.chars().take(120).collect());

        normalized.push(IntakeStep2Question {
            id: format!("q{}", i + 1),
            prompt: prompt.to_string(),
            question_type,
            options,
            allow_text: Some(
                obj.get("allowText")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            ),
            clinical_purpose,
        });
    }

    Ok(normalized)
}

/// Keep historical labels out of prompts and options displayed on the phone.
pub(super) fn check_history_labels<'a>(
    questions: &[IntakeStep2Question],
    labels: impl Iterator<Item = &'a String>,
) -> Result<(), String> {
    let visible: Vec<_> = questions
        .iter()
        .flat_map(|q| std::iter::once(&q.prompt).chain(&q.options))
        .map(|s| s.to_lowercase())
        .collect();
    for label in labels {
        let label = label.trim().to_lowercase();
        if label.chars().count() >= 2 && visible.iter().any(|s| s.contains(&label)) {
            return Err("question repeats a historical diagnosis or medication".into());
        }
    }
    Ok(())
}
