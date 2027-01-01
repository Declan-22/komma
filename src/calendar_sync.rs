//! Local-first iCalendar (RFC 5545 `.ics`) export, import, and opt-in read-only URL feed sync.
//!
//! - Export & local file import work 100% offline with zero network calls.
//! - URL feed subscriptions are strictly opt-in, pull-only (0 bytes uploaded), and cached in SQLite
//!   so Coming Up continues working seamlessly offline.

use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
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

const MAX_ICS_DURATION_SECS: i64 = 100 * 365 * 86_400;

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
            num = num.checked_mul(10)?.checked_add(i64::from(d))?;
        } else {
            let unit_secs = match (in_time, ch) {
                (false, 'W') => num.checked_mul(7 * 86_400)?,
                (false, 'D') => num.checked_mul(86_400)?,
                (true, 'H') => num.checked_mul(3_600)?,
                (true, 'M') => num.checked_mul(60)?,
                (true, 'S') => num,
                _ => 0,
            };
            total = total.checked_add(unit_secs)?;
            if total > MAX_ICS_DURATION_SECS {
                return None;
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
                                if let Some(end_dt) = duration_secs
                                    .and_then(chrono::TimeDelta::try_seconds)
                                    .and_then(|delta| {
                                        NaiveDateTime::new(sd, st).checked_add_signed(delta)
                                    })
                                {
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

const MAX_ICS_BYTES: u64 = 8 * 1024 * 1024;
const MAX_REDIRECT_HOPS: usize = 5;
pub const MAX_CONCURRENT_FEED_SYNCS: usize = 4;
const FEED_FETCH_TIMEOUT: Duration = Duration::from_secs(15);

static SHARED_HTTP_AGENT: OnceLock<ureq::Agent> = OnceLock::new();

fn build_http_agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(FEED_FETCH_TIMEOUT))
        .https_only(true)
        .max_redirects(0)
        .build();
    ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::default(),
        PublicIpResolver::default(),
    )
}

/// Shared, thread-safe HTTP agent with connection pooling and a 15-second global timeout.
pub fn shared_http_agent() -> ureq::Agent {
    SHARED_HTTP_AGENT.get_or_init(build_http_agent).clone()
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    if ip.is_unspecified()
        || a == 0 // 0.0.0.0/8 ("this network", RFC 1122)
        || ip.is_loopback() // 127.0.0.0/8
        || ip.is_private() // 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16
        || ip.is_link_local() // 169.254.0.0/16
        || ip.is_multicast() // 224.0.0.0/4
        || ip.is_broadcast() // 255.255.255.255
        || ip.is_documentation() // 192.0.2.0/24, 198.51.100.0/24, 203.0.113.0/24
        || (a == 100 && (b & 0b1100_0000) == 64) // 100.64.0.0/10 (CGNAT / Shared Address Space)
        || (a == 192 && b == 0 && c == 0) // 192.0.0.0/24 (IETF Protocol Assignments)
        || (a == 198 && (b == 18 || b == 19)) // 198.18.0.0/15 (Benchmarking)
        || a >= 240
    // 240.0.0.0/4 (Reserved for future use)
    {
        return false;
    }
    true
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_ipv4(v4);
    }
    if ip.to_ipv4().is_some() {
        // Covers ::, ::1, and deprecated IPv4-compatible ::/96.
        return false;
    }
    let segs = ip.segments();
    // NAT64 well-known prefix 64:ff9b::/96 embeds an IPv4 address in the last 32 bits.
    if segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2..6] == [0, 0, 0, 0] {
        let v4 = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            (segs[6] & 0xff) as u8,
            (segs[7] >> 8) as u8,
            (segs[7] & 0xff) as u8,
        );
        return is_public_ipv4(v4);
    }
    if ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || ip.is_unique_local() // fc00::/7
        || ip.is_unicast_link_local() // fe80::/10
        || (segs[0] & 0xffc0) == 0xfec0 // fec0::/10 (deprecated site-local)
        || (segs[0] == 0x2001 && segs[1] == 0x0db8)
    // 2001:db8::/32 (documentation)
    {
        return false;
    }
    true
}

