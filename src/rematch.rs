use chrono::{DateTime, Utc};
use serde_json::json;

use crate::db::{FeedbackDataStore, IntakeDataStore, RegisteredPatientMatch, StoredIntakeSession};
use crate::roc_date::get_taipei_date_parts;
use crate::security::{hmac_hash, mask_display_name};
use crate::types::IntakeMatchMode;

struct HashedCandidate<'a> {
    patient: &'a RegisteredPatientMatch,
    birth_hash: String,
    id_last4_hash: Option<String>,
    name_hash: Option<String>,
}

fn hash_registered_candidates<'a>(
    secret: &str,
    registered: &'a [RegisteredPatientMatch],
) -> Vec<HashedCandidate<'a>> {
    registered
        .iter()
        .map(|p| {
            let clean_name: String = p
                .patient_name
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            let id_last4_hash = if p.id_last4.len() == 4 {
                Some(hmac_hash(secret, "id_last4", &p.id_last4))
            } else {
                None
            };
            let name_hash = if clean_name.chars().count() >= 2 {
                Some(hmac_hash(secret, "name", &clean_name))
            } else {
                None
            };
            HashedCandidate {
                patient: p,
                birth_hash: hmac_hash(secret, "birth", &p.birth_roc),
                id_last4_hash,
                name_hash,
            }
        })
        .collect()
}

fn find_unique_rematch<'a>(
    session: &StoredIntakeSession,
    candidates: &[HashedCandidate<'a>],
) -> Option<&'a RegisteredPatientMatch> {
    if session.kcstmr.is_some()
        || session.match_mode != IntakeMatchMode::UnmatchedFallback
        || !session.confirmed_identity
    {
        return None;
    }
    if session.id_last4_hash.is_none() && session.name_hash.is_none() {
        return None;
    }

    let mut hits: Vec<&RegisteredPatientMatch> = Vec::new();
    for c in candidates {
        if c.birth_hash != session.birth_date_hash {
            continue;
        }
        let id_ok = session.id_last4_hash.is_none() || session.id_last4_hash == c.id_last4_hash;
        let name_ok = session.name_hash.is_none() || session.name_hash == c.name_hash;
        if id_ok && name_ok {
            hits.push(c.patient);
            if hits.len() > 1 {
                // 多筆同名同生日／同後四碼時拒絕猜測，維持未配對待插卡確認
                return None;
            }
        }
    }

    if hits.len() == 1 {
        Some(hits[0])
    } else {
        None
    }
}

/// 掃描今日所有尚未配對且已確認的 `unmatched_fallback` 問卷，
/// 與最新同步進 PostgreSQL 的今日掛號／預約名單（`co05b` ∪ `co05t`）進行精準唯一 HMAC 補配對。
pub async fn run_delayed_rematch_pass(
    store: &dyn IntakeDataStore,
    hash_secret: &str,
    now: DateTime<Utc>,
    trigger: &str,
) -> Result<u64, String> {
    run_delayed_rematch_pass_with_feedback(store, None, hash_secret, now, trigger).await
}

pub async fn run_delayed_rematch_pass_with_feedback(
    store: &dyn IntakeDataStore,
    feedback_store: Option<&dyn FeedbackDataStore>,
    hash_secret: &str,
    now: DateTime<Utc>,
    trigger: &str,
) -> Result<u64, String> {
    let today = get_taipei_date_parts(now);
    let unmatched = store
        .list_today_unmatched_sessions(today.naive_date)
        .await?;
    if unmatched.is_empty() {
        return Ok(0);
    }

    let registered = store
        .list_today_registered_patients(&today.roc_date)
        .await?;
    if registered.is_empty() {
        return Ok(0);
    }

    let hashed = hash_registered_candidates(hash_secret, &registered);
    let mut claimed_count: u64 = 0;

    for session in &unmatched {
        if let Some(hit) = find_unique_rematch(session, &hashed) {
            let masked = mask_display_name(&hit.patient_name);
            let claimed = store
                .claim_unmatched_session(session.id, &hit.kcstmr, &masked)
                .await?;
            if claimed {
                claimed_count += 1;
                if let Some(fb) = feedback_store {
                    let kcstmr_hash = hmac_hash(hash_secret, "kcstmr", &hit.kcstmr);
                    let _ = fb
                        .sync_kcstmr_by_session(session.id, &hit.kcstmr, &kcstmr_hash, &masked)
                        .await;
                }
                let _ = store
                    .write_audit_log(
                        Some(session.id),
                        "delayed_rematch",
                        "system",
                        json!({ "trigger": trigger, "matchMode": "claimed" }),
                    )
                    .await;
            }
        }
    }

    Ok(claimed_count)
}

/// 針對單一尚未配對的問卷嘗試即時補配對（例如 Step 2 完成準備產摘要前）。
pub async fn try_rematch_single_session(
    store: &dyn IntakeDataStore,
    hash_secret: &str,
    session: &StoredIntakeSession,
    now: DateTime<Utc>,
    trigger: &str,
) -> Result<bool, String> {
    if session.kcstmr.is_some()
        || session.match_mode != IntakeMatchMode::UnmatchedFallback
        || !session.confirmed_identity
    {
        return Ok(false);
    }
    if session.id_last4_hash.is_none() && session.name_hash.is_none() {
        return Ok(false);
    }

    let today = get_taipei_date_parts(now);
    if session.visit_date != today.naive_date {
        return Ok(false);
    }

    let registered = store
        .list_today_registered_patients(&today.roc_date)
        .await?;
    if registered.is_empty() {
        return Ok(false);
    }

    let hashed = hash_registered_candidates(hash_secret, &registered);
    if let Some(hit) = find_unique_rematch(session, &hashed) {
        let masked = mask_display_name(&hit.patient_name);
        let claimed = store
            .claim_unmatched_session(session.id, &hit.kcstmr, &masked)
            .await?;
        if claimed {
            let _ = store
                .write_audit_log(
                    Some(session.id),
                    "delayed_rematch",
                    "system",
                    json!({ "trigger": trigger, "matchMode": "claimed" }),
                )
                .await;
            return Ok(true);
        }
    }

    Ok(false)
}
