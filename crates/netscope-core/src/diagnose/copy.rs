//! All user-facing wording for verdicts. Calm, plain, specific; no alarm.

use super::{Culprit, Judgement, LayerEvidence, LayerFacts, Mode};
use crate::model::Layer;

pub const HOP_NORMAL: &str =
    "The provider's hop is slow to answer pings (normal). Real traffic is not affected.";
pub const HEAVY_TRAFFIC: &str = "Your own uploads or downloads were heavy at the time.";
pub const VPN_NOTE: &str = "A VPN was on, so router and provider readings went through it.";
pub const TOO_FEW: &str = "There were too few readings to be sure.";
pub const VPN_ALL_ANSWERED: &str =
    "Every layer answered, but a VPN was on, so router and provider readings went through it.";
pub const HEAVY_ALL_ANSWERED: &str =
    "Every layer answered, but your own uploads or downloads were heavy at the time.";
pub const ISP_NOT_FOUND: &str =
    "Your provider's first hop doesn't answer traces, so it is judged together with the internet.";
pub const NOT_SURE: &str = "Not sure yet — here's what we saw.";

pub fn badge(culprit: Culprit, low: bool) -> &'static str {
    if low {
        return "● Not sure";
    }
    match culprit {
        Culprit::None => "● No culprit",
        Culprit::Pc => "● Culprit: this PC",
        Culprit::Wifi => "● Culprit: your Wi-Fi",
        Culprit::Router => "● Culprit: your router",
        Culprit::Dns => "● Culprit: DNS",
        Culprit::Provider => "● Culprit: your provider",
        Culprit::BeyondProvider => "● Culprit: beyond your provider",
        Culprit::BeyondRouter => "● Culprit: beyond your router",
    }
}

/// `wired`: the Wi-Fi layer was not used, so nothing about Wi-Fi was measured.
/// `pc_down`: nothing past this PC was measured.
pub fn headline(
    culprit: Culprit,
    dns_slow_only: bool,
    mode: Mode,
    wired: bool,
    pc_down: bool,
) -> &'static str {
    let now = mode == Mode::Now;
    match (culprit, now) {
        (Culprit::None, true) => "Every layer passed. Nothing is wrong right now.",
        (Culprit::None, false) => "Every layer looked fine during this period.",
        (Culprit::Pc, true) => "This PC isn't connected.",
        (Culprit::Pc, false) => "This PC wasn't connected.",
        (Culprit::Wifi, true) if pc_down => {
            "It's your Wi-Fi. This PC isn't connected to a network."
        }
        (Culprit::Wifi, false) if pc_down => {
            "It was your Wi-Fi. This PC wasn't connected to a network."
        }
        (Culprit::Wifi, true) => "It's your Wi-Fi. The internet itself is fine.",
        (Culprit::Wifi, false) => "It was your Wi-Fi. The internet itself was fine.",
        (Culprit::Router, true) if wired => "It's your router.",
        (Culprit::Router, false) if wired => "It was your router.",
        (Culprit::Router, true) => "It's your router. Your Wi-Fi is fine.",
        (Culprit::Router, false) => "It was your router. Your Wi-Fi was fine.",
        (Culprit::Dns, true) if dns_slow_only => "It's DNS. Your DNS server is slow to answer.",
        (Culprit::Dns, false) if dns_slow_only => "It was DNS. Your DNS server was slow to answer.",
        (Culprit::Dns, true) => "It's DNS. Your DNS server isn't answering.",
        (Culprit::Dns, false) => "It was DNS. Your DNS server stopped answering.",
        (Culprit::Provider, true) if wired => "It's your provider. Your router is fine.",
        (Culprit::Provider, false) if wired => "It was your provider. Your router was fine.",
        (Culprit::Provider, true) => "It's your provider. Your Wi-Fi and router are fine.",
        (Culprit::Provider, false) => "It was your provider. Your Wi-Fi and router were fine.",
        (Culprit::BeyondProvider, true) => {
            "The problem is beyond your provider. Your network is fine."
        }
        (Culprit::BeyondProvider, false) => {
            "The problem was beyond your provider. Your network was fine."
        }
        (Culprit::BeyondRouter, true) if wired => {
            "The problem is beyond your router. Your router is fine."
        }
        (Culprit::BeyondRouter, false) if wired => {
            "The problem was beyond your router. Your router was fine."
        }
        (Culprit::BeyondRouter, true) => {
            "The problem is beyond your router. Your Wi-Fi and router are fine."
        }
        (Culprit::BeyondRouter, false) => {
            "The problem was beyond your router. Your Wi-Fi and router were fine."
        }
    }
}

