use std::collections::HashSet;

use once_cell::sync::Lazy;
use regex::Regex;

use crate::types::{IntakeRedFlag, IntakeStep1Data, IntakeStep2Answer};

/// 確定性紅旗症狀規則（零 LLM，對齊 ADR-020 §2）
pub const RED_FLAG_RULE_VERSION: &str = "RF_V1";

struct RedFlagRule {
    code: &'static str,
    label: &'static str,
    chips: &'static [&'static str],
    keywords: Regex,
}

static RED_FLAG_RULES: Lazy<Vec<RedFlagRule>> = Lazy::new(|| {
    vec![
        RedFlagRule {
            code: "RF_CHEST_PAIN",
            label: "病人勾選／提及「胸悶或胸痛」",
            chips: &["胸悶痛", "胸痛", "胸悶"],
            keywords: Regex::new(r"胸痛|胸悶|心口痛|壓迫感|左胸痛|冒冷汗").unwrap(),
        },
        RedFlagRule {
            code: "RF_DYSPNEA",
            label: "病人勾選／提及「呼吸困難／喘」",
            chips: &["喘", "呼吸困難"],
            keywords: Regex::new(r"呼吸困難|喘不過氣|很喘|平躺更喘|端坐呼吸").unwrap(),
        },
        RedFlagRule {
            code: "RF_NEURO_DEFICIT",
            label: "病人提及「疑似神經學警訊（單側無力／口齒不清／臉歪）」",
            chips: &["單側無力", "口齒不清"],
            keywords: Regex::new(
                r"單側無力|手腳無力|半邊麻|口齒不清|大舌頭|嘴歪|臉歪|突然看不見|複視",
            )
            .unwrap(),
        },
        RedFlagRule {
            code: "RF_SYNCOPE_CONSCIOUSNESS",
            label: "病人提及「昏厥／意識改變／突發劇烈頭痛」",
            chips: &["昏厥", "意識模糊"],
            keywords: Regex::new(
                r"昏倒|昏厥|暈倒|意識不清|意識模糊|劇烈頭痛|雷擊樣頭痛|這輩子最痛",
            )
            .unwrap(),
        },
        RedFlagRule {
            code: "RF_BLEEDING",
            label: "病人提及「黑便／血便／吐血／咳血」",
            chips: &["黑便", "血便", "咳血", "吐血"],
            keywords: Regex::new(r"黑便|柏油便|血便|吐血|咳血|解血尿").unwrap(),
        },
        RedFlagRule {
            code: "RF_HYPOGLYCEMIA_SEVERE",
            label: "病人提及「嚴重低血糖相關症狀」",
            chips: &[],
            keywords: Regex::new(r"低血糖.*(昏|抖|冷汗|意識)|血糖低於\s*[56]\d").unwrap(),
        },
    ]
});

fn short_excerpt(text: &str, matched_start: usize, matched_end: usize) -> String {
    let before = text[..matched_start]
        .chars()
        .rev()
        .take(8)
        .collect::<Vec<_>>();
    let start_bytes: usize = before.iter().map(|c| c.len_utf8()).sum();
    let slice_start = matched_start.saturating_sub(start_bytes);

    let after_bytes: usize = text[matched_end..]
        .chars()
        .take(12)
        .map(|c| c.len_utf8())
        .sum();
    let slice_end = (matched_end + after_bytes).min(text.len());

    let core = text[slice_start..slice_end].trim();
    format!(
        "{}{}{}",
        if slice_start > 0 { "…" } else { "" },
        core,
        if slice_end < text.len() { "…" } else { "" }
    )
}

