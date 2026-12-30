//! First-class offline Events & Scheduled Todos for komma.
//!
//! Events live either:
//! 1. Directly inside a note (as `@event [schedule] Title` or `- [ ] Task @{schedule}`),
//!    so editing or checking them from Home or the Calendar popup stays 100% in sync with the note.
//! 2. As standalone events in SQLite (`standalone_events`), created via `+ New` on Home.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveTime, Timelike};

use crate::persist::{
    CalendarFeedRecord, ExternalCalendarEventSummary, FolderRecord, MeetingRecord, SpaceRecord,
    StandaloneEventRecord,
};

const MIN_EVENT_YEAR: i32 = 1;
const MAX_EVENT_YEAR: i32 = 9999;

/// Parse a bounded 4-digit ISO-8601 date (`YYYY-MM-DD`, years `1..=9999`),
/// rejecting signed extended-year syntax (e.g. `-262143-01-01`, `+262142-12-31`).
fn parse_bounded_iso_date(raw: &str) -> Option<NaiveDate> {
    let s = raw.trim();
    let (year_str, _) = s.split_once('-')?;
    if year_str.len() != 4 || !year_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let date = NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
    (MIN_EVENT_YEAR..=MAX_EVENT_YEAR)
        .contains(&date.year())
        .then_some(date)
}

/// Checked signed day offset for `NaiveDate` that never panics on out-of-range dates or offsets.
pub(crate) fn checked_shift_days(date: NaiveDate, delta_days: i64) -> Option<NaiveDate> {
    if delta_days >= 0 {
        date.checked_add_days(Days::new(delta_days as u64))
    } else {
        date.checked_sub_days(Days::new(delta_days.unsigned_abs()))
    }
}