/// Name used in "The first layer that looked wrong was <name>".
pub fn culprit_name(culprit: Culprit) -> &'static str {
    match culprit {
        Culprit::None => "none",
        Culprit::Pc => "this PC",
        Culprit::Wifi => "your Wi-Fi",
        Culprit::Router => "your router",
        Culprit::Dns => "DNS",
        Culprit::Provider => "your provider",
        Culprit::BeyondProvider | Culprit::BeyondRouter => "the internet",
    }
}

fn ms(f: &LayerFacts) -> String {
    match f.value {
        Some(v) => format!("{v:.0} ms"),
        None => "no reading".to_string(),
    }
}

fn loss(f: &LayerFacts) -> String {
    match f.loss_pct {
        Some(p) => format!("{p:.0}% lost"),
        None => "loss unknown".to_string(),
    }
}

/// The short "Measured" figure for a layer.
pub fn measured(e: &LayerEvidence, f: &LayerFacts) -> String {
    match f.judgement {
        Judgement::NotUsed if f.layer == Layer::Wifi => "Not used (wired)".to_string(),
        Judgement::NotUsed if f.layer == Layer::Isp => "Not found".to_string(),
        Judgement::NotUsed => "Not used".to_string(),
        Judgement::NoData => "No data".to_string(),
        _ => match f.layer {
            Layer::Pc => {
                if f.judgement == Judgement::Bad {
                    "Not connected".to_string()
                } else {
                    let parts: Vec<&str> = [e.adapter.as_deref(), e.ipv4.as_deref()]
                        .into_iter()
                        .flatten()
                        .collect();
                    if parts.is_empty() {
                        "Connected".to_string()
                    } else {
                        parts.join(" · ")
                    }
                }
            }
            Layer::Wifi => match f.value {
                Some(v) => format!("{v:.0} dBm"),
                None => "No reading".to_string(),
            },
            _ => ms(f),
        },
    }
}

/// One plain sentence for a layer, quoting what was measured.
pub fn layer_evidence(e: &LayerEvidence, f: &LayerFacts, hop_normal: bool) -> String {
    if hop_normal {
        return format!("{} It measured {} with {}.", HOP_NORMAL, ms(f), loss(f));
    }
    match f.judgement {
        Judgement::NotUsed if f.layer == Layer::Wifi => {
            "This PC is on a wired connection, so Wi-Fi was skipped.".to_string()
        }
        Judgement::NotUsed if f.layer == Layer::Isp => ISP_NOT_FOUND.to_string(),
        Judgement::NotUsed => "This layer was not used.".to_string(),
        Judgement::NoData => format!(
            "Only {} reading{} in this period, too few to judge.",
            f.n,
            if f.n == 1 { "" } else { "s" }
        ),
        j => {
            let verb = match j {
                Judgement::Good => "looked fine",
                Judgement::Slow => "was slow",
                _ => "was failing",
            };
            match f.layer {
                Layer::Pc => {
                    if j == Judgement::Bad {
                        if e.wifi_adapter_present {
                            "The Wi-Fi adapter is present but not connected to a network."
                                .to_string()
                        } else {
                            "No network adapter on this PC is connected.".to_string()
                        }
                    } else {
                        let gw = e
                            .gateway
                            .as_deref()
                            .map(|g| format!(", gateway {g}"))
                            .unwrap_or_default();
                        format!("This PC's network connection is up{gw}.")
                    }
                }
                // Signal strength has no loss figure.
                Layer::Wifi => format!("Wi-Fi signal {verb}: median {}.", measured(e, f)),
                Layer::Router => format!(
                    "Your router {verb}: 95th-percentile reply {} with {}.",
                    ms(f),
                    loss(f)
                ),
                Layer::Dns => format!(
                    "Your DNS server {verb}: 95th-percentile reply {} with {}.",
                    ms(f),
                    loss(f)
                ),
                Layer::Isp => format!(
                    "The first hop at your provider {verb}: 95th-percentile reply {} with {}.",
                    ms(f),
                    loss(f)
                ),
                Layer::Internet => format!(
                    "The internet {verb}: 95th-percentile reply {} with {}.",
                    ms(f),
                    loss(f)
                ),
            }
        }
    }
}

