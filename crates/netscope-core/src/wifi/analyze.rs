//! Turns a scan into the Wi-Fi screen's rows, channel bars and advice.

use serde::Serialize;

use super::{center_mhz, overlap_mhz, range_mhz, Band, Bss};

/// The non-DFS 5 GHz channels. UNII-3 ends with channel 165, a lone 20 MHz
/// channel that cannot join a wider block.
const UNII1: [u16; 4] = [36, 40, 44, 48];
const UNII3: [u16; 5] = [149, 153, 157, 161, 165];
/// A neighbour at or above this (dBm) is "strong".
const STRONG_DBM: i32 = -70;
/// Differences in score below this are not worth a change.
const CHANGE_AT: f64 = 1.0;
const EPS: f64 = 1e-9;

/// How this PC's own network is recognised in a scan.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Yours {
    pub ssid: Option<String>,
    pub bssid: Option<String>,
}

impl Yours {
    /// By SSID, or by the exact BSSID (which also catches a hidden network).
    pub fn is_yours(&self, b: &Bss) -> bool {
        self.ssid
            .as_deref()
            .is_some_and(|s| b.ssid.as_deref() == Some(s))
            || self
                .bssid
                .as_deref()
                .is_some_and(|id| b.bssid.eq_ignore_ascii_case(id))
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum NeighbourWord {
    Connected,
    StrongNeighbour,
    Neighbour,
    WeakNeighbour,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NetworkGroup {
    /// `None` for a hidden network.
    pub name: Option<String>,
    pub yours: bool,
    pub strongest: Bss,
    pub channels: Vec<u16>,
    pub bands: Vec<Band>,
    pub widths: Vec<u16>,
    pub bss_count: u32,
    pub word: NeighbourWord,
    pub note: String,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChannelBar {
    pub channel: u16,
    pub yours: u32,
    pub others: u32,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum AdviceStatus {
    NoChange,
    ChangeSuggested,
    NoData,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Advice {
    pub status: AdviceStatus,
    pub text: String,
    pub how: Option<String>,
    pub note: Option<String>,
}

impl Advice {
    /// Advice with nothing to do and nothing to add.
    fn none(status: AdviceStatus, text: impl Into<String>) -> Self {
        Self {
            status,
            text: text.into(),
            how: None,
            note: None,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BandView {
    pub band: Band,
    pub bars: Vec<ChannelBar>,
    pub your_channel: Option<u16>,
    /// Neighbour BSSs overlapping your strongest BSS on this band.
    pub overlaps: u32,
    pub best_channel: Option<u16>,
    pub advice: Advice,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Analysis {
    pub networks: Vec<NetworkGroup>,
    /// Always `[Ghz24, Ghz5]`.
    pub bands: Vec<BandView>,
}

pub fn analyze(bss: &[Bss], yours: &Yours, connected_band: Option<Band>) -> Analysis {
    Analysis {
        networks: groups(bss, yours, connected_band),
        bands: [Band::Ghz24, Band::Ghz5]
            .into_iter()
            .map(|band| band_view(band, bss, yours, connected_band))
            .collect(),
    }
}

fn label(b: Band) -> &'static str {
    match b {
        Band::Ghz24 => "2.4 GHz",
        Band::Ghz5 => "5 GHz",
        Band::Ghz6 => "6 GHz",
    }
}

fn dbm(rssi: i32) -> String {
    if rssi < 0 {
        format!("\u{2212}{}", -rssi)
    } else {
        rssi.to_string()
    }
}

/// Your strongest BSS on `band`.
fn your_best<'a>(bss: &'a [Bss], yours: &Yours, band: Band) -> Option<&'a Bss> {
    bss.iter()
        .filter(|b| b.band == band && yours.is_yours(b))
        .fold(None, |best: Option<&Bss>, b| match best {
            Some(x) if x.rssi_dbm >= b.rssi_dbm => Some(x),
            _ => Some(b),
        })
}

/// How much a neighbour counts: loud ones fully, faint ones a little.
fn weight(rssi: i32) -> f64 {
    if rssi >= -60 {
        1.0
    } else if rssi >= -75 {
        0.5
    } else {
        0.2
    }
}

/// Crowding of a spectrum range: the weighted share of it neighbours cover.
fn score(range: (u32, u32), neighbours: &[&Bss]) -> f64 {
    let width = f64::from(range.1.saturating_sub(range.0));
    if width == 0.0 {
        return 0.0;
    }
    neighbours
        .iter()
        .map(|n| weight(n.rssi_dbm) * f64::from(overlap_mhz(range, range_mhz(n))) / width)
        .sum()
}

fn count_overlapping(range: (u32, u32), neighbours: &[&Bss]) -> usize {
    neighbours
        .iter()
        .filter(|n| overlap_mhz(range, range_mhz(n)) > 0)
        .count()
}

// ---- network rows ----

fn groups(bss: &[Bss], yours: &Yours, connected_band: Option<Band>) -> Vec<NetworkGroup> {
    let mut sets: Vec<(Option<&str>, Vec<&Bss>)> = Vec::new();
    for b in bss {
        match b.ssid.as_deref() {
            Some(name) => match sets.iter_mut().find(|(n, _)| *n == Some(name)) {
                Some((_, v)) => v.push(b),
                None => sets.push((Some(name), vec![b])),
            },
            None => sets.push((None, vec![b])),
        }
    }
    let mine = Band::ALL.map(|band| your_best(bss, yours, band));

    let mut out: Vec<NetworkGroup> = sets
        .into_iter()
        .map(|(name, members)| group(name, &members, yours, &mine, connected_band))
        .collect();
    out.sort_by(|a, b| {
        b.yours
            .cmp(&a.yours)
            .then(b.strongest.rssi_dbm.cmp(&a.strongest.rssi_dbm))
    });
    out
}

fn group(
    name: Option<&str>,
    members: &[&Bss],
    yours: &Yours,
    mine: &[Option<&Bss>; 3],
    connected_band: Option<Band>,
) -> NetworkGroup {
    let strongest = members.iter().fold(members[0], |best, b| {
        if b.rssi_dbm > best.rssi_dbm {
            b
        } else {
            best
        }
    });
    let is_yours = members.iter().any(|b| yours.is_yours(b));

    let mut channels: Vec<u16> = members.iter().map(|b| b.channel).collect();
    channels.sort_unstable();
    channels.dedup();
    let mut bands: Vec<Band> = members.iter().map(|b| b.band).collect();
    bands.sort();
    bands.dedup();
    let mut widths: Vec<u16> = members.iter().map(|b| b.width_mhz).collect();
    widths.sort_unstable();
    widths.dedup();

    // The first of your channels any member overlaps, loudest member first.
    let mut loud: Vec<&&Bss> = members.iter().collect();
    loud.sort_by_key(|a| std::cmp::Reverse(a.rssi_dbm));
    let overlapped = loud.iter().find_map(|b| {
        let m = mine[b.band as usize]?;
        (overlap_mhz(range_mhz(m), range_mhz(b)) > 0).then_some((m.channel, b.rssi_dbm))
    });

    let rssi = strongest.rssi_dbm;
    // Strong or weak is judged on the member that overlaps, not the loudest.
    let word = if is_yours {
        NeighbourWord::Connected
    } else if overlapped.is_some_and(|(_, r)| r >= STRONG_DBM) {
        NeighbourWord::StrongNeighbour
    } else if overlapped.map_or(rssi, |(_, r)| r) < super::WEAK_BELOW_DBM {
        NeighbourWord::WeakNeighbour
    } else {
        NeighbourWord::Neighbour
    };

    let mut note = String::new();
    if name.is_none() {
        note.push_str("The name is not broadcast. ");
    }
    if is_yours {
        note.push_str("Your network.");
        if let Some(band) = connected_band {
            if let Some(m) = mine[band as usize] {
                note.push_str(&format!(
                    " This PC is connected on channel {}, {}.",
                    m.channel,
                    label(band)
                ));
            }
        }
    } else if mine.iter().all(Option::is_none) {
        note.push_str(&format!(
            "Signal {} dBm on channel {}.",
            dbm(rssi),
            strongest.channel
        ));
    } else if let Some((ch, _)) = overlapped {
        if word == NeighbourWord::WeakNeighbour {
            note.push_str(&format!(
                "Overlaps your channel {ch}, but its signal is weak here."
            ));
        } else {
            note.push_str(&format!(
                "Overlaps your channel {ch} and adds interference."
            ));
        }
    } else if let Some(m) = mine[strongest.band as usize] {
        note.push_str(&format!("Doesn't overlap your channel {}.", m.channel));
    } else {
        note.push_str(&format!(
            "Your network doesn't use {}, so it doesn't affect you.",
            label(strongest.band)
        ));
    }

    NetworkGroup {
        name: name.map(str::to_string),
        yours: is_yours,
        strongest: strongest.clone(),
        channels,
        bands,
        widths,
        bss_count: members.len() as u32,
        word,
        note,
    }
}

// ---- bands ----

fn band_view(band: Band, bss: &[Bss], yours: &Yours, connected_band: Option<Band>) -> BandView {
    let on_band: Vec<&Bss> = bss.iter().filter(|b| b.band == band).collect();
    let mine = your_best(bss, yours, band);
    let neighbours: Vec<&Bss> = on_band
        .iter()
        .copied()
        .filter(|b| !yours.is_yours(b))
        .collect();
    let overlaps = mine.map_or(0, |m| count_overlapping(range_mhz(m), &neighbours)) as u32;

    let (mut advice, best_channel) = match (on_band.is_empty(), mine) {
        (true, _) => (
            Advice::none(
                AdviceStatus::NoData,
                "Scan for nearby networks to get a channel suggestion.",
            ),
            None,
        ),
        (false, None) => (
            Advice::none(
                AdviceStatus::NoChange,
                format!(
                    "Your network doesn't use {} here, so there's nothing to change.",
                    label(band)
                ),
            ),
            None,
        ),
        (false, Some(m)) if band == Band::Ghz24 => advice_24(m, &neighbours),
        (false, Some(m)) => advice_5(m, &neighbours),
    };
    if band == Band::Ghz5 {
        advice.note = five_note(connected_band, mine.is_some());
    }

    BandView {
        band,
        bars: bars(band, &on_band, yours, best_channel),
        your_channel: mine.map(|m| m.channel),
        overlaps,
        best_channel,
        advice,
    }
}

fn five_note(connected: Option<Band>, has_5: bool) -> Option<String> {
    match connected {
        Some(Band::Ghz5) => Some("This PC is already on 5 GHz, the faster band.".into()),
        Some(Band::Ghz24) if has_5 => Some(
            "This PC is on 2.4 GHz. Your router also offers 5 GHz, which is faster when you're \
             close to it."
                .into(),
        ),
        _ => None,
    }
}

/// 5 GHz shows only the blocks holding a BSS or the suggested channel.
fn bars(band: Band, on_band: &[&Bss], yours: &Yours, best: Option<u16>) -> Vec<ChannelBar> {
    const BLOCKS: [&[u16]; 5] = [
        &UNII1,
        &[52, 56, 60, 64],
        &[100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140, 144],
        &UNII3,
        &[169, 173, 177],
    ];
    let channels: Vec<u16> = match band {
        Band::Ghz24 => {
            let mut c: Vec<u16> = (1..=13).collect();
            if on_band.iter().any(|b| b.channel == 14) {
                c.push(14);
            }
            c
        }
        Band::Ghz5 => BLOCKS
            .iter()
            .filter(|blk| {
                best.is_some_and(|c| blk.contains(&c))
                    || on_band.iter().any(|b| blk.contains(&b.channel))
            })
            .flat_map(|blk| blk.iter().copied())
            .collect(),
        Band::Ghz6 => Vec::new(),
    };
    channels
        .into_iter()
        .map(|channel| {
            let (mine, all) = on_band
                .iter()
                .filter(|b| b.channel == channel)
                .fold((0, 0), |(m, a), b| {
                    (m + u32::from(yours.is_yours(b)), a + 1)
                });
            ChannelBar {
                channel,
                yours: mine,
                others: all - mine,
            }
        })
        .collect()
}

/// Picks the quietest candidate. The current channel wins ties, then the
/// lower channel (candidates come in ascending order). Returns the winner and
/// the current and winning scores.
fn pick(
    cur: (u16, (u32, u32)),
    candidates: &[(u16, (u32, u32))],
    neighbours: &[&Bss],
) -> (u16, f64, f64) {
    let cur_score = score(cur.1, neighbours);
    let mut best = (cur.0, cur_score);
    for &(ch, range) in candidates {
        if ch == cur.0 || range == cur.1 {
            continue;
        }
        let s = score(range, neighbours);
        if s < best.1 - EPS {
            best = (ch, s);
        }
    }
    (best.0, cur_score, best.1)
}

fn nearby(n: usize) -> String {
    match n {
        0 => "none nearby".into(),
        1 => "1 nearby network".into(),
        k => format!("{k} nearby networks"),
    }
}

fn advice_24(mine: &Bss, neighbours: &[&Bss]) -> (Advice, Option<u16>) {
    let range_of = |ch: u16| {
        let center = center_mhz(Band::Ghz24, ch);
        (center - 10, center + 10)
    };
    let cur = mine.channel;
    let candidates: Vec<(u16, (u32, u32))> = [1, 6, 11].map(|c| (c, range_of(c))).into();
    let (best, cur_score, best_score) = pick((cur, range_of(cur)), &candidates, neighbours);
    let best_channel = (best != cur).then_some(best);

    let advice = if best != cur && cur_score - best_score >= CHANGE_AT - EPS {
        Advice {
            status: AdviceStatus::ChangeSuggested,
            text: format!(
                "Move your 2.4 GHz network from channel {cur} ({}) to channel {best} ({}).",
                nearby(count_overlapping(range_of(cur), neighbours)),
                nearby(count_overlapping(range_of(best), neighbours)),
            ),
            how: Some(format!(
                "In your router's settings, open the wireless settings, set the 2.4 GHz channel \
                 to {best} and save. Devices reconnect in a few seconds."
            )),
            note: None,
        }
    } else {
        let text = if cur == best {
            "Your 2.4 GHz network is on the least crowded channel."
        } else {
            "Your 2.4 GHz channel is fine. No other channel is clearly quieter."
        };
        Advice::none(AdviceStatus::NoChange, text)
    };
    (advice, best_channel)
}

/// Non-DFS blocks of `width` MHz, named by their lowest channel.
fn blocks_5(width: u16) -> Vec<(u16, (u32, u32))> {
    let size = match width {
        0..=20 => 1,
        21..=40 => 2,
        41..=80 => 4,
        // No non-DFS block this wide: no candidates, the channel stays.
        _ => return Vec::new(),
    };
    let mhz = |ch: u16| center_mhz(Band::Ghz5, ch);
    let (unii3, lone) = UNII3.split_at(UNII3.len() - 1);
    let mut out: Vec<(u16, (u32, u32))> = Vec::new();
    for run in [&UNII1[..], unii3] {
        for c in run.chunks(size) {
            out.push((c[0], (mhz(c[0]) - 10, mhz(c[c.len() - 1]) + 10)));
        }
    }
    if size == 1 {
        out.push((lone[0], (mhz(lone[0]) - 10, mhz(lone[0]) + 10)));
    }
    out
}

fn advice_5(mine: &Bss, neighbours: &[&Bss]) -> (Advice, Option<u16>) {
    let cur_range = range_mhz(mine);
    let strong = neighbours
        .iter()
        .filter(|n| n.rssi_dbm >= STRONG_DBM && overlap_mhz(cur_range, range_mhz(n)) > 0)
        .count();
    let (best, cur_score, best_score) = pick(
        (mine.channel, cur_range),
        &blocks_5(mine.width_mhz),
        neighbours,
    );
    let best_channel = (best != mine.channel).then_some(best);

    let advice = if strong == 0 {
        Advice::none(
            AdviceStatus::NoChange,
            "Your 5 GHz network is on a quiet channel.",
        )
    } else if best != mine.channel && cur_score - best_score >= CHANGE_AT - EPS {
        Advice {
            status: AdviceStatus::ChangeSuggested,
            text: format!(
                "Your 5 GHz network overlaps {strong} strong nearby {} on channel {}. Channel \
                 {best} is quieter.",
                if strong == 1 { "network" } else { "networks" },
                mine.channel
            ),
            how: Some(format!(
                "In your router's settings, set the 5 GHz channel to {best} and save. Devices \
                 reconnect in a few seconds."
            )),
            note: None,
        }
    } else {
        Advice::none(
            AdviceStatus::NoChange,
            "Your 5 GHz network shares its channel, but no quieter channel is nearby.",
        )
    };
    (advice, best_channel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wifi::test_bss;

    fn b(ssid: &str, id: &str, ch: u16, rssi: i32) -> Bss {
        test_bss(Some(ssid), &format!("AA:00:00:00:00:{id}"), ch, rssi)
    }
    fn me(ssid: &str) -> Yours {
        Yours {
            ssid: Some(ssid.into()),
            bssid: None,
        }
    }
    fn view(a: &Analysis, band: Band) -> &BandView {
        a.bands.iter().find(|v| v.band == band).unwrap()
    }
    fn bar(v: &BandView, ch: u16) -> (u32, u32) {
        let x = v.bars.iter().find(|x| x.channel == ch).unwrap();
        (x.yours, x.others)
    }

    #[test]
    fn bars_for_2_4_ghz_cover_1_to_13_and_split_yours() {
        let list = vec![
            b("Me", "01", 6, -50),
            b("A", "02", 6, -60),
            b("B", "03", 6, -62),
            b("C", "04", 1, -70),
        ];
        let a = analyze(&list, &me("Me"), None);
        let v = view(&a, Band::Ghz24);
        assert_eq!(v.bars.len(), 13);
        assert_eq!(bar(v, 6), (1, 2));
        assert_eq!(bar(v, 1), (0, 1));
    }

    #[test]
    fn channel_14_appears_only_when_used() {
        let a = analyze(&[b("A", "01", 6, -50)], &Yours::default(), None);
        assert!(view(&a, Band::Ghz24).bars.iter().all(|x| x.channel != 14));
        let a = analyze(&[b("A", "01", 14, -50)], &Yours::default(), None);
        assert_eq!(view(&a, Band::Ghz24).bars.len(), 14);
    }

    #[test]
    fn five_ghz_bars_show_only_blocks_in_use() {
        let list = vec![b("A", "01", 36, -50), b("B", "02", 149, -50)];
        let a = analyze(&list, &Yours::default(), None);
        let ch: Vec<u16> = view(&a, Band::Ghz5)
            .bars
            .iter()
            .map(|x| x.channel)
            .collect();
        assert_eq!(ch, [36, 40, 44, 48, 149, 153, 157, 161, 165]);
    }

    #[test]
    fn five_ghz_bars_include_the_best_channel_block() {
        let list = vec![
            b("Me", "01", 36, -50).with_width(80, 5210),
            b("A", "02", 40, -55).with_width(80, 5210),
            b("B", "03", 44, -60).with_width(40, 5230),
        ];
        let a = analyze(&list, &me("Me"), None);
        let v = view(&a, Band::Ghz5);
        assert_eq!(v.best_channel, Some(149));
        let ch: Vec<u16> = v.bars.iter().map(|x| x.channel).collect();
        assert_eq!(ch, [36, 40, 44, 48, 149, 153, 157, 161, 165]);
        assert_eq!(bar(v, 149), (0, 0));
    }

    #[test]
    fn five_ghz_bars_cover_channels_169_to_177() {
        let list = vec![b("A", "01", 173, -60)];
        let a = analyze(&list, &Yours::default(), None);
        let v = view(&a, Band::Ghz5);
        let ch: Vec<u16> = v.bars.iter().map(|x| x.channel).collect();
        assert_eq!(ch, [169, 173, 177]);
        assert_eq!(bar(v, 173), (0, 1));
    }

    #[test]
    fn advice_moves_2_4_ghz_to_the_quietest_of_1_6_11() {
        let mut list = vec![b("Me", "01", 6, -50), b("Z", "09", 1, -80)];
        for i in 0..4 {
            list.push(b("N", &format!("1{i}"), 6, -55));
        }
        let a = analyze(&list, &me("Me"), None);
        let v = view(&a, Band::Ghz24);
        assert_eq!(v.advice.status, AdviceStatus::ChangeSuggested);
        assert_eq!(
            v.advice.text,
            "Move your 2.4 GHz network from channel 6 (4 nearby networks) to channel 11 (none nearby)."
        );
        assert_eq!(
            v.advice.how.as_deref(),
            Some("In your router's settings, open the wireless settings, set the 2.4 GHz channel to 11 and save. Devices reconnect in a few seconds.")
        );
        assert_eq!(v.best_channel, Some(11));
        assert_eq!(v.overlaps, 4);
    }

    #[test]
    fn small_differences_do_not_suggest_a_change() {
        let list = vec![b("Me", "01", 1, -50), b("Z", "02", 1, -80)];
        let a = analyze(&list, &me("Me"), None);
        let v = view(&a, Band::Ghz24);
        assert_eq!(v.advice.status, AdviceStatus::NoChange);
        assert_eq!(
            v.advice.text,
            "Your 2.4 GHz channel is fine. No other channel is clearly quieter."
        );
        assert_eq!(v.best_channel, Some(6));
    }

    #[test]
    fn weighting_prefers_weak_neighbours_over_strong_ones() {
        let list = vec![
            b("Me", "01", 6, -50),
            b("A", "02", 6, -55),
            b("B", "03", 6, -55),
            b("C", "04", 1, -85),
            b("D", "05", 1, -85),
            b("E", "06", 1, -85),
            b("F", "07", 11, -50),
        ];
        let a = analyze(&list, &me("Me"), None);
        assert_eq!(view(&a, Band::Ghz24).best_channel, Some(1));
    }

    #[test]
    fn partial_overlap_counts_by_fraction() {
        let n = b("A", "01", 4, -50);
        assert!((score((2427, 2447), &[&n]) - 0.5).abs() < 1e-9);
        assert_eq!(score((2452, 2472), &[&n]), 0.0);
    }

    #[test]
    fn five_ghz_quiet_channel_needs_no_change() {
        let list = vec![
            b("Me", "01", 149, -50).with_width(80, 5775),
            b("A", "02", 36, -60),
        ];
        let a = analyze(&list, &me("Me"), Some(Band::Ghz5));
        let v = view(&a, Band::Ghz5);
        assert_eq!(v.advice.status, AdviceStatus::NoChange);
        assert_eq!(v.advice.text, "Your 5 GHz network is on a quiet channel.");
        assert_eq!(
            v.advice.note.as_deref(),
            Some("This PC is already on 5 GHz, the faster band.")
        );
    }

    #[test]
    fn five_ghz_160_mhz_gets_no_channel_advice() {
        let list = vec![
            b("Me", "01", 36, -50).with_width(160, 5250),
            b("A", "02", 40, -55).with_width(80, 5210),
            b("B", "03", 44, -60).with_width(40, 5230),
        ];
        let a = analyze(&list, &me("Me"), None);
        let v = view(&a, Band::Ghz5);
        assert_eq!(v.advice.status, AdviceStatus::NoChange);
        assert_eq!(v.best_channel, None);
        assert!(!v.advice.text.contains("set the 5 GHz channel"));
        assert!(v.advice.how.is_none());
        assert_eq!(bar(v, 36), (1, 0));
        assert_eq!(bar(v, 40), (0, 1));
    }

    #[test]
    fn neighbour_word_uses_the_member_that_overlaps() {
        let list = vec![
            b("Me", "01", 6, -50),
            b("Split", "02", 1, -50),
            b("Split", "03", 6, -85),
        ];
        let a = analyze(&list, &me("Me"), Some(Band::Ghz24));
        let g = a
            .networks
            .iter()
            .find(|g| g.name.as_deref() == Some("Split"))
            .unwrap();
        assert_eq!(g.word, NeighbourWord::WeakNeighbour);
        assert_eq!(
            g.note,
            "Overlaps your channel 6, but its signal is weak here."
        );
    }

    #[test]
    fn five_ghz_strong_overlap_suggests_the_other_block() {
        let list = vec![
            b("Me", "01", 36, -50).with_width(80, 5210),
            b("A", "02", 40, -55).with_width(80, 5210),
            b("B", "03", 44, -60).with_width(40, 5230),
        ];
        let a = analyze(&list, &me("Me"), None);
        let v = view(&a, Band::Ghz5);
        assert_eq!(v.advice.status, AdviceStatus::ChangeSuggested);
        assert_eq!(
            v.advice.text,
            "Your 5 GHz network overlaps 2 strong nearby networks on channel 36. Channel 149 is quieter."
        );
        assert_eq!(
            v.advice.how.as_deref(),
            Some("In your router's settings, set the 5 GHz channel to 149 and save. Devices reconnect in a few seconds.")
        );
        assert_eq!(v.best_channel, Some(149));
        assert_eq!(v.overlaps, 2);
    }

    #[test]
    fn connected_on_2_4_with_a_5_ghz_bss_gets_a_band_note() {
        let list = vec![b("Me", "01", 6, -50), b("Me", "02", 36, -55)];
        let a = analyze(&list, &me("Me"), Some(Band::Ghz24));
        assert_eq!(
            view(&a, Band::Ghz5).advice.note.as_deref(),
            Some("This PC is on 2.4 GHz. Your router also offers 5 GHz, which is faster when you're close to it.")
        );
        let a = analyze(&[b("Me", "01", 6, -50)], &me("Me"), Some(Band::Ghz24));
        assert_eq!(view(&a, Band::Ghz5).advice.note, None);
    }

    #[test]
    fn no_scan_means_no_data_advice() {
        let a = analyze(&[], &me("Me"), None);
        assert!(a.networks.is_empty());
        assert_eq!(a.bands.len(), 2);
        for v in &a.bands {
            assert_eq!(v.advice.status, AdviceStatus::NoData);
            assert_eq!(
                v.advice.text,
                "Scan for nearby networks to get a channel suggestion."
            );
        }
        let a = analyze(&[b("A", "01", 6, -50)], &me("Me"), None);
        assert_eq!(
            view(&a, Band::Ghz24).advice.text,
            "Your network doesn't use 2.4 GHz here, so there's nothing to change."
        );
    }

    #[test]
    fn dual_band_and_mesh_bssids_group_into_one_row_marked_yours() {
        let list = vec![
            b("Home", "01", 6, -50),
            b("Home", "02", 149, -45),
            b("Home", "03", 149, -60),
            b("Other", "04", 6, -65),
        ];
        let a = analyze(&list, &me("Home"), None);
        let home = a
            .networks
            .iter()
            .find(|g| g.name.as_deref() == Some("Home"))
            .unwrap();
        assert!(home.yours);
        assert_eq!(home.channels, [6, 149]);
        assert_eq!(home.bands, [Band::Ghz24, Band::Ghz5]);
        assert_eq!(home.bss_count, 3);
        assert_eq!(home.strongest.bssid, "AA:00:00:00:00:02");
        assert_eq!(a.networks.len(), 2);
        assert_eq!(bar(view(&a, Band::Ghz24), 6), (1, 1));
        assert_eq!(bar(view(&a, Band::Ghz5), 149), (2, 0));
        assert_eq!(view(&a, Band::Ghz5).your_channel, Some(149));
        assert_eq!(view(&a, Band::Ghz24).your_channel, Some(6));
    }

    #[test]
    fn hidden_networks_are_never_grouped_together() {
        let list = vec![
            test_bss(None, "AA:00:00:00:00:01", 1, -60),
            test_bss(None, "AA:00:00:00:00:02", 1, -61),
        ];
        let a = analyze(&list, &Yours::default(), None);
        assert_eq!(a.networks.len(), 2);
        assert!(a
            .networks
            .iter()
            .all(|g| g.name.is_none() && g.bss_count == 1));
    }

    #[test]
    fn groups_sort_yours_first_then_by_signal() {
        let list = vec![
            b("Far", "01", 1, -80),
            b("Near", "02", 11, -40),
            b("Me", "03", 6, -70),
        ];
        let a = analyze(&list, &me("Me"), None);
        let names: Vec<_> = a.networks.iter().map(|g| g.name.clone().unwrap()).collect();
        assert_eq!(names, ["Me", "Near", "Far"]);
    }

    #[test]
    fn neighbour_words_and_notes() {
        let list = vec![
            b("Me", "01", 6, -50),
            b("Over", "02", 6, -60),
            b("Mid", "03", 6, -72),
            b("Weakly", "04", 6, -80),
            b("Clear", "05", 11, -65),
            b("Five", "06", 36, -60),
            test_bss(None, "AA:00:00:00:00:07", 11, -72),
        ];
        let a = analyze(&list, &me("Me"), Some(Band::Ghz24));
        let g = |n: &str| {
            a.networks
                .iter()
                .find(|g| g.name.as_deref() == Some(n))
                .unwrap()
        };
        assert_eq!(g("Me").word, NeighbourWord::Connected);
        assert_eq!(
            g("Me").note,
            "Your network. This PC is connected on channel 6, 2.4 GHz."
        );
        assert_eq!(g("Over").word, NeighbourWord::StrongNeighbour);
        assert_eq!(
            g("Over").note,
            "Overlaps your channel 6 and adds interference."
        );
        assert_eq!(g("Mid").word, NeighbourWord::Neighbour);
        assert_eq!(g("Weakly").word, NeighbourWord::WeakNeighbour);
        assert_eq!(
            g("Weakly").note,
            "Overlaps your channel 6, but its signal is weak here."
        );
        assert_eq!(g("Clear").note, "Doesn't overlap your channel 6.");
        assert_eq!(
            g("Five").note,
            "Your network doesn't use 5 GHz, so it doesn't affect you."
        );
        let hidden = a.networks.iter().find(|g| g.name.is_none()).unwrap();
        assert_eq!(
            hidden.note,
            "The name is not broadcast. Doesn't overlap your channel 6."
        );
    }

    #[test]
    fn unknown_yours_marks_nothing_and_notes_signal() {
        let list = vec![
            b("A", "01", 6, -48),
            test_bss(None, "AA:00:00:00:00:02", 11, -70),
        ];
        let a = analyze(&list, &Yours::default(), Some(Band::Ghz24));
        assert!(a.networks.iter().all(|g| !g.yours));
        assert_eq!(a.networks[0].note, "Signal \u{2212}48 dBm on channel 6.");
        assert_eq!(
            a.networks[1].note,
            "The name is not broadcast. Signal \u{2212}70 dBm on channel 11."
        );
        let by_id = Yours {
            ssid: None,
            bssid: Some("aa:00:00:00:00:01".into()),
        };
        let a = analyze(&list, &by_id, None);
        assert_eq!(a.networks.iter().filter(|g| g.yours).count(), 1);
    }

    #[test]
    fn a_hidden_network_is_yours_by_its_bssid_when_the_ssid_is_known() {
        let list = vec![
            test_bss(None, "AA:00:00:00:00:01", 6, -50),
            b("Other", "02", 11, -60),
        ];
        let yours = Yours {
            ssid: Some("Home".into()),
            bssid: Some("aa:00:00:00:00:01".into()),
        };
        let a = analyze(&list, &yours, Some(Band::Ghz24));
        let hidden = a.networks.iter().find(|g| g.name.is_none()).unwrap();
        assert!(hidden.yours);
        assert_eq!(a.networks.iter().filter(|g| g.yours).count(), 1);
        assert_eq!(view(&a, Band::Ghz24).your_channel, Some(6));
    }
}
