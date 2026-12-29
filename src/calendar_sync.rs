//! Local-first iCalendar (RFC 5545 `.ics`) export, import, and opt-in read-only URL feed sync.
//!
//! - Export & local file import work 100% offline with zero network calls.
//! - URL feed subscriptions are strictly opt-in, pull-only (0 bytes uploaded), and cached in SQLite
//!   so Coming Up continues working seamlessly offline.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc};

use crate::events::{EventSchedule, HomeEventItem, checked_shift_days};

/// An event parsed from an RFC 5545 `.ics` file or feed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedIcsEvent {
    pub uid: String,
    pub title: String,
    pub schedule: EventSchedule,
    pub location: String,
    pub description: String,
}

/// Result of fetching an `.ics` feed or reading a local `.ics` file.
#[derive(Clone, Debug)]
pub struct FetchedIcsFeed {
    pub cal_name: Option<String>,
    pub events: Vec<ParsedIcsEvent>,
}

// ---------- RFC 5545 Export ----------

fn ics_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            _ => out.push(ch),
        }
    }
    out
}

fn format_vevent(uid: &str, title: &str, sched: &EventSchedule, description: Option<&str>) -> String {
    let dtstamp = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let mut out = String::new();
    out.push_str("BEGIN:VEVENT\r\n");
    out.push_str(&format!("UID:{uid}\r\n"));
    out.push_str(&format!("DTSTAMP:{dtstamp}\r\n"));

    let end_date = sched.effective_end_date();
    match (sched.start_time, sched.end_time) {
        (Some(st), Some(et)) => {
            let start_dt = NaiveDateTime::new(sched.start_date, st);
            let mut end_dt = NaiveDateTime::new(end_date, et);
            if end_dt <= start_dt {
                end_dt = start_dt + chrono::Duration::minutes(30);
            }
            out.push_str(&format!(
                "DTSTART:{}\r\n",
                start_dt.format("%Y%m%dT%H%M%S")
            ));
            out.push_str(&format!("DTEND:{}\r\n", end_dt.format("%Y%m%dT%H%M%S")));
        }
        (Some(st), None) => {
            let start_dt = NaiveDateTime::new(sched.start_date, st);
            let end_dt = if end_date > sched.start_date {
                NaiveDateTime::new(end_date, st)
            } else {
                start_dt + chrono::Duration::hours(1)
            };
            out.push_str(&format!(
                "DTSTART:{}\r\n",
                start_dt.format("%Y%m%dT%H%M%S")
            ));
            out.push_str(&format!("DTEND:{}\r\n", end_dt.format("%Y%m%dT%H%M%S")));
        }
        (None, _) => {
            // All-day (or multi-day all-day): RFC 5545 DTEND is exclusive (+1 day).
            let excl_end = checked_shift_days(end_date, 1).unwrap_or(end_date);
            out.push_str(&format!(
                "DTSTART;VALUE=DATE:{}\r\n",
                sched.start_date.format("%Y%m%d")
            ));
            out.push_str(&format!(
                "DTEND;VALUE=DATE:{}\r\n",
                excl_end.format("%Y%m%d")
            ));
        }
    }

    let summary = if title.trim().is_empty() {
        "Untitled event"
    } else {
        title.trim()
    };
    out.push_str(&format!("SUMMARY:{}\r\n", ics_escape(summary)));
    if let Some(desc) = description.map(str::trim).filter(|d| !d.is_empty()) {
        out.push_str(&format!("DESCRIPTION:{}\r\n", ics_escape(desc)));
    }
    out.push_str("END:VEVENT\r\n");
    out
}

