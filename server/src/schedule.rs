//! Per-device sleep duration policy for battery-powered Deep Sleep.

use chrono::{DateTime, Duration, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SleepPolicy {
    /// Daily local wall-clock slots, e.g. `["00:05", "07:30", "12:30", "18:30"]`.
    pub schedule_hours: Vec<String>,
    /// Start hour (0..23) of quiet/night mode where wakeups are skipped unless charging.
    pub quiet_start_hour: u8,
    /// End hour (0..23) of quiet/night mode (wakeups allowed again at/after this hour).
    pub quiet_end_hour: u8,
    /// Refresh interval in seconds when USB power is connected (`charging == true`).
    pub charging_interval_secs: u64,
    /// Battery percentage threshold for entering low-power survival mode.
    pub low_battery_pct: u8,
    /// Sleep interval in seconds when battery is at or below `low_battery_pct`.
    pub low_battery_interval_secs: u64,
    pub min_sleep_secs: u64,
    pub max_sleep_secs: u64,
}

impl Default for SleepPolicy {
    fn default() -> Self {
        Self {
            schedule_hours: vec![
                "00:05".into(),
                "07:30".into(),
                "12:30".into(),
                "18:30".into(),
            ],
            quiet_start_hour: 23,
            quiet_end_hour: 7,
            charging_interval_secs: 300,
            low_battery_pct: 15,
            low_battery_interval_secs: 43_200,
            min_sleep_secs: 60,
            max_sleep_secs: 86_400,
        }
    }
}

fn is_quiet_hour(hour: u32, start: u8, end: u8) -> bool {
    let s = start as u32;
    let e = end as u32;
    if s == e {
        return false;
    }
    if s < e {
        hour >= s && hour < e
    } else {
        // Overnight window, e.g. 23:00 -> 07:00
        hour >= s || hour < e
    }
}

/// Compute how many seconds the device should sleep before its next scheduled wakeup.
pub fn compute_next_sleep_seconds(
    now_utc: DateTime<Utc>,
    tz: Tz,
    policy: &SleepPolicy,
    battery_pct: Option<u8>,
    charging: Option<bool>,
) -> u64 {
    let min_s = policy.min_sleep_secs.max(10);
    let max_s = policy.max_sleep_secs.max(min_s);

    if charging == Some(true) {
        return policy.charging_interval_secs.clamp(min_s, max_s);
    }

    if let Some(pct) = battery_pct {
        if pct <= policy.low_battery_pct {
            return policy.low_battery_interval_secs.clamp(min_s, max_s);
        }
    }

    let local_now = now_utc.with_timezone(&tz);
    let mut parsed_times: Vec<NaiveTime> = policy
        .schedule_hours
        .iter()
        .filter_map(|s| NaiveTime::parse_from_str(s.trim(), "%H:%M").ok())
        .collect();
    parsed_times.sort();
    parsed_times.dedup();

    if parsed_times.is_empty() {
        return 14_400u64.clamp(min_s, max_s);
    }

    let base_date = local_now.date_naive();
    let mut best_secs: Option<u64> = None;

    for day_offset in 0..=2i64 {
        let date = base_date + Duration::days(day_offset);
        for time in &parsed_times {
            use chrono::Timelike;
            if is_quiet_hour(time.hour(), policy.quiet_start_hour, policy.quiet_end_hour) {
                continue;
            }
            let naive_dt = date.and_time(*time);
            // Resolve DST/local ambiguities deterministically.
            let candidate_local = match tz.from_local_datetime(&naive_dt) {
                chrono::LocalResult::Single(dt) => dt,
                chrono::LocalResult::Ambiguous(dt, _) => dt,
                chrono::LocalResult::None => continue,
            };
            let diff = candidate_local.with_timezone(&Utc) - now_utc;
            if diff.num_seconds() >= min_s as i64 {
                let secs = diff.num_seconds() as u64;
                best_secs = Some(match best_secs {
                    Some(cur) => cur.min(secs),
                    None => secs,
                });
            }
        }
        if best_secs.is_some() {
            break;
        }
    }

    best_secs.unwrap_or(14_400).clamp(min_s, max_s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn utc(y: i32, m: u32, d: u32, hh: u32, mm: u32) -> DateTime<Utc> {
        NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(hh, mm, 0)
            .unwrap()
            .and_utc()
    }

    #[test]
    fn skips_quiet_midnight_slot_on_battery() {
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        let policy = SleepPolicy::default();
        // 22:00 CST == 14:00 UTC. Next slot 00:05 is in quiet hours (23..7), so picks 07:30 CST (9.5h = 34,200s).
        let now = utc(2026, 11, 22, 14, 0);
        let secs = compute_next_sleep_seconds(now, tz, &policy, Some(80), Some(false));
        assert_eq!(secs, 9 * 3600 + 30 * 60);
    }

    #[test]
    fn picks_same_day_noon_slot() {
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        let policy = SleepPolicy::default();
        // 08:00 CST == 00:00 UTC -> next slot 12:30 CST (4.5h = 16,200s).
        let now = utc(2026, 11, 22, 0, 0);
        let secs = compute_next_sleep_seconds(now, tz, &policy, Some(65), Some(false));
        assert_eq!(secs, 4 * 3600 + 30 * 60);
    }

    #[test]
    fn charging_overrides_schedule() {
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        let policy = SleepPolicy::default();
        let now = utc(2026, 11, 22, 14, 0);
        let secs = compute_next_sleep_seconds(now, tz, &policy, Some(10), Some(true));
        assert_eq!(secs, 300);
    }

    #[test]
    fn low_battery_extends_sleep() {
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        let policy = SleepPolicy::default();
        let now = utc(2026, 11, 22, 0, 0);
        let secs = compute_next_sleep_seconds(now, tz, &policy, Some(12), Some(false));
        assert_eq!(secs, 43_200);
    }
}