pub(crate) fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

#[derive(Debug, Default)]
pub(crate) struct PublicIpResolver {
    inner: ureq::unversioned::resolver::DefaultResolver,
}

impl ureq::unversioned::resolver::Resolver for PublicIpResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let addrs = self.inner.resolve(uri, config, timeout)?;
        for addr in addrs.iter() {
            if !is_public_ip(addr.ip()) {
                return Err(ureq::Error::Io(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("Blocked non-public IP address: {}", addr.ip()),
                )));
            }
        }
        Ok(addrs)
    }
}

fn strip_ascii_prefix_ignore_case<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    if input.len() < prefix.len() {
        return None;
    }
    let (head, tail) = input.split_at(prefix.len());
    if head.eq_ignore_ascii_case(prefix) {
        Some(tail)
    } else {
        None
    }
}

fn validate_https_url(raw_url: &str) -> Result<ureq::http::Uri, String> {
    let without_fragment = raw_url.split('#').next().unwrap_or(raw_url);
    if strip_ascii_prefix_ignore_case(without_fragment, "https://").is_none() {
        return Err("Only https:// calendar feed URLs are allowed".to_string());
    }
    let uri: ureq::http::Uri = without_fragment
        .parse()
        .map_err(|_| "Invalid calendar feed URL".to_string())?;

    let scheme = uri
        .scheme_str()
        .ok_or_else(|| "Calendar feed URL must use https://".to_string())?;
    if !scheme.eq_ignore_ascii_case("https") {
        return Err("Only https:// calendar feed URLs are allowed".to_string());
    }

    let host = uri
        .host()
        .ok_or_else(|| "Calendar feed URL is missing a host".to_string())?;
    if host.is_empty() {
        return Err("Calendar feed URL is missing a host".to_string());
    }

    let unbracketed = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    let ip_candidate = unbracketed.split('%').next().unwrap_or(unbracketed);
    if let Ok(ip) = ip_candidate.parse::<IpAddr>()
        && !is_public_ip(ip)
    {
        return Err(format!(
            "Calendar feed host resolves to a non-public IP address ({ip})"
        ));
    }

    Ok(uri)
}

