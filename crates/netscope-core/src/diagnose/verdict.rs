use super::copy;
use super::{
    layer_index, Confidence, Culprit, Judgement, LayerEvidence, LayerResult, Mode, Verdict,
    LAYER_ORDER,
};
use crate::model::Layer;

fn wrong(j: Judgement) -> bool {
    matches!(j, Judgement::Slow | Judgement::Bad)
}

/// Who is to blame, the culprit layer's own judgement, and whether the hop
/// answered too few pings to confirm a provider verdict.
struct Blame {
    culprit: Culprit,
    judgement: Judgement,
    isp_unconfirmed: bool,
}

/// The PC is not connected: the walk stops there, whatever the culprit.
fn pc_down(e: &LayerEvidence) -> bool {
    e.facts(Layer::Pc).judgement == Judgement::Bad
}

fn blame(e: &LayerEvidence) -> Blame {
    let j = |l: Layer| e.facts(l).judgement;
    let found = |culprit, judgement| Blame {
        culprit,
        judgement,
        isp_unconfirmed: false,
    };
    if pc_down(e) {
        let culprit = if e.wifi_adapter_present {
            Culprit::Wifi
        } else {
            Culprit::Pc
        };
        return found(culprit, Judgement::Bad);
    }
    // A weak signal only stops the walk when it shows: the Wi-Fi itself is
    // failing, or the router behind it is not answering well either.
    if weak_wifi_matters(e) {
        return found(Culprit::Wifi, j(Layer::Wifi));
    }
    if wrong(j(Layer::Router)) {
        return found(Culprit::Router, j(Layer::Router));
    }
    if wrong(j(Layer::Dns)) && j(Layer::Internet) == Judgement::Good {
        return found(Culprit::Dns, j(Layer::Dns));
    }
    let internet = j(Layer::Internet);
    if wrong(internet) {
        return match j(Layer::Isp) {
            Judgement::Slow | Judgement::Bad => found(Culprit::Provider, internet),
            Judgement::Good => found(Culprit::BeyondProvider, internet),
            _ if !e.isp_hop_known => found(Culprit::BeyondRouter, internet),
            _ => Blame {
                isp_unconfirmed: true,
                ..found(Culprit::BeyondProvider, internet)
            },
        };
    }
    found(Culprit::None, Judgement::Good)
}

fn weak_wifi_matters(e: &LayerEvidence) -> bool {
    match e.facts(Layer::Wifi).judgement {
        Judgement::Bad => true,
        Judgement::Slow => e.facts(Layer::Router).judgement != Judgement::Good,
        _ => false,
    }
}

/// Layers that must be good, with enough samples, for a confident verdict.
fn earlier_layers(culprit: Culprit, from_pc: bool) -> &'static [Layer] {
    if from_pc {
        return &[];
    }
    match culprit {
        Culprit::None | Culprit::Pc => &[],
        Culprit::Wifi => &[Layer::Pc],
        Culprit::Router => &[Layer::Pc, Layer::Wifi],
        _ => &[Layer::Pc, Layer::Wifi, Layer::Router],
    }
}

/// Layers after the culprit that must agree with it. The provider hop is left
/// out below the provider: a hop's own loss is usually ICMP deprioritisation.
fn later_layers(culprit: Culprit) -> &'static [Layer] {
    match culprit {
        Culprit::Wifi => &[Layer::Router, Layer::Dns, Layer::Internet],
        Culprit::Router => &[Layer::Dns, Layer::Internet],
        Culprit::Dns | Culprit::Provider => &[Layer::Internet],
        _ => &[],
    }
}

/// The layer whose loss the culprit is judged on, if it has one.
fn culprit_layer(culprit: Culprit) -> Option<Layer> {
    match culprit {
        Culprit::Wifi => Some(Layer::Wifi),
        Culprit::Router => Some(Layer::Router),
        Culprit::Dns => Some(Layer::Dns),
        Culprit::Provider => Some(Layer::Isp),
        _ => None,
    }
}

const MIN_SAMPLES: u32 = 6;
/// A later layer losing this many points more than the culprit is not
/// explained by it.
const LOSS_MARGIN_PCT: f64 = 20.0;

