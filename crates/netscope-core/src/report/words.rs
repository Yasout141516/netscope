//! The report's wording: measurements first, a cause only when the verdict
//! of record is high-confidence. The ISP hop is never quoted.

use chrono::{DateTime, FixedOffset, Utc};

use super::{minutes_between, IncidentEvidence, IspReport, LayerFigures, ReportMeta, Tally};
use crate::diagnose::{Confidence, Culprit};
use crate::monitor::Thresholds;

pub const HOW_TO_READ: &str = "The router figure shows the home network was working: this PC \
reached its router quickly and without loss throughout. Replies from the provider's own routers \
are not counted as proof on their own, because they often answer pings slowly while passing \
traffic normally.";

const NOTHING_RECORDED: &str =
    "No outages or slow periods past your router were recorded in this period.";
const NOT_DETERMINED: &str = "Not determined";

/// `ms` in local time at `tz_offset_min` minutes east of UTC (UTC if the
/// offset is out of range).
pub(crate) fn local_time(ms: i64, tz_offset_min: i32) -> DateTime<FixedOffset> {
    let utc = DateTime::<Utc>::from_timestamp_millis(ms).unwrap_or_default();
    let offset = tz_offset_min
        .checked_mul(60)
        .and_then(FixedOffset::east_opt)
        .unwrap_or(FixedOffset::east_opt(0).expect("zero offset"));
    utc.with_timezone(&offset)
}

/// `12 Dec 21:31`, local.
pub fn when(ms: i64, tz_offset_min: i32) -> String {
    local_time(ms, tz_offset_min)
        .format("%-d %b %H:%M")
        .to_string()
}

/// An incident's span: `12 Dec 08:00 – 10:00`, or with the end date too when
/// it falls on another local day: `12 Dec 23:30 – 13 Dec 00:45`.
pub fn when_span(start_ms: i64, end_ms: i64, tz_offset_min: i32) -> String {
    let start = local_time(start_ms, tz_offset_min);
    let end = local_time(end_ms, tz_offset_min);
    if start.date_naive() == end.date_naive() {
        format!(
            "{} \u{2013} {}",
            when(start_ms, tz_offset_min),
            end.format("%H:%M")
        )
    } else {
        format!(
            "{} \u{2013} {}",
            when(start_ms, tz_offset_min),
            when(end_ms, tz_offset_min)
        )
    }
}

/// The report's title: `Internet service complaint for Acme: 6 Dec 01:00 to
/// 13 Dec 01:00`, without the provider when none is set.
pub fn title_line(meta: &ReportMeta) -> String {
    let tz = meta.tz_offset_min;
    let to = match provider_name(meta) {
        Some(p) => format!(" for {p}"),
        None => String::new(),
    };
    format!(
        "Internet service complaint{to}: {} to {}",
        when(meta.from_ms, tz),
        when(meta.to_ms, tz)
    )
}

/// An incident's length: `12 min`.
pub fn length(minutes: u32) -> String {
    if minutes == 0 {
        "under 1 min".to_string()
    } else {
        format!("{minutes} min")
    }
}

fn loss_words(pct: f64) -> String {
    if pct <= 0.0 {
        "no loss".to_string()
    } else if pct < 1.0 {
        "under 1% loss".to_string()
    } else {
        format!("{}% loss", pct.round() as i64)
    }
}

/// `142 ms{suffix}`, or `no replies` when nothing answered.
fn latency_words(p95: Option<f64>, suffix: &str) -> String {
    match p95 {
        Some(p) => format!("{} ms{suffix}", p.round() as i64),
        None => "no replies".to_string(),
    }
}

/// `Internet: 12% loss, 142 ms peak.`
fn far_layer(label: &str, f: &LayerFigures) -> String {
    format!(
        "{label}: {}, {}.",
        loss_words(f.loss_pct),
        latency_words(f.peak_p95_ms, " peak")
    )
}

/// `Your router: 4 ms, no loss.`
fn router_layer(f: &LayerFigures) -> String {
    format!(
        "Your router: {}, {}.",
        latency_words(f.peak_p95_ms, ""),
        loss_words(f.loss_pct)
    )
}

/// What was measured during an incident, from its roll-ups: internet and
/// router always, DNS only when it was bad too, then whether a VPN was on.
pub fn measured_line(e: &IncidentEvidence, t: &Thresholds) -> String {
    let mut s = format!(
        "{} {}",
        far_layer("Internet", &e.internet),
        router_layer(&e.router)
    );
    if e.dns.bad(t.dns_ms) {
        s.push(' ');
        s.push_str(&far_layer("DNS", &e.dns));
    }
    if e.vpn {
        s.push_str(" (VPN was on)");
    }
    s
}

