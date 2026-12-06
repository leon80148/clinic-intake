use std::collections::HashSet;

use crate::types::{IntakeStep1Data, IntakeStep2Question};

/// 確定性降級追蹤題庫（零 LLM）
pub fn build_fallback_step2_questions(step1: &IntakeStep1Data) -> Vec<IntakeStep2Question> {
    let mut questions = Vec::new();
    let symptoms: HashSet<&str> = step1.symptoms.iter().map(String::as_str).collect();
    let purposes: HashSet<&str> = step1.visit_purposes.iter().map(String::as_str).collect();

    if symptoms.contains("咳嗽")
        || symptoms.contains("喉嚨痛")
        || symptoms.contains("流鼻水／鼻塞")
        || symptoms.contains("發燒")
    {
        questions.push(IntakeStep2Question {
            id: "fb_resp_severity".into(),
            prompt: "這幾天的呼吸道或發燒症狀，對睡眠或日常活動的影響程度如何？".into(),
            question_type: "single_choice".into(),
            options: vec![
                "輕微，可正常作息".into(),
                "中等，有點影響工作或睡眠".into(),
                "明顯不適，休息也覺得累".into(),
            ],
            allow_text: Some(false),
            clinical_purpose: Some("評估急性上呼吸道症狀嚴重度與功能影響".into()),
        });
        questions.push(IntakeStep2Question {
            id: "fb_resp_assoc".into(),
            prompt: "除了剛剛勾選的症狀，有沒有合併以下狀況？（可複選）".into(),
            question_type: "multi_choice".into(),
            options: vec![
                "黃綠色濃痰".into(),
                "全身痠痛畏寒".into(),
                "呼吸時覺得喘或胸悶".into(),
                "以上皆無".into(),
            ],
            allow_text: Some(false),
            clinical_purpose: Some("釐清呼吸道感染伴隨症狀與警訊".into()),
        });
    }

    if symptoms.contains("頭暈") || symptoms.contains("頭痛") {
        questions.push(IntakeStep2Question {
            id: "fb_dizzy_trigger".into(),
            prompt: "頭暈或頭痛通常在什麼時候比較明顯？".into(),
            question_type: "single_choice".into(),
            options: vec![
                "剛起床或站起來時".into(),
                "活動或疲勞後".into(),
                "整天斷斷續續都有".into(),
                "說不上來".into(),
            ],
            allow_text: Some(false),
            clinical_purpose: Some("釐清姿勢性、疲勞或持續型態".into()),
        });
    }

    if symptoms.contains("腹痛") || symptoms.contains("腹瀉／噁心") {
        questions.push(IntakeStep2Question {
            id: "fb_gi_pattern".into(),
            prompt: "腸胃不適跟進食或排便有關嗎？（可複選）".into(),
            question_type: "multi_choice".into(),
            options: vec![
                "飯後較不舒服".into(),
                "空腹或半夜較痛".into(),
                "有拉肚子或軟便".into(),
                "有黑便或血便".into(),
                "都不太確定".into(),
            ],
            allow_text: Some(false),
            clinical_purpose: Some("釐清腸胃症狀與飲食排便關聯及出血警訊".into()),
        });
    }

    if step1.medication_status.adherence == "occasional_miss"
        || step1.medication_status.adherence == "stopped_or_reduced"
    {
        questions.push(IntakeStep2Question {
            id: "fb_med_barrier".into(),
            prompt: "有時沒吃或少吃藥，通常是什麼原因？".into(),
            question_type: "multi_choice".into(),
            options: vec![
                "忘了或作息改變".into(),
                "吃了不舒服".into(),
                "藥已吃完".into(),
                "覺得暫時不需要".into(),
                "其他原因".into(),
            ],
            allow_text: Some(true),
            clinical_purpose: Some("了解未按原方式服藥的情境".into()),
        });
    } else if purposes.contains("慢性病回診領藥")
        || step1.medication_status.adherence != "no_chronic_meds"
    {
        questions.push(IntakeStep2Question {
            id: "fb_chronic_home".into(),
            prompt: "這段期間服用平常的藥物後，身體整體感覺如何？".into(),
            question_type: "single_choice".into(),
            options: vec![
                "很穩定，沒有特別不舒服".into(),
                "偶爾覺得頭暈、疲倦或腸胃不適".into(),
                "最近血壓或血糖波動較大".into(),
                "不太確定".into(),
            ],
            allow_text: Some(true),
            clinical_purpose: Some("追蹤慢病居家控制感受與藥物耐受性".into()),
        });
    }

    if !symptoms.is_empty() && questions.len() < 4 {
        questions.push(IntakeStep2Question {
            id: "fb_episode_duration".into(),
            prompt: "最困擾您的不適，每次出現通常持續多久？".into(),
            question_type: "single_choice".into(),
            options: vec![
                "幾分鐘內".into(),
                "幾分鐘到一小時".into(),
                "超過一小時後會緩解".into(),
                "一直持續沒有緩解".into(),
                "說不準".into(),
            ],
            allow_text: Some(true),
            clinical_purpose: Some("區分單次發作長度與整體病程".into()),
        });
    }
    if questions.len() < 2 {
        questions.push(IntakeStep2Question {
            id: "fb_general_trend".into(),
            prompt: "和前幾天相比，您這次最在意的不適或狀況變化趨勢是？".into(),
            question_type: "single_choice".into(),
            options: vec![
                "越來越好".into(),
                "差不多持平".into(),
                "有變嚴重一點".into(),
                "忽好忽壞".into(),
            ],
            allow_text: Some(false),
            clinical_purpose: Some("了解症狀演變趨勢".into()),
        });
        questions.push(IntakeStep2Question {
            id: "fb_general_impact".into(),
            prompt: "最近在家裡有沒有其他想順便跟醫師確認的身體變化？".into(),
            question_type: "single_choice".into(),
            options: vec!["沒有，就剛剛填的這些".into(), "有，我想補充說明一下".into()],
            allow_text: Some(true),
            clinical_purpose: Some("補充遺漏主訴".into()),
        });
    }

    questions.truncate(4);
    questions
}
