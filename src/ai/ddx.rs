//! Background-only physician reference. Only fixed symptom choices leave the server.
use async_trait::async_trait;
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Value};
use uuid::Uuid;

use super::llm_client::LlmClient;

const PROMPT: &str = include_str!("../../prompts/intake-ddx.md");
const SYMPTOMS: &[&str] = &[
    "發燒",
    "咳嗽",
    "流鼻水／鼻塞",
    "喉嚨痛",
    "頭暈",
    "頭痛",
    "胸悶痛",
    "喘",
    "腹痛",
    "腹瀉／噁心",
    "關節／肌肉痛",
    "皮膚紅疹／癢",
    "失眠／疲倦",
];
const DURATIONS: &[&str] = &["今天剛開始", "2–3 天", "4–7 天", "1–4 週", "1 個月以上"];
static CODE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[A-Z][0-9][A-Z0-9](\.[A-Z0-9]{1,4})?$").unwrap());
const DISCLAIMER: &str = "僅依病人勾選的症狀及病程產生，請一併核對原始問卷、紅旗與臨床發現。";

pub struct DdxJob {
    pub id: Uuid,
    pub lease: Uuid,
    pub step1: Value,
}

#[async_trait]
pub trait DdxJobStore: Send + Sync {
    async fn claim_ddx(&self) -> Result<Option<DdxJob>, String>;
    async fn finish_ddx(&self, job: &DdxJob, result: Value) -> Result<(), String>;
}

fn facts(step1: &Value) -> Vec<&'static str> {
    let mut out: Vec<_> = SYMPTOMS
        .iter()
        .copied()
        .filter(|s| {
            step1["symptoms"]
                .as_array()
                .is_some_and(|a| a.contains(&json!(s)))
        })
        .collect();
    if !out.is_empty() {
        if let Some(d) = DURATIONS.iter().find(|d| step1["symptomDuration"] == **d) {
            out.push(d);
        }
    }
    out
}

fn short(value: &Value, max: usize) -> Option<String> {
    let s = value.as_str()?.trim();
    (!s.is_empty()
        && s.chars().count() <= max
        && !s.chars().any(char::is_control)
        && ![
            "確診",
            "已診斷",
            "診斷為",
            "病人患有",
            "患者患有",
            "可以排除",
            "已排除",
            "已經排除",
            "開立",
            "處方",
            "服用",
            "給予",
            "立即用藥",
            "http:",
            "https:",
        ]
        .iter()
        .any(|w| s.contains(w)))
    .then(|| s.to_string())
}

pub fn validate(raw: &Value, facts: &[&str]) -> Option<Value> {
    let mut result = json!({"status":"ready", "disclaimer":DISCLAIMER});
    let mut total = 0;
    for group in ["cantMiss", "considerations"] {
        let items = raw[group].as_array()?;
        if items.len() > 6 {
            return None;
        }
        let mut checked = Vec::new();
        for item in items {
            let label = short(&item["label"], 48)?;
            let support = item["supportingEvidence"].as_array()?;
            let against = item["againstEvidence"].as_array()?;
            for evidence in [support, against] {
                if evidence.len() > facts.len()
                    || !evidence
                        .iter()
                        .all(|v| v.as_str().is_some_and(|s| facts.contains(&s)))
                {
                    return None;
                }
            }
            if !support
                .iter()
                .any(|s| s.as_str().is_some_and(|s| SYMPTOMS.contains(&s)))
                || against.iter().any(|s| support.contains(s))
            {
                return None;
            }
            let workup = item["suggestedWorkup"].as_array()?;
            if !(1..=3).contains(&workup.len()) {
                return None;
            }
            let questions = workup
                .iter()
                .map(|q| short(q, 100).filter(|s| s.ends_with(['?', '？'])))
                .collect::<Option<Vec<_>>>()?;
            let code = item["icd10Code"]
                .as_str()
                .map(|s| s.trim().to_ascii_uppercase())
                .filter(|s| CODE.is_match(s));
            checked.push(json!({"label":label,"icd10Code":code,"supportingEvidence":support,"againstEvidence":against,"suggestedWorkup":questions}));
        }
        total += checked.len();
        result[group] = json!(checked);
    }
    if total == 0 {
        return None;
    }
    if facts.contains(&"胸悶痛") && facts.contains(&"今天剛開始") {
        let labels: Vec<_> = result["cantMiss"]
            .as_array()?
            .iter()
            .filter_map(|v| v["label"].as_str())
            .collect();
        if !labels.contains(&"急性冠心症") || facts.contains(&"喘") && !labels.contains(&"肺栓塞")
        {
            return None;
        }
    }
    Some(result)
}

