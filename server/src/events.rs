//! Solar & lunar calendar helpers, Chinese festivals, and family date calculations via `tyme4rs`.

use std::collections::BTreeSet;

use chrono::{Datelike, Duration, NaiveDate};
use serde::Serialize;
use tyme4rs::tyme::lunar::{LunarDay, LunarMonth, LunarYear};
use tyme4rs::tyme::solar::{SolarDay, SolarTerm};
use tyme4rs::tyme::Culture;

use crate::db::EventRecord;

#[derive(Debug, Clone, Serialize)]
pub struct LunarDateSummary {
    pub month_name: String,
    pub day_name: String,
    pub solar_term_today: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpcomingItem {
    pub title: String,
    pub kind: String,
    pub next_date: String,
    pub remaining_days: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CalendarEventsSummary {
    pub upcoming: Vec<UpcomingItem>,
    pub marked_dates: BTreeSet<String>,
}

pub fn lunar_for_solar(day: NaiveDate) -> LunarDateSummary {
    let sd = SolarDay::from_ymd(day.year() as isize, day.month() as usize, day.day() as usize);
    let ld = sd.get_lunar_day();
    let term_day = sd.get_term_day();
    let solar_term_today = if term_day.get_day_index() == 0 {
        Some(term_day.get_name())
    } else {
        None
    };
    LunarDateSummary {
        month_name: ld.get_lunar_month().get_name(),
        day_name: ld.get_name(),
        solar_term_today,
    }
}

fn lunar_to_solar_date(year: i32, signed_month: isize, day: usize) -> Option<NaiveDate> {
    let ly = year as isize;
    let ld = LunarDay::new(ly, signed_month, day).ok()?;
    let sd = ld.get_solar_day();
    NaiveDate::from_ymd_opt(sd.get_year() as i32, sd.get_month() as u32, sd.get_day() as u32)
}

pub fn event_occurrence(event: &EventRecord, year: i32) -> Option<NaiveDate> {
    if event.calendar_type == "solar" {
        if event.month == 2 && event.day == 29 && !is_leap_year(year) {
            return match event.missing_day.as_str() {
                "skip" => None,
                "last" => NaiveDate::from_ymd_opt(year, 2, 28),
                _ => NaiveDate::from_ymd_opt(year, 3, 1),
            };
        }
        return NaiveDate::from_ymd_opt(year, event.month, event.day);
    }

    let signed_month = if event.leap_month {
        -(event.month as isize)
    } else {
        event.month as isize
    };

    let (resolved_month, lunar_month) = match LunarMonth::new(year as isize, signed_month) {
        Ok(m) => (signed_month, m),
        Err(_) => {
            if event.missing_month == "skip" {
                return None;
            }
            let m = LunarMonth::new(year as isize, event.month as isize).ok()?;
            (event.month as isize, m)
        }
    };

    let day_count = lunar_month.get_day_count();
    if (event.day as usize) > day_count {
        return match event.missing_day.as_str() {
            "skip" => None,
            "last" => lunar_to_solar_date(year, resolved_month, day_count),
            _ => lunar_to_solar_date(year, resolved_month, day_count)
                .map(|d| d + Duration::days(1)),
        };
    }

    lunar_to_solar_date(year, resolved_month, event.day as usize)
}

pub fn next_event_occurrence(event: &EventRecord, today: NaiveDate) -> Option<NaiveDate> {
    if !event.yearly {
        let target = event_occurrence(event, event.year?)?;
        return (target >= today).then_some(target);
    }

    let start_year = if event.calendar_type == "solar" {
        today.year()
    } else {
        let sd = SolarDay::from_ymd(
            today.year() as isize,
            today.month() as usize,
            today.day() as usize,
        );
        (sd.get_lunar_day().get_year() as i32 - 1).max(1900)
    };

    for year in start_year..=(today.year() + 30) {
        if let Some(target) = event_occurrence(event, year) {
            if target >= today {
                return Some(target);
            }
        }
    }
    None
}

const SOLAR_FESTIVALS: &[(u32, u32, &str)] = &[
    (1, 1, "元旦"),
    (3, 8, "妇女节"),
    (5, 1, "劳动节"),
    (5, 4, "青年节"),
    (6, 1, "儿童节"),
    (8, 1, "建军节"),
    (9, 10, "教师节"),
    (10, 1, "国庆节"),
];

const LUNAR_FESTIVALS: &[(isize, usize, &str)] = &[
    (1, 1, "春节"),
    (1, 15, "元宵节"),
    (2, 2, "龙抬头"),
    (5, 5, "端午节"),
    (7, 7, "七夕"),
    (8, 15, "中秋节"),
    (9, 9, "重阳节"),
    (12, 8, "腊八节"),
];

pub fn festivals_in_year(year: i32) -> Vec<(NaiveDate, &'static str)> {
    let mut items = Vec::new();
    for &(m, d, name) in SOLAR_FESTIVALS {
        if let Some(date) = NaiveDate::from_ymd_opt(year, m, d) {
            items.push((date, name));
        }
    }
    if let Ok(qingming) = SolarTerm::new(year as isize, "清明") {
        let sd = qingming.get_solar_day();
        if let Some(d) =
            NaiveDate::from_ymd_opt(sd.get_year() as i32, sd.get_month() as u32, sd.get_day() as u32)
        {
            items.push((d, "清明节"));
        }
    }
    for lunar_year in [year - 1, year] {
        for &(m, d, name) in LUNAR_FESTIVALS {
            if let Some(target) = lunar_to_solar_date(lunar_year, m, d) {
                if target.year() == year {
                    items.push((target, name));
                }
            }
        }
        if let Some(cny) = lunar_to_solar_date(lunar_year + 1, 1, 1) {
            let eve = cny - Duration::days(1);
            if eve.year() == year {
                items.push((eve, "除夕"));
            }
        }
    }
    items.sort_by_key(|(d, _)| *d);
    items
}

pub fn summarize_calendar_events(events: &[EventRecord], today: NaiveDate) -> CalendarEventsSummary {
    let mut upcoming = Vec::new();
    let mut marked_dates = BTreeSet::new();

    for ev in events {
        if let Some(next) = next_event_occurrence(ev, today) {
            upcoming.push(UpcomingItem {
                title: ev.title.clone(),
                kind: ev.kind.clone(),
                next_date: next.format("%Y-%m-%d").to_string(),
                remaining_days: (next - today).num_days(),
            });
        }
        let candidate_years: Vec<i32> = if !ev.yearly {
            ev.year.into_iter().collect()
        } else if ev.calendar_type == "solar" {
            vec![today.year()]
        } else {
            let sd = SolarDay::from_ymd(
                today.year() as isize,
                today.month() as usize,
                today.day() as usize,
            );
            let ly = sd.get_lunar_day().get_year() as i32;
            vec![ly - 1, ly, ly + 1]
        };
        for y in candidate_years {
            if let Some(d) = event_occurrence(ev, y) {
                if d.year() == today.year() && d.month() == today.month() {
                    marked_dates.insert(d.format("%Y-%m-%d").to_string());
                }
            }
        }
    }

    let current_fests = festivals_in_year(today.year());
    let next_fests = festivals_in_year(today.year() + 1);
    for (d, _) in &current_fests {
        if d.month() == today.month() {
            marked_dates.insert(d.format("%Y-%m-%d").to_string());
        }
    }
    let mut seen_fest = BTreeSet::new();
    for (d, name) in current_fests.into_iter().chain(next_fests) {
        if d >= today && seen_fest.insert(name) {
            upcoming.push(UpcomingItem {
                title: name.to_string(),
                kind: "festival".into(),
                next_date: d.format("%Y-%m-%d").to_string(),
                remaining_days: (d - today).num_days(),
            });
        }
    }

    // Family events take precedence over festivals on the same day.
    upcoming.sort_by(|a, b| {
        a.next_date
            .cmp(&b.next_date)
            .then_with(|| (a.kind == "festival").cmp(&(b.kind == "festival")))
    });

    CalendarEventsSummary {
        upcoming,
        marked_dates,
    }
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub fn validate_lunar_supported(year: i32) -> bool {
    LunarYear::new(year as isize).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_solar_to_lunar_and_finds_qingming() {
        let d = NaiveDate::from_ymd_opt(2026, 11, 22).unwrap();
        let l = lunar_for_solar(d);
        assert!(!l.month_name.is_empty());
        assert!(!l.day_name.is_empty());

        let fests = festivals_in_year(2026);
        assert!(fests.iter().any(|(_, name)| *name == "清明节"));
        assert!(fests.iter().any(|(_, name)| *name == "春节"));
    }

    #[test]
    fn handles_missing_leap_day_and_lunar_event() {
        let leap_bday = EventRecord {
            id: 1,
            device_id: None,
            title: "闰日生日".into(),
            kind: "birthday".into(),
            calendar_type: "solar".into(),
            year: None,
            month: 2,
            day: 29,
            yearly: true,
            leap_month: false,
            missing_day: "last".into(),
            missing_month: String::new(),
            created_at: String::new(),
        };
        assert_eq!(
            event_occurrence(&leap_bday, 2026),
            NaiveDate::from_ymd_opt(2026, 2, 28)
        );
        assert_eq!(
            event_occurrence(&leap_bday, 2028),
            NaiveDate::from_ymd_opt(2028, 2, 29)
        );
    }
}
