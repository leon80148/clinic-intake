use chrono::{DateTime, Duration, Utc};
use tracing::{info, warn};

use crate::config::FeedbackConfig;
use crate::db::FeedbackDataStore;
use crate::feedback::line_gateway::{LineGatewayClient, LineSendOutcome};
use crate::feedback::sms::SmsSender;
use crate::feedback::{build_feedback_url, build_invitation_message};
use crate::security::{generate_session_token, sha256_hex};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeedbackTickStats {
    pub scheduled: u64,
    pub sent_line: u64,
    pub sent_sms: u64,
    pub skipped: u64,
    pub failed: u64,
    pub expired: u64,
    pub purged_phones: u64,
}

pub async fn run_feedback_tick(
    cfg: &FeedbackConfig,
    store: &dyn FeedbackDataStore,
    line_client: &dyn LineGatewayClient,
    sms_sender: &dyn SmsSender,
    now: DateTime<Utc>,
) -> Result<FeedbackTickStats, String> {
    let mut stats = FeedbackTickStats::default();
    if !cfg.enabled {
        return Ok(stats);
    }

    stats.scheduled = store
        .schedule_finished_visits(
            cfg.delay_minutes,
            cfg.send_window_start,
            cfg.send_window_end,
            now,
        )
        .await?;

    for _ in 0..20 {
        let Some(job) = store.claim_due_feedback_job(now).await? else {
            break;
        };

        if let Some(reason) = store
            .is_opted_out_or_in_cooldown(
                job.phone_hash.as_deref(),
                job.kcstmr_hash.as_deref(),
                cfg.min_days_between,
                now,
            )
            .await?
        {
            let _ = store
                .mark_feedback_terminal(job.id, job.lease_id, reason, None, now)
                .await;
            stats.skipped += 1;
            continue;
        }

        let raw_token = generate_session_token();
        let token_hash = sha256_hex(&raw_token);
        let token_expires_at = now + Duration::days(7);

        let mut sent_channel: Option<&'static str> = None;
        let mut last_error: Option<String> = None;

        if let Some(ref kcstmr) = job.kcstmr {
            if line_client.is_configured() {
                let line_url = build_feedback_url(&cfg.public_base_url, &raw_token, true);
                let msg = build_invitation_message(&cfg.clinic_name, &line_url);
                match line_client
                    .send_text(kcstmr, &msg, &job.id.to_string())
                    .await
                {
                    LineSendOutcome::Sent => {
                        sent_channel = Some("line");
                    }
                    LineSendOutcome::NotBound => {
                        last_error = Some("LINE not bound".into());
                    }
                    LineSendOutcome::Failed(err) => {
                        warn!("LINE feedback send failed for job {}: {err}", job.id);
                        last_error = Some(err);
                    }
                }
            }
        }

        if sent_channel.is_none() {
            if let Some(ref phone) = job.phone {
                if sms_sender.is_configured() {
                    let sms_url = build_feedback_url(&cfg.public_base_url, &raw_token, false);
                    let msg = build_invitation_message(&cfg.clinic_name, &sms_url);
                    match sms_sender.send_sms(phone, &msg).await {
                        Ok(_) => {
                            sent_channel = Some("sms");
                        }
                        Err(err) => {
                            warn!("SMS feedback send failed for job {}: {err}", job.id);
                            last_error = Some(err);
                        }
                    }
                } else if last_error.is_none() {
                    last_error = Some("No messaging channel available".into());
                }
            } else if last_error.is_none() {
                last_error = Some("No phone and LINE unavailable".into());
            }
        }

        if let Some(ch) = sent_channel {
            let ok = store
                .mark_feedback_sent(job.id, job.lease_id, ch, &token_hash, token_expires_at, now)
                .await?;
            if ok {
                if ch == "line" {
                    stats.sent_line += 1;
                } else {
                    stats.sent_sms += 1;
                }
            }
        } else {
            let _ = store
                .mark_feedback_terminal(job.id, job.lease_id, "failed", last_error.as_deref(), now)
                .await;
            stats.failed += 1;
        }
    }

    let (expired, purged) = store.expire_and_purge_feedback(now).await?;
    stats.expired = expired;
    stats.purged_phones = purged;

    if stats.sent_line > 0 || stats.sent_sms > 0 || stats.failed > 0 {
        info!(
            "feedback tick: scheduled={}, line={}, sms={}, skipped={}, failed={}",
            stats.scheduled, stats.sent_line, stats.sent_sms, stats.skipped, stats.failed
        );
    }

    Ok(stats)
}