/// The cause, named only for a high-confidence verdict past the router.
pub fn cause_words(culprit: Culprit, confidence: Confidence) -> &'static str {
    if confidence != Confidence::High {
        return NOT_DETERMINED;
    }
    match culprit {
        Culprit::Provider => "Inside your provider's network",
        Culprit::BeyondProvider => "Beyond your provider",
        Culprit::BeyondRouter => "Past your router",
        _ => NOT_DETERMINED,
    }
}

/// Why an incident ended early, from its close note.
pub fn cut_short_note(notes: Option<&str>) -> Option<&'static str> {
    match notes? {
        "asleep" => Some("Ended when the PC went to sleep."),
        "network changed" => Some("Ended when the PC changed networks."),
        "monitor stopped" => Some("Ended when NetScope stopped."),
        _ => None,
    }
}

fn provider_name(meta: &ReportMeta) -> Option<&str> {
    meta.provider
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
}

/// `2 outages (14 minutes in all)`; `None` for a zero count.
fn tally_words(t: &Tally, one: &str, many: &str) -> Option<String> {
    if t.count == 0 {
        return None;
    }
    let noun = if t.count == 1 { one } else { many };
    let minutes = match t.minutes {
        0 => "under 1 minute".to_string(),
        1 => "1 minute".to_string(),
        m => format!("{m} minutes"),
    };
    let in_all = if t.count > 1 { " in all" } else { "" };
    Some(format!("{} {noun} ({minutes}{in_all})", t.count))
}