/// The detail paragraph for a confident verdict.
pub fn confident_detail(e: &LayerEvidence, culprit: Culprit) -> String {
    let router = e.facts(Layer::Router);
    let internet = e.facts(Layer::Internet);
    match culprit {
        Culprit::None => "Every layer answered normally across the period, with no failed readings that mattered.".to_string(),
        Culprit::Pc => "No network adapter on this PC is connected, so nothing past this PC could be reached.".to_string(),
        Culprit::Wifi if e.facts(Layer::Pc).judgement == Judgement::Bad => {
            "This PC has a Wi-Fi adapter, but it isn't connected to a network.".to_string()
        }
        Culprit::Wifi => {
            let w = e.facts(Layer::Wifi);
            format!(
                "Your Wi-Fi signal was the first layer to go wrong: median {}. Everything after it was affected.",
                measured(e, w)
            )
        }
        Culprit::Router => format!(
            "{} but your router answered with a 95th-percentile reply of {} and {}.",
            if e.facts(Layer::Wifi).judgement == Judgement::NotUsed {
                "This PC is wired, so Wi-Fi isn't involved,"
            } else {
                "Your Wi-Fi was fine,"
            },
            ms(router),
            loss(router)
        ),
        Culprit::Dns => {
            let d = e.facts(Layer::Dns);
            format!(
                "Pages couldn't be found by name: DNS replies had a 95th-percentile of {} with {}. Direct connections to the internet were fine ({}).",
                ms(d),
                loss(d),
                ms(internet)
            )
        }
        Culprit::Provider => {
            let i = e.facts(Layer::Isp);
            format!(
                "Your router was fine ({}), but the first hop at your provider had a 95th-percentile reply of {} with {}, and the internet measured {} with {}.",
                ms(router),
                ms(i),
                loss(i),
                ms(internet),
                loss(internet)
            )
        }
        Culprit::BeyondProvider => {
            let i = e.facts(Layer::Isp);
            format!(
                "Your router and your provider's first hop were fine ({} and {}), but the internet measured {} with {}.",
                ms(router),
                ms(i),
                ms(internet),
                loss(internet)
            )
        }
        Culprit::BeyondRouter => format!(
            "Your router was fine ({}), but the internet measured {} with {}. No provider hop was found to narrow it down.",
            ms(router),
            ms(internet),
            loss(internet)
        ),
    }
}

pub fn layer_name(layer: Layer) -> &'static str {
    match layer {
        Layer::Pc => "this PC",
        Layer::Wifi => "your Wi-Fi",
        Layer::Router => "your router",
        Layer::Dns => "DNS",
        Layer::Isp => "your provider",
        Layer::Internet => "the internet",
    }
}

/// `first_wrong` is the name of the first layer that looked wrong, if any.
/// `all_answered`: no culprit, nothing wrong and enough readings, so only a VPN
/// or heavy own traffic made the all-clear uncertain.
pub fn low_detail(
    first_wrong: Option<&str>,
    vpn: bool,
    heavy: bool,
    too_few: bool,
    all_answered: bool,
) -> String {
    if all_answered && vpn {
        let mut s = VPN_ALL_ANSWERED.to_string();
        if heavy {
            s.push(' ');
            s.push_str(HEAVY_TRAFFIC);
        }
        return s;
    }
    if all_answered && heavy {
        return HEAVY_ALL_ANSWERED.to_string();
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(name) = first_wrong {
        parts.push(format!(
            "The first layer that looked wrong was {name}, but the evidence is mixed."
        ));
    }
    if vpn {
        parts.push(VPN_NOTE.to_string());
    }
    if heavy {
        parts.push(HEAVY_TRAFFIC.to_string());
    }
    if too_few {
        parts.push(TOO_FEW.to_string());
    }
    parts.join(" ")
}