/// Saturating signed day offset for `NaiveDate`, clamping to `NaiveDate::MIN` / `NaiveDate::MAX`.
pub(crate) fn saturating_shift_days(date: NaiveDate, delta_days: i64) -> NaiveDate {
    checked_shift_days(date, delta_days).unwrap_or(if delta_days >= 0 {
        NaiveDate::MAX
    } else {
        NaiveDate::MIN
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventSchedule {
    pub start_date: NaiveDate,
    pub start_time: Option<NaiveTime>,
    pub end_date: Option<NaiveDate>,
    pub end_time: Option<NaiveTime>,
}

impl EventSchedule {
    pub fn on_date(date: NaiveDate) -> Self {
        Self {
            start_date: date,
            start_time: None,
            end_date: None,
            end_time: None,
        }
    }

    /// Effective inclusive end date (equals `start_date` when single-day).
    pub fn effective_end_date(&self) -> NaiveDate {
        self.end_date
            .filter(|&d| d >= self.start_date)
            .unwrap_or(self.start_date)
    }

    pub fn is_multi_day(&self) -> bool {
        self.effective_end_date() > self.start_date
    }

    pub fn occurs_on(&self, date: NaiveDate) -> bool {
        date >= self.start_date && date <= self.effective_end_date()
    }

    pub fn is_on_or_after(&self, date: NaiveDate) -> bool {
        self.effective_end_date() >= date
    }

    pub fn sort_key(&self) -> (NaiveDate, u32) {
        let mins = self
            .start_time
            .map(|t| t.hour() * 60 + t.minute())
            .unwrap_or(u32::MAX);
        (self.start_date, mins)
    }

    /// Canonical compact serialization used inside `@{...}` and `@event [...]`:
    /// - `2026-12-21`
    /// - `2026-12-21 16:00`
    /// - `2026-12-21 16:00-17:15`
    /// - `2026-12-21..2026-12-25`
    /// - `2026-12-21..2026-12-25 09:00-17:00`
    pub fn to_tag_string(&self) -> String {
        let mut s = self.start_date.format("%Y-%m-%d").to_string();
        if let Some(ed) = self.end_date.filter(|&d| d > self.start_date) {
            s.push_str("..");
            s.push_str(&ed.format("%Y-%m-%d").to_string());
        }
        match (self.start_time, self.end_time) {
            (Some(st), Some(et)) => {
                s.push(' ');
                s.push_str(&st.format("%H:%M").to_string());
                s.push('-');
                s.push_str(&et.format("%H:%M").to_string());
            }
            (Some(st), None) => {
                s.push(' ');
                s.push_str(&st.format("%H:%M").to_string());
            }
            (None, Some(et)) => {
                s.push_str(" -");
                s.push_str(&et.format("%H:%M").to_string());
            }
            (None, None) => {}
        }
        s
    }

    /// Parse canonical or forgiving schedule strings:
    /// `2026-12-21`, `2026-12-21 16:00`, `2026-12-21 16:00-17:15`,
    /// `2026-12-21 4:00pm-5:15pm`, `2026-12-21..2026-12-25`,
    /// `2026-12-21..2026-12-25 09:00-17:00`.
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.is_empty() {
            return None;
        }
        // Support ISO-8601 timestamps like `2026-12-21T09:35:00+00:00` or `2026-12-21T09:35Z`
        let (date_part, time_part, is_iso): (&str, Option<&str>, bool) =
            if let Some((d, t)) = split_iso_datetime(s) {
                (d, Some(t), true)
            } else {
                let mut parts = s.splitn(2, char::is_whitespace);
                let dp = parts.next()?.trim();
                let tp = parts.next().map(str::trim).filter(|t| !t.is_empty());
                (dp, tp, false)
            };

        let (start_date, end_date) = if let Some((a, b)) = date_part.split_once("..") {
            let sd = parse_bounded_iso_date(a)?;
            let ed = parse_bounded_iso_date(b)?;
            (sd, if ed > sd { Some(ed) } else { None })
        } else {
            let sd = parse_bounded_iso_date(date_part)?;
            (sd, None)
        };

        let (start_time, end_time) = if let Some(tp) = time_part {
            let tp = if is_iso {
                strip_iso_tz_and_seconds(tp)
            } else {
                tp.trim()
            };
            // Split on `-`, `–`, or `—`
            let sep = tp
                .find('–')
                .or_else(|| tp.find('—'))
                .or_else(|| tp.find('-'));
            if let Some(idx) = sep {
                let left = tp[..idx].trim();
                let right = tp[idx + tp[idx..].chars().next()?.len_utf8()..].trim();
                let et = parse_flexible_time(right, None);
                // If left has no am/pm but right does, inherit right's meridiem when sensible.
                let right_is_pm = right.to_ascii_lowercase().contains("pm");
                let right_is_am = right.to_ascii_lowercase().contains("am");
                let hint_pm = if !left.to_ascii_lowercase().contains("am")
                    && !left.to_ascii_lowercase().contains("pm")
                {
                    if right_is_pm {
                        Some(true)
                    } else if right_is_am {
                        Some(false)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let st = parse_flexible_time(left, hint_pm);
                (st, et)
            } else {
                (parse_flexible_time(tp, None), None)
            }
        } else {
            (None, None)
        };

        Some(Self {
            start_date,
            start_time,
            end_date,
            end_time,
        })
    }

    /// Compact chip label shown inline on a note block (e.g. `Today 4:00 – 5:15PM`,
    /// `Dec 24`, `Dec 24 – 28`, or `Dec 27 9:00AM – Dec 29 5:00PM`).
    pub fn format_chip(&self, today: NaiveDate) -> String {
        if let Some(ed) = self.end_date.filter(|&e| e > self.start_date) {
            if self.start_time.is_some() || self.end_time.is_some() {
                let s_date = format_short_date_span(self.start_date, None, today);
                let e_date = format_short_date_span(ed, None, today);
                let s_part = match self.start_time {
                    Some(st) => format!("{s_date} {}", format_12h(st)),
                    None => s_date,
                };
                let e_part = match self.end_time {
                    Some(et) => format!("{e_date} {}", format_12h(et)),
                    None => e_date,
                };
                return format!("{s_part} – {e_part}");
            }
        }
        let date_str = format_short_date_span(self.start_date, self.end_date, today);
        if let Some(time_str) = self.format_time_range() {
            format!("{date_str} {time_str}")
        } else {
            date_str
        }
    }

    /// Subtitle shown under the event title in the Home "Coming up" card (Image 1 style).
    pub fn format_subtitle(&self, now: DateTime<Local>) -> String {
        let today = now.date_naive();
        let time_range = self.format_time_range();

        if self.occurs_on(today) {
            if let Some(st) = self.start_time {
                let now_mins = now.hour() as i32 * 60 + now.minute() as i32;
                let st_mins = st.hour() as i32 * 60 + st.minute() as i32;
                let et_mins = self
                    .end_time
                    .map(|et| et.hour() as i32 * 60 + et.minute() as i32)
                    .unwrap_or(st_mins + 30);
                let tr = time_range.unwrap_or_default();
                if now_mins >= st_mins && now_mins < et_mins {
                    return format!("In progress · {tr}");
                }
                if st_mins > now_mins && st_mins - now_mins <= 60 {
                    return format!("Starting soon · {tr}");
                }
                return tr;
            }
            if self.is_multi_day() {
                return format!(
                    "All day · {}",
                    format_short_date_span(self.start_date, self.end_date, today)
                );
            }
            return "All day".to_string();
        }

        let date_str = format_short_date_span(self.start_date, self.end_date, today);
        if let Some(tr) = time_range {
            format!("{date_str} {tr}")
        } else {
            date_str
        }
    }

    pub fn format_time_range(&self) -> Option<String> {
        let st = self.start_time?;
        if let Some(et) = self.end_time {
            let st_pm = st.hour() >= 12;
            let et_pm = et.hour() >= 12;
            if st_pm == et_pm {
                Some(format!(
                    "{} – {}{}",
                    format_12h_no_ampm(st),
                    format_12h_no_ampm(et),
                    if et_pm { "PM" } else { "AM" }
                ))
            } else {
                Some(format!("{} – {}", format_12h(st), format_12h(et)))
            }
        } else {
            Some(format_12h(st))
        }
    }

    /// True if the event is starting within 60 minutes or currently in progress on `now`.
    pub fn is_imminent_or_live(&self, now: DateTime<Local>) -> bool {
        let today = now.date_naive();
        if !self.occurs_on(today) {
            return false;
        }
        let Some(st) = self.start_time else {
            return false;
        };
        let now_mins = now.hour() as i32 * 60 + now.minute() as i32;
        let st_mins = st.hour() as i32 * 60 + st.minute() as i32;
        let et_mins = self
            .end_time
            .map(|et| et.hour() as i32 * 60 + et.minute() as i32)
            .unwrap_or(st_mins + 30);
        (now_mins >= st_mins && now_mins < et_mins) || (st_mins > now_mins && st_mins - now_mins <= 60)
    }
}

pub fn format_12h(t: NaiveTime) -> String {
    let h12 = match t.hour() % 12 {
        0 => 12,
        h => h,
    };
    let ampm = if t.hour() >= 12 { "PM" } else { "AM" };
    format!("{h12}:{:02}{ampm}", t.minute())
}

fn format_12h_no_ampm(t: NaiveTime) -> String {
    let h12 = match t.hour() % 12 {
        0 => 12,
        h => h,
    };
    format!("{h12}:{:02}", t.minute())
}

fn format_short_date_span(start: NaiveDate, end: Option<NaiveDate>, today: NaiveDate) -> String {
    let fmt_single = |d: NaiveDate| -> String {
        if d == today {
            "Today".to_string()
        } else if today.succ_opt() == Some(d) {
            "Tomorrow".to_string()
        } else if today.pred_opt() == Some(d) {
            "Yesterday".to_string()
        } else if d.year() == today.year() {
            d.format("%b %-d").to_string()
        } else {
            d.format("%b %-d, %Y").to_string()
        }
    };

    if let Some(ed) = end.filter(|&d| d > start) {
        if start.year() == ed.year() && start.month() == ed.month() {
            format!("{} – {}", start.format("%b %-d"), ed.day())
        } else {
            format!("{} – {}", start.format("%b %-d"), ed.format("%b %-d"))
        }
    } else {
        fmt_single(start)
    }
}

/// Parse `"16:00"`, `"4:00pm"`, `"4pm"`, `"4:30 PM"`, `"9:15"`.
pub fn parse_flexible_time(raw: &str, hint_pm: Option<bool>) -> Option<NaiveTime> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    let (core, is_pm, is_am) = if let Some(r) = s.strip_suffix("pm") {
        (r.trim(), true, false)
    } else if let Some(r) = s.strip_suffix("p.m.") {
        (r.trim(), true, false)
    } else if let Some(r) = s.strip_suffix("am") {
        (r.trim(), false, true)
    } else if let Some(r) = s.strip_suffix("a.m.") {
        (r.trim(), false, true)
    } else {
        (s.as_str(), false, false)
    };

    let (mut h, m): (u32, u32) = if let Some((hs, ms)) = core.split_once(':') {
        (hs.trim().parse().ok()?, ms.trim().parse().ok()?)
    } else {
        (core.parse().ok()?, 0)
    };
    if m >= 60 {
        return None;
    }
    if is_pm {
        if h == 0 || h > 12 {
            return None;
        }
        if h < 12 {
            h += 12;
        }
    } else if is_am {
        if h == 0 || h > 12 {
            return None;
        }
        if h == 12 {
            h = 0;
        }
    } else if let Some(pm) = hint_pm {
        if h >= 1 && h <= 12 {
            if pm && h < 12 {
                h += 12;
            } else if !pm && h == 12 {
                h = 0;
            }
        }
    }
    NaiveTime::from_hms_opt(h, m, 0)
}

/// Strip a trailing `@{...}` schedule tag from a note block's text.
/// Returns `(cleaned_text, Option<EventSchedule>)`.
pub fn strip_trailing_schedule(raw: &str) -> (String, Option<EventSchedule>) {
    let trimmed = raw.trim_end();
    if let Some(close) = trimmed.strip_suffix('}') {
        if let Some(open_idx) = close.rfind("@{") {
            let inner = &close[open_idx + 2..];
            if let Some(sched) = EventSchedule::parse(inner) {
                let text = close[..open_idx].trim_end().to_string();
                return (text, Some(sched));
            }
        }
    }
    (raw.to_string(), None)
}

/// Parse an `@event ...` line into `(Option<bool> checked, title, Option<EventSchedule>, trailing_text)`.
/// Accepts:
/// - `@event [2026-12-21 16:00-17:15] Launch Window`
/// - `@event [2026-12-21] Launch Window || bring slides`
/// - `@event [ ] [2026-12-21] Submit draft`
/// - `@event Launch Window @{2026-12-21 16:00-17:15}`
pub fn parse_event_line(rest: &str) -> (Option<bool>, String, Option<EventSchedule>, String) {
    let mut trimmed = rest.trim_start();
    let checked = if let Some(r) = trimmed
        .strip_prefix("[x] ")
        .or_else(|| trimmed.strip_prefix("[X] "))
    {
        trimmed = r.trim_start();
        Some(true)
    } else if let Some(r) = trimmed.strip_prefix("[ ] ") {
        trimmed = r.trim_start();
        Some(false)
    } else {
        None
    };
    let (main_part, trailing) = if let Some((before, after)) = trimmed.split_once(" || ") {
        (before, after.to_string())
    } else {
        (trimmed, String::new())
    };
    if let Some(after_br) = main_part.strip_prefix('[') {
        if let Some(end_br) = after_br.find(']') {
            let inside = &after_br[..end_br];
            if let Some(sched) = EventSchedule::parse(inside) {
                let title = clean_event_title(after_br[end_br + 1..].trim_start());
                return (checked, title, Some(sched), trailing);
            }
        }
    }
    // Forgiving fallback for unbracketed LLM event lines:
    // `@event 2026-12-21T09:35:00+00:00 "Team Sync" ...`
    // `@event 2026-12-21 09:35 Team Sync`
    // `@event 2026-12-21 Team Sync`
    if let Some((sched, title_rest)) = parse_leading_unbracketed_schedule(main_part) {
        return (checked, clean_event_title(title_rest), Some(sched), trailing);
    }
    let (title, sched) = strip_trailing_schedule(main_part);
    (checked, title, sched, trailing)
}

/// Split `YYYY-MM-DDTHH:MM...` (no spaces) into `(date, time_and_tz)`.
fn split_iso_datetime(s: &str) -> Option<(&str, &str)> {
    let b = s.as_bytes();
    if b.len() >= 16
        && b[4] == b'-'
        && b[7] == b'-'
        && (b[10] == b'T' || b[10] == b't')
        && !s.contains(char::is_whitespace)
    {
        Some((&s[..10], &s[11..]))
    } else {
        None
    }
}

/// Strip trailing ISO-8601 timezone (`Z`, `+00:00`, `-05:00`) and `:SS` seconds from a single time token.
fn strip_iso_tz_and_seconds(tp: &str) -> &str {
    let mut s = tp.trim();
    if let Some(stripped) = s.strip_suffix('Z').or_else(|| s.strip_suffix('z')) {
        s = stripped;
    } else {
        let sb = s.as_bytes();
        // Only strip `-HH:MM` when preceded by seconds (`HH:MM:SS...`, len >= 8) so a plain
        // `HH:MM-HH:MM` or `-HH:MM` time range is never mistaken for a UTC timezone offset.
        if sb.len() >= 6 {
            let prefix_len = sb.len() - 6;
            let tb = &sb[prefix_len..];
            let is_tz_sign = tb[0] == b'+' || (tb[0] == b'-' && prefix_len >= 8);
            if is_tz_sign
                && tb[1].is_ascii_digit()
                && tb[2].is_ascii_digit()
                && tb[3] == b':'
                && tb[4].is_ascii_digit()
                && tb[5].is_ascii_digit()
            {
                s = &s[..prefix_len];
            }
        }
    }
    // Strip `.sss` fractional seconds if present
    if let Some(dot) = s.find('.') {
        s = &s[..dot];
    }
    // Strip `:SS` from `HH:MM:SS` (only when it's a single time, not a range `HH:MM-HH:MM`)
    let sb = s.as_bytes();
    if sb.len() == 8 && sb[2] == b':' && sb[5] == b':' && !s.contains('-') {
        s = &s[..5];
    }
    s
}

fn parse_leading_unbracketed_schedule(s: &str) -> Option<(EventSchedule, &str)> {
    let s = s.trim_start();
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let first_end = s.find(char::is_whitespace).unwrap_or(s.len());
    let first_tok = &s[..first_end];
    let after_first = s[first_end..].trim_start();
    // Case 1: ISO-8601 token like `2026-12-21T09:35:00+00:00`
    if split_iso_datetime(first_tok).is_some() {
        let sched = EventSchedule::parse(first_tok)?;
        return Some((sched, after_first));
    }
    // Case 2: `YYYY-MM-DD HH:MM[-HH:MM] Title`
    if !after_first.is_empty() {
        let second_end = after_first.find(char::is_whitespace).unwrap_or(after_first.len());
        let second_tok = &after_first[..second_end];
        if second_tok.as_bytes().first().is_some_and(|c| c.is_ascii_digit())
            && (second_tok.contains(':') || second_tok.to_ascii_lowercase().ends_with("am") || second_tok.to_ascii_lowercase().ends_with("pm"))
        {
            let combined = format!("{first_tok} {second_tok}");
            if let Some(sched) = EventSchedule::parse(&combined) {
                return Some((sched, after_first[second_end..].trim_start()));
            }
        }
    }
    // Case 3: `YYYY-MM-DD[..YYYY-MM-DD] Title`
    let sched = EventSchedule::parse(first_tok)?;
    Some((sched, after_first))
}

fn clean_event_title(raw: &str) -> String {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix('"') {
        if let Some(close) = rest.find('"') {
            let quoted = rest[..close].trim();
            let after = rest[close + 1..].trim();
            if after.is_empty() {
                return quoted.to_string();
            }
            return format!("{quoted} {after}");
        }
    }
    s.to_string()
}

/// Format an `@event` line back to Markdown.
pub fn format_event_markdown(
    checked: Option<bool>,
    title: &str,
    schedule: Option<&EventSchedule>,
    trailing: &str,
) -> String {
    let chk = match checked {
        Some(true) => "[x] ",
        Some(false) => "[ ] ",
        None => "",
    };
    let base = match schedule {
        Some(s) => format!("@event {chk}[{}] {}", s.to_tag_string(), title),
        None => format!("@event {chk}{title}"),
    };
    if trailing.is_empty() {
        base
    } else {
        format!("{base} || {trailing}")
    }
}

/// Format a checklist line back to Markdown with optional `@{...}` schedule suffix.
pub fn format_checklist_markdown(
    pad: &str,
    checked: bool,
    text: &str,
    schedule: Option<&EventSchedule>,
) -> String {
    let box_str = if checked { "[x]" } else { "[ ]" };
    match schedule {
        Some(s) => format!("{pad}{box_str} {text} @{{{}}}", s.to_tag_string()),
        None => format!("{pad}{box_str} {text}"),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventSource {
    Standalone(i64),
    NoteBlock {
        meeting_id: i64,
        is_enhanced: bool,
        block_idx: usize,
    },
    External {
        event_id: i64,
        feed_id: i64,
        linked_meeting_id: Option<i64>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeEventItem {
    pub source: EventSource,
    pub title: String,
    pub schedule: Option<EventSchedule>,
    pub checkable: bool,
    pub checked: bool,
    pub meeting_title: Option<String>,
    /// Folder name (preferred) or Space name where the source note lives.
    pub container_name: Option<String>,
    /// Stored `color` u32 from the owning Folder (preferred) or Space (resolved via `Theme::tag_color`).
    pub container_color: Option<u32>,
}

/// Maximum inclusive day span expanded into per-day buckets in [`ScheduledDateIndex`].
/// Longer multi-day spans are routed into `overflow` and checked via `occurs_on(date)`.
pub const DATE_INDEX_MAX_SPAN_DAYS: i64 = 366;

/// Secondary date index over a sorted `Vec<HomeEventItem>` (`home_scheduled_cache`).
///
/// Lookups for a specific day inspect only that day's bucket plus the small `overflow`
/// list for very long multi-day spans (> 366 days), preserving exact chronological order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScheduledDateIndex {
    pub by_date: HashMap<NaiveDate, Vec<usize>>,
    pub overflow: Vec<usize>,
}

impl ScheduledDateIndex {
    pub fn from_items(items: &[HomeEventItem]) -> Self {
        let mut index = Self::default();
        for (idx, item) in items.iter().enumerate() {
            index.insert_index(idx, item);
        }
        index
    }

    fn insert_index(&mut self, idx: usize, item: &HomeEventItem) {
        let Some(sched) = item.schedule.as_ref() else {
            return;
        };
        let start = sched.start_date;
        let end = sched.effective_end_date();
        let span_days = (end - start).num_days();
        if span_days >= 0 && span_days < DATE_INDEX_MAX_SPAN_DAYS {
            let mut d = start;
            loop {
                self.by_date.entry(d).or_default().push(idx);
                if d >= end {
                    break;
                }
                let Some(next) = d.succ_opt() else {
                    break;
                };
                d = next;
            }
        } else {
            self.overflow.push(idx);
        }
    }

    fn insert_index_sorted(&mut self, idx: usize, item: &HomeEventItem) {
        let Some(sched) = item.schedule.as_ref() else {
            return;
        };
        let start = sched.start_date;
        let end = sched.effective_end_date();
        let span_days = (end - start).num_days();
        if span_days >= 0 && span_days < DATE_INDEX_MAX_SPAN_DAYS {
            let mut d = start;
            loop {
                let bucket = self.by_date.entry(d).or_default();
                if let Err(pos) = bucket.binary_search(&idx) {
                    bucket.insert(pos, idx);
                }
                if d >= end {
                    break;
                }
                let Some(next) = d.succ_opt() else {
                    break;
                };
                d = next;
            }
        } else if let Err(pos) = self.overflow.binary_search(&idx) {
            self.overflow.insert(pos, idx);
        }
    }

    fn remove_index(&mut self, idx: usize, item: &HomeEventItem) {
        let Some(sched) = item.schedule.as_ref() else {
            return;
        };
        let start = sched.start_date;
        let end = sched.effective_end_date();
        let span_days = (end - start).num_days();
        if span_days >= 0 && span_days < DATE_INDEX_MAX_SPAN_DAYS {
            let mut d = start;
            loop {
                let mut remove_bucket = false;
                if let Some(bucket) = self.by_date.get_mut(&d) {
                    if let Ok(pos) = bucket.binary_search(&idx) {
                        bucket.remove(pos);
                    }
                    remove_bucket = bucket.is_empty();
                }
                if remove_bucket {
                    self.by_date.remove(&d);
                }
                if d >= end {
                    break;
                }
                let Some(next) = d.succ_opt() else {
                    break;
                };
                d = next;
            }
        } else if let Ok(pos) = self.overflow.binary_search(&idx) {
            self.overflow.remove(pos);
        }
    }

    /// Return indices into `items` for all peer events occurring on `date`,
    /// excluding `exclude_source` when provided, in ascending index order.
    pub fn peer_indices_on_date(
        &self,
        items: &[HomeEventItem],
        date: NaiveDate,
        exclude_source: Option<&EventSource>,
    ) -> Vec<usize> {
        let bucket = self.by_date.get(&date).map(Vec::as_slice).unwrap_or(&[]);
        if self.overflow.is_empty() {
            return bucket
                .iter()
                .copied()
                .filter(|&idx| {
                    items
                        .get(idx)
                        .is_some_and(|item| exclude_source != Some(&item.source))
                })
                .collect();
        }

        let mut out = Vec::with_capacity(bucket.len());
        let mut bi = 0;
        let mut oi = 0;
        while bi < bucket.len() && oi < self.overflow.len() {
            let b_idx = bucket[bi];
            let o_idx = self.overflow[oi];
            if b_idx < o_idx {
                if items
                    .get(b_idx)
                    .is_some_and(|item| exclude_source != Some(&item.source))
                {
                    out.push(b_idx);
                }
                bi += 1;
            } else {
                if let Some(item) = items.get(o_idx) {
                    if exclude_source != Some(&item.source)
                        && item.schedule.as_ref().is_some_and(|s| s.occurs_on(date))
                    {
                        out.push(o_idx);
                    }
                }
                oi += 1;
            }
        }
        while bi < bucket.len() {
            let b_idx = bucket[bi];
            if items
                .get(b_idx)
                .is_some_and(|item| exclude_source != Some(&item.source))
            {
                out.push(b_idx);
            }
            bi += 1;
        }
        while oi < self.overflow.len() {
            let o_idx = self.overflow[oi];
            if let Some(item) = items.get(o_idx) {
                if exclude_source != Some(&item.source)
                    && item.schedule.as_ref().is_some_and(|s| s.occurs_on(date))
                {
                    out.push(o_idx);
                }
            }
            oi += 1;
        }
        out
    }

    /// Return references to all peer events occurring on `date`,
    /// excluding `exclude_source` when provided, in ascending index order.
    pub fn peers_on_date<'a>(
        &self,
        items: &'a [HomeEventItem],
        date: NaiveDate,
        exclude_source: Option<&EventSource>,
    ) -> Vec<&'a HomeEventItem> {
        self.peer_indices_on_date(items, date, exclude_source)
            .into_iter()
            .filter_map(|idx| items.get(idx))
            .collect()
    }
}

/// Extract a scheduled [`HomeEventItem`] from a single standalone SQLite event record.
pub fn extract_scheduled_item_for_standalone(ev: &StandaloneEventRecord) -> Option<HomeEventItem> {
    if ev.checkable {
        return None;
    }
    let schedule = EventSchedule::parse(&ev.schedule_tag)?;
    Some(HomeEventItem {
        source: EventSource::Standalone(ev.id),
        title: ev.title.clone(),
        schedule: Some(schedule),
        checkable: false,
        checked: ev.checked,
        meeting_title: None,
        container_name: Some("Reminders".to_string()),
        container_color: None,
    })
}

fn extract_scheduled_items_for_meeting_with_maps(
    m: &MeetingRecord,
    folder_map: &HashMap<i64, (&str, u32)>,
    space_map: &HashMap<i64, (&str, u32)>,
    out: &mut Vec<HomeEventItem>,
) {
    let mut m_title: Option<String> = None;
    let mut container: Option<(Option<String>, Option<u32>)> = None;
    let mut seen_in_meeting: Option<std::collections::HashSet<(String, String)>> = None;

    for (is_enhanced, src) in [
        (false, m.raw_notes.as_str()),
        (true, m.enhanced_notes.as_str()),
    ] {
        if src.trim().is_empty() {
            continue;
        }
        for (block_idx, line) in src.lines().enumerate() {
            let trimmed = line.trim_start();
            let Some(rest) = trimmed
                .strip_prefix("@event ")
                .or_else(|| trimmed.strip_prefix("- @event "))
            else {
                continue;
            };
            let (ev_checked, title, schedule, _trailing) = parse_event_line(rest);
            let clean_title = strip_markdown_bold(&title);
            if clean_title.trim().is_empty() {
                continue;
            }
            let Some(sched) = schedule else {
                continue;
            };
            let key = (clean_title.to_ascii_lowercase(), sched.to_tag_string());
            let seen = seen_in_meeting.get_or_insert_with(std::collections::HashSet::new);
            if !seen.insert(key) {
                continue;
            }
            let resolved_title = m_title.get_or_insert_with(|| {
                if m.title.trim().is_empty() {
                    "Untitled note".to_string()
                } else {
                    m.title.clone()
                }
            });
            let (container_name, container_color) = container.get_or_insert_with(|| {
                if let Some(&(name, color)) =
                    m.folder_id.and_then(|fid| folder_map.get(&fid))
                {
                    (Some(name.to_string()), Some(color))
                } else if let Some(&(name, color)) = space_map.get(&m.space_id) {
                    (Some(name.to_string()), Some(color))
                } else {
                    (None, None)
                }
            });
            out.push(HomeEventItem {
                source: EventSource::NoteBlock {
                    meeting_id: m.id,
                    is_enhanced,
                    block_idx,
                },
                title: clean_title,
                schedule: Some(sched),
                checkable: ev_checked.is_some(),
                checked: ev_checked.unwrap_or(false),
                meeting_title: Some(resolved_title.clone()),
                container_name: container_name.clone(),
                container_color: *container_color,
            });
        }
    }
}

/// Extract all scheduled [`HomeEventItem`]s from a single meeting (`raw_notes` and `enhanced_notes`).
pub fn extract_scheduled_items_for_meeting(
    m: &MeetingRecord,
    spaces: &[SpaceRecord],
    folders: &[FolderRecord],
) -> Vec<HomeEventItem> {
    let mut folder_map = HashMap::new();
    if let Some(fid) = m.folder_id {
        if let Some(f) = folders.iter().find(|f| f.id == fid) {
            folder_map.insert(f.id, (f.name.as_str(), f.color));
        }
    }
    let mut space_map = HashMap::new();
    if let Some(s) = spaces.iter().find(|s| s.id == m.space_id) {
        space_map.insert(s.id, (s.name.as_str(), s.color));
    }
    let mut out = Vec::new();
    extract_scheduled_items_for_meeting_with_maps(m, &folder_map, &space_map, &mut out);
    out
}

/// An external `.ics` calendar event whose `schedule_tag` has already been parsed once
/// at load/sync time so Home schedule rebuilds avoid repeated string parsing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedExternalCalendarEvent {
    pub id: i64,
    pub feed_id: i64,
    pub title: String,
    pub schedule: EventSchedule,
    pub linked_meeting_id: Option<i64>,
}

/// Parse each external calendar event's `schedule_tag` once and drop unparseable records.
pub fn prepare_external_calendar_events(
    events: impl IntoIterator<Item = ExternalCalendarEventSummary>,
) -> Vec<PreparedExternalCalendarEvent> {
    events
        .into_iter()
        .filter_map(|ev| {
            let schedule = EventSchedule::parse(&ev.schedule_tag)?;
            Some(PreparedExternalCalendarEvent {
                id: ev.id,
                feed_id: ev.feed_id,
                title: ev.title,
                schedule,
                linked_meeting_id: ev.linked_meeting_id,
            })
        })
        .collect()
}

fn collect_scheduled_home_items_unsorted(
    meetings: &[MeetingRecord],
    standalone: &[StandaloneEventRecord],
    spaces: &[SpaceRecord],
    folders: &[FolderRecord],
) -> Vec<HomeEventItem> {
    let mut scheduled = Vec::new();

    for ev in standalone {
        if let Some(item) = extract_scheduled_item_for_standalone(ev) {
            scheduled.push(item);
        }
    }

    let folder_map: HashMap<i64, (&str, u32)> = folders
        .iter()
        .map(|f| (f.id, (f.name.as_str(), f.color)))
        .collect();
    let space_map: HashMap<i64, (&str, u32)> = spaces
        .iter()
        .map(|s| (s.id, (s.name.as_str(), s.color)))
        .collect();

    for m in meetings {
        extract_scheduled_items_for_meeting_with_maps(m, &folder_map, &space_map, &mut scheduled);
    }

    scheduled
}

/// Scan all meetings (`raw_notes` and `enhanced_notes`) plus standalone SQLite events,
/// returning only scheduled events sorted chronologically.
///
/// Skips building and sorting unused `undated_todos` and uses `HashMap` lookups for
/// folders and spaces instead of per-meeting linear scans.
#[allow(dead_code)]
pub fn collect_scheduled_home_items(
    meetings: &[MeetingRecord],
    standalone: &[StandaloneEventRecord],
    spaces: &[SpaceRecord],
    folders: &[FolderRecord],
) -> Vec<HomeEventItem> {
    let mut scheduled =
        collect_scheduled_home_items_unsorted(meetings, standalone, spaces, folders);
    sort_scheduled_items(&mut scheduled);
    scheduled
}

fn append_prepared_external_calendar_items_unsorted(
    feeds: &[CalendarFeedRecord],
    external_events: &[PreparedExternalCalendarEvent],
    meetings: &[MeetingRecord],
    scheduled: &mut Vec<HomeEventItem>,
) {
    if external_events.is_empty() {
        return;
    }
    let feed_map: HashMap<i64, (&str, u32)> = feeds
        .iter()
        .filter(|f| f.enabled)
        .map(|f| (f.id, (f.name.as_str(), f.color)))
        .collect();
    if feed_map.is_empty() {
        return;
    }
    let meeting_ids: Option<HashSet<i64>> = (!meetings.is_empty()
        && external_events
            .iter()
            .any(|ev| ev.linked_meeting_id.is_some()))
    .then(|| meetings.iter().map(|m| m.id).collect());

    for ev in external_events {
        if let Some(mid) = ev.linked_meeting_id {
            if meeting_ids.as_ref().is_some_and(|ids| ids.contains(&mid)) {
                continue;
            }
        }
        let Some(&(feed_name, feed_color)) = feed_map.get(&ev.feed_id) else {
            continue;
        };
        scheduled.push(HomeEventItem {
            source: EventSource::External {
                event_id: ev.id,
                feed_id: ev.feed_id,
                linked_meeting_id: ev.linked_meeting_id,
            },
            title: ev.title.clone(),
            schedule: Some(ev.schedule.clone()),
            checkable: false,
            checked: false,
            meeting_title: None,
            container_name: Some(feed_name.to_string()),
            container_color: Some(feed_color),
        });
    }
}

/// Collect native scheduled items and pre-parsed external calendar items in a single
/// sort pass using O(M + E) meeting-ID indexing.
pub fn collect_scheduled_home_items_with_external(
    meetings: &[MeetingRecord],
    standalone: &[StandaloneEventRecord],
    spaces: &[SpaceRecord],
    folders: &[FolderRecord],
    feeds: &[CalendarFeedRecord],
    external_events: &[PreparedExternalCalendarEvent],
) -> Vec<HomeEventItem> {
    let mut scheduled =
        collect_scheduled_home_items_unsorted(meetings, standalone, spaces, folders);
    append_prepared_external_calendar_items_unsorted(
        feeds,
        external_events,
        meetings,
        &mut scheduled,
    );
    sort_scheduled_items(&mut scheduled);
    scheduled
}

/// Append cached opt-in external `.ics` calendar events into `scheduled` and re-sort.
/// Any external event already promoted into a live Komma note (`linked_meeting_id` present in
/// `meetings`) is skipped here so Upcoming shows the real note-backed `@event` once with zero duplicates.
#[allow(dead_code)]
pub fn append_external_calendar_items(
    feeds: &[CalendarFeedRecord],
    external_events: &[ExternalCalendarEventSummary],
    meetings: &[MeetingRecord],
    scheduled: &mut Vec<HomeEventItem>,
) {
    if external_events.is_empty() {
        return;
    }
    let feed_map: HashMap<i64, (&str, u32)> = feeds
        .iter()
        .filter(|f| f.enabled)
        .map(|f| (f.id, (f.name.as_str(), f.color)))
        .collect();
    if feed_map.is_empty() {
        return;
    }
    let meeting_ids: Option<HashSet<i64>> = (!meetings.is_empty()
        && external_events
            .iter()
            .any(|ev| ev.linked_meeting_id.is_some()))
    .then(|| meetings.iter().map(|m| m.id).collect());
    for ev in external_events {
        if let Some(mid) = ev.linked_meeting_id {
            if meeting_ids.as_ref().is_some_and(|ids| ids.contains(&mid)) {
                continue;
            }
        }
        let Some(&(feed_name, feed_color)) = feed_map.get(&ev.feed_id) else {
            continue;
        };
        let Some(schedule) = EventSchedule::parse(&ev.schedule_tag) else {
            continue;
        };
        scheduled.push(HomeEventItem {
            source: EventSource::External {
                event_id: ev.id,
                feed_id: ev.feed_id,
                linked_meeting_id: ev.linked_meeting_id,
            },
            title: ev.title.clone(),
            schedule: Some(schedule),
            checkable: false,
            checked: false,
            meeting_title: None,
            container_name: Some(feed_name.to_string()),
            container_color: Some(feed_color),
        });
    }
    sort_scheduled_items(scheduled);
}

fn scheduled_item_sort_cmp(a: &HomeEventItem, b: &HomeEventItem) -> std::cmp::Ordering {
    let ka = a
        .schedule
        .as_ref()
        .map(|s| s.sort_key())
        .unwrap_or((NaiveDate::MAX, u32::MAX));
    let kb = b
        .schedule
        .as_ref()
        .map(|s| s.sort_key())
        .unwrap_or((NaiveDate::MAX, u32::MAX));
    ka.cmp(&kb).then_with(|| a.title.cmp(&b.title))
}

fn sort_scheduled_items(scheduled: &mut [HomeEventItem]) {
    scheduled.sort_by(scheduled_item_sort_cmp);
}

fn replace_matching_scheduled_items(
    cache: &mut Vec<HomeEventItem>,
    index: &mut ScheduledDateIndex,
    matches: impl Fn(&HomeEventItem) -> bool,
    mut replacement: Vec<HomeEventItem>,
) {
    let matching_indices: Vec<usize> = cache
        .iter()
        .enumerate()
        .filter_map(|(i, item)| matches(item).then_some(i))
        .collect();

    // Fast path: 1-for-1 replacement whose sort position does not cross neighbors.
    if matching_indices.len() == 1 && replacement.len() == 1 {
        let idx = matching_indices[0];
        let new_item = &replacement[0];
        let fits_prev = idx == 0
            || scheduled_item_sort_cmp(&cache[idx - 1], new_item) != std::cmp::Ordering::Greater;
        let fits_next = idx + 1 >= cache.len()
            || scheduled_item_sort_cmp(new_item, &cache[idx + 1]) != std::cmp::Ordering::Greater;
        if fits_prev && fits_next {
            let new_item = replacement.pop().unwrap();
            let old_item = std::mem::replace(&mut cache[idx], new_item);
            if old_item.schedule != cache[idx].schedule {
                index.remove_index(idx, &old_item);
                index.insert_index_sorted(idx, &cache[idx]);
            }
            return;
        }
    }

    if matching_indices.is_empty() && replacement.is_empty() {
        return;
    }

    let first_removed = matching_indices.first().copied();
    cache.retain(|item| !matches(item));
    if !replacement.is_empty() {
        if let Some(pos) = first_removed {
            let insert_at = pos.min(cache.len());
            cache.splice(insert_at..insert_at, replacement);
        } else {
            cache.extend(replacement);
        }
    }
    sort_scheduled_items(cache);
    *index = ScheduledDateIndex::from_items(cache);
}

/// Incrementally update `cache` and `index` for a single modified meeting without
/// rescanning any other meetings or standalone events.
pub fn upsert_scheduled_items_for_meeting(
    cache: &mut Vec<HomeEventItem>,
    index: &mut ScheduledDateIndex,
    meeting: &MeetingRecord,
    spaces: &[SpaceRecord],
    folders: &[FolderRecord],
) {
    let mid = meeting.id;
    let extracted = extract_scheduled_items_for_meeting(meeting, spaces, folders);
    replace_matching_scheduled_items(
        cache,
        index,
        |item| matches!(item.source, EventSource::NoteBlock { meeting_id, .. } if meeting_id == mid),
        extracted,
    );
}

/// Incrementally update `cache` and `index` for a single modified or newly created
/// standalone event without rescanning any meetings or other standalone events.
pub fn upsert_scheduled_item_for_standalone(
    cache: &mut Vec<HomeEventItem>,
    index: &mut ScheduledDateIndex,
    standalone_id: i64,
    ev: Option<&StandaloneEventRecord>,
) {
    let extracted: Vec<HomeEventItem> = ev
        .and_then(extract_scheduled_item_for_standalone)
        .into_iter()
        .collect();
    replace_matching_scheduled_items(
        cache,
        index,
        |item| item.source == EventSource::Standalone(standalone_id),
        extracted,
    );
}

/// Scan all meetings (preferring `enhanced_notes` when non-empty, otherwise `raw_notes`)
/// plus standalone SQLite events, returning `(scheduled_events, undated_todos)`.
#[allow(dead_code)]
pub fn collect_home_items(
    meetings: &[MeetingRecord],
    standalone: &[StandaloneEventRecord],
    spaces: &[SpaceRecord],
    folders: &[FolderRecord],
) -> (Vec<HomeEventItem>, Vec<HomeEventItem>) {
    let mut scheduled = Vec::new();
    let mut undated_todos = Vec::new();

    for ev in standalone {
        let schedule = EventSchedule::parse(&ev.schedule_tag);
        let item = HomeEventItem {
            source: EventSource::Standalone(ev.id),
            title: ev.title.clone(),
            schedule: schedule.clone(),
            checkable: ev.checkable,
            checked: ev.checked,
            meeting_title: None,
            container_name: Some("Reminders".to_string()),
            container_color: None,
        };
        if ev.checkable {
            undated_todos.push(item);
        } else if schedule.is_some() {
            scheduled.push(item);
        }
    }

    let folder_map: std::collections::HashMap<i64, (&str, u32)> = folders
        .iter()
        .map(|f| (f.id, (f.name.as_str(), f.color)))
        .collect();
    let space_map: std::collections::HashMap<i64, (&str, u32)> = spaces
        .iter()
        .map(|s| (s.id, (s.name.as_str(), s.color)))
        .collect();

    for m in meetings {
        let m_title = if m.title.trim().is_empty() {
            "Untitled note".to_string()
        } else {
            m.title.clone()
        };
        let (container_name, container_color) =
            if let Some(&(name, color)) = m.folder_id.and_then(|fid| folder_map.get(&fid)) {
                (Some(name.to_string()), Some(color))
            } else if let Some(&(name, color)) = space_map.get(&m.space_id) {
                (Some(name.to_string()), Some(color))
            } else {
                (None, None)
            };

        // Scan both `raw_notes` and `enhanced_notes`, deduplicating per meeting by
        // `(lowercase_title, schedule_tag)` so user-created rough-note events always appear
        // even when enhanced notes also exist, without creating duplicates.
        let mut seen_in_meeting: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();

        for (is_enhanced, src) in [
            (false, m.raw_notes.as_str()),
            (true, m.enhanced_notes.as_str()),
        ] {
            if src.trim().is_empty() {
                continue;
            }
            for (block_idx, line) in src.lines().enumerate() {
                let trimmed = line.trim_start();
                if let Some(rest) = trimmed
                    .strip_prefix("@event ")
                    .or_else(|| trimmed.strip_prefix("- @event "))
                {
                    let (ev_checked, title, schedule, _trailing) = parse_event_line(rest);
                    let clean_title = strip_markdown_bold(&title);
                    if clean_title.trim().is_empty() {
                        continue;
                    }
                    if let Some(sched) = schedule {
                        let key = (clean_title.to_ascii_lowercase(), sched.to_tag_string());
                        if !seen_in_meeting.insert(key) {
                            continue;
                        }
                        scheduled.push(HomeEventItem {
                            source: EventSource::NoteBlock {
                                meeting_id: m.id,
                                is_enhanced,
                                block_idx,
                            },
                            title: clean_title,
                            schedule: Some(sched),
                            checkable: ev_checked.is_some(),
                            checked: ev_checked.unwrap_or(false),
                            meeting_title: Some(m_title.clone()),
                            container_name: container_name.clone(),
                            container_color,
                        });
                    }
                } else if let Some((checked, rest)) = parse_checklist_prefix(trimmed) {
                    let (text, schedule) = strip_trailing_schedule(rest);
                    let clean_title = strip_markdown_bold(&text);
                    if clean_title.trim().is_empty() {
                        continue;
                    }
                    let tag_key = schedule
                        .as_ref()
                        .map(|s| s.to_tag_string())
                        .unwrap_or_default();
                    let key = (clean_title.to_ascii_lowercase(), tag_key);
                    if !seen_in_meeting.insert(key) {
                        continue;
                    }
                    let item = HomeEventItem {
                        source: EventSource::NoteBlock {
                            meeting_id: m.id,
                            is_enhanced,
                            block_idx,
                        },
                        title: clean_title,
                        schedule: schedule.clone(),
                        checkable: true,
                        checked,
                        meeting_title: Some(m_title.clone()),
                        container_name: container_name.clone(),
                        container_color,
                    };
                    // All checklists (both dated and undated) live in the To-dos column.
                    undated_todos.push(item);
                }
            }
        }
    }

    scheduled.sort_by(|a, b| {
        let ka = a
            .schedule
            .as_ref()
            .map(|s| s.sort_key())
            .unwrap_or((NaiveDate::MAX, u32::MAX));
        let kb = b
            .schedule
            .as_ref()
            .map(|s| s.sort_key())
            .unwrap_or((NaiveDate::MAX, u32::MAX));
        ka.cmp(&kb).then_with(|| a.title.cmp(&b.title))
    });

    // Sort todos: unchecked first, then dated (chronological), then undated.
    undated_todos.sort_by(|a, b| {
        a.checked
            .cmp(&b.checked)
            .then_with(|| {
                let ka = a
                    .schedule
                    .as_ref()
                    .map(|s| s.sort_key())
                    .unwrap_or((NaiveDate::MAX, u32::MAX));
                let kb = b
                    .schedule
                    .as_ref()
                    .map(|s| s.sort_key())
                    .unwrap_or((NaiveDate::MAX, u32::MAX));
                ka.cmp(&kb)
            })
            .then_with(|| a.title.cmp(&b.title))
    });

    (scheduled, undated_todos)
}

fn parse_checklist_prefix(trimmed: &str) -> Option<(bool, &str)> {
    if let Some(r) = trimmed
        .strip_prefix("- [x] ")
        .or_else(|| trimmed.strip_prefix("- [X] "))
        .or_else(|| trimmed.strip_prefix("[x] "))
        .or_else(|| trimmed.strip_prefix("[X] "))
    {
        Some((true, r))
    } else if let Some(r) = trimmed
        .strip_prefix("- [ ] ")
        .or_else(|| trimmed.strip_prefix("[ ] "))
    {
        Some((false, r))
    } else {
        None
    }
}

fn strip_markdown_bold(s: &str) -> String {
    s.replace("**", "").trim().to_string()
}

/// Update a single line in raw/enhanced note Markdown (toggle checkbox, update title/schedule, or convert).
pub fn update_note_markdown_block(
    src: &str,
    block_idx: usize,
    new_title: Option<&str>,
    new_schedule: Option<Option<&EventSchedule>>,
    new_checked: Option<Option<bool>>,
) -> String {
    let mut lines: Vec<String> = src.lines().map(ToString::to_string).collect();
    if let Some(line) = lines.get_mut(block_idx) {
        let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
        let pad = &line[..leading_spaces];
        let trimmed = &line[leading_spaces..];

        if let Some(rest) = trimmed
            .strip_prefix("@event ")
            .or_else(|| trimmed.strip_prefix("- @event "))
        {
            let (old_checked, old_title, old_sched, old_trailing) = parse_event_line(rest);
            let title = new_title.unwrap_or(&old_title);
            let checked = new_checked.unwrap_or(old_checked);
            let sched_owned = match new_schedule {
                Some(Some(s)) => Some(s.clone()),
                Some(None) => None,
                None => old_sched,
            };
            *line = format!(
                "{pad}{}",
                format_event_markdown(checked, title, sched_owned.as_ref(), &old_trailing)
            );
        } else if let Some((old_checked, rest)) = parse_checklist_prefix(trimmed) {
            let (old_title, old_sched) = strip_trailing_schedule(rest);
            let title = new_title.unwrap_or(&old_title);
            let checked = new_checked.flatten().unwrap_or(old_checked);
            let sched_owned = match new_schedule {
                Some(Some(s)) => Some(s.clone()),
                Some(None) => None,
                None => old_sched,
            };
            *line = format_checklist_markdown(pad, checked, title, sched_owned.as_ref());
        }
    }
    lines.join("\n")
}

/// Conservative post-processor for AI-enhanced notes:
/// If a checklist line (`- [ ] ...`) mentions a clear resolved date like `Dec 24`, `December 24, 2026`,
/// or `2026-12-24` (optionally followed by a time like `at 4:00 PM` or `4:00-5:15 PM`) and does not
/// already have a `@{...}` schedule tag, append `@{YYYY-MM-DD ...}` so it automatically shows up
/// as an interactive event chip and on the Home "Coming up" card.
pub fn annotate_enhanced_markdown_dates(md: &str, ref_date: NaiveDate) -> String {
    md.lines()
        .map(|line| {
            let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
            let indent = &line[..leading_spaces];
            let trimmed = &line[leading_spaces..];
            // Canonicalize `@event` (and bulleted `- @event` / `- [ ] @event`) lines so malformed
            // ISO-8601 or unbracketed LLM dates render as proper Komma event chips.
            let event_rest: Option<(Option<bool>, &str)> = if let Some(rest) = trimmed.strip_prefix("@event ") {
                Some((None, rest))
            } else if let Some(rest) = trimmed.strip_prefix("- @event ") {
                Some((None, rest))
            } else if let Some(rest) = trimmed.strip_prefix("- [ ] @event ") {
                Some((Some(false), rest))
            } else if let Some(rest) = trimmed
                .strip_prefix("- [x] @event ")
                .or_else(|| trimmed.strip_prefix("- [X] @event "))
            {
                Some((Some(true), rest))
            } else {
                None
            };
            if let Some((forced_checked, rest)) = event_rest {
                let (parsed_checked, title, sched, trailing) = parse_event_line(rest);
                if sched.is_some() {
                    let chk = forced_checked.or(parsed_checked);
                    return format!(
                        "{indent}{}",
                        format_event_markdown(chk, &title, sched.as_ref(), &trailing)
                    );
                }
                return line.to_string();
            }
            // Already tagged? Leave untouched.
            if trimmed.contains("@{") {
                return line.to_string();
            }
            if let Some((_checked, rest)) = parse_checklist_prefix(trimmed) {
                if let Some(sched) = infer_schedule_from_prose(rest, ref_date) {
                    return format!("{} @{{{}}}", line.trim_end(), sched.to_tag_string());
                }
            }
            line.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn month_from_name(s: &str) -> Option<u32> {
    match s.trim_end_matches('.').to_ascii_lowercase().as_str() {
        "jan" | "january" => Some(1),
        "feb" | "february" => Some(2),
        "mar" | "march" => Some(3),
        "apr" | "april" => Some(4),
        "may" => Some(5),
        "jun" | "june" => Some(6),
        "jul" | "july" => Some(7),
        "aug" | "august" => Some(8),
        "sep" | "sept" | "september" => Some(9),
        "oct" | "october" => Some(10),
        "nov" | "november" => Some(11),
        "dec" | "december" => Some(12),
        _ => None,
    }
}

fn infer_schedule_from_prose(text: &str, ref_date: NaiveDate) -> Option<EventSchedule> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let mut found_date: Option<NaiveDate> = None;

    for i in 0..tokens.len() {
        let tok = tokens[i].trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
        // ISO date: YYYY-MM-DD
        if tok.len() == 10 {
            if let Some(d) = parse_bounded_iso_date(tok) {
                found_date = Some(d);
                break;
            }
        }
        // Month Name + Day (+ optional Year): e.g. "Dec 24" or "December 24, 2026"
        if let Some(month) = month_from_name(tok) {
            if let Some(next) = tokens.get(i + 1) {
                let day_clean = next
                    .trim_matches(|c: char| !c.is_ascii_digit())
                    .trim_end_matches("st")
                    .trim_end_matches("nd")
                    .trim_end_matches("rd")
                    .trim_end_matches("th");
                if let Ok(day) = day_clean.parse::<u32>() {
                    if (1..=31).contains(&day) {
                        let year = tokens
                            .get(i + 2)
                            .and_then(|y| {
                                let yc = y.trim_matches(|c: char| !c.is_ascii_digit());
                                if yc.len() == 4 {
                                    yc.parse::<i32>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or_else(|| {
                                // If month is earlier in the year by >60 days, assume next year.
                                let candidate = NaiveDate::from_ymd_opt(ref_date.year(), month, day);
                                if let Some(c) = candidate {
                                    if c.checked_add_days(Days::new(60)).is_some_and(|d| d < ref_date) {
                                        ref_date.year() + 1
                                    } else {
                                        ref_date.year()
                                    }
                                } else {
                                    ref_date.year()
                                }
                            });
                        if let Some(d) = NaiveDate::from_ymd_opt(year, month, day) {
                            found_date = Some(d);
                            break;
                        }
                    }
                }
            }
        }
    }

    let start_date = found_date?;
    // Look for an explicit time like `4:00 PM`, `14:00`, `4:00-5:15 PM`
    let (start_time, end_time) = find_time_in_prose(&tokens);
    Some(EventSchedule {
        start_date,
        start_time,
        end_date: None,
        end_time,
    })
}

fn find_time_in_prose(tokens: &[&str]) -> (Option<NaiveTime>, Option<NaiveTime>) {
    for i in 0..tokens.len() {
        let raw = tokens[i].trim_matches(|c: char| matches!(c, ',' | '.' | ')' | '(' | ';'));
        if raw.contains(':') {
            // Check `4:00-5:15pm` or `4:00–5:15` + optional next token `PM`
            if let Some(sep) = raw.find('–').or_else(|| raw.find('-')) {
                let left = &raw[..sep];
                let right_base = &raw[sep + raw[sep..].chars().next().unwrap().len_utf8()..];
                let next_meridiem = tokens
                    .get(i + 1)
                    .map(|t| t.trim_matches(|c: char| !c.is_alphabetic()).to_ascii_lowercase())
                    .filter(|m| m == "am" || m == "pm");
                let right_full = if let Some(ref m) = next_meridiem {
                    format!("{right_base}{m}")
                } else {
                    right_base.to_string()
                };
                let et = parse_flexible_time(&right_full, None);
                let hint_pm = if right_full.to_ascii_lowercase().ends_with("pm") {
                    Some(true)
                } else if right_full.to_ascii_lowercase().ends_with("am") {
                    Some(false)
                } else {
                    None
                };
                let st = parse_flexible_time(left, hint_pm);
                if st.is_some() {
                    return (st, et);
                }
            }
            // Single time `4:00` + optional next token `PM`
            let next_meridiem = tokens
                .get(i + 1)
                .map(|t| t.trim_matches(|c: char| !c.is_alphabetic()).to_ascii_lowercase())
                .filter(|m| m == "am" || m == "pm");
            let full = if let Some(ref m) = next_meridiem {
                format!("{raw}{m}")
            } else {
                raw.to_string()
            };
            if let Some(st) = parse_flexible_time(&full, None) {
                return (Some(st), None);
            }
        }
    }
    (None, None)
}

/// One live semantic suggestion shown in the Notion-style `@` inline date/event dropdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DateSuggestion {
    /// Primary label shown in the dropdown (e.g. `"Today"`, `"Today · 11:00 AM"`, `"Next Monday"`).
    pub label: String,
    /// Muted date preview shown on the right (e.g. `"Dec 25"`, `"Mon, Dec 28"`).
    pub sublabel: String,
    /// Low-opacity ghost autocomplete suffix rendered directly after the user's cursor
    /// (e.g. typing `@today 11` shows `:00 AM` in faint ghost text).
    pub ghost_suffix: Option<String>,
    /// Resolved schedule committed when the user presses Enter / Tab or clicks the row.
    pub schedule: EventSchedule,
}

fn next_weekday_after(today: NaiveDate, target: chrono::Weekday, force_next_week: bool) -> NaiveDate {
    let cur = today.weekday().num_days_from_monday() as i64;
    let tgt = target.num_days_from_monday() as i64;
    let mut delta = (tgt - cur).rem_euclid(7);
    if delta == 0 {
        delta = 7;
    }
    if force_next_week && delta < 7 {
        delta += 7;
    }
    saturating_shift_days(today, delta)
}

fn fmt_short_sublabel(d: NaiveDate) -> String {
    d.format("%a, %b %-d").to_string()
}

fn fmt_span_sublabel(start: NaiveDate, end: Option<NaiveDate>) -> String {
    if let Some(ed) = end.filter(|&e| e > start) {
        if start.month() == ed.month() {
            format!("{} – {}", start.format("%b %-d"), ed.format("%-d"))
        } else {
            format!("{} – {}", start.format("%b %-d"), ed.format("%b %-d"))
        }
    } else {
        fmt_short_sublabel(start)
    }
}

/// Parse a time token typed inside `@...` (e.g. `"11"`, `"11:30"`, `"11a"`, `"11am"`, `"11:00 AM"`, `"2:15p"`, `"14:00"`).
/// Returns `(primary_time, optional_alt_time, ghost_suffix_for_primary)`.
fn parse_at_time_with_ghost(
    raw: &str,
    min_after: Option<NaiveTime>,
) -> Option<(NaiveTime, Option<NaiveTime>, Option<String>)> {
    let had_trailing_space = raw.ends_with(char::is_whitespace);
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let last_char_upper = s.chars().last().is_some_and(|c| c.is_ascii_uppercase());
    let lower = s.to_ascii_lowercase();
    let (digits, mer_kind) = if let Some(d) = lower.strip_suffix("am") {
        (d.trim(), 1u8) // explicit am
    } else if let Some(d) = lower.strip_suffix("pm") {
        (d.trim(), 2u8) // explicit pm
    } else if let Some(d) = lower.strip_suffix('a') {
        (d.trim(), 3u8) // partial 'a'
    } else if let Some(d) = lower.strip_suffix('p') {
        (d.trim(), 4u8) // partial 'p'
    } else {
        (lower.as_str(), 0u8) // no meridiem yet
    };

    let (h_raw, m_raw, has_colon) = if let Some((h_s, m_s)) = digits.split_once(':') {
        if m_s.is_empty() {
            // e.g. "11:" -> treat as 11:00 with ghost "00 AM"
            let h: u32 = h_s.parse().ok()?;
            (h, 0u32, true)
        } else if m_s.len() == 1 {
            // e.g. "11:3" -> 11:30
            let h: u32 = h_s.parse().ok()?;
            let m: u32 = m_s.parse::<u32>().ok()? * 10;
            (h, m, true)
        } else {
            let h: u32 = h_s.parse().ok()?;
            let m: u32 = m_s.parse().ok()?;
            (h, m, true)
        }
    } else {
        let h: u32 = digits.parse().ok()?;
        (h, 0u32, false)
    };

    if m_raw >= 60 || h_raw > 23 {
        return None;
    }

    // 24-hour explicit (e.g. 14:00 or 0:30)
    if (h_raw == 0 || h_raw >= 13) && mer_kind == 0 {
        let t = NaiveTime::from_hms_opt(h_raw, m_raw, 0)?;
        let ghost = if had_trailing_space {
            None
        } else if !has_colon {
            Some(":00".to_string())
        } else if digits.ends_with(':') {
            Some("00".to_string())
        } else if digits.split_once(':').is_some_and(|(_, m)| m.len() == 1) {
            Some("0".to_string())
        } else {
            None
        };
        return Some((t, None, ghost));
    }

    if h_raw == 0 || h_raw > 12 {
        return None;
    }

    let make_12h = |h12: u32, pm: bool| -> Option<NaiveTime> {
        let h24 = match (h12, pm) {
            (12, false) => 0,
            (12, true) => 12,
            (h, false) => h,
            (h, true) => h + 12,
        };
        NaiveTime::from_hms_opt(h24, m_raw, 0)
    };

    let build_ghost = |pm: bool| -> Option<String> {
        let ampm = if pm { "PM" } else { "AM" };
        match mer_kind {
            1 | 2 => None,
            3 | 4 => Some(if last_char_upper { "M" } else { "m" }.to_string()),
            _ => {
                if !has_colon {
                    if had_trailing_space {
                        Some(ampm.to_string())
                    } else {
                        Some(format!(":00{ampm}"))
                    }
                } else if digits.ends_with(':') {
                    Some(format!("00{ampm}"))
                } else if digits.split_once(':').is_some_and(|(_, m)| m.len() == 1) {
                    Some(format!("0{ampm}"))
                } else {
                    Some(ampm.to_string())
                }
            }
        }
    };

    match mer_kind {
        1 | 3 => {
            let t = make_12h(h_raw, false)?;
            Some((t, None, build_ghost(false)))
        }
        2 | 4 => {
            let t = make_12h(h_raw, true)?;
            Some((t, None, build_ghost(true)))
        }
        _ => {
            let am_t = make_12h(h_raw, false)?;
            let pm_t = make_12h(h_raw, true)?;
            // Smart default meridiem:
            // - If we have a start time (`min_after`), prefer whichever of AM/PM comes AFTER it.
            // - Otherwise 7..=11 defaults to AM, while 12 and 1..=6 default to PM.
            let default_pm = if let Some(st) = min_after {
                if am_t > st {
                    false
                } else {
                    true
                }
            } else {
                h_raw == 12 || (1..=6).contains(&h_raw)
            };
            let (primary, alt) = if default_pm {
                (pm_t, am_t)
            } else {
                (am_t, pm_t)
            };
            Some((primary, Some(alt), build_ghost(default_pm)))
        }
    }
}

/// Try to parse a single date phrase (no time) and return matching `(label, date, ghost_suffix)` candidates.
fn match_date_phrase(raw: &str, today: NaiveDate) -> Vec<(String, NaiveDate, Option<String>)> {
    let q = raw.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Vec::new();
    }

    // Plain day-of-month number (e.g. "29" or "29th" in "Dec 27 – 29" or "Dec 27 – 29 5pm")
    let day_only_clean = q
        .trim_end_matches("st")
        .trim_end_matches("nd")
        .trim_end_matches("rd")
        .trim_end_matches("th");
    if !day_only_clean.is_empty() && day_only_clean.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(d) = day_only_clean.parse::<u32>() {
            if (1..=31).contains(&d) {
                if let Some(mut date) = NaiveDate::from_ymd_opt(today.year(), today.month(), d) {
                    if date < today {
                        let (ny, nm) = if today.month() == 12 {
                            (today.year() + 1, 1)
                        } else {
                            (today.year(), today.month() + 1)
                        };
                        if let Some(next_m) = NaiveDate::from_ymd_opt(ny, nm, d) {
                            date = next_m;
                        }
                    }
                    return vec![(format_short_date_span(date, None, today), date, None)];
                }
            }
        }
    }

    // Exact numeric MM/DD or MM-DD
    if let Some((ms, ds)) = q.split_once('/').or_else(|| q.split_once('-')) {
        if let (Ok(m), Ok(d)) = (ms.trim().parse::<u32>(), ds.trim().parse::<u32>()) {
            if let Some(mut date) = NaiveDate::from_ymd_opt(today.year(), m, d) {
                if date < today {
                    if let Some(next_yr) = NaiveDate::from_ymd_opt(today.year() + 1, m, d) {
                        date = next_yr;
                    }
                }
                return vec![(format_short_date_span(date, None, today), date, None)];
            }
        }
    }

    // "in N days" / "in N weeks"
    if let Some(rest) = q.strip_prefix("in ") {
        let mut parts = rest.split_whitespace();
        if let Some(n_str) = parts.next() {
            if let Ok(n) = n_str.parse::<i64>() {
                let unit = parts.next().unwrap_or("days");
                let days = if unit.starts_with('w') { n * 7 } else { n };
                if (0..=365).contains(&days) {
                    if let Some(date) = today.checked_add_days(Days::new(days as u64)) {
                        let lbl = format_short_date_span(date, None, today);
                        return vec![(lbl, date, None)];
                    }
                }
            }
        }
    }

    // Month name + day (e.g. "dec 28", "jan 5", "january 12")
    let months: [(&str, u32); 12] = [
        ("january", 1),
        ("february", 2),
        ("march", 3),
        ("april", 4),
        ("may", 5),
        ("june", 6),
        ("july", 7),
        ("august", 8),
        ("september", 9),
        ("october", 10),
        ("november", 11),
        ("december", 12),
    ];
    let tokens: Vec<&str> = q.split_whitespace().collect();
    if tokens.len() == 2 || tokens.len() == 3 {
        if let Some(&(_, m_num)) = months
            .iter()
            .find(|&&(name, _)| tokens[0].len() >= 3 && name.starts_with(tokens[0]))
        {
            let day_clean = tokens[1]
                .trim_end_matches(',')
                .trim_end_matches("st")
                .trim_end_matches("nd")
                .trim_end_matches("rd")
                .trim_end_matches("th");
            if let Ok(d) = day_clean.parse::<u32>() {
                if tokens.len() == 3 {
                    if let Ok(yr) = tokens[2].parse::<i32>() {
                        if (2000..=2100).contains(&yr) {
                            if let Some(date) = NaiveDate::from_ymd_opt(yr, m_num, d) {
                                return vec![(format_short_date_span(date, None, today), date, None)];
                            }
                        }
                    }
                } else if let Some(mut date) = NaiveDate::from_ymd_opt(today.year(), m_num, d) {
                    if date < today {
                        if let Some(next_yr) = NaiveDate::from_ymd_opt(today.year() + 1, m_num, d) {
                            date = next_yr;
                        }
                    }
                    return vec![(format_short_date_span(date, None, today), date, None)];
                }
            }
        }
    }

    // Relative keywords & weekday prefixes
    let (force_next, core) = if let Some(rest) = q.strip_prefix("next ") {
        (true, rest.trim())
    } else if let Some(rest) = q.strip_prefix("this ") {
        (false, rest.trim())
    } else {
        (false, q.as_str())
    };

    let mut out: Vec<(String, NaiveDate, Option<String>)> = Vec::new();
    let suffix_of = |full: &str, typed: &str| -> Option<String> {
        if full.len() > typed.len() && full.starts_with(typed) {
            Some(full[typed.len()..].to_string())
        } else {
            None
        }
    };

    if !force_next && !q.starts_with("this ") {
        if "today".starts_with(core) {
            out.push(("Today".to_string(), today, suffix_of("today", core)));
        }
        if "tomorrow".starts_with(core) {
            if let Some(tom) = today.succ_opt() {
                out.push(("Tomorrow".to_string(), tom, suffix_of("tomorrow", core)));
            }
        }
        if "yesterday".starts_with(core) {
            if let Some(yest) = today.pred_opt() {
                out.push(("Yesterday".to_string(), yest, suffix_of("yesterday", core)));
            }
        }
    }
    if q == "next" || "next week".starts_with(&q) {
        if let Some(d) = today.checked_add_days(Days::new(7)) {
            out.push(("Next week".to_string(), d, suffix_of("next week", &q)));
        }
    }

    let weekdays: [(&str, &str, chrono::Weekday); 7] = [
        ("monday", "Monday", chrono::Weekday::Mon),
        ("tuesday", "Tuesday", chrono::Weekday::Tue),
        ("wednesday", "Wednesday", chrono::Weekday::Wed),
        ("thursday", "Thursday", chrono::Weekday::Thu),
        ("friday", "Friday", chrono::Weekday::Fri),
        ("saturday", "Saturday", chrono::Weekday::Sat),
        ("sunday", "Sunday", chrono::Weekday::Sun),
    ];
    for &(lower_wd, title_wd, wd) in &weekdays {
        if !core.is_empty() && lower_wd.starts_with(core) {
            let d = next_weekday_after(today, wd, force_next);
            let lbl = if force_next {
                format!("Next {title_wd}")
            } else {
                title_wd.to_string()
            };
            out.push((lbl, d, suffix_of(lower_wd, core)));
        }
    }

    out
}

/// Split a query like `"today 11am"`, `"sunday 11:00 AM"`, or `"dec 28 3:30"` into
/// `(date_part, optional_time_part)` while preserving trailing whitespace on `time_part`.
fn split_date_and_time_query(s: &str) -> (&str, Option<&str>) {
    let trimmed_start = s.trim_start();
    let trimmed = trimmed_start.trim_end();
    if trimmed.is_empty() {
        return ("", None);
    }
    let is_meridiem_tok = |tok: &str| {
        matches!(
            tok.to_ascii_lowercase().as_str(),
            "a" | "am" | "p" | "pm"
        )
    };
    let looks_like_time_head = |tok: &str| {
        tok.chars().next().is_some_and(|c| c.is_ascii_digit())
            && !tok.contains('/')
            && !tok.contains('-')
    };

    // Find byte offsets of whitespace-separated tokens inside `trimmed_start`
    let mut tok_ranges: Vec<(usize, usize)> = Vec::new();
    let mut in_tok = false;
    let mut start = 0usize;
    for (i, ch) in trimmed_start.char_indices() {
        if ch.is_whitespace() {
            if in_tok {
                tok_ranges.push((start, i));
                in_tok = false;
            }
        } else if !in_tok {
            start = i;
            in_tok = true;
        }
    }
    if in_tok {
        tok_ranges.push((start, trimmed_start.len()));
    }
    if tok_ranges.len() < 2 {
        return (trimmed, None);
    }

    let last = &trimmed_start[tok_ranges[tok_ranges.len() - 1].0..tok_ranges[tok_ranges.len() - 1].1];

    // Case 1: 2-token time at end, e.g. "Sunday 11:00 AM" / "Sunday 11 a"
    if tok_ranges.len() >= 3 && is_meridiem_tok(last) {
        let prev_r = tok_ranges[tok_ranges.len() - 2];
        let prev = &trimmed_start[prev_r.0..prev_r.1];
        if looks_like_time_head(prev) {
            let left = trimmed_start[..prev_r.0].trim_end();
            let right = &trimmed_start[prev_r.0..];
            if !left.is_empty() {
                return (left, Some(right));
            }
        }
    }

    // Case 2: 1-token time at end, e.g. "Sunday 11:00AM" / "Sunday 11" / "dec 28 3:30"
    let last_r = tok_ranges[tok_ranges.len() - 1];
    let is_four_digit_year = last.len() == 4
        && last.chars().all(|c| c.is_ascii_digit())
        && last
            .parse::<u32>()
            .is_ok_and(|y| (1900..=2100).contains(&y));
    if looks_like_time_head(last) && !is_four_digit_year {
        let left = trimmed_start[..last_r.0].trim_end();
        let right = &trimmed_start[last_r.0..];
        if !left.is_empty() {
            // Guard: if `left` is a pure month name ("dec") and `last` is a plain integer ("28"),
            // keep them together as a date ("dec 28"), NOT date="dec" + time="28"!
            let left_lower = left.to_ascii_lowercase();
            let is_month_only = [
                "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
            ]
            .iter()
            .any(|m| left_lower.starts_with(m) && !left_lower.contains(' '));
            let is_plain_day = last.chars().all(|c| c.is_ascii_digit());
            if !(is_month_only && is_plain_day) {
                return (left, Some(right));
            }
        }
    }
    (trimmed, None)
}

/// Semantic Notion-style `@` date & time suggestion generator.
/// Supports:
/// - `@` -> Today, Tomorrow, Next week
/// - `@to` -> Today, Tomorrow (with ghost suffix)
/// - `@mon` / `@next mon` -> upcoming Monday
/// - `@today 11` -> Today · 11:00 AM (with ghost `:00 AM`) & Today · 11:00 PM
/// - `@today 11 → 1` / `@today 11 -> 1` -> Today · 11:00 AM – 1:00 PM (with ghost `:00 PM`)
/// - `@today → fri` -> date range Today – Fri
pub fn parse_at_date_suggestions(query: &str, today: NaiveDate) -> Vec<DateSuggestion> {
    let q = query.trim_start();
    if q.is_empty() {
        let mut out = vec![DateSuggestion {
            label: "Today".to_string(),
            sublabel: fmt_short_sublabel(today),
            ghost_suffix: None,
            schedule: EventSchedule::on_date(today),
        }];
        if let Some(tom) = today.succ_opt() {
            out.push(DateSuggestion {
                label: "Tomorrow".to_string(),
                sublabel: fmt_short_sublabel(tom),
                ghost_suffix: None,
                schedule: EventSchedule::on_date(tom),
            });
        }
        if let Some(next_wk) = today.checked_add_days(Days::new(7)) {
            out.push(DateSuggestion {
                label: "Next week".to_string(),
                sublabel: fmt_short_sublabel(next_wk),
                ghost_suffix: None,
                schedule: EventSchedule::on_date(next_wk),
            });
        }
        return out;
    }

    // Range syntax: `lhs → rhs`, `lhs -> rhs`, `lhs – rhs` (plus pending `lhs -` before `>`)
    let pending_dash = !q.contains('→')
        && !q.contains("->")
        && !q.contains(" – ")
        && q.trim_end().ends_with('-')
        && !q
            .trim_end()
            .trim_end_matches('-')
            .trim()
            .chars()
            .all(|c| c.is_ascii_digit());
    let range_split: Option<(&str, &str)> = q
        .split_once('→')
        .or_else(|| q.split_once("->"))
        .or_else(|| q.split_once(" – "))
        .or_else(|| {
            if pending_dash {
                let lhs = q.trim_end().trim_end_matches('-');
                Some((lhs, ""))
            } else {
                None
            }
        });

    if let Some((lhs, rhs)) = range_split {
        let (lhs_date_q, lhs_time_q) = split_date_and_time_query(lhs);
        let lhs_dates = if lhs_date_q.is_empty() {
            vec![("Today".to_string(), today, None)]
        } else {
            match_date_phrase(lhs_date_q, today)
        };
        let Some((lhs_lbl, start_date, _)) = lhs_dates.into_iter().next() else {
            return Vec::new();
        };
        let start_time_res = lhs_time_q.and_then(|tq| parse_at_time_with_ghost(tq, None));
        let start_time_opt = start_time_res.as_ref().map(|(st, _, _)| *st);
        let rhs_trim = rhs.trim();
        let rhs_has_trailing_space = rhs.ends_with(char::is_whitespace);

        // Case A: time range on same date (e.g. `@today 11 → 1`, `@Sunday 11:00AM -> 12:00PM`)
        if let Some(st) = start_time_opt {
            if rhs_trim.is_empty() {
                // User just typed `→`, `->`, or `-` — suggest +1 hour default end time
                let default_et = NaiveTime::from_hms_opt((st.hour() + 1) % 24, st.minute(), 0);
                let sched = EventSchedule {
                    start_date,
                    start_time: Some(st),
                    end_date: None,
                    end_time: default_et,
                };
                let ghost = default_et.map(|et| {
                    if pending_dash {
                        format!("> {}", format_12h(et))
                    } else if rhs_has_trailing_space {
                        format_12h(et)
                    } else {
                        format!(" {}", format_12h(et))
                    }
                });
                return vec![DateSuggestion {
                    label: sched.format_chip(today),
                    sublabel: fmt_short_sublabel(start_date),
                    ghost_suffix: ghost,
                    schedule: sched,
                }];
            }
            if let Some((et_primary, et_alt, ghost)) = parse_at_time_with_ghost(rhs, Some(st)) {
                let mut out = Vec::new();
                let s1 = EventSchedule {
                    start_date,
                    start_time: Some(st),
                    end_date: None,
                    end_time: Some(et_primary),
                };
                out.push(DateSuggestion {
                    label: s1.format_chip(today),
                    sublabel: fmt_short_sublabel(start_date),
                    ghost_suffix: ghost,
                    schedule: s1,
                });
                if let Some(et2) = et_alt {
                    if et2 > st {
                        let s2 = EventSchedule {
                            start_date,
                            start_time: Some(st),
                            end_date: None,
                            end_time: Some(et2),
                        };
                        out.push(DateSuggestion {
                            label: s2.format_chip(today),
                            sublabel: fmt_short_sublabel(start_date),
                            ghost_suffix: None,
                            schedule: s2,
                        });
                    }
                }
                return out;
            }
        }

        // Case B: multi-day date range, with optional start & end times
        // (e.g. `@today → fri`, `@dec 26 → dec 29`, `@today 9am → tomorrow 5pm`)
        if rhs_trim.is_empty() {
            let Some(next_day) = start_date.checked_add_days(Days::new(1)) else {
                return Vec::new();
            };
            let sched = EventSchedule {
                start_date,
                start_time: start_time_opt,
                end_date: Some(next_day),
                end_time: None,
            };
            return vec![DateSuggestion {
                label: format!("{lhs_lbl} → {}", format_short_date_span(next_day, None, today)),
                sublabel: fmt_span_sublabel(start_date, Some(next_day)),
                ghost_suffix: Some(if pending_dash {
                    format!("> {}", format_short_date_span(next_day, None, today))
                } else if rhs_has_trailing_space {
                    format_short_date_span(next_day, None, today)
                } else {
                    format!(" {}", format_short_date_span(next_day, None, today))
                }),
                schedule: sched,
            }];
        }

        let (rhs_date_q, rhs_time_q) = split_date_and_time_query(rhs);
        let rhs_dates = match_date_phrase(rhs_date_q, start_date);
        let mut out = Vec::new();
        if let Some(rtq) = rhs_time_q {
            if let Some((_, mut end_date, _)) = rhs_dates.into_iter().next() {
                if end_date < start_date {
                    let Some(shifted) = start_date.checked_add_days(Days::new(7)) else {
                        return out;
                    };
                    end_date = shifted;
                }
                if let Some((et_primary, et_alt, ghost)) = parse_at_time_with_ghost(rtq, None) {
                    let s1 = EventSchedule {
                        start_date,
                        start_time: start_time_opt,
                        end_date: (end_date > start_date).then_some(end_date),
                        end_time: Some(et_primary),
                    };
                    out.push(DateSuggestion {
                        label: s1.format_chip(today),
                        sublabel: fmt_span_sublabel(start_date, s1.end_date),
                        ghost_suffix: ghost,
                        schedule: s1,
                    });
                    if let Some(et2) = et_alt {
                        let s2 = EventSchedule {
                            start_date,
                            start_time: start_time_opt,
                            end_date: (end_date > start_date).then_some(end_date),
                            end_time: Some(et2),
                        };
                        out.push(DateSuggestion {
                            label: s2.format_chip(today),
                            sublabel: fmt_span_sublabel(start_date, s2.end_date),
                            ghost_suffix: None,
                            schedule: s2,
                        });
                    }
                }
            }
            return out;
        }

        for (_, mut end_date, ghost) in rhs_dates.into_iter().take(3) {
            if end_date < start_date {
                let Some(shifted) = start_date.checked_add_days(Days::new(7)) else {
                    continue;
                };
                end_date = shifted;
            }
            let sched = EventSchedule {
                start_date,
                start_time: start_time_opt,
                end_date: if end_date > start_date {
                    Some(end_date)
                } else {
                    None
                },
                end_time: None,
            };
            out.push(DateSuggestion {
                label: sched.format_chip(today),
                sublabel: fmt_span_sublabel(start_date, sched.end_date),
                ghost_suffix: if rhs_has_trailing_space { None } else { ghost },
                schedule: sched,
            });
        }
        return out;
    }

    // Single date (optionally followed by a time, e.g. `today 11` or `mon 2:30`)
    let (date_q, time_q) = split_date_and_time_query(q);
    let date_matches = match_date_phrase(date_q, today);

    // If user typed a pure time with no date (e.g. `@11` or `@3pm`), anchor to Today!
    if date_matches.is_empty() && time_q.is_none() {
        if let Some((primary, alt, ghost)) = parse_at_time_with_ghost(date_q, None) {
            let mut out = Vec::new();
            let s1 = EventSchedule {
                start_date: today,
                start_time: Some(primary),
                end_date: None,
                end_time: None,
            };
            out.push(DateSuggestion {
                label: s1.format_chip(today),
                sublabel: fmt_short_sublabel(today),
                ghost_suffix: ghost,
                schedule: s1,
            });
            if let Some(t2) = alt {
                let s2 = EventSchedule {
                    start_date: today,
                    start_time: Some(t2),
                    end_date: None,
                    end_time: None,
                };
                out.push(DateSuggestion {
                    label: s2.format_chip(today),
                    sublabel: fmt_short_sublabel(today),
                    ghost_suffix: None,
                    schedule: s2,
                });
            }
            return out;
        }
        return Vec::new();
    }

    if let Some(tq) = time_q {
        let Some((_, date, _)) = date_matches.into_iter().next() else {
            return Vec::new();
        };
        if let Some((primary, alt, ghost)) = parse_at_time_with_ghost(tq, None) {
            let mut out = Vec::new();
            let s1 = EventSchedule {
                start_date: date,
                start_time: Some(primary),
                end_date: None,
                end_time: None,
            };
            out.push(DateSuggestion {
                label: s1.format_chip(today),
                sublabel: fmt_short_sublabel(date),
                ghost_suffix: ghost,
                schedule: s1,
            });
            if let Some(t2) = alt {
                let s2 = EventSchedule {
                    start_date: date,
                    start_time: Some(t2),
                    end_date: None,
                    end_time: None,
                };
                out.push(DateSuggestion {
                    label: s2.format_chip(today),
                    sublabel: fmt_short_sublabel(date),
                    ghost_suffix: None,
                    schedule: s2,
                });
            }
            return out;
        }
        return Vec::new();
    }

    let q_trailing_space = q.ends_with(char::is_whitespace);
    date_matches
        .into_iter()
        .take(5)
        .map(|(label, date, ghost)| DateSuggestion {
            label,
            sublabel: fmt_short_sublabel(date),
            ghost_suffix: if q_trailing_space { None } else { ghost },
            schedule: EventSchedule::on_date(date),
        })
        .collect()
}

/// Strictly validate a semantic date/time query when the user presses Enter in the event popover.
/// Returns `Ok(EventSchedule)` on success, or a clear user-facing error message explaining why
/// the input is invalid (e.g. end date before start date, end time before start time, or unparseable).
pub fn validate_at_date_query(query: &str, today: NaiveDate) -> Result<EventSchedule, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("Enter a date or time (e.g. Tomorrow 9am → 10am)".to_string());
    }

    let range_split = q
        .split_once('→')
        .or_else(|| q.split_once("->"))
        .or_else(|| q.split_once(" – "));

    if let Some((lhs, rhs)) = range_split {
        let rhs_trim = rhs.trim();
        if rhs_trim.is_empty() {
            return Err("Add an end date or time after the arrow".to_string());
        }
        let (lhs_date_q, lhs_time_q) = split_date_and_time_query(lhs);
        let lhs_dates = if lhs_date_q.is_empty() {
            vec![("Today".to_string(), today, None)]
        } else {
            match_date_phrase(lhs_date_q, today)
        };
        let Some((_, start_date, _)) = lhs_dates.into_iter().next() else {
            return Err(format!("Couldn't understand start date \"{}\"", lhs_date_q.trim()));
        };
        let start_time = match lhs_time_q {
            Some(tq) => match parse_at_time_with_ghost(tq, None) {
                Some((st, _, _)) => Some(st),
                None => return Err(format!("Invalid start time \"{}\"", tq.trim())),
            },
            None => None,
        };

        // Same-day pure end time (e.g. `Today 11am → 12pm`)
        if let Some(st) = start_time {
            if let Some((et, _, _)) = parse_at_time_with_ghost(rhs_trim, Some(st)) {
                if et <= st {
                    return Err(format!(
                        "End time ({}) must be after start time ({})",
                        format_12h(et),
                        format_12h(st)
                    ));
                }
                return Ok(EventSchedule {
                    start_date,
                    start_time: Some(st),
                    end_date: None,
                    end_time: Some(et),
                });
            }
        }

        // Multi-day range (e.g. `Tomorrow 8:45AM – Dec 28 10:00AM` or `Dec 27 – Dec 29`)
        let (rhs_date_q, rhs_time_q) = split_date_and_time_query(rhs_trim);
        // Resolve `rhs_date_q` relative to `today` first so an explicit earlier date like `Dec 26`
        // when start is `Tomorrow` (Dec 27) is caught as an error instead of silently jumping to 2027!
        let rhs_dates_from_today = match_date_phrase(rhs_date_q, today);
        let Some((_, end_date, _)) = rhs_dates_from_today.into_iter().next() else {
            return Err(format!("Couldn't understand end date \"{}\"", rhs_date_q.trim()));
        };
        if end_date < start_date {
            return Err(format!(
                "End date ({}) is before start date ({})",
                end_date.format("%b %-d"),
                start_date.format("%b %-d")
            ));
        }
        let end_time = match rhs_time_q {
            Some(tq) => match parse_at_time_with_ghost(tq, None) {
                Some((et, _, _)) => Some(et),
                None => return Err(format!("Invalid end time \"{}\"", tq.trim())),
            },
            None => None,
        };
        if end_date == start_date {
            if let (Some(st), Some(et)) = (start_time, end_time) {
                if et <= st {
                    return Err(format!(
                        "End time ({}) must be after start time ({})",
                        format_12h(et),
                        format_12h(st)
                    ));
                }
            }
        }
        return Ok(EventSchedule {
            start_date,
            start_time,
            end_date: (end_date > start_date).then_some(end_date),
            end_time,
        });
    }

    let suggs = parse_at_date_suggestions(q, today);
    if let Some(first) = suggs.into_iter().next() {
        Ok(first.schedule)
    } else {
        Err("Couldn't understand that date or time".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_space(id: i64, name: &str, color: u32) -> SpaceRecord {
        SpaceRecord {
            id,
            name: name.to_string(),
            icon: "folder".to_string(),
            color,
            description: String::new(),
            default_template: String::new(),
        }
    }

    fn sample_folder(id: i64, space_id: i64, name: &str, color: u32) -> FolderRecord {
        FolderRecord {
            id,
            space_id,
            name: name.to_string(),
            icon: "briefcase".to_string(),
            color,
            description: String::new(),
            default_template: String::new(),
        }
    }

    fn sample_meeting(
        id: i64,
        space_id: i64,
        folder_id: Option<i64>,
        title: &str,
        raw_notes: &str,
        enhanced_notes: &str,
    ) -> MeetingRecord {
        MeetingRecord {
            id,
            space_id,
            folder_id,
            title: title.to_string(),
            created_at: 1_766_500_000,
            participants: String::new(),
            participant_count: 1,
            raw_notes: raw_notes.to_string(),
            enhanced_notes: enhanced_notes.to_string(),
            template_id: String::new(),
            restricted_speaker_ids: Vec::new(),
            expected_speakers: None,
            speaker_names: Vec::new(),
            first_transcript_text: String::new(),
        }
    }

    fn assert_items_equal(a: &[HomeEventItem], b: &[HomeEventItem]) {
        assert_eq!(a.len(), b.len(), "scheduled event count mismatch");
        for (x, y) in a.iter().zip(b.iter()) {
            assert_eq!(x.source, y.source);
            assert_eq!(x.title, y.title);
            assert_eq!(x.schedule, y.schedule);
            assert_eq!(x.checkable, y.checkable);
            assert_eq!(x.checked, y.checked);
            assert_eq!(x.meeting_title, y.meeting_title);
            assert_eq!(x.container_name, y.container_name);
            assert_eq!(x.container_color, y.container_color);
        }
    }

    #[test]
    fn collect_scheduled_home_items_matches_collect_home_items() {
        let spaces = vec![
            sample_space(1, "Work", 2),
            sample_space(2, "Personal", 4),
        ];
        let folders = vec![sample_folder(10, 1, "Q4 Planning", 6)];
        let meetings = vec![
            sample_meeting(
                100,
                1,
                Some(10),
                "Roadmap Sync",
                "@event [2026-12-24 10:00-11:00] **Launch Review**\n- [ ] Follow up with design @{2026-12-25}\n- [x] Undated checklist item",
                "- @event [2026-12-24 10:00-11:00] Launch Review\n@event [x] [2026-12-23 09:00] Kickoff",
            ),
            sample_meeting(
                101,
                2,
                None,
                "   ",
                "@event [2026-12-24] Holiday Prep\n@event Missing schedule",
                "- [ ] Buy groceries",
            ),
            sample_meeting(
                102,
                1,
                Some(999), // missing folder falls back to space
                "Fallback Space Note",
                "@event [2026-12-26 14:30] Demo Day",
                "",
            ),
        ];
        let standalone = vec![
            StandaloneEventRecord {
                id: 1,
                title: "Dentist".to_string(),
                schedule_tag: "2026-12-24 08:30".to_string(),
                checkable: false,
                checked: false,
                created_at: 1_766_500_000,
            },
            StandaloneEventRecord {
                id: 2,
                title: "Checkable reminder".to_string(),
                schedule_tag: "2026-12-24 09:00".to_string(),
                checkable: true,
                checked: false,
                created_at: 1_766_500_000,
            },
            StandaloneEventRecord {
                id: 3,
                title: "Unscheduled standalone".to_string(),
                schedule_tag: String::new(),
                checkable: false,
                checked: false,
                created_at: 1_766_500_000,
            },
        ];

        let (expected_scheduled, expected_todos) =
            collect_home_items(&meetings, &standalone, &spaces, &folders);
        let actual_scheduled =
            collect_scheduled_home_items(&meetings, &standalone, &spaces, &folders);

        assert!(
            !expected_todos.is_empty(),
            "test fixture should include undated/checklist todos"
        );
        assert_items_equal(&actual_scheduled, &expected_scheduled);
        assert_eq!(actual_scheduled.len(), 5);
        assert_eq!(actual_scheduled[0].title, "Kickoff");
        assert_eq!(
            actual_scheduled[0].container_name.as_deref(),
            Some("Q4 Planning")
        );
        assert_eq!(actual_scheduled[1].title, "Dentist");
        assert_eq!(
            actual_scheduled[1].container_name.as_deref(),
            Some("Reminders")
        );
        assert_eq!(actual_scheduled[2].title, "Launch Review");
        assert_eq!(actual_scheduled[3].title, "Holiday Prep");
        assert_eq!(
            actual_scheduled[3].meeting_title.as_deref(),
            Some("Untitled note")
        );
        assert_eq!(actual_scheduled[4].title, "Demo Day");
        assert_eq!(actual_scheduled[4].container_name.as_deref(), Some("Work"));
    }

    #[test]
    fn collect_scheduled_home_items_skips_checklist_only_meetings() {
        let spaces = vec![sample_space(1, "Work", 1)];
        let folders = Vec::new();
        let meetings = vec![sample_meeting(
            1,
            1,
            None,
            "Checklist Note",
            "- [ ] Task A @{2026-12-24}\n- [x] Task B\n[ ] Task C @{2026-12-25 10:00}",
            "- [ ] Enhanced task @{2026-12-26}",
        )];
        let scheduled = collect_scheduled_home_items(&meetings, &[], &spaces, &folders);
        assert!(scheduled.is_empty());
    }

    #[test]
    fn collect_scheduled_home_items_reflects_edits_to_note_event_folder_and_space() {
        let mut spaces = vec![sample_space(1, "Work", 1)];
        let mut folders = vec![sample_folder(10, 1, "Initial Folder", 2)];
        let mut meetings = vec![
            sample_meeting(1, 1, Some(10), "Note A", "@event [2026-12-24] Original", ""),
            sample_meeting(2, 1, None, "Note B", "@event [2026-12-25] Space Event", ""),
        ];
        let mut standalone = vec![StandaloneEventRecord {
            id: 1,
            title: "Standup".to_string(),
            schedule_tag: "2026-12-24 09:00".to_string(),
            checkable: false,
            checked: false,
            created_at: 1_766_500_000,
        }];

        meetings[0].raw_notes = "@event [2026-12-24] Updated Note Event".to_string();
        standalone[0].title = "Updated Standup".to_string();
        folders[0].name = "Renamed Folder".to_string();
        folders[0].color = 5;
        spaces[0].name = "Renamed Space".to_string();
        spaces[0].color = 7;

        let scheduled = collect_scheduled_home_items(&meetings, &standalone, &spaces, &folders);
        assert_eq!(scheduled.len(), 3);
        assert_eq!(scheduled[0].title, "Updated Standup");
        assert_eq!(scheduled[1].title, "Updated Note Event");
        assert_eq!(
            scheduled[1].container_name.as_deref(),
            Some("Renamed Folder")
        );
        assert_eq!(scheduled[1].container_color, Some(5));
        assert_eq!(scheduled[2].title, "Space Event");
        assert_eq!(
            scheduled[2].container_name.as_deref(),
            Some("Renamed Space")
        );
        assert_eq!(scheduled[2].container_color, Some(7));
    }

    #[test]
    fn strip_iso_tz_and_seconds_handles_multibyte_utf8_and_ascii_offsets() {
        // Multi-byte UTF-8 characters spanning index `s.len() - 6` must not panic.
        assert_eq!(strip_iso_tz_and_seconds("12:00\u{2013}13:00"), "12:00\u{2013}13:00");
        assert_eq!(strip_iso_tz_and_seconds("12:00\u{2014}13:00"), "12:00\u{2014}13:00");
        assert_eq!(strip_iso_tz_and_seconds("12:00\u{301c}13:00"), "12:00\u{301c}13:00");
        assert_eq!(strip_iso_tz_and_seconds("12:00\u{1f389}abc"), "12:00\u{1f389}abc");
        assert_eq!(strip_iso_tz_and_seconds("12:00\u{65e5}\u{672c}\u{8a9e}"), "12:00\u{65e5}\u{672c}\u{8a9e}");

        // Existing ASCII ISO-8601 timezone offsets, fractional seconds, and `:SS` stripping keep identical behavior.
        assert_eq!(strip_iso_tz_and_seconds("09:35:00Z"), "09:35");
        assert_eq!(strip_iso_tz_and_seconds("09:35z"), "09:35");
        assert_eq!(strip_iso_tz_and_seconds("09:35:00+00:00"), "09:35");
        assert_eq!(strip_iso_tz_and_seconds("09:35:45.123-05:00"), "09:35");
        assert_eq!(strip_iso_tz_and_seconds("09:35:00"), "09:35");
    }

    #[test]
    fn schedule_parsers_do_not_panic_on_multibyte_utf8_time_ranges() {
        let ref_date = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        let t12 = NaiveTime::from_hms_opt(12, 0, 0);
        let t13 = NaiveTime::from_hms_opt(13, 0, 0);

        // En-dash range parses cleanly as 12:00 to 13:00.
        let en_dash = EventSchedule::parse("2026-12-21 12:00\u{2013}13:00")
            .expect("en-dash range should parse");
        assert_eq!(en_dash.start_date, ref_date);
        assert_eq!(en_dash.start_time, t12);
        assert_eq!(en_dash.end_time, t13);

        // Em-dash range parses cleanly as 12:00 to 13:00.
        let em_dash = EventSchedule::parse("2026-12-21 12:00\u{2014}13:00")
            .expect("em-dash range should parse");
        assert_eq!(em_dash.start_date, ref_date);
        assert_eq!(em_dash.start_time, t12);
        assert_eq!(em_dash.end_time, t13);

        // Wave-dash and arbitrary multi-byte suffixes do not panic; time safely degrades to None.
        let wave_dash = EventSchedule::parse("2026-12-21 12:00\u{301c}13:00")
            .expect("date part should still parse");
        assert_eq!(wave_dash.start_date, ref_date);
        assert_eq!(wave_dash.start_time, None);
        assert_eq!(wave_dash.end_time, None);

        let suffix = EventSchedule::parse("2026-12-21 12:00\u{1f389}abc")
            .expect("date part should still parse");
        assert_eq!(suffix.start_date, ref_date);
        assert_eq!(suffix.start_time, None);

        // `parse_event_line` handles en-dash, em-dash, and wave-dash without panicking.
        let (_, title, sched, _) = parse_event_line("[2026-12-21 12:00\u{2013}13:00] Sync");
        assert_eq!(title, "Sync");
        assert_eq!(sched, Some(en_dash.clone()));

        let (_, title_em, sched_em, _) = parse_event_line("[2026-12-21 12:00\u{2014}13:00] Review");
        assert_eq!(title_em, "Review");
        assert_eq!(sched_em, Some(em_dash));

        let (_, title_wave, sched_wave, _) =
            parse_event_line("[2026-12-21 12:00\u{301c}13:00] Sync");
        assert_eq!(title_wave, "Sync");
        assert_eq!(sched_wave, Some(wave_dash));

        // `strip_trailing_schedule` handles en-dash and wave-dash without panicking.
        let (clean, trailing_sched) =
            strip_trailing_schedule("Prepare slides @{2026-12-21 12:00\u{2013}13:00}");
        assert_eq!(clean, "Prepare slides");
        assert_eq!(trailing_sched, Some(en_dash));

        // `annotate_enhanced_markdown_dates` canonicalizes without panicking.
        let annotated_wave = annotate_enhanced_markdown_dates(
            "@event [2026-12-21 12:00\u{301c}13:00] Sync",
            ref_date,
        );
        assert_eq!(annotated_wave, "@event [2026-12-21] Sync");

        let annotated_en = annotate_enhanced_markdown_dates(
            "@event [2026-12-21 12:00\u{2013}13:00] Sync",
            ref_date,
        );
        assert_eq!(annotated_en, "@event [2026-12-21 12:00-13:00] Sync");

        // `collect_scheduled_home_items` handles stored notes and standalone events with multi-byte UTF-8.
        let spaces = vec![sample_space(1, "Work", 1)];
        let meetings = vec![sample_meeting(
            1,
            1,
            None,
            "Unicode Note",
            "@event [2026-12-21 12:00\u{2013}13:00] En-dash Sync\n@event [2026-12-21 12:00\u{2014}13:00] Em-dash Review",
            "@event [2026-12-21 12:00\u{301c}13:00] Wave-dash Check\n@event [2026-12-21 12:00\u{1f389}abc] Emoji Suffix",
        )];
        let standalone = vec![StandaloneEventRecord {
            id: 1,
            title: "Standalone En-dash".to_string(),
            schedule_tag: "2026-12-21 12:00\u{2013}13:00".to_string(),
            checkable: false,
            checked: false,
            created_at: 1_766_500_000,
        }];

        let scheduled = collect_scheduled_home_items(&meetings, &standalone, &spaces, &[]);
        assert_eq!(scheduled.len(), 5);
        assert!(scheduled.iter().any(|item| item.title == "En-dash Sync"
            && item.schedule.as_ref().and_then(|s| s.start_time) == t12
            && item.schedule.as_ref().and_then(|s| s.end_time) == t13));
        assert!(scheduled.iter().any(|item| item.title == "Em-dash Review"
            && item.schedule.as_ref().and_then(|s| s.start_time) == t12
            && item.schedule.as_ref().and_then(|s| s.end_time) == t13));
        assert!(scheduled
            .iter()
            .any(|item| item.title == "Wave-dash Check" && item.schedule.as_ref().and_then(|s| s.start_time).is_none()));
        assert!(scheduled
            .iter()
            .any(|item| item.title == "Emoji Suffix" && item.schedule.as_ref().and_then(|s| s.start_time).is_none()));
        assert!(scheduled.iter().any(|item| item.title == "Standalone En-dash"
            && item.schedule.as_ref().and_then(|s| s.start_time) == t12
            && item.schedule.as_ref().and_then(|s| s.end_time) == t13));
    }

    #[test]
    fn schedule_parse_rejects_out_of_range_and_extended_years() {
        let rejected = [
            "-262143-01-01",
            "-262143-01-01..-262143-01-02",
            "+262142-12-31",
            "2026-12-21..+262142-12-31",
            "-2026-12-21",
            "+2026-12-21",
            "0000-01-01",
            "10000-01-01",
        ];

        for raw in rejected {
            assert_eq!(
                EventSchedule::parse(raw),
                None,
                "EventSchedule::parse should reject {raw}"
            );
            let (_, _, bracketed_sched, _) = parse_event_line(&format!("[{raw}] Boundary Event"));
            assert_eq!(
                bracketed_sched, None,
                "parse_event_line should reject bracketed {raw}"
            );
            let (_, _, trailing_sched, _) = parse_event_line(&format!("Boundary Event @{{{raw}}}"));
            assert_eq!(
                trailing_sched, None,
                "parse_event_line should reject trailing {raw}"
            );
        }

        // Valid 4-digit ISO dates and ranges continue to parse cleanly.
        let single = EventSchedule::parse("2026-12-21").expect("valid ISO date should parse");
        assert_eq!(
            single.start_date,
            NaiveDate::from_ymd_opt(2026, 12, 21).unwrap()
        );
        assert_eq!(single.end_date, None);

        let range =
            EventSchedule::parse("2026-12-21..2026-12-25").expect("valid ISO range should parse");
        assert_eq!(
            range.start_date,
            NaiveDate::from_ymd_opt(2026, 12, 21).unwrap()
        );
        assert_eq!(
            range.end_date,
            Some(NaiveDate::from_ymd_opt(2026, 12, 25).unwrap())
        );

        let (_, title, parsed_range, _) =
            parse_event_line("[2026-12-21..2026-12-25] Holiday Break");
        assert_eq!(title, "Holiday Break");
        assert_eq!(parsed_range, Some(range));

        assert_eq!(
            EventSchedule::parse("0001-01-01").map(|s| s.start_date),
            NaiveDate::from_ymd_opt(1, 1, 1)
        );
        assert_eq!(
            EventSchedule::parse("9999-12-31").map(|s| s.start_date),
            NaiveDate::from_ymd_opt(9999, 12, 31)
        );
    }

    #[test]
    fn date_shift_and_suggestions_handle_naive_date_boundaries_without_panicking() {
        assert_eq!(checked_shift_days(NaiveDate::MIN, -1), None);
        assert_eq!(checked_shift_days(NaiveDate::MAX, 1), None);
        assert_eq!(checked_shift_days(NaiveDate::MIN, i64::MIN), None);
        assert_eq!(checked_shift_days(NaiveDate::MAX, i64::MAX), None);
        assert_eq!(saturating_shift_days(NaiveDate::MIN, -1), NaiveDate::MIN);
        assert_eq!(saturating_shift_days(NaiveDate::MAX, 1), NaiveDate::MAX);
        assert_eq!(
            saturating_shift_days(NaiveDate::MIN, i64::MIN),
            NaiveDate::MIN
        );
        assert_eq!(
            saturating_shift_days(NaiveDate::MAX, i64::MAX),
            NaiveDate::MAX
        );

        for boundary in [NaiveDate::MIN, NaiveDate::MAX] {
            let _ = parse_at_date_suggestions("", boundary);
            let _ = parse_at_date_suggestions("today -> ", boundary);
            let _ = parse_at_date_suggestions("today -> yesterday", boundary);
            let _ = parse_at_date_suggestions("today -> yesterday 5pm", boundary);
            let _ = parse_at_date_suggestions("tomorrow", boundary);
            let _ = parse_at_date_suggestions("yesterday", boundary);
            let _ = parse_at_date_suggestions("next week", boundary);
        }
    }

    fn make_test_meeting(
        id: i64,
        title: &str,
        raw_notes: &str,
        enhanced_notes: &str,
        space_id: i64,
        folder_id: Option<i64>,
    ) -> MeetingRecord {
        MeetingRecord {
            id,
            space_id,
            folder_id,
            title: title.to_string(),
            created_at: 0,
            participants: String::new(),
            participant_count: 0,
            raw_notes: raw_notes.to_string(),
            enhanced_notes: enhanced_notes.to_string(),
            template_id: "default".to_string(),
            restricted_speaker_ids: Vec::new(),
            expected_speakers: None,
            speaker_names: Vec::new(),
            first_transcript_text: String::new(),
        }
    }

    fn make_test_standalone(
        id: i64,
        title: &str,
        schedule_tag: &str,
        checkable: bool,
        checked: bool,
    ) -> StandaloneEventRecord {
        StandaloneEventRecord {
            id,
            title: title.to_string(),
            schedule_tag: schedule_tag.to_string(),
            checkable,
            checked,
            created_at: 0,
        }
    }

    #[test]
    fn scheduled_date_index_queries_single_multi_and_overflow_spans_in_order() {
        let d1 = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2026, 6, 11).unwrap();
        let d3 = NaiveDate::from_ymd_opt(2026, 6, 12).unwrap();
        let overflow_start = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
        let overflow_end = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(); // > 366 days

        let spaces = vec![SpaceRecord {
            id: 1,
            name: "Work".to_string(),
            icon: String::new(),
            color: 0x112233,
            description: String::new(),
            default_template: String::new(),
        }];
        let folders: Vec<FolderRecord> = Vec::new();
        let standalone = vec![
            make_test_standalone(1, "Multi-Year Sabbatical", "2025-01-01..2027-01-01", false, false),
            make_test_standalone(2, "Morning Standup", "2026-06-10 09:00-09:30", false, false),
            make_test_standalone(3, "Conference", "2026-06-10..2026-06-12", false, false),
        ];
        let meetings = vec![make_test_meeting(
            10,
            "Sync",
            "@event [2026-06-10 14:00-15:00] Design Review",
            "",
            1,
            None,
        )];

        let items = collect_scheduled_home_items(&meetings, &standalone, &spaces, &folders);
        let index = ScheduledDateIndex::from_items(&items);

        // Long span (> 366 days) goes to overflow, not per-day buckets.
        assert_eq!(index.overflow.len(), 1);
        assert_eq!(items[index.overflow[0]].title, "Multi-Year Sabbatical");
        assert!(!index.by_date.contains_key(&overflow_start));
        assert!(!index.by_date.contains_key(&overflow_end));

        // Parity with linear scan on every queried day, with and without source exclusion.
        for day in [d1, d2, d3, NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(), NaiveDate::from_ymd_opt(2028, 1, 1).unwrap()] {
            for excl in [None, Some(EventSource::Standalone(2)), Some(EventSource::Standalone(1))] {
                let expected: Vec<&HomeEventItem> = items
                    .iter()
                    .filter(|it| {
                        excl.as_ref() != Some(&it.source)
                            && it.schedule.as_ref().is_some_and(|s| s.occurs_on(day))
                    })
                    .collect();
                let actual = index.peers_on_date(&items, day, excl.as_ref());
                assert_eq!(actual, expected, "mismatch on {day} excl={excl:?}");
            }
        }
    }

    #[test]
    fn incremental_meeting_and_standalone_updates_match_full_collection() {
        let spaces = vec![SpaceRecord {
            id: 1,
            name: "Work".to_string(),
            icon: String::new(),
            color: 0x336699,
            description: String::new(),
            default_template: String::new(),
        }];
        let folders = vec![FolderRecord {
            id: 10,
            space_id: 1,
            name: "Projects".to_string(),
            icon: String::new(),
            color: 0x996633,
            description: String::new(),
            default_template: String::new(),
        }];
        let mut standalone = vec![
            make_test_standalone(1, "Dentist", "2026-06-10 10:00-11:00", false, false),
            make_test_standalone(2, "Flight", "2026-06-15 08:00-12:00", false, false),
        ];
        let mut meetings = vec![
            make_test_meeting(
                100,
                "Sprint",
                "@event [2026-06-10 09:00-09:30] Standup\n@event [2026-06-11 13:00] Retro",
                "",
                1,
                Some(10),
            ),
            make_test_meeting(
                200,
                "Other",
                "@event [2026-06-10 16:00] Wrap-up",
                "",
                1,
                None,
            ),
        ];

        let mut cache = collect_scheduled_home_items(&meetings, &standalone, &spaces, &folders);
        let mut index = ScheduledDateIndex::from_items(&cache);

        let assert_parity = |cache: &[HomeEventItem],
                             index: &ScheduledDateIndex,
                             meetings: &[MeetingRecord],
                             standalone: &[StandaloneEventRecord]| {
            let full = collect_scheduled_home_items(meetings, standalone, &spaces, &folders);
            assert_eq!(cache, full.as_slice());
            let full_idx = ScheduledDateIndex::from_items(&full);
            assert_eq!(index, &full_idx);
        };

        // 1) In-place time edit on a single standalone event (same sort slot)
        standalone[0].schedule_tag = "2026-06-10 10:15-11:15".to_string();
        upsert_scheduled_item_for_standalone(&mut cache, &mut index, 1, Some(&standalone[0]));
        assert_parity(&cache, &index, &meetings, &standalone);

        // 2) Move standalone event across dates (sort position shifts)
        standalone[0].schedule_tag = "2026-06-20 10:15-11:15".to_string();
        upsert_scheduled_item_for_standalone(&mut cache, &mut index, 1, Some(&standalone[0]));
        assert_parity(&cache, &index, &meetings, &standalone);

        // 3) Add a new standalone event incrementally
        standalone.push(make_test_standalone(
            3,
            "Lunch",
            "2026-06-10 12:00-13:00",
            false,
            false,
        ));
        upsert_scheduled_item_for_standalone(&mut cache, &mut index, 3, standalone.last());
        assert_parity(&cache, &index, &meetings, &standalone);

        // 4) Edit meeting raw_notes (move one event, remove another, add duplicate in enhanced_notes)
        meetings[0].raw_notes = "@event [2026-06-12 09:30-10:00] Standup Updated".to_string();
        meetings[0].enhanced_notes =
            "@event [2026-06-12 09:30-10:00] Standup Updated".to_string();
        upsert_scheduled_items_for_meeting(&mut cache, &mut index, &meetings[0], &spaces, &folders);
        assert_parity(&cache, &index, &meetings, &standalone);

        // 5) Clear schedule on a meeting event (item removed from cache & date index)
        meetings[1].raw_notes = "No longer an event".to_string();
        upsert_scheduled_items_for_meeting(&mut cache, &mut index, &meetings[1], &spaces, &folders);
        assert_parity(&cache, &index, &meetings, &standalone);
    }

    #[test]
    fn append_external_calendar_items_dedups_linked_meetings_and_preserves_sort_order() {
        let feeds = vec![
            CalendarFeedRecord {
                id: 1,
                name: "Work".to_string(),
                url: "https://example.com/work.ics".to_string(),
                color: 2,
                enabled: true,
                last_synced_at: 0,
                last_error: String::new(),
                space_id: Some(1),
            },
            CalendarFeedRecord {
                id: 2,
                name: "Disabled".to_string(),
                url: "https://example.com/disabled.ics".to_string(),
                color: 3,
                enabled: false,
                last_synced_at: 0,
                last_error: String::new(),
                space_id: None,
            },
        ];
        let meetings = vec![make_test_meeting(
            42,
            "Linked Sync",
            "@event [2026-06-10 09:00-09:30] Linked Sync",
            "",
            1,
            None,
        )];
        let external_events = vec![
            ExternalCalendarEventSummary {
                id: 10,
                feed_id: 1,
                title: "Afternoon Review".to_string(),
                schedule_tag: "2026-06-10 14:00-15:00".to_string(),
                linked_meeting_id: None,
            },
            ExternalCalendarEventSummary {
                id: 11,
                feed_id: 1,
                title: "Linked Sync".to_string(),
                schedule_tag: "2026-06-10 09:00-09:30".to_string(),
                linked_meeting_id: Some(42),
            },
            ExternalCalendarEventSummary {
                id: 12,
                feed_id: 1,
                title: "Morning Standup".to_string(),
                schedule_tag: "2026-06-10 08:30-09:00".to_string(),
                linked_meeting_id: None,
            },
            ExternalCalendarEventSummary {
                id: 13,
                feed_id: 2,
                title: "Disabled Feed Event".to_string(),
                schedule_tag: "2026-06-10 08:00-08:30".to_string(),
                linked_meeting_id: None,
            },
        ];

        let mut scheduled = Vec::new();
        append_external_calendar_items(&feeds, &external_events, &meetings, &mut scheduled);

        let titles: Vec<&str> = scheduled.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, vec!["Morning Standup", "Afternoon Review"]);
        assert_eq!(
            scheduled[0].source,
            EventSource::External {
                event_id: 12,
                feed_id: 1,
                linked_meeting_id: None,
            }
        );
        assert_eq!(scheduled[0].container_name.as_deref(), Some("Work"));
        assert_eq!(scheduled[0].container_color, Some(2));
    }

    #[test]
    fn collect_scheduled_home_items_with_external_matches_two_step_path_across_edge_cases() {
        let spaces = vec![sample_space(1, "Work", 1)];
        let folders = vec![FolderRecord {
            id: 10,
            space_id: 1,
            name: "Projects".to_string(),
            icon: "folder".to_string(),
            color: 4,
            description: String::new(),
            default_template: String::new(),
        }];
        let feeds = vec![
            CalendarFeedRecord {
                id: 1,
                name: "Work Cal".to_string(),
                url: "https://example.com/work.ics".to_string(),
                color: 2,
                enabled: true,
                last_synced_at: 0,
                last_error: String::new(),
                space_id: Some(1),
            },
            CalendarFeedRecord {
                id: 2,
                name: "Disabled Cal".to_string(),
                url: "https://example.com/disabled.ics".to_string(),
                color: 3,
                enabled: false,
                last_synced_at: 0,
                last_error: String::new(),
                space_id: None,
            },
        ];
        let meetings = vec![
            make_test_meeting(
                42,
                "Linked Sync",
                "@event [2026-06-10 09:00-09:30] Linked Sync",
                "",
                1,
                Some(10),
            ),
            make_test_meeting(
                43,
                "Same Slot",
                "@event [2026-06-10 11:00-12:00] Equal Slot",
                "",
                1,
                None,
            ),
        ];
        let standalone = vec![StandaloneEventRecord {
            id: 100,
            title: "Equal Slot".to_string(),
            schedule_tag: "2026-06-10 11:00-12:00".to_string(),
            checkable: false,
            checked: false,
            created_at: 0,
        }];
        let raw_external = vec![
            // Linked to live meeting 42 -> must be skipped
            ExternalCalendarEventSummary {
                id: 10,
                feed_id: 1,
                title: "Linked Sync".to_string(),
                schedule_tag: "2026-06-10 09:00-09:30".to_string(),
                linked_meeting_id: Some(42),
            },
            // Linked to deleted meeting 999 -> must still render
            ExternalCalendarEventSummary {
                id: 11,
                feed_id: 1,
                title: "Deleted Link Event".to_string(),
                schedule_tag: "2026-06-10 10:00-10:30".to_string(),
                linked_meeting_id: Some(999),
            },
            // Unlinked on enabled feed -> must render
            ExternalCalendarEventSummary {
                id: 12,
                feed_id: 1,
                title: "Morning Standup".to_string(),
                schedule_tag: "2026-06-10 08:30-09:00".to_string(),
                linked_meeting_id: None,
            },
            // Disabled feed -> must be skipped
            ExternalCalendarEventSummary {
                id: 13,
                feed_id: 2,
                title: "Disabled Feed Event".to_string(),
                schedule_tag: "2026-06-10 08:00-08:30".to_string(),
                linked_meeting_id: None,
            },
            // Invalid schedule_tag -> must be skipped
            ExternalCalendarEventSummary {
                id: 14,
                feed_id: 1,
                title: "Broken Schedule".to_string(),
                schedule_tag: "not-a-valid-date".to_string(),
                linked_meeting_id: None,
            },
            // Equal timestamp & title to native items -> must preserve stable tie-breaking order
            ExternalCalendarEventSummary {
                id: 15,
                feed_id: 1,
                title: "Equal Slot".to_string(),
                schedule_tag: "2026-06-10 11:00-12:00".to_string(),
                linked_meeting_id: None,
            },
            ExternalCalendarEventSummary {
                id: 16,
                feed_id: 1,
                title: "Equal Slot".to_string(),
                schedule_tag: "2026-06-10 11:00-12:00".to_string(),
                linked_meeting_id: None,
            },
        ];

        let mut baseline = collect_scheduled_home_items(&meetings, &standalone, &spaces, &folders);
        append_external_calendar_items(&feeds, &raw_external, &meetings, &mut baseline);

        let prepared = prepare_external_calendar_events(raw_external);
        // Invalid schedule record must be dropped at preparation time.
        assert_eq!(prepared.len(), 6);
        let single_sort = collect_scheduled_home_items_with_external(
            &meetings,
            &standalone,
            &spaces,
            &folders,
            &feeds,
            &prepared,
        );

        assert_eq!(single_sort, baseline);
        // Verify equal-timestamp/title order: standalone -> meeting -> external 15 -> external 16
        let equal_sources: Vec<&EventSource> = single_sort
            .iter()
            .filter(|item| item.title == "Equal Slot")
            .map(|item| &item.source)
            .collect();
        assert_eq!(
            equal_sources,
            vec![
                &EventSource::Standalone(100),
                &EventSource::NoteBlock {
                    meeting_id: 43,
                    is_enhanced: false,
                    block_idx: 0,
                },
                &EventSource::External {
                    event_id: 15,
                    feed_id: 1,
                    linked_meeting_id: None,
                },
                &EventSource::External {
                    event_id: 16,
                    feed_id: 1,
                    linked_meeting_id: None,
                },
            ]
        );
        // Verify deleted-meeting linked event rendered
        assert!(single_sort.iter().any(|item| matches!(
            item.source,
            EventSource::External {
                event_id: 11,
                linked_meeting_id: Some(999),
                ..
            }
        )));
    }

    #[test]
    fn collect_scheduled_home_items_with_external_handles_empty_and_disabled_feeds() {
        let spaces = vec![sample_space(1, "Work", 1)];
        let meetings = vec![make_test_meeting(
            1,
            "Standup",
            "@event [2026-06-10 09:00-09:30] Standup",
            "",
            1,
            None,
        )];
        let disabled_feeds = vec![CalendarFeedRecord {
            id: 1,
            name: "Disabled".to_string(),
            url: "https://example.com/disabled.ics".to_string(),
            color: 1,
            enabled: false,
            last_synced_at: 0,
            last_error: String::new(),
            space_id: None,
        }];
        let prepared = prepare_external_calendar_events(vec![ExternalCalendarEventSummary {
            id: 10,
            feed_id: 1,
            title: "Hidden".to_string(),
            schedule_tag: "2026-06-10 10:00-11:00".to_string(),
            linked_meeting_id: Some(1),
        }]);

        let native_only = collect_scheduled_home_items(&meetings, &[], &spaces, &[]);
        assert_eq!(
            collect_scheduled_home_items_with_external(
                &meetings,
                &[],
                &spaces,
                &[],
                &disabled_feeds,
                &[],
            ),
            native_only
        );
        assert_eq!(
            collect_scheduled_home_items_with_external(
                &meetings,
                &[],
                &spaces,
                &[],
                &disabled_feeds,
                &prepared,
            ),
            native_only
        );
    }

    #[test]
    fn collect_scheduled_home_items_with_external_scales_at_2k_meetings_5k_external() {
        let spaces = vec![sample_space(1, "Work", 1)];
        let feeds = vec![CalendarFeedRecord {
            id: 1,
            name: "Work Cal".to_string(),
            url: "https://example.com/work.ics".to_string(),
            color: 2,
            enabled: true,
            last_synced_at: 0,
            last_error: String::new(),
            space_id: Some(1),
        }];
        let meetings: Vec<MeetingRecord> = (1..=2_000i64)
            .map(|id| {
                let day = ((id - 1) % 28) + 1;
                let hour = (id % 12) + 8;
                make_test_meeting(
                    id,
                    &format!("Meeting {id}"),
                    &format!("@event [2026-06-{day:02} {hour:02}:00-{hour:02}:30] Meeting {id}"),
                    "",
                    1,
                    None,
                )
            })
            .collect();
        let raw_external: Vec<ExternalCalendarEventSummary> = (1..=5_000i64)
            .map(|id| {
                let day = ((id - 1) % 28) + 1;
                let hour = (id % 12) + 8;
                let linked_meeting_id = if id <= 1_000 {
                    Some(id) // live meeting -> deduped
                } else if id <= 1_500 {
                    Some(100_000 + id) // deleted meeting -> kept
                } else {
                    None
                };
                ExternalCalendarEventSummary {
                    id,
                    feed_id: 1,
                    title: format!("External {id}"),
                    schedule_tag: format!("2026-06-{day:02} {hour:02}:15-{hour:02}:45"),
                    linked_meeting_id,
                }
            })
            .collect();
        let prepared = prepare_external_calendar_events(raw_external);

        let started = std::time::Instant::now();
        let items = collect_scheduled_home_items_with_external(
            &meetings,
            &[],
            &spaces,
            &[],
            &feeds,
            &prepared,
        );
        let elapsed = started.elapsed();

        // 2,000 native meeting events + 4,000 unlinked/deleted-link external events
        assert_eq!(items.len(), 6_000);
        assert!(
            items
                .windows(2)
                .all(|w| scheduled_item_sort_cmp(&w[0], &w[1]) != std::cmp::Ordering::Greater),
            "merged scheduled items must be sorted"
        );
        let budget = if cfg!(debug_assertions) {
            std::time::Duration::from_millis(250)
        } else {
            std::time::Duration::from_millis(25)
        };
        assert!(
            elapsed < budget,
            "rebuild at 2k meetings + 5k external events took {elapsed:?}, expected < {budget:?}"
        );
    }
}