/// Whether the layers after the culprit agree with it. A Slow culprit carries
/// on only into Slow layers (a later Bad layer is a bigger problem it cannot
/// explain); unmeasured layers are ignored. For any culprit, a later layer
/// losing far more than it does is not explained by it.
fn carried(e: &LayerEvidence, b: &Blame) -> bool {
    let measured: Vec<&super::LayerFacts> = later_layers(b.culprit)
        .iter()
        .map(|&l| e.facts(l))
        .filter(|f| !matches!(f.judgement, Judgement::NoData | Judgement::NotUsed))
        .collect();
    let slow_carries =
        b.judgement == Judgement::Bad || measured.iter().all(|f| f.judgement == Judgement::Slow);
    let own_loss = culprit_layer(b.culprit)
        .and_then(|l| e.facts(l).loss_pct)
        .unwrap_or(0.0);
    let explained = measured
        .iter()
        .all(|f| f.loss_pct.unwrap_or(0.0) - own_loss <= LOSS_MARGIN_PCT);
    slow_carries && explained
}

pub fn verdict(e: &LayerEvidence, mode: Mode) -> Verdict {
    let b = blame(e);
    let culprit = b.culprit;

    let hop_normal = wrong(e.facts(Layer::Isp).judgement)
        && e.facts(Layer::Internet).judgement == Judgement::Good;

    let mut too_few = b.isp_unconfirmed;
    // A VPN or heavy own traffic colours every reading, whatever the culprit.
    let mut low = e.vpn || e.heavy_own_traffic;
    let mut first_wrong = None;
    if culprit != Culprit::None {
        first_wrong = Some(copy::culprit_name(culprit));
        for &l in earlier_layers(culprit, pc_down(e)) {
            let f = e.facts(l);
            let ok = match f.judgement {
                Judgement::NotUsed => true,
                Judgement::Good => l == Layer::Pc || f.n >= MIN_SAMPLES,
                // The walk passed a weak signal because the router was good.
                Judgement::Slow => l == Layer::Wifi && !weak_wifi_matters(e),
                _ => false,
            };
            if !ok {
                too_few = true;
            }
        }
        low |= too_few || !carried(e, &b);
    } else {
        // No culprit is only an all-clear when every layer was actually good.
        for &l in &LAYER_ORDER {
            let j = e.facts(l).judgement;
            let normal_hop = l == Layer::Isp && hop_normal;
            if wrong(j) && !normal_hop {
                low = true;
                first_wrong.get_or_insert(copy::layer_name(l));
            } else if j == Judgement::NoData {
                low = true;
                too_few = true;
            }
        }
    }

    let dns_slow_only = culprit == Culprit::Dns && b.judgement == Judgement::Slow;
    let (headline, detail) = if low {
        let all_answered = culprit == Culprit::None && first_wrong.is_none() && !too_few;
        (
            copy::NOT_SURE.to_string(),
            copy::low_detail(
                first_wrong,
                e.vpn,
                e.heavy_own_traffic,
                too_few,
                all_answered,
            ),
        )
    } else {
        (
            copy::headline(
                culprit,
                dns_slow_only,
                mode,
                e.facts(Layer::Wifi).judgement == Judgement::NotUsed,
                pc_down(e),
            )
            .to_string(),
            copy::confident_detail(e, culprit),
        )
    };

    let layers = LAYER_ORDER
        .iter()
        .map(|&layer| {
            let f = &e.layers[layer_index(layer)];
            let hop = layer == Layer::Isp && hop_normal;
            LayerResult {
                layer,
                judgement: f.judgement,
                measured: copy::measured(e, f),
                evidence: copy::layer_evidence(e, f, hop),
                hop_normal: hop,
            }
        })
        .collect();

    Verdict {
        culprit,
        confidence: if low {
            Confidence::Low
        } else {
            Confidence::High
        },
        badge: copy::badge(culprit, low).to_string(),
        headline,
        detail,
        layers,
    }
}

