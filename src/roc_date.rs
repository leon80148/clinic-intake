use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use once_cell::sync::Lazy;
use regex::Regex;

use crate::types::IntakeIdentifyMethod;

static SEPARATED_DATE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^(\d{2,4})[-/.年\s]+(\d{1,2})[-/.月\s]+(\d{1,2})日?$").unwrap());
static FOUR_DIGITS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\d{4}$").unwrap());

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaipeiDateParts {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub iso_date: String,
    pub roc_date: String,
    pub naive_date: NaiveDate,
}

pub fn get_taipei_date_parts(now: DateTime<Utc>) -> TaipeiDateParts {
    let offset = FixedOffset::east_opt(8 * 3600).expect("UTC+8 valid");
    let local = now.with_timezone(&offset).date_naive();
    let year = local.year();
    let month = local.month();
    let day = local.day();
    let roc_year = year - 1911;
    TaipeiDateParts {
        year,
        month,
        day,
        iso_date: format!("{year:04}-{month:02}-{day:02}"),
        roc_date: format!("{roc_year:03}{month:02}{day:02}"),
        naive_date: local,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedBirthDate {
    pub roc_date: String,
    pub iso_date: String,
    pub age_years: i32,
}

fn to_half_width_digits(input: &str) -> String {
    input
        .chars()
        .map(|c| {
            if ('０'..='９').contains(&c) {
                char::from_u32(c as u32 - 0xFEE0).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

pub fn parse_flexible_birth_date(
    raw_input: &str,
    now: DateTime<Utc>,
) -> Result<NormalizedBirthDate, String> {
    let trimmed = to_half_width_digits(raw_input.trim());
    if trimmed.is_empty() {
        return Err("請輸入出生年月日".into());
    }

    let (year, month, day) = if let Some(caps) = SEPARATED_DATE_RE.captures(&trimmed) {
        let raw_year: i32 = caps[1].parse().map_err(|_| "出生年份格式不正確")?;
        let m: u32 = caps[2].parse().map_err(|_| "出生月份格式不正確")?;
        let d: u32 = caps[3].parse().map_err(|_| "出生日期格式不正確")?;
        let y = if raw_year >= 1900 {
            raw_year
        } else {
            raw_year + 1911
        };
        (y, m, d)
    } else {
        let digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
        match digits.len() {
            8 => (
                digits[0..4].parse().map_err(|_| "格式錯誤")?,
                digits[4..6].parse().map_err(|_| "格式錯誤")?,
                digits[6..8].parse().map_err(|_| "格式錯誤")?,
            ),
            7 => (
                digits[0..3].parse::<i32>().map_err(|_| "格式錯誤")? + 1911,
                digits[3..5].parse().map_err(|_| "格式錯誤")?,
                digits[5..7].parse().map_err(|_| "格式錯誤")?,
            ),
            6 => (
                digits[0..2].parse::<i32>().map_err(|_| "格式錯誤")? + 1911,
                digits[2..4].parse().map_err(|_| "格式錯誤")?,
                digits[4..6].parse().map_err(|_| "格式錯誤")?,
            ),
            _ => {
                return Err(
                    "出生日期格式不正確，請輸入如 520315（民國）或 1963/03/15（西元）".into(),
                );
            }
        }
    };

    let tw = get_taipei_date_parts(now);
    if year < 1912 || year > tw.year {
        return Err("請確認出生年月日是否正確".into());
    }
    let Some(_date) = NaiveDate::from_ymd_opt(year, month, day) else {
        return Err("請確認出生年月日是否正確".into());
    };

    let mut age_years = tw.year - year;
    if tw.month < month || (tw.month == month && tw.day < day) {
        age_years -= 1;
    }
    if !(0..=125).contains(&age_years) {
        return Err("出生日期超出合理範圍，請重新確認".into());
    }

    let roc_year = year - 1911;
    Ok(NormalizedBirthDate {
        roc_date: format!("{roc_year:03}{month:02}{day:02}"),
        iso_date: format!("{year:04}-{month:02}-{day:02}"),
        age_years,
    })
}

pub fn normalize_identifier_input(raw: &str) -> Option<(IntakeIdentifyMethod, String)> {
    let cleaned: String = to_half_width_digits(raw.trim())
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();

    if cleaned.is_empty() {
        return None;
    }

    if FOUR_DIGITS_RE.is_match(&cleaned) {
        return Some((IntakeIdentifyMethod::IdLast4, cleaned));
    }

    let all_digits = cleaned.chars().all(|c| c.is_ascii_digit());
    let char_count = cleaned.chars().count();
    if all_digits || !(2..=20).contains(&char_count) {
        return None;
    }

    Some((IntakeIdentifyMethod::Name, cleaned))
}

pub fn roc_date_to_age(roc_date: &str, now: DateTime<Utc>) -> Option<i32> {
    let trimmed = roc_date.trim();
    if !(6..=7).contains(&trimmed.len()) || !trimmed.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let padded = format!("{trimmed:0>7}");
    let year: i32 = padded[0..3].parse::<i32>().ok()? + 1911;
    let month: u32 = padded[3..5].parse().ok()?;
    let day: u32 = padded[5..7].parse().ok()?;
    NaiveDate::from_ymd_opt(year, month, day)?;
    let tw = get_taipei_date_parts(now);
    let mut age = tw.year - year;
    if tw.month < month || (tw.month == month && tw.day < day) {
        age -= 1;
    }
    (0..=125).contains(&age).then_some(age)
}

pub fn roc_date_days_ago(roc_date: &str, now: DateTime<Utc>) -> Option<i64> {
    let trimmed = roc_date.trim();
    if !(6..=7).contains(&trimmed.len()) || !trimmed.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let padded = format!("{trimmed:0>7}");
    let year: i32 = padded[0..3].parse::<i32>().ok()? + 1911;
    let month: u32 = padded[3..5].parse().ok()?;
    let day: u32 = padded[5..7].parse().ok()?;
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    let tw = get_taipei_date_parts(now);
    Some((tw.naive_date - date).num_days().max(0))
}

pub fn naive_date_to_roc(date: NaiveDate) -> String {
    let roc_year = date.year() - 1911;
    format!("{roc_year:03}{:02}{:02}", date.month(), date.day())
}

pub fn parse_taipei_date_hhmmss(date: NaiveDate, hhmmss: &str) -> Option<DateTime<Utc>> {
    let trimmed = hhmmss.trim();
    if trimmed.len() != 6 || !trimmed.chars().all(|c| c.is_ascii_digit()) || trimmed == "000000" {
        return None;
    }
    let h: u32 = trimmed[0..2].parse().ok()?;
    let m: u32 = trimmed[2..4].parse().ok()?;
    let s: u32 = trimmed[4..6].parse().ok()?;
    let time = NaiveTime::from_hms_opt(h, m, s)?;
    let naive = NaiveDateTime::new(date, time);
    let offset = FixedOffset::east_opt(8 * 3600)?;
    offset
        .from_local_datetime(&naive)
        .single()
        .map(|dt| dt.with_timezone(&Utc))
}