/// The measured-evidence summary. Blame appears only when `provider_fault`:
/// every included incident is a high-confidence Provider verdict.
pub fn summary_sentence(
    meta: &ReportMeta,
    outages: &Tally,
    slow: &Tally,
    provider_fault: bool,
) -> String {
    let parts: Vec<String> = [
        tally_words(outages, "outage", "outages"),
        tally_words(slow, "slow period", "slow periods"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if parts.is_empty() {
        return NOTHING_RECORDED.to_string();
    }
    let tz = meta.tz_offset_min;
    let mut s = format!(
        "Between {} and {}, the connection had {}. During each one, your router answered \
         normally while the internet past it did not.",
        when(meta.from_ms, tz),
        when(meta.to_ms, tz),
        parts.join(" and ")
    );
    if provider_fault {
        let provider = provider_name(meta).unwrap_or("your provider");
        s.push_str(&format!(
            " The measurements point to a fault inside {provider}'s network."
        ));
    }
    s
}

/// The warning for a period with under a day of data.
pub fn little_data(recorded_hours: u32) -> String {
    match recorded_hours {
        0 => "No hours were recorded in this period.".to_string(),
        1 => "Only 1 hour was recorded in this period.".to_string(),
        n => format!("Only {n} hours were recorded in this period."),
    }
}

/// The report as plain text for the clipboard. No Markdown; left-out counts
/// are never in it.
pub fn plain_text(r: &IspReport) -> String {
    let tz = r.meta.tz_offset_min;
    let mut lines = vec![
        title_line(&r.meta),
        format!(
            "Provider: {}",
            provider_name(&r.meta).unwrap_or("[PROVIDER]")
        ),
        "Customer: [YOUR NAME]".to_string(),
        "Account: [ACCOUNT NO.]".to_string(),
        String::new(),
        r.summary.clone(),
    ];
    lines.extend(r.little_data.clone());
    lines.push(String::new());
    if !r.incidents.is_empty() {
        for i in &r.incidents {
            let note = i
                .note
                .as_deref()
                .map(|n| format!(" {n}"))
                .unwrap_or_default();
            lines.push(format!(
                "{} · {} · {} · {}{note} · Cause: {}",
                when_span(i.start_ms, i.end_ms, tz),
                length(minutes_between(i.start_ms, i.end_ms)),
                if i.outage { "Outage" } else { "Slow" },
                i.measured,
                i.cause
            ));
        }
        lines.push(String::new());
    }
    lines.push(r.how_to_read.clone());
    lines.push(String::new());
    lines.push("Measured by NetScope on this PC.".to_string());
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;
    use crate::diagnose::{Confidence, Culprit};
    use crate::monitor::Thresholds;

    fn t() -> Thresholds {
        Thresholds::default()
    }

    #[test]
    fn low_confidence_names_no_cause() {
        for c in [
            Culprit::Provider,
            Culprit::BeyondProvider,
            Culprit::BeyondRouter,
            Culprit::None,
        ] {
            assert_eq!(cause_words(c, Confidence::Low), "Not determined", "{c:?}");
        }
        for c in [Culprit::None, Culprit::Dns, Culprit::Router] {
            assert_eq!(cause_words(c, Confidence::High), "Not determined", "{c:?}");
        }
    }

    #[test]
    fn high_confidence_provider_names_the_cause() {
        assert_eq!(
            cause_words(Culprit::Provider, Confidence::High),
            "Inside your provider's network"
        );
        assert_eq!(
            cause_words(Culprit::BeyondProvider, Confidence::High),
            "Beyond your provider"
        );
        assert_eq!(
            cause_words(Culprit::BeyondRouter, Confidence::High),
            "Past your router"
        );
    }

    #[test]
    fn measured_line_quotes_internet_and_router_never_the_hop() {
        let mut e = ev(1, at(12, 12, 21, 31), 12 * M);
        if let Some(v) = e.verdict.as_mut() {
            for l in &mut v.layers {
                l.measured = "Loss 12% at hop 3 (ISP core)".into();
            }
        }
        let line = measured_line(&e, &t());
        assert_eq!(
            line,
            "Internet: 12% loss, 142 ms peak. Your router: 4 ms, no loss."
        );
        assert!(!line.contains("hop") && !line.contains("ISP"));
    }

    #[test]
    fn measured_line_adds_dns_vpn_and_under_one_percent() {
        let mut e = ev(1, at(12, 12, 21, 31), 12 * M);
        e.internet = figs(0.4, Some(180.2));
        e.router = figs(0.0, Some(3.6));
        e.dns = figs(8.0, Some(300.0));
        e.vpn = true;
        assert_eq!(
            measured_line(&e, &t()),
            "Internet: under 1% loss, 180 ms peak. Your router: 4 ms, no loss. \
             DNS: 8% loss, 300 ms peak. (VPN was on)"
        );

        // DNS fine: not quoted. Every probe lost: no replies.
        e.vpn = false;
        e.dns = figs(0.0, Some(149.0));
        e.internet = figs(100.0, None);
        e.router = figs(0.6, Some(2.0));
        assert_eq!(
            measured_line(&e, &t()),
            "Internet: 100% loss, no replies. Your router: 2 ms, under 1% loss."
        );

        // Loss rounds to a whole percent.
        e.internet = figs(12.5, Some(142.4));
        assert!(measured_line(&e, &t()).starts_with("Internet: 13% loss, 142 ms peak."));
    }

    #[test]
    fn cut_short_incidents_carry_their_note() {
        assert_eq!(
            cut_short_note(Some("asleep")),
            Some("Ended when the PC went to sleep.")
        );
        assert_eq!(
            cut_short_note(Some("network changed")),
            Some("Ended when the PC changed networks.")
        );
        assert_eq!(
            cut_short_note(Some("monitor stopped")),
            Some("Ended when NetScope stopped.")
        );
        assert_eq!(cut_short_note(None), None);
        assert_eq!(cut_short_note(Some("something else")), None);

        let mut e = ev(1, at(12, 12, 21, 31), 12 * M);
        e.incident.notes = Some("network changed".into());
        let r = super::super::build_isp_report(meta(None), vec![e], &t());
        assert_eq!(
            r.incidents[0].note.as_deref(),
            Some("Ended when the PC changed networks.")
        );
        assert_eq!(
            r.incidents[0].measured,
            "Internet: 12% loss, 142 ms peak. Your router: 4 ms, no loss."
        );
    }

    #[test]
    fn dates_are_local_day_month_and_time() {
        let ms = at(12, 12, 21, 31);
        assert_eq!(when(ms, 0), "12 Dec 21:31");
        assert_eq!(when(ms, 150), "13 Dec 00:01");
        assert_eq!(when(at(1, 5, 9, 4), -300), "5 Jan 04:04");
        assert_eq!(when(ms, -210), "12 Dec 18:01");
        assert_eq!(when(at(12, 12, 2, 0), -210), "11 Dec 22:30");
    }

    #[test]
    fn spans_name_the_end_date_only_across_local_midnight() {
        assert_eq!(
            when_span(at(12, 12, 8, 0), at(12, 12, 10, 0), 0),
            "12 Dec 08:00 \u{2013} 10:00"
        );
        assert_eq!(
            when_span(at(12, 12, 23, 30), at(12, 13, 0, 45), 0),
            "12 Dec 23:30 \u{2013} 13 Dec 00:45"
        );
        // The day is the local one: 23:30 UTC is already the 13th at +60.
        assert_eq!(
            when_span(at(12, 12, 23, 30), at(12, 13, 0, 45), 60),
            "13 Dec 00:30 \u{2013} 01:45"
        );
        assert_eq!(
            when_span(at(12, 10, 8, 0), at(12, 12, 8, 0), 0),
            "10 Dec 08:00 \u{2013} 12 Dec 08:00"
        );
    }

    #[test]
    fn the_title_carries_the_provider_when_set() {
        assert_eq!(
            title_line(&meta(Some(" Acme "))),
            "Internet service complaint for Acme: 6 Dec 00:00 to 13 Dec 00:00"
        );
        assert_eq!(
            title_line(&meta(Some("  "))),
            "Internet service complaint: 6 Dec 00:00 to 13 Dec 00:00"
        );
    }

    #[test]
    fn length_reads_in_whole_minutes() {
        assert_eq!(length(0), "under 1 min");
        assert_eq!(length(1), "1 min");
        assert_eq!(length(12), "12 min");
    }
}