#[cfg(test)]
mod tests {
    use crate::diagnose::*;
    use crate::model::Layer;
    use Judgement::*;

    fn ev(set: &[(Layer, Judgement)]) -> LayerEvidence {
        let mut layers = LAYER_ORDER.map(|layer| LayerFacts {
            layer,
            judgement: Good,
            value: None,
            loss_pct: None,
            n: 10,
        });
        for (layer, j) in set {
            let f = &mut layers[layer_index(*layer)];
            f.judgement = *j;
            if matches!(j, NoData | NotUsed) {
                f.n = 0;
            }
        }
        LayerEvidence {
            layers,
            adapter: None,
            ipv4: None,
            gateway: None,
            isp_hop_known: true,
            vpn: false,
            heavy_own_traffic: false,
            wifi_adapter_present: false,
        }
    }

    fn now(set: &[(Layer, Judgement)]) -> Verdict {
        verdict(&ev(set), Mode::Now)
    }

    #[test]
    fn all_good_has_no_culprit_and_high_confidence() {
        let v = now(&[]);
        assert_eq!(v.culprit, Culprit::None);
        assert_eq!(v.confidence, Confidence::High);
        assert_eq!(
            v.headline,
            "Every layer passed. Nothing is wrong right now."
        );
        assert_eq!(v.badge, "● No culprit");
        assert_eq!(v.layers.len(), 6);
    }

    #[test]
    fn router_down_blames_the_router() {
        let v = now(&[(Layer::Router, Bad)]);
        assert_eq!(v.culprit, Culprit::Router);
        assert_eq!(v.confidence, Confidence::High);
    }

    #[test]
    fn earlier_bad_layer_takes_the_blame() {
        let v = now(&[(Layer::Wifi, Bad), (Layer::Router, Bad)]);
        assert_eq!(v.culprit, Culprit::Wifi);
        assert_eq!(v.confidence, Confidence::High);
    }

    #[test]
    fn dns_bad_with_internet_good_blames_dns() {
        let v = now(&[(Layer::Dns, Bad)]);
        assert_eq!(v.culprit, Culprit::Dns);
        assert_eq!(v.headline, "It's DNS. Your DNS server isn't answering.");
        assert_eq!(v.confidence, Confidence::High);
    }

    #[test]
    fn dns_failing_with_internet_down_blames_the_provider_not_dns() {
        let v = now(&[
            (Layer::Dns, Bad),
            (Layer::Isp, Bad),
            (Layer::Internet, Bad),
            (Layer::Router, Good),
        ]);
        assert_eq!(v.culprit, Culprit::Provider);
        assert_eq!(v.confidence, Confidence::High);
    }

    #[test]
    fn isp_and_internet_bad_with_router_good_blames_the_provider() {
        let v = now(&[(Layer::Isp, Bad), (Layer::Internet, Bad)]);
        assert_eq!(v.culprit, Culprit::Provider);
        assert_eq!(v.confidence, Confidence::High);
    }

    #[test]
    fn internet_bad_with_clean_hop_is_beyond_the_provider() {
        let v = now(&[(Layer::Isp, Good), (Layer::Internet, Bad)]);
        assert_eq!(v.culprit, Culprit::BeyondProvider);
        assert_eq!(v.confidence, Confidence::High);
    }

    #[test]
    fn hop_only_loss_is_normal_and_blames_no_one() {
        let v = now(&[(Layer::Isp, Bad), (Layer::Internet, Good)]);
        assert_eq!(v.culprit, Culprit::None);
        assert_eq!(v.confidence, Confidence::High);
        let isp = &v.layers[layer_index(Layer::Isp)];
        assert!(isp.hop_normal);
        assert!(isp
            .evidence
            .contains("hop is slow to answer pings (normal)"));
    }

    #[test]
    fn no_isp_hop_merges_into_beyond_router() {
        let mut e = ev(&[(Layer::Isp, NoData), (Layer::Internet, Bad)]);
        e.isp_hop_known = false;
        let v = verdict(&e, Mode::Now);
        assert_eq!(v.culprit, Culprit::BeyondRouter);
        assert_eq!(v.confidence, Confidence::High);
    }