pub fn evaluate_red_flags(
    step1: Option<&IntakeStep1Data>,
    step2_answers: &[IntakeStep2Answer],
) -> Vec<IntakeRedFlag> {
    let Some(s1) = step1 else {
        return Vec::new();
    };

    let mut found = Vec::new();
    let mut seen = HashSet::new();

    let mut add = |flag: IntakeRedFlag| {
        if seen.insert(flag.code.clone()) {
            found.push(flag);
        }
    };

    // 1. Step 1 chips
    for rule in RED_FLAG_RULES.iter() {
        if let Some(chip) = s1
            .symptoms
            .iter()
            .find(|sym| rule.chips.iter().any(|c| c == sym))
        {
            add(IntakeRedFlag {
                code: rule.code.into(),
                label: rule.label.into(),
                source: "step1_chip".into(),
                matched_excerpt: chip.clone(),
                rule_version: RED_FLAG_RULE_VERSION.into(),
            });
        }
    }

    // 2. Step 1 free-text fields
    let texts = [
        s1.chief_complaint_note.as_deref().unwrap_or(""),
        s1.top_question_for_doctor.as_deref().unwrap_or(""),
        s1.medication_status
            .side_effect_note
            .as_deref()
            .unwrap_or(""),
    ];
    for text in texts.into_iter().filter(|t| !t.trim().is_empty()) {
        for rule in RED_FLAG_RULES.iter() {
            if let Some(m) = rule.keywords.find(text) {
                add(IntakeRedFlag {
                    code: rule.code.into(),
                    label: rule.label.into(),
                    source: "step1_text".into(),
                    matched_excerpt: short_excerpt(text, m.start(), m.end()),
                    rule_version: RED_FLAG_RULE_VERSION.into(),
                });
            }
        }
    }

    // 3. Deterministic home vital thresholds
    let hm = &s1.home_measurements;
    if let Some(temp) = hm.temperature_c {
        if temp >= 39.0 {
            add(IntakeRedFlag {
                code: "RF_HIGH_FEVER".into(),
                label: "病人自填居家體溫 ≥ 39.0°C".into(),
                source: "step1_text".into(),
                matched_excerpt: format!("體溫 {temp}°C"),
                rule_version: RED_FLAG_RULE_VERSION.into(),
            });
        }
    }
    if hm.systolic_bp.is_some_and(|s| s >= 180.0) || hm.diastolic_bp.is_some_and(|d| d >= 120.0) {
        let sys = hm
            .systolic_bp
            .map(|v| format!("{v:.0}"))
            .unwrap_or_else(|| "?".into());
        let dia = hm
            .diastolic_bp
            .map(|v| format!("{v:.0}"))
            .unwrap_or_else(|| "?".into());
        add(IntakeRedFlag {
            code: "RF_SEVERE_HYPERTENSION".into(),
            label: "病人自填居家血壓顯著偏高（≥ 180/120 mmHg）".into(),
            source: "step1_text".into(),
            matched_excerpt: format!("血壓 {sys}/{dia} mmHg"),
            rule_version: RED_FLAG_RULE_VERSION.into(),
        });
    }
    if let Some(glu) = hm.blood_glucose {
        if glu > 0.0 && glu < 70.0 {
            add(IntakeRedFlag {
                code: "RF_LOW_GLUCOSE".into(),
                label: "病人自填居家血糖偏低（< 70 mg/dL）".into(),
                source: "step1_text".into(),
                matched_excerpt: format!("血糖 {glu:.0} mg/dL"),
                rule_version: RED_FLAG_RULE_VERSION.into(),
            });
        }
    }

    // 4. Step 2 answers
    for ans in step2_answers {
        let mut combined = ans.selected_options.join(" ");
        if let Some(ft) = ans.free_text.as_deref() {
            if !ft.trim().is_empty() {
                combined.push(' ');
                combined.push_str(ft);
            }
        }
        if combined.trim().is_empty() {
            continue;
        }
        for rule in RED_FLAG_RULES.iter() {
            if let Some(m) = rule.keywords.find(&combined) {
                add(IntakeRedFlag {
                    code: rule.code.into(),
                    label: rule.label.into(),
                    source: "step2_answer".into(),
                    matched_excerpt: short_excerpt(&combined, m.start(), m.end()),
                    rule_version: RED_FLAG_RULE_VERSION.into(),
                });
            }
        }
    }

    found
}