/// One durable, leased job at a time; failures are saved rather than retried forever.
pub async fn run_once(
    store: &dyn DdxJobStore,
    llm: &dyn LlmClient,
    timeout_ms: u64,
) -> Result<bool, String> {
    let Some(job) = store.claim_ddx().await? else {
        return Ok(false);
    };
    let selected = facts(&job.step1);
    let result = if selected.is_empty() {
        json!({"status":"unavailable","error":"這份問卷沒有可用的結構化症狀，請檢視原始作答。"})
    } else {
        match llm.call_json(PROMPT, &selected.join("、"), timeout_ms, 0.2).await {
            Ok(out) => validate(&out.data, &selected).unwrap_or_else(|| json!({"status":"failed","error":"AI 回覆未通過鑑別參考檢核，請重試或檢視原始問卷。"})),
            Err(_) => json!({"status":"failed","error":"鑑別參考生成逾時或服務無法連線，請重試。"}),
        }
    };
    store.finish_ddx(&job, result).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::super::llm_client::LlmJsonOutput;
    use super::*;
    use std::sync::Mutex;

    struct Store {
        job: Mutex<Option<DdxJob>>,
        saved: Mutex<Vec<Value>>,
    }
    #[async_trait]
    impl DdxJobStore for Store {
        async fn claim_ddx(&self) -> Result<Option<DdxJob>, String> {
            Ok(self.job.lock().unwrap().take())
        }
        async fn finish_ddx(&self, _: &DdxJob, result: Value) -> Result<(), String> {
            self.saved.lock().unwrap().push(result);
            Ok(())
        }
    }
    struct Llm {
        fail: bool,
        calls: Mutex<usize>,
    }
    #[async_trait]
    impl LlmClient for Llm {
        fn is_configured(&self) -> bool {
            true
        }
        async fn call_json(
            &self,
            prompt: &str,
            input: &str,
            _: u64,
            _: f32,
        ) -> Result<LlmJsonOutput, String> {
            *self.calls.lock().unwrap() += 1;
            assert!(prompt.contains("icd10Code"));
            assert_eq!(input, "咳嗽、2–3 天");
            if self.fail {
                return Err("PRIVATE PROVIDER ERROR".into());
            }
            Ok(LlmJsonOutput {
                model: "synthetic".into(),
                data: json!({"cantMiss":[],"considerations":[{"label":"候選病因","icd10Code":"invalid","supportingEvidence":["咳嗽"],"againstEvidence":[],"suggestedWorkup":["有無其他症狀？"]}]}),
            })
        }
    }
    #[tokio::test]
    async fn durable_job_does_not_resend_private_text_or_repeat_finished_work() {
        for fail in [false, true] {
            let store = Store {
                job: Mutex::new(Some(DdxJob {
                    id: Uuid::new_v4(),
                    lease: Uuid::new_v4(),
                    step1: json!({"symptoms":["咳嗽","PRIVATE"],"symptomDuration":"2–3 天","chiefComplaintNote":"PRIVATE"}),
                })),
                saved: Mutex::new(vec![]),
            };
            let llm = Llm {
                fail,
                calls: Mutex::new(0),
            };
            assert!(run_once(&store, &llm, 1000).await.unwrap());
            assert!(!run_once(&store, &llm, 1000).await.unwrap());
            assert_eq!(*llm.calls.lock().unwrap(), 1);
            let results = store.saved.lock().unwrap();
            assert_eq!(results.len(), 1);
            assert_eq!(results[0]["status"], if fail { "failed" } else { "ready" });
            assert!(!results[0].to_string().contains("PRIVATE"));
            if !fail {
                assert!(results[0]["considerations"][0]["icd10Code"].is_null());
            }
        }
    }
    #[test]
    fn rejects_invented_evidence_assertions_and_missing_dangerous_causes() {
        let good = json!({"cantMiss":[{"label":"急性冠心症","icd10Code":null,"supportingEvidence":["胸悶痛"],"againstEvidence":[],"suggestedWorkup":["何時開始？"]}],"considerations":[]});
        assert!(validate(&good, &["胸悶痛", "今天剛開始"]).is_some());
        assert!(validate(&good, &["胸悶痛", "喘", "今天剛開始"]).is_none());
        for field in ["label", "supportingEvidence", "suggestedWorkup"] {
            let mut bad = good.clone();
            bad["cantMiss"][0][field] = if field == "label" {
                json!("確診急性冠心症")
            } else {
                json!(["未提供的結果"])
            };
            assert!(validate(&bad, &["胸悶痛", "今天剛開始"]).is_none());
        }
    }
    #[tokio::test]
    async fn no_symptoms_saves_unavailable_without_calling_ai() {
        let store = Store {
            job: Mutex::new(Some(DdxJob {
                id: Uuid::new_v4(),
                lease: Uuid::new_v4(),
                step1: json!({"symptoms":[],"chiefComplaintNote":"PRIVATE"}),
            })),
            saved: Mutex::new(vec![]),
        };
        let llm = Llm {
            fail: false,
            calls: Mutex::new(0),
        };
        run_once(&store, &llm, 1000).await.unwrap();
        assert_eq!(*llm.calls.lock().unwrap(), 0);
        assert_eq!(store.saved.lock().unwrap()[0]["status"], "unavailable");
    }
}