    #[test]
    fn slow_wifi_carrying_downstream_is_high_confidence() {
        let v = now(&[
            (Layer::Wifi, Slow),
            (Layer::Router, Slow),
            (Layer::Dns, Slow),
            (Layer::Internet, Slow),
        ]);
        assert_eq!(v.culprit, Culprit::Wifi);
        assert_eq!(v.confidence, Confidence::High);
    }

    #[test]
    fn slow_culprit_not_carried_downstream_is_low() {
        let v = now(&[(Layer::Router, Slow)]);
        assert_eq!(v.culprit, Culprit::Router);
        assert_eq!(v.confidence, Confidence::Low);
    }

    #[test]
    fn too_few_samples_before_the_culprit_is_low() {
        let v = now(&[(Layer::Router, NoData), (Layer::Internet, Bad)]);
        assert!(matches!(
            v.culprit,
            Culprit::BeyondProvider | Culprit::BeyondRouter
        ));
        assert_eq!(v.confidence, Confidence::Low);
        assert!(v.detail.contains("There were too few readings to be sure."));
    }

    #[test]
    fn vpn_lowers_confidence() {
        let mut e = ev(&[(Layer::Router, Bad)]);
        e.vpn = true;
        let v = verdict(&e, Mode::Now);
        assert_eq!(v.culprit, Culprit::Router);
        assert_eq!(v.confidence, Confidence::Low);
        assert!(v.detail.contains("VPN"));
    }

    #[test]
    fn heavy_traffic_lowers_confidence_and_says_so() {
        let mut e = ev(&[(Layer::Internet, Bad)]);
        e.heavy_own_traffic = true;
        let v = verdict(&e, Mode::Now);
        assert_eq!(v.confidence, Confidence::Low);
        assert!(v
            .detail
            .contains("Your own uploads or downloads were heavy at the time."));
    }

    #[test]
    fn wifi_off_blames_wifi_and_no_adapter_blames_the_pc() {
        let mut e = ev(&[(Layer::Pc, Bad)]);
        e.wifi_adapter_present = true;
        assert_eq!(verdict(&e, Mode::Now).culprit, Culprit::Wifi);
        e.wifi_adapter_present = false;
        let v = verdict(&e, Mode::Now);
        assert_eq!(v.culprit, Culprit::Pc);
        assert_eq!(v.headline, "This PC isn't connected.");
    }

    #[test]
    fn low_confidence_says_not_sure() {
        let v = now(&[(Layer::Router, Slow)]);
        assert_eq!(v.confidence, Confidence::Low);
        assert!(v.headline.starts_with("Not sure yet"));
        assert_eq!(v.badge, "● Not sure");
        assert!(v.detail.starts_with(
            "The first layer that looked wrong was your router, but the evidence is mixed."
        ));
    }

    #[test]
    fn past_mode_uses_past_tense() {
        let v = verdict(&ev(&[(Layer::Router, Bad)]), Mode::Past);
        assert_eq!(v.headline, "It was your router. Your Wi-Fi was fine.");
    }

    #[test]
    fn ethernet_skips_wifi() {
        let v = now(&[(Layer::Wifi, NotUsed), (Layer::Router, Bad)]);
        assert_eq!(v.culprit, Culprit::Router);
        assert_eq!(v.confidence, Confidence::High);
        assert_eq!(
            v.layers[layer_index(Layer::Wifi)].measured,
            "Not used (wired)"
        );
    }

    fn assert_not_sure_none(v: &Verdict) {
        assert_eq!(v.culprit, Culprit::None);
        assert_eq!(v.confidence, Confidence::Low);
        assert!(v.headline.starts_with("Not sure yet"));
        assert_eq!(v.badge, "● Not sure");
    }

    #[test]
    fn dns_bad_with_internet_no_data_is_not_an_all_clear() {
        let v = now(&[(Layer::Dns, Bad), (Layer::Internet, NoData)]);
        assert_not_sure_none(&v);
        assert!(v
            .detail
            .starts_with("The first layer that looked wrong was DNS, but the evidence is mixed."));
    }

