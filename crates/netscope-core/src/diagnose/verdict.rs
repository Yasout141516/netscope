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
    from_pc: bool,
}

fn blame(e: &LayerEvidence) -> Blame {
    let j = |l: Layer| e.facts(l).judgement;
    let found = |culprit, judgement| Blame {
        culprit,
        judgement,
        isp_unconfirmed: false,
        from_pc: false,
    };
    if j(Layer::Pc) == Judgement::Bad {
        let culprit = if e.wifi_adapter_present {
            Culprit::Wifi
        } else {
            Culprit::Pc
        };
        return Blame {
            from_pc: true,
            ..found(culprit, Judgement::Bad)
        };
    }
    for (layer, culprit) in [
        (Layer::Wifi, Culprit::Wifi),
        (Layer::Router, Culprit::Router),
    ] {
        if wrong(j(layer)) {
            return found(culprit, j(layer));
        }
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

/// Layers after the culprit whose slowness shows the problem carried on.
fn later_layers(culprit: Culprit) -> &'static [Layer] {
    match culprit {
        Culprit::Wifi => &[Layer::Router, Layer::Dns, Layer::Internet],
        Culprit::Router => &[Layer::Dns, Layer::Internet],
        Culprit::Dns => &[Layer::Internet],
        _ => &[],
    }
}

const MIN_SAMPLES: u32 = 6;

pub fn verdict(e: &LayerEvidence, mode: Mode) -> Verdict {
    let b = blame(e);
    let culprit = b.culprit;

    let hop_normal = e.facts(Layer::Isp).judgement != Judgement::NotUsed
        && wrong(e.facts(Layer::Isp).judgement)
        && e.facts(Layer::Internet).judgement == Judgement::Good;

    let mut too_few = b.isp_unconfirmed;
    let mut low = false;
    if culprit != Culprit::None {
        for &l in earlier_layers(culprit, b.from_pc) {
            let f = e.facts(l);
            let ok = match f.judgement {
                Judgement::NotUsed => true,
                Judgement::Good => l == Layer::Pc || f.n >= MIN_SAMPLES,
                _ => false,
            };
            if !ok {
                too_few = true;
            }
        }
        let carried = b.judgement == Judgement::Bad
            || later_layers(culprit)
                .iter()
                .all(|&l| e.facts(l).judgement != Judgement::Good);
        low = too_few || !carried || e.vpn || e.heavy_own_traffic;
    }

    // No culprit is only an all-clear when every layer was actually good.
    let mut first_wrong = (culprit != Culprit::None).then(|| copy::culprit_name(culprit));
    if culprit == Culprit::None {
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
        (
            copy::NOT_SURE.to_string(),
            copy::low_detail(first_wrong, e.vpn, e.heavy_own_traffic, too_few),
        )
    } else {
        (
            copy::headline(culprit, dns_slow_only, mode).to_string(),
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

    #[test]
    fn wired_router_detail_does_not_mention_wifi_being_fine() {
        let v = now(&[(Layer::Wifi, NotUsed), (Layer::Router, Bad)]);
        assert!(!v.detail.contains("Wi-Fi was fine"));
        assert!(v.detail.contains("wired"));
    }
}