fn has_uri_scheme(s: &str) -> bool {
    let Some(colon_idx) = s.find(':') else {
        return false;
    };
    if colon_idx == 0 {
        return false;
    }
    let scheme = &s[..colon_idx];
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn resolve_redirect_url(current: &ureq::http::Uri, location: &str) -> Result<String, String> {
    let loc = location.trim();
    if loc.is_empty() {
        return Err("Redirect response missing Location header".to_string());
    }
    let loc = loc.split('#').next().unwrap_or(loc);

    let candidate = if loc.starts_with("//") {
        format!("https:{loc}")
    } else if has_uri_scheme(loc) {
        loc.to_string()
    } else {
        let authority = current
            .authority()
            .ok_or_else(|| "Current calendar feed URL is missing a host".to_string())?;
        if loc.starts_with('/') {
            format!("https://{authority}{loc}")
        } else if loc.starts_with('?') {
            format!("https://{authority}{}{loc}", current.path())
        } else {
            let base_path = current.path();
            let dir = match base_path.rfind('/') {
                Some(idx) => &base_path[..=idx],
                None => "/",
            };
            format!("https://{authority}{dir}{loc}")
        }
    };

    let validated = validate_https_url(&candidate)?;
    Ok(validated.to_string())
}

enum FetchStepResponse {
    Redirect(String),
    Body(String),
}

fn fetch_https_with_redirects<F>(initial_url: &str, mut fetch_once: F) -> Result<String, String>
where
    F: FnMut(&str) -> Result<FetchStepResponse, String>,
{
    let mut current_uri = validate_https_url(initial_url)?;
    let mut current_url = current_uri.to_string();

    for hop in 0..=MAX_REDIRECT_HOPS {
        match fetch_once(&current_url)? {
            FetchStepResponse::Body(body) => return Ok(body),
            FetchStepResponse::Redirect(location) => {
                if hop == MAX_REDIRECT_HOPS {
                    return Err("Too many redirects while fetching calendar feed".to_string());
                }
                current_url = resolve_redirect_url(&current_uri, &location)?;
                current_uri = validate_https_url(&current_url)?;
            }
        }
    }

    Err("Too many redirects while fetching calendar feed".to_string())
}

fn fetch_https_ics_body(initial_url: &str, agent: &ureq::Agent) -> Result<String, String> {
    fetch_https_with_redirects(initial_url, |url| {
        let mut resp = agent
            .get(url)
            .header("User-Agent", "Komma/1.0 (iCalendar)")
            .call()
            .map_err(|e| format!("Could not fetch feed: {e}"))?;

        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let location = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| "Redirect response missing valid Location header".to_string())?
                .to_string();
            return Ok(FetchStepResponse::Redirect(location));
        }

        let mut bytes = Vec::new();
        resp.body_mut()
            .as_reader()
            .take(MAX_ICS_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Failed reading calendar feed: {e}"))?;

        if bytes.len() as u64 > MAX_ICS_BYTES {
            return Err("Calendar feed exceeds 8 MiB size limit".to_string());
        }

        let body = String::from_utf8(bytes)
            .map_err(|e| format!("Failed reading calendar feed: {e}"))?;
        Ok(FetchStepResponse::Body(body))
    })
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_windows_drive_prefix(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn file_uri_to_path(uri: &str) -> Result<PathBuf, String> {
    let rest = strip_ascii_prefix_ignore_case(uri, "file://")
        .ok_or_else(|| "Invalid file:// URI".to_string())?;
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);

    let raw_path = if let Some(after_localhost) = strip_ascii_prefix_ignore_case(rest, "localhost/")
    {
        format!("/{after_localhost}")
    } else if rest.starts_with('/') {
        rest.to_string()
    } else if is_windows_drive_prefix(rest) {
        rest.to_string()
    } else {
        return Err("Remote hosts are not supported in file:// URIs".to_string());
    };

    let decoded = percent_decode_utf8(&raw_path);
    let normalized = if let Some(stripped) = decoded.strip_prefix('/')
        && is_windows_drive_prefix(stripped)
    {
        stripped
    } else {
        decoded.as_str()
    };

    if normalized.is_empty() {
        return Err("Local .ics file path is empty".to_string());
    }
    Ok(PathBuf::from(normalized))
}

fn read_local_ics_file(path: &Path) -> Result<String, String> {
    // Check metadata before opening so special files like Unix FIFOs do not block on open().
    let pre_meta = std::fs::metadata(path)
        .map_err(|e| format!("Could not read local .ics file: {e}"))?;
    if !pre_meta.is_file() {
        return Err("Local .ics path must be a regular file".to_string());
    }
    if pre_meta.len() > MAX_ICS_BYTES {
        return Err("Local .ics file exceeds 8 MiB size limit".to_string());
    }

    let file =
        std::fs::File::open(path).map_err(|e| format!("Could not read local .ics file: {e}"))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("Could not read local .ics file: {e}"))?;
    if !meta.is_file() {
        return Err("Local .ics path must be a regular file".to_string());
    }
    if meta.len() > MAX_ICS_BYTES {
        return Err("Local .ics file exceeds 8 MiB size limit".to_string());
    }

    let mut bytes = Vec::new();
    file.take(MAX_ICS_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Could not read local .ics file: {e}"))?;

    if bytes.len() as u64 > MAX_ICS_BYTES {
        return Err("Local .ics file exceeds 8 MiB size limit".to_string());
    }

    String::from_utf8(bytes).map_err(|e| format!("Could not read local .ics file: {e}"))
}

/// Fetch an `.ics` feed from an `https://`, `webcal://`, `webcals://`, or local file path
/// using the shared pooled HTTP agent.
pub fn fetch_ics_feed(raw_url: &str) -> Result<FetchedIcsFeed, String> {
    fetch_ics_feed_with_agent(raw_url, &shared_http_agent())
}

/// Fetch an `.ics` feed from an `https://`, `webcal://`, `webcals://`, or local file path
/// using a caller-supplied `ureq::Agent` so concurrent requests share TCP/TLS connection pools.
pub fn fetch_ics_feed_with_agent(
    raw_url: &str,
    agent: &ureq::Agent,
) -> Result<FetchedIcsFeed, String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err("URL or file path is empty".to_string());
    }

    // Local file path or file:// URL (100% offline!)
    if strip_ascii_prefix_ignore_case(trimmed, "file://").is_some() {
        let path = file_uri_to_path(trimmed)?;
        let text = read_local_ics_file(&path)?;
        return Ok(parse_ics(&text));
    }
    if Path::new(trimmed).exists() {
        let text = read_local_ics_file(Path::new(trimmed))?;
        return Ok(parse_ics(&text));
    }

    let url = if let Some(rest) = strip_ascii_prefix_ignore_case(trimmed, "webcal://") {
        format!("https://{rest}")
    } else if let Some(rest) = strip_ascii_prefix_ignore_case(trimmed, "webcals://") {
        format!("https://{rest}")
    } else if let Some(rest) = strip_ascii_prefix_ignore_case(trimmed, "https://") {
        format!("https://{rest}")
    } else {
        return Err("Enter an https://, webcal://, or local .ics file path".to_string());
    };

    let body = fetch_https_ics_body(&url, agent)?;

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_path(suffix: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "komma_cal_sync_test_{}_{}_{}",
            std::process::id(),
            id,
            suffix
        ))
    }

    const SAMPLE_ICS: &str = "BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