    #[test]
    fn slow_only_layer_with_no_culprit_is_not_sure() {
        // Slow DNS is only blamed while the internet is good; with the
        // internet unmeasured nobody is blamed, and it is not an all-clear.
        let v = now(&[(Layer::Dns, Slow), (Layer::Internet, NoData)]);
        assert_not_sure_none(&v);
        assert!(v
            .detail
            .starts_with("The first layer that looked wrong was DNS, but the evidence is mixed."));
    }

    #[test]
    fn router_no_data_with_rest_good_is_not_an_all_clear() {
        let v = now(&[(Layer::Router, NoData)]);
        assert_not_sure_none(&v);
        assert_eq!(v.detail, "There were too few readings to be sure.");
    }

    #[test]
    fn isp_bad_with_internet_no_data_is_not_an_all_clear() {
        let v = now(&[(Layer::Isp, Bad), (Layer::Internet, NoData)]);
        assert_not_sure_none(&v);
        assert!(v.detail.starts_with(
            "The first layer that looked wrong was your provider, but the evidence is mixed."
        ));
    }

    fn with_loss(mut e: LayerEvidence, l: Layer, loss: f64) -> LayerEvidence {
        e.layers[layer_index(l)].loss_pct = Some(loss);
        e
    }

    #[test]
    fn slow_router_does_not_explain_heavy_loss_beyond_it() {
        // I4: p95 35 ms with 0% loss cannot account for 60% loss past it.
        let e = ev(&[
            (Layer::Router, Slow),
            (Layer::Isp, Bad),
            (Layer::Internet, Bad),
            (Layer::Dns, Bad),
        ]);
        let e = with_loss(e, Layer::Router, 0.0);
        let e = with_loss(e, Layer::Isp, 60.0);
        let e = with_loss(e, Layer::Internet, 60.0);
        let v = verdict(&e, Mode::Now);
        assert_eq!(v.culprit, Culprit::Router);
        assert_eq!(v.confidence, Confidence::Low, "{v:?}");
    }

    #[test]
    fn a_short_router_blip_in_a_long_provider_outage_is_low() {
        // I4: a 3-timeout run (0.4% loss) makes the router Bad over a long
        // window, but the internet's 60% loss is not explained by it.
        let e = ev(&[
            (Layer::Router, Bad),
            (Layer::Isp, Bad),
            (Layer::Internet, Bad),
            (Layer::Dns, Bad),
        ]);
        let e = with_loss(e, Layer::Router, 0.4);
        let e = with_loss(e, Layer::Isp, 60.0);
        let e = with_loss(e, Layer::Dns, 60.0);
        let e = with_loss(e, Layer::Internet, 60.0);
        let v = verdict(&e, Mode::Past);
        assert_eq!(v.culprit, Culprit::Router);
        assert_eq!(v.confidence, Confidence::Low, "{v:?}");
    }

    #[test]
    fn a_bad_culprit_with_matching_loss_downstream_stays_high() {
        let e = ev(&[
            (Layer::Router, Bad),
            (Layer::Dns, Bad),
            (Layer::Internet, Bad),
        ]);
        let e = with_loss(e, Layer::Router, 100.0);
        let e = with_loss(e, Layer::Dns, 100.0);
        let e = with_loss(e, Layer::Internet, 100.0);
        assert_eq!(verdict(&e, Mode::Now).confidence, Confidence::High);
    }

    #[test]
    fn slow_culprit_with_no_data_downstream_ignores_the_gaps() {
        let v = now(&[
            (Layer::Wifi, Slow),
            (Layer::Router, Slow),
            (Layer::Dns, NoData),
            (Layer::Internet, Slow),
        ]);
        assert_eq!(v.culprit, Culprit::Wifi);
        assert_eq!(v.confidence, Confidence::High, "{v:?}");
    }

    #[test]
    fn vpn_lowers_an_all_clear() {
        // I5: through a full-tunnel VPN the router and provider readings went
        // through the tunnel, so "every layer passed" is not certain.
        let mut e = ev(&[]);
        e.vpn = true;
        let v = verdict(&e, Mode::Now);
        assert_eq!(v.culprit, Culprit::None);
        assert_eq!(v.confidence, Confidence::Low);
        assert_eq!(
            v.detail,
            "Every layer answered, but a VPN was on, so router and provider readings went through it."
        );
    }

