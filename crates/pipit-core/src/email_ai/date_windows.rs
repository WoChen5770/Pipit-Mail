use super::config::parse_calendar_date;
use crate::i18n;
use crate::{CoreError, Result};
use chrono::{DateTime, Days, Local, NaiveDate, TimeDelta, TimeZone};

pub(super) type Window = (i64, i64);

pub(super) fn recent_window(now: DateTime<Local>, days: u8) -> Result<Window> {
    let date = now
        .date_naive()
        .checked_sub_days(Days::new(u64::from(days - 1)))
        .ok_or_else(invalid_window)?;
    Ok((day_start(date)?, now.timestamp() + 1))
}

pub(super) fn custom_window(start_date: &str, end_date: &str) -> Result<Window> {
    let start = parse_calendar_date(start_date)?;
    let end = parse_calendar_date(end_date)?;
    if start > end {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "开始日期不能晚于结束日期",
                "The start date must be on or before the end date",
            )
            .into(),
        ));
    }
    Ok((
        day_start(start)?,
        day_start(end.succ_opt().ok_or_else(invalid_window)?)?,
    ))
}

fn day_start(date: NaiveDate) -> Result<i64> {
    let midnight = date.and_hms_opt(0, 0, 0).expect("valid midnight");
    // Some devices use time zones with a DST transition at midnight.
    for minutes in 0..=24 * 60 {
        let time = midnight
            .checked_add_signed(TimeDelta::minutes(minutes))
            .ok_or_else(invalid_window)?;
        if let Some(start) = Local.from_local_datetime(&time).earliest() {
            return Ok(start.timestamp());
        }
    }
    Err(invalid_window())
}

fn invalid_window() -> CoreError {
    CoreError::InvalidInput(i18n::pick("日期范围无效", "Invalid date range").into())
}