/// Export a single event to a valid RFC 5545 `.ics` document.
pub fn export_event_to_ics(
    title: &str,
    sched: &EventSchedule,
    description: Option<&str>,
) -> String {
    let uid = format!(
        "komma-{}-{}@komma.local",
        sched.start_date.format("%Y%m%d"),
        Utc::now().timestamp_millis()
    );
    let mut out = String::new();
    out.push_str("BEGIN:VCALENDAR\r\n");
    out.push_str("VERSION:2.0\r\n");
    out.push_str("PRODID:-//Komma//Calendar//EN\r\n");
    out.push_str("CALSCALE:GREGORIAN\r\n");
    out.push_str(&format_vevent(&uid, title, sched, description));
    out.push_str("END:VCALENDAR\r\n");
    out
}

/// Export multiple scheduled `HomeEventItem`s into a single RFC 5545 `.ics` calendar file.
pub fn export_events_to_ics(items: &[HomeEventItem], cal_name: &str) -> String {
    let mut out = String::new();
    out.push_str("BEGIN:VCALENDAR\r\n");
    out.push_str("VERSION:2.0\r\n");
    out.push_str("PRODID:-//Komma//Calendar//EN\r\n");
    out.push_str("CALSCALE:GREGORIAN\r\n");
    out.push_str(&format!("X-WR-CALNAME:{}\r\n", ics_escape(cal_name)));
    for (idx, item) in items.iter().enumerate() {
        let Some(sched) = item.schedule.as_ref() else {
            continue;
        };
        let uid = format!(
            "komma-{}-{idx}-{}@komma.local",
            sched.start_date.format("%Y%m%d"),
            Utc::now().timestamp()
        );
        let desc = item
            .container_name
            .as_deref()
            .map(|c| format!("From Komma ({c})"));
        out.push_str(&format_vevent(&uid, &item.title, sched, desc.as_deref()));
    }
    out.push_str("END:VCALENDAR\r\n");
    out
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// Build a zero-OAuth Google Calendar "Add Event" template URL.
pub fn google_calendar_url(
    title: &str,
    sched: &EventSchedule,
    details: Option<&str>,
) -> String {
    let end_date = sched.effective_end_date();
    let dates = match (sched.start_time, sched.end_time) {
        (Some(st), Some(et)) => {
            let start_dt = NaiveDateTime::new(sched.start_date, st);
            let mut end_dt = NaiveDateTime::new(end_date, et);
            if end_dt <= start_dt {
                end_dt = start_dt + chrono::Duration::minutes(30);
            }
            format!(
                "{}/{}",
                start_dt.format("%Y%m%dT%H%M%S"),
                end_dt.format("%Y%m%dT%H%M%S")
            )
        }
        (Some(st), None) => {
            let start_dt = NaiveDateTime::new(sched.start_date, st);
            let end_dt = if end_date > sched.start_date {
                NaiveDateTime::new(end_date, st)
            } else {
                start_dt + chrono::Duration::hours(1)
            };
            format!(
                "{}/{}",
                start_dt.format("%Y%m%dT%H%M%S"),
                end_dt.format("%Y%m%dT%H%M%S")
            )
        }
        (None, _) => {
            let excl_end = checked_shift_days(end_date, 1).unwrap_or(end_date);
            format!(
                "{}/{}",
                sched.start_date.format("%Y%m%d"),
                excl_end.format("%Y%m%d")
            )
        }
    };
    let summary = if title.trim().is_empty() {
        "Untitled event"
    } else {
        title.trim()
    };
    let mut url = format!(
        "https://calendar.google.com/calendar/render?action=TEMPLATE&text={}&dates={}",
        percent_encode(summary),
        dates
    );
    if let Some(d) = details.map(str::trim).filter(|d| !d.is_empty()) {
        url.push_str("&details=");
        url.push_str(&percent_encode(d));
    }
    url
}

// ---------- RFC 5545 Parser ----------

fn ics_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(',') => out.push(','),
                Some(';') => out.push(';'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn unfold_ics_lines(raw: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches('\r');
        if (line.starts_with(' ') || line.starts_with('\t')) && !lines.is_empty() {
            if let Some(last) = lines.last_mut() {
                last.push_str(&line[1..]);
            }
        } else {
            lines.push(line.to_string());
        }
    }
    lines
}

#[derive(Clone, Copy, Debug)]
enum IcsDateTime {
    DateOnly(NaiveDate),
    LocalDateTime(NaiveDate, NaiveTime),
}

fn parse_ics_datetime(params: &str, value: &str) -> Option<IcsDateTime> {
    let v = value.trim();
    let is_date_only = params.to_ascii_uppercase().contains("VALUE=DATE")
        && !params.to_ascii_uppercase().contains("VALUE=DATE-TIME");

    if is_date_only || (v.len() == 8 && v.bytes().all(|b| b.is_ascii_digit())) {
        let y: i32 = v.get(0..4)?.parse().ok()?;
        let m: u32 = v.get(4..6)?.parse().ok()?;
        let d: u32 = v.get(6..8)?.parse().ok()?;
        return Some(IcsDateTime::DateOnly(NaiveDate::from_ymd_opt(y, m, d)?));
    }

    // YYYYMMDDTHHMMSS or YYYYMMDDTHHMMSSZ
    let (core, is_utc) = match v.strip_suffix('Z').or_else(|| v.strip_suffix('z')) {
        Some(c) => (c, true),
        None => (v, false),
    };
    let (d_part, t_part) = core.split_once('T').or_else(|| core.split_once('t'))?;
    if d_part.len() < 8 || t_part.len() < 4 {
        return None;
    }
    let y: i32 = d_part.get(0..4)?.parse().ok()?;
    let m: u32 = d_part.get(4..6)?.parse().ok()?;
    let d: u32 = d_part.get(6..8)?.parse().ok()?;
    let hh: u32 = t_part.get(0..2)?.parse().ok()?;
    let mm: u32 = t_part.get(2..4)?.parse().ok()?;
    let ss: u32 = t_part.get(4..6).and_then(|s| s.parse().ok()).unwrap_or(0);

    let nd = NaiveDate::from_ymd_opt(y, m, d)?;
    let nt = NaiveTime::from_hms_opt(hh.min(23), mm.min(59), ss.min(59))?;
    let ndt = NaiveDateTime::new(nd, nt);

    if is_utc {
        let utc_dt = Utc.from_utc_datetime(&ndt);
        let local_dt = utc_dt.with_timezone(&Local);
        Some(IcsDateTime::LocalDateTime(
            local_dt.date_naive(),
            NaiveTime::from_hms_opt(local_dt.hour(), local_dt.minute(), 0)?,
        ))
    } else {
        Some(IcsDateTime::LocalDateTime(
            nd,
            NaiveTime::from_hms_opt(nt.hour(), nt.minute(), 0)?,
        ))
    }
}

fn parse_ics_duration_secs(raw: &str) -> Option<i64> {
    let s = raw.trim().to_ascii_uppercase();
    let s = s.strip_prefix('+').unwrap_or(&s);
    if s.starts_with('-') {
        return None;
    }
    let body = s.strip_prefix('P')?;
    let mut total: i64 = 0;
    let mut num: i64 = 0;
    let mut in_time = false;
    for ch in body.chars() {
        if ch == 'T' {
            in_time = true;
        } else if let Some(d) = ch.to_digit(10) {
            num = num.saturating_mul(10).saturating_add(d as i64);
        } else {
            match (in_time, ch) {
                (false, 'W') => total = total.saturating_add(num * 7 * 86400),
                (false, 'D') => total = total.saturating_add(num * 86400),
                (true, 'H') => total = total.saturating_add(num * 3600),
                (true, 'M') => total = total.saturating_add(num * 60),
                (true, 'S') => total = total.saturating_add(num),
                _ => {}
            }
            num = 0;
        }
    }
    (total > 0).then_some(total)
}

/// Parse an RFC 5545 `.ics` string into calendar metadata and events.
pub fn parse_ics(raw: &str) -> FetchedIcsFeed {
    let lines = unfold_ics_lines(raw);
    let mut cal_name: Option<String> = None;
    let mut events: Vec<ParsedIcsEvent> = Vec::new();

    let mut in_vevent = false;
    let mut uid = String::new();
    let mut summary = String::new();
    let mut location = String::new();
    let mut description = String::new();
    let mut status = String::new();
    let mut dtstart: Option<IcsDateTime> = None;
    let mut dtend: Option<IcsDateTime> = None;
    let mut duration_secs: Option<i64> = None;

    for line in lines {
        let upper = line.to_ascii_uppercase();
        if upper == "BEGIN:VEVENT" {
            in_vevent = true;
            uid.clear();
            summary.clear();
            location.clear();
            description.clear();
            status.clear();
            dtstart = None;
            dtend = None;
            duration_secs = None;
            continue;
        }
        if upper == "END:VEVENT" {
            if in_vevent {
                in_vevent = false;
                if status.eq_ignore_ascii_case("CANCELLED") {
                    continue;
                }
                let Some(start) = dtstart else {
                    continue;
                };
                let schedule = match start {
                    IcsDateTime::DateOnly(sd) => {
                        let ed = match dtend {
                            Some(IcsDateTime::DateOnly(end_excl)) => {
                                let incl = checked_shift_days(end_excl, -1).unwrap_or(sd);
                                (incl > sd).then_some(incl)
                            }
                            Some(IcsDateTime::LocalDateTime(end_d, _)) => (end_d > sd).then_some(end_d),
                            None => duration_secs.and_then(|secs| {
                                let days = (secs / 86400).max(1) - 1;
                                (days > 0).then(|| checked_shift_days(sd, days).unwrap_or(sd))
                            }),
                        };
                        EventSchedule {
                            start_date: sd,
                            start_time: None,
                            end_date: ed,
                            end_time: None,
                        }
                    }
                    IcsDateTime::LocalDateTime(sd, st) => {
                        let (ed, et) = match dtend {
                            Some(IcsDateTime::LocalDateTime(end_d, end_t)) => {
                                if end_d > sd && end_t == NaiveTime::from_hms_opt(0, 0, 0).unwrap() {
                                    // Midnight end on next day -> clamp to 23:59 on start/prev day
                                    let prev = checked_shift_days(end_d, -1).unwrap_or(sd);
                                    (
                                        (prev > sd).then_some(prev),
                                        NaiveTime::from_hms_opt(23, 59, 0),
                                    )
                                } else {
                                    ((end_d > sd).then_some(end_d), Some(end_t))
                                }
                            }
                            Some(IcsDateTime::DateOnly(end_d)) => ((end_d > sd).then_some(end_d), None),
                            None => {
                                if let Some(secs) = duration_secs {
                                    let start_dt = NaiveDateTime::new(sd, st);
                                    let end_dt = start_dt + chrono::Duration::seconds(secs);
                                    (
                                        (end_dt.date() > sd).then_some(end_dt.date()),
                                        NaiveTime::from_hms_opt(
                                            end_dt.time().hour(),
                                            end_dt.time().minute(),
                                            0,
                                        ),
                                    )
                                } else {
                                    (None, None)
                                }
                            }
                        };
                        EventSchedule {
                            start_date: sd,
                            start_time: Some(st),
                            end_date: ed,
                            end_time: et,
                        }
                    }
                };
                let final_title = if summary.trim().is_empty() {
                    "Untitled event".to_string()
                } else {
                    summary.trim().to_string()
                };
                let final_uid = if uid.trim().is_empty() {
                    format!("{}-{}", schedule.to_tag_string(), final_title)
                } else {
                    uid.trim().to_string()
                };
                events.push(ParsedIcsEvent {
                    uid: final_uid,
                    title: final_title,
                    schedule,
                    location: location.trim().to_string(),
                    description: description.trim().to_string(),
                });
            }
            continue;
        }

        let Some((lhs, val)) = line.split_once(':') else {
            continue;
        };
        let (prop, params) = lhs.split_once(';').unwrap_or((lhs, ""));
        let prop_up = prop.trim().to_ascii_uppercase();

        if !in_vevent {
            if prop_up == "X-WR-CALNAME" && cal_name.is_none() {
                let n = ics_unescape(val).trim().to_string();
                if !n.is_empty() {
                    cal_name = Some(n);
                }
            }
            continue;
        }

        match prop_up.as_str() {
            "UID" => uid = val.trim().to_string(),
            "SUMMARY" => summary = ics_unescape(val),
            "LOCATION" => location = ics_unescape(val),
            "DESCRIPTION" => description = ics_unescape(val),
            "STATUS" => status = val.trim().to_string(),
            "DTSTART" => dtstart = parse_ics_datetime(params, val),
            "DTEND" => dtend = parse_ics_datetime(params, val),
            "DURATION" => duration_secs = parse_ics_duration_secs(val),
            _ => {}
        }
    }

    FetchedIcsFeed { cal_name, events }
}

/// Fetch an `.ics` feed from an `https://`, `http://`, `webcal://`, or local file path.
pub fn fetch_ics_feed(raw_url: &str) -> Result<FetchedIcsFeed, String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err("URL or file path is empty".to_string());
    }

    // Local file path or file:// URL (100% offline!)
    if let Some(file_path) = trimmed.strip_prefix("file://") {
        let p = file_path.trim_start_matches('/');
        let text = std::fs::read_to_string(p)
            .or_else(|_| std::fs::read_to_string(file_path))
            .map_err(|e| format!("Could not read local .ics file: {e}"))?;
        return Ok(parse_ics(&text));
    }
    if Path::new(trimmed).exists() {
        let text = std::fs::read_to_string(trimmed)
            .map_err(|e| format!("Could not read local .ics file: {e}"))?;
        return Ok(parse_ics(&text));
    }

    let url = if let Some(rest) = trimmed.strip_prefix("webcal://") {
        format!("https://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("webcals://") {
        format!("https://{rest}")
    } else if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_string()
    } else {
        return Err("Enter an https://, webcal://, or local .ics file path".to_string());
    };

    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .build();
    let agent: ureq::Agent = config.into();
    let mut resp = agent
        .get(&url)
        .header("User-Agent", "Komma/1.0 (iCalendar)")
        .call()
        .map_err(|e| format!("Could not fetch feed: {e}"))?;

    let mut body = String::new();
    resp.body_mut()
        .as_reader()
        .take(8 * 1024 * 1024)
        .read_to_string(&mut body)
        .map_err(|e| format!("Failed reading calendar feed: {e}"))?;

    if !body.contains("BEGIN:VCALENDAR") {
        return Err("Response is not a valid iCalendar (.ics) feed".to_string());
    }

    Ok(parse_ics(&body))
}

// ---------- OS Export / Open Helpers ----------

fn sanitize_filename(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else if ch.is_whitespace() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "komma-event".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Write `.ics` to the user's Downloads folder (falling back to temp dir) and return its path.
pub fn write_ics_file(filename_hint: &str, ics_content: &str) -> Result<PathBuf, String> {
    let base_dir = dirs::download_dir()
        .or_else(dirs::desktop_dir)
        .unwrap_or_else(std::env::temp_dir);
    let _ = std::fs::create_dir_all(&base_dir);
    let slug = sanitize_filename(filename_hint);
    let path = base_dir.join(format!("{slug}.ics"));
    std::fs::write(&path, ics_content).map_err(|e| format!("Could not write .ics file: {e}"))?;
    Ok(path)
}

/// Open a local `.ics` file or `https://` URL with the OS default handler (Calendar app / browser).
pub fn open_with_os(target: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", target])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Could not open target: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(target)
            .spawn()
            .map_err(|e| format!("Could not open target: {e}"))?;
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map_err(|e| format!("Could not open target: {e}"))?;
    }
    Ok(())
}