    #[test]
    fn heavy_traffic_lowers_an_all_clear() {
        let mut e = ev(&[]);
        e.heavy_own_traffic = true;
        let v = verdict(&e, Mode::Now);
        assert_eq!(v.culprit, Culprit::None);
        assert_eq!(v.confidence, Confidence::Low);
        assert_eq!(
            v.detail,
            "Every layer answered, but your own uploads or downloads were heavy at the time."
        );
    }

    #[test]
    fn weak_wifi_with_a_good_router_does_not_stop_the_walk() {
        // Minor 9: the router answers fine through the weak signal, so the
        // internet being down is named, not the Wi-Fi.
        let v = now(&[
            (Layer::Wifi, Slow),
            (Layer::Isp, Good),
            (Layer::Internet, Bad),
        ]);
        assert_eq!(v.culprit, Culprit::BeyondProvider, "{v:?}");
        // Weak Wi-Fi with the router also failing still stops it.
        let v = now(&[(Layer::Wifi, Slow), (Layer::Router, Bad)]);
        assert_eq!(v.culprit, Culprit::Wifi);
    }

    #[test]
    fn wired_router_detail_does_not_mention_wifi_being_fine() {
        let v = now(&[(Layer::Wifi, NotUsed), (Layer::Router, Bad)]);
        assert!(!v.detail.contains("Wi-Fi was fine"));
        assert!(v.detail.contains("wired"));
    }

    #[test]
    fn a_wired_pc_headline_never_mentions_wifi() {
        // N1: nothing about Wi-Fi was measured.
        let wired = |extra: &[(Layer, Judgement)], mode| {
            let mut set = vec![(Layer::Wifi, NotUsed)];
            set.extend_from_slice(extra);
            verdict(&ev(&set), mode)
        };
        let v = wired(&[(Layer::Router, Bad)], Mode::Now);
        assert_eq!(v.headline, "It's your router.");
        assert_eq!(
            wired(&[(Layer::Router, Bad)], Mode::Past).headline,
            "It was your router."
        );
        let v = wired(&[(Layer::Isp, Bad), (Layer::Internet, Bad)], Mode::Now);
        assert_eq!(v.culprit, Culprit::Provider);
        assert_eq!(v.headline, "It's your provider. Your router is fine.");
        let v = wired(&[(Layer::Isp, Bad), (Layer::Internet, Bad)], Mode::Past);
        assert_eq!(v.headline, "It was your provider. Your router was fine.");
        let mut e = ev(&[(Layer::Wifi, NotUsed), (Layer::Internet, Bad)]);
        e.isp_hop_known = false;
        e.layers[layer_index(Layer::Isp)].judgement = NotUsed;
        let v = verdict(&e, Mode::Now);
        assert_eq!(v.culprit, Culprit::BeyondRouter);
        assert_eq!(
            v.headline,
            "The problem is beyond your router. Your router is fine."
        );
        assert_eq!(
            verdict(&e, Mode::Past).headline,
            "The problem was beyond your router. Your router was fine."
        );
    }

    #[test]
    fn wifi_off_headline_does_not_claim_the_internet_is_fine() {
        // N1: with the PC down nothing past it was measured.
        let mut e = ev(&[(Layer::Pc, Bad)]);
        e.wifi_adapter_present = true;
        assert_eq!(
            verdict(&e, Mode::Now).headline,
            "It's your Wi-Fi. This PC isn't connected to a network."
        );
        assert_eq!(
            verdict(&e, Mode::Past).headline,
            "It was your Wi-Fi. This PC wasn't connected to a network."
        );
        // A weak signal with the PC up keeps the old words.
        let v = now(&[(Layer::Wifi, Bad), (Layer::Router, Bad)]);
        assert_eq!(v.headline, "It's your Wi-Fi. The internet itself is fine.");
    }
}
