pub mod line_gateway;
pub mod mailer;
pub mod sms;
pub mod worker;

use chrono::{DateTime, Duration, FixedOffset, NaiveDateTime, NaiveTime, TimeZone, Utc};

pub use crate::security::{mask_mobile, normalize_tw_mobile};

pub fn compute_send_after(
    visit_ended_utc: DateTime<Utc>,
    delay_minutes: i64,
    window_start: (u32, u32),
    window_end: (u32, u32),
) -> DateTime<Utc> {
    let offset = FixedOffset::east_opt(8 * 3600).expect("UTC+8 valid");
    let candidate_utc = visit_ended_utc + Duration::minutes(delay_minutes);
    let local = candidate_utc.with_timezone(&offset);
    let local_date = local.date_naive();
    let local_time = local.time();

    let win_start = NaiveTime::from_hms_opt(window_start.0, window_start.1, 0)
        .unwrap_or_else(|| NaiveTime::from_hms_opt(9, 0, 0).unwrap());
    let win_end = NaiveTime::from_hms_opt(window_end.0, window_end.1, 0)
        .unwrap_or_else(|| NaiveTime::from_hms_opt(21, 0, 0).unwrap());

    let adjusted_local = if local_time < win_start {
        NaiveDateTime::new(local_date, win_start)
    } else if local_time >= win_end {
        NaiveDateTime::new(local_date + Duration::days(1), win_start)
    } else {
        return candidate_utc;
    };

    offset
        .from_local_datetime(&adjusted_local)
        .single()
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(candidate_utc)
}

pub fn build_feedback_url(public_base_url: &str, token: &str, for_line: bool) -> String {
    let base = public_base_url.trim_end_matches('/');
    if for_line {
        format!("{base}/f/{token}?openExternalBrowser=1")
    } else {
        format!("{base}/f/{token}")
    }
}

pub fn build_invitation_message(clinic_name: &str, url: &str) -> String {
    format!(
        "【{clinic_name}】感謝您今日蒞臨看診！誠摯邀請您花 10 秒鐘為本次看診體驗評分，幫助我們持續進步：{url}"
    )
}