X-WR-CALNAME:Test Calendar\r\n\
BEGIN:VEVENT\r\n\
UID:evt-1@example.com\r\n\
DTSTART:20260501T100000Z\r\n\
DTEND:20260501T110000Z\r\n\
SUMMARY:Team Sync\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

    #[test]
    fn rejects_cleartext_http_urls() {
        for url in [
            "http://example.com/calendar.ics",
            "HTTP://example.com/calendar.ics",
            "http://127.0.0.1:8080/calendar.ics",
            "ftp://example.com/calendar.ics",
        ] {
            let err = fetch_ics_feed(url).expect_err(&format!("expected {url} to be rejected"));
            assert!(
                err.contains("https://"),
                "expected clear https:// guidance for {url}, got: {err}"
            );
        }
    }

    #[test]
    fn rejects_loopback_private_link_local_and_mapped_ips() {
        let blocked = [
            "127.0.0.1",
            "127.255.255.254",
            "169.254.169.254",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fc00::1",
            "fd12:3456:789a::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:10.0.0.1",
            "64:ff9b::127.0.0.1",
            "64:ff9b::169.254.169.254",
        ];
        for ip_str in blocked {
            let ip: IpAddr = ip_str.parse().unwrap();
            assert!(!is_public_ip(ip), "expected {ip_str} to be blocked");
        }

        let allowed = [
            "93.184.216.34",
            "1.1.1.1",
            "8.8.8.8",
            "2606:2800:220:1:248:1893:25c8:1946",
            "::ffff:93.184.216.34",
            "64:ff9b::93.184.216.34",
        ];
        for ip_str in allowed {
            let ip: IpAddr = ip_str.parse().unwrap();
            assert!(is_public_ip(ip), "expected {ip_str} to be allowed");
        }
    }

    #[test]
    fn fetch_ics_feed_rejects_loopback_and_private_ip_urls() {
        for url in [
            "https://127.0.0.1/cal.ics",
            "https://169.254.169.254/latest/meta-data/",
            "https://10.0.0.1/cal.ics",
            "https://[::1]/cal.ics",
            "https://[::ffff:127.0.0.1]/cal.ics",
            "https://[::ffff:169.254.169.254]/cal.ics",
            "webcal://127.0.0.1/cal.ics",
            "webcals://10.0.0.1/cal.ics",
        ] {
            let err = fetch_ics_feed(url).expect_err(&format!("expected {url} to be rejected"));
            assert!(
                err.contains("non-public IP"),
                "expected non-public IP error for {url}, got: {err}"
            );
        }
    }

    #[test]
    fn rejects_https_to_http_and_private_ip_redirects() {
        let err = fetch_https_with_redirects("https://example.com/feed.ics", |url| {
            assert_eq!(url, "https://example.com/feed.ics");
            Ok(FetchStepResponse::Redirect(
                "http://example.com/downgraded.ics".to_string(),
            ))
        })
        .expect_err("expected https -> http redirect to be rejected");
        assert!(err.contains("https://"), "unexpected error: {err}");

        let err = fetch_https_with_redirects("https://example.com/feed.ics", |_| {
            Ok(FetchStepResponse::Redirect(
                "https://169.254.169.254/latest/meta-data/".to_string(),
            ))
        })
        .expect_err("expected redirect to metadata IP to be rejected");
        assert!(err.contains("non-public IP"), "unexpected error: {err}");

        let err = fetch_https_with_redirects("https://example.com/feed.ics", |_| {
            Ok(FetchStepResponse::Redirect(
                "https://[::1]/secret.ics".to_string(),
            ))
        })
        .expect_err("expected redirect to IPv6 loopback to be rejected");
        assert!(err.contains("non-public IP"), "unexpected error: {err}");

        let err = fetch_https_with_redirects("https://example.com/feed.ics", |_| {
            Ok(FetchStepResponse::Redirect("file:///etc/passwd".to_string()))
        })
        .expect_err("expected redirect to file:// to be rejected");
        assert!(err.contains("https://"), "unexpected error: {err}");
    }

    #[test]
    fn follows_valid_https_and_relative_redirects_up_to_hop_limit() {
        let mut seen = Vec::new();
        let body = fetch_https_with_redirects("https://example.com/calendars/a.ics", |url| {
            seen.push(url.to_string());
            match seen.len() {
                1 => Ok(FetchStepResponse::Redirect("/v2/b.ics".to_string())),
                2 => Ok(FetchStepResponse::Redirect("c.ics".to_string())),
                3 => Ok(FetchStepResponse::Redirect(
                    "//cdn.example.com/final.ics".to_string(),
                )),
                _ => Ok(FetchStepResponse::Body(SAMPLE_ICS.to_string())),
            }
        })
        .expect("expected valid HTTPS redirects to succeed");

        assert_eq!(body, SAMPLE_ICS);
        assert_eq!(
            seen,
            vec![
                "https://example.com/calendars/a.ics",
                "https://example.com/v2/b.ics",
                "https://example.com/v2/c.ics",
                "https://cdn.example.com/final.ics",
            ]
        );

        let err = fetch_https_with_redirects("https://example.com/loop.ics", |_| {
            Ok(FetchStepResponse::Redirect("/loop.ics".to_string()))
        })
        .expect_err("expected redirect loop to fail after MAX_REDIRECT_HOPS");
        assert!(err.contains("Too many redirects"), "unexpected error: {err}");
    }

    #[test]
    fn local_file_reads_succeed_within_limit_and_reject_oversized_or_non_regular() {
        // Valid regular file (both raw path and file:// URI)
        let valid_path = unique_temp_path("valid.ics");
        std::fs::write(&valid_path, SAMPLE_ICS).unwrap();

        let feed = fetch_ics_feed(valid_path.to_str().unwrap())
            .expect("expected valid local .ics file to succeed");
        assert_eq!(feed.cal_name.as_deref(), Some("Test Calendar"));
        assert_eq!(feed.events.len(), 1);
        assert_eq!(feed.events[0].title, "Team Sync");

        let file_uri = if cfg!(windows) {
            format!("file:///{}", valid_path.to_string_lossy().replace('\\', "/"))
        } else {
            format!("file://{}", valid_path.to_string_lossy())
        };
        let feed_via_uri =
            fetch_ics_feed(&file_uri).expect("expected valid file:// URI to succeed");
        assert_eq!(feed_via_uri.events.len(), 1);
        let _ = std::fs::remove_file(&valid_path);

        // Oversized regular file (> 8 MiB)
        let oversized_path = unique_temp_path("oversized.ics");
        {
            let mut f = std::fs::File::create(&oversized_path).unwrap();
            let chunk = vec![b'A'; 64 * 1024];
            for _ in 0..128 {
                f.write_all(&chunk).unwrap();
            }
            f.write_all(b"X").unwrap(); // 8 MiB + 1 byte
        }
        let err = fetch_ics_feed(oversized_path.to_str().unwrap())
            .expect_err("expected > 8 MiB local file to be rejected");
        assert!(err.contains("8 MiB"), "unexpected error: {err}");
        let _ = std::fs::remove_file(&oversized_path);

        // Directory (non-regular file)
        let dir_path = unique_temp_path("dir");
        std::fs::create_dir_all(&dir_path).unwrap();
        let err = fetch_ics_feed(dir_path.to_str().unwrap())
            .expect_err("expected directory to be rejected");
        assert!(err.contains("regular file"), "unexpected error: {err}");
        let _ = std::fs::remove_dir(&dir_path);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_unix_fifo_without_blocking() {
        let fifo_path = unique_temp_path("pipe.ics");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo_path)
            .status()
            .expect("mkfifo should be available on unix");
        assert!(status.success());

        let err = fetch_ics_feed(fifo_path.to_str().unwrap())
            .expect_err("expected FIFO to be rejected");
        assert!(err.contains("regular file"), "unexpected error: {err}");

        let _ = std::fs::remove_file(&fifo_path);
    }

    #[test]
    fn public_ip_resolver_blocks_localhost_resolution() {
        use ureq::unversioned::resolver::Resolver;
        use ureq::unversioned::transport::NextTimeout;

        let uri: ureq::http::Uri = "https://localhost/cal.ics".parse().unwrap();
        let config = ureq::config::Config::default();
        let err = PublicIpResolver::default()
            .resolve(&uri, &config, NextTimeout::default())
            .expect_err("expected localhost resolution to be blocked");
        assert!(
            err.to_string().contains("Blocked non-public IP address"),
            "unexpected resolver error: {err}"
        );

        let fetch_err = fetch_ics_feed("https://localhost/cal.ics")
            .expect_err("expected https://localhost/cal.ics to be blocked");
        assert!(
            fetch_err.contains("Blocked non-public IP address"),
            "unexpected fetch_ics_feed error: {fetch_err}"
        );
    }

    #[test]
    fn normalizes_file_uris_for_unix_and_windows() {
        assert_eq!(
            file_uri_to_path("file:///tmp/my%20cal.ics").unwrap(),
            PathBuf::from("/tmp/my cal.ics")
        );
        assert_eq!(
            file_uri_to_path("file://localhost/tmp/cal.ics").unwrap(),
            PathBuf::from("/tmp/cal.ics")
        );
        assert_eq!(
            file_uri_to_path("file:///C:/Users/Alice/cal.ics").unwrap(),
            PathBuf::from("C:/Users/Alice/cal.ics")
        );
        assert!(file_uri_to_path("file://evil.example/share/cal.ics").is_err());
    }

    #[test]
    fn parse_ics_duration_secs_handles_valid_and_overflow_inputs() {
        // Valid RFC 5545 durations
        assert_eq!(parse_ics_duration_secs("PT1H30M"), Some(5_400));
        assert_eq!(parse_ics_duration_secs("P2D"), Some(2 * 86_400));
        assert_eq!(parse_ics_duration_secs("P1W"), Some(7 * 86_400));
        assert_eq!(parse_ics_duration_secs("+PT45M"), Some(2_700));
        assert_eq!(
            parse_ics_duration_secs("P1DT2H3M4S"),
            Some(86_400 + 2 * 3_600 + 3 * 60 + 4)
        );
        assert_eq!(
            parse_ics_duration_secs(&format!("PT{MAX_ICS_DURATION_SECS}S")),
            Some(MAX_ICS_DURATION_SECS)
        );

        // Exceeds cap, multiplication overflow, digit overflow, chrono/NaiveDate bounds
        assert_eq!(
            parse_ics_duration_secs(&format!("PT{}S", MAX_ICS_DURATION_SECS + 1)),
            None
        );
        assert_eq!(parse_ics_duration_secs("P100000000000000W"), None);
        assert_eq!(parse_ics_duration_secs("PT999999999999999999H"), None);
        assert_eq!(parse_ics_duration_secs("P1000000000000000D"), None);
        assert_eq!(parse_ics_duration_secs("PT999999999999999999M"), None);
        assert_eq!(parse_ics_duration_secs("PT9999999999999999999S"), None);
        assert_eq!(parse_ics_duration_secs("PT10000000000000S"), None);

        // Negative, zero, and malformed durations
        assert_eq!(parse_ics_duration_secs("-PT1H"), None);
        assert_eq!(parse_ics_duration_secs("PT0S"), None);
        assert_eq!(parse_ics_duration_secs("P"), None);
        assert_eq!(parse_ics_duration_secs("PT"), None);
        assert_eq!(parse_ics_duration_secs("P123"), None);
        assert_eq!(parse_ics_duration_secs("P99999999999999999999999X"), None);
    }

    #[test]
    fn parse_ics_duration_is_panic_free_for_valid_and_extreme_values() {
        let make_ics = |dtstart: &str, duration: &str| {
            format!(
                "BEGIN:VCALENDAR\r\n\
                 VERSION:2.0\r\n\
                 BEGIN:VEVENT\r\n\
                 UID:dur-test@example.com\r\n\
                 DTSTART:{dtstart}\r\n\
                 DURATION:{duration}\r\n\
                 SUMMARY:Duration Test\r\n\
                 END:VEVENT\r\n\
                 END:VCALENDAR\r\n"
            )
        };

        // Normal LocalDateTime + PT1H30M
        let feed = parse_ics(&make_ics("20260101T100000", "PT1H30M"));
        assert_eq!(feed.events.len(), 1);
        let sched = &feed.events[0].schedule;
        assert_eq!(sched.start_date, NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());
        assert_eq!(sched.start_time, NaiveTime::from_hms_opt(10, 0, 0));
        assert_eq!(sched.end_date, None);
        assert_eq!(sched.end_time, NaiveTime::from_hms_opt(11, 30, 0));

        // Multi-day LocalDateTime + P2D
        let feed = parse_ics(&make_ics("20260101T100000", "P2D"));
        assert_eq!(feed.events.len(), 1);
        let sched = &feed.events[0].schedule;
        assert_eq!(sched.end_date, NaiveDate::from_ymd_opt(2026, 1, 3));
        assert_eq!(sched.end_time, NaiveTime::from_hms_opt(10, 0, 0));

        // Extreme durations fall back cleanly to (None, None) without panicking
        for bad_duration in [
            "PT10000000000000S",
            "P100000000000000W",
            "PT999999999999999999H",
            "PT9999999999999999999S",
            "-PT1H",
            "PT0S",
        ] {
            let feed = parse_ics(&make_ics("20260101T100000", bad_duration));
            assert_eq!(feed.events.len(), 1, "expected event for {bad_duration}");
            let sched = &feed.events[0].schedule;
            assert_eq!(sched.start_date, NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());
            assert_eq!(sched.start_time, NaiveTime::from_hms_opt(10, 0, 0));
            assert_eq!(sched.end_date, None, "unexpected end_date for {bad_duration}");
            assert_eq!(sched.end_time, None, "unexpected end_time for {bad_duration}");
        }

        // DTSTART near year 9999 with a positive duration does not panic
        let feed = parse_ics(&make_ics("99991231T235900", "PT1H"));
        assert_eq!(feed.events.len(), 1);
        let sched = &feed.events[0].schedule;
        assert_eq!(
            sched.start_date,
            NaiveDate::from_ymd_opt(9999, 12, 31).unwrap()
        );
        assert_eq!(sched.start_time, NaiveTime::from_hms_opt(23, 59, 0));
        assert_eq!(sched.end_date, NaiveDate::from_ymd_opt(10000, 1, 1));
        assert_eq!(sched.end_time, NaiveTime::from_hms_opt(0, 59, 0));
    }

    #[test]
    fn shared_http_agent_blocks_non_public_ips_and_preserves_timeout() {
        assert_eq!(FEED_FETCH_TIMEOUT, Duration::from_secs(15));
        let agent_a = shared_http_agent();
        let agent_b = shared_http_agent();
        let err_a = fetch_ics_feed_with_agent("https://localhost/cal.ics", &agent_a)
            .expect_err("expected localhost to be blocked");
        let err_b = fetch_ics_feed_with_agent("https://localhost/cal.ics", &agent_b)
            .expect_err("expected localhost to be blocked");
        assert!(err_a.contains("Blocked non-public IP address"));
        assert!(err_b.contains("Blocked non-public IP address"));
    }

    #[test]
    fn same_host_feed_batch_reuses_tcp_connection_with_shared_agent() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::AtomicUsize;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local test server");
        let addr = listener.local_addr().unwrap();
        let accepted_connections = Arc::new(AtomicUsize::new(0));
        let handled_requests = Arc::new(AtomicUsize::new(0));

        let acc_clone = Arc::clone(&accepted_connections);
        let req_clone = Arc::clone(&handled_requests);
        let server_thread = std::thread::spawn(move || {
            listener
                .set_nonblocking(false)
                .expect("blocking listener");
            while req_clone.load(Ordering::SeqCst) < 4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                acc_clone.fetch_add(1, Ordering::SeqCst);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                loop {
                    let mut reader = BufReader::new(&stream);
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    // Consume remaining request headers
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) if line == "\r\n" || line == "\n" => break,
                            Ok(_) => {}
                        }
                    }
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/calendar\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}",
                        SAMPLE_ICS.len(),
                        SAMPLE_ICS
                    );
                    if stream.write_all(resp.as_bytes()).is_err() {
                        break;
                    }
                    let _ = stream.flush();
                    if req_clone.fetch_add(1, Ordering::SeqCst) + 1 >= 4 {
                        return;
                    }
                }
            }
        });

        let config = ureq::Agent::config_builder()
            .timeout_global(Some(FEED_FETCH_TIMEOUT))
            .build();
        let shared_agent: ureq::Agent = config.into();
        for i in 0..4 {
            let url = format!("http://{addr}/feed-{i}.ics");
            let mut resp = shared_agent.get(&url).call().expect("local HTTP request");
            let body = resp.body_mut().read_to_string().expect("read body");
            let parsed = parse_ics(&body);
            assert_eq!(parsed.events.len(), 1);
        }

        let _ = server_thread.join();
        assert_eq!(handled_requests.load(Ordering::SeqCst), 4);
        assert_eq!(
            accepted_connections.load(Ordering::SeqCst),
            1,
            "expected all 4 requests on the same host to reuse 1 pooled TCP connection"
        );
    }
}
