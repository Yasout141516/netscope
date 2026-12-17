//! The blame finder: turns per-layer evidence into a verdict that names the
//! failing layer. Pure and synchronous; evidence is built elsewhere.

mod copy;
pub mod evidence;
pub mod live;
mod verdict;

pub use evidence::{evidence, incident_evidence_window, EvidenceInput, PcFacts, RollupRow};
pub use verdict::verdict;

use crate::model::Layer;
use serde::{Deserialize, Serialize};

/// Layers in walk order. `LayerEvidence::layers` is indexed in this order.
pub const LAYER_ORDER: [Layer; 6] = [
    Layer::Pc,
    Layer::Wifi,
    Layer::Router,
    Layer::Dns,
    Layer::Isp,
    Layer::Internet,
];

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Judgement {
    Good,
    Slow,
    Bad,
    NoData,
    NotUsed,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct LayerFacts {
    pub layer: Layer,
    pub judgement: Judgement,
    /// Router/DNS/ISP/internet: p95 in ms. Wi-Fi: median dBm.
    pub value: Option<f64>,
    pub loss_pct: Option<f64>,
    pub n: u32,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LayerEvidence {
    /// Indexed in `LAYER_ORDER`.
    pub layers: [LayerFacts; 6],
    pub adapter: Option<String>,
    pub ipv4: Option<String>,
    pub gateway: Option<String>,
    pub isp_hop_known: bool,
    pub vpn: bool,
    pub heavy_own_traffic: bool,
    pub wifi_adapter_present: bool,
}

impl LayerEvidence {
    pub fn facts(&self, layer: Layer) -> &LayerFacts {
        &self.layers[layer_index(layer)]
    }
}

pub fn layer_index(layer: Layer) -> usize {
    match layer {
        Layer::Pc => 0,
        Layer::Wifi => 1,
        Layer::Router => 2,
        Layer::Dns => 3,
        Layer::Isp => 4,
        Layer::Internet => 5,
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Culprit {
    None,
    Pc,
    Wifi,
    Router,
    Dns,
    Provider,
    BeyondProvider,
    BeyondRouter,
}

impl Culprit {
    pub fn as_str(&self) -> &'static str {
        match self {
            Culprit::None => "none",
            Culprit::Pc => "pc",
            Culprit::Wifi => "wifi",
            Culprit::Router => "router",
            Culprit::Dns => "dns",
            Culprit::Provider => "provider",
            Culprit::BeyondProvider => "beyond_provider",
            Culprit::BeyondRouter => "beyond_router",
        }
    }

    pub fn parse(s: &str) -> Option<Culprit> {
        match s {
            "none" => Some(Culprit::None),
            "pc" => Some(Culprit::Pc),
            "wifi" => Some(Culprit::Wifi),
            "router" => Some(Culprit::Router),
            "dns" => Some(Culprit::Dns),
            "provider" => Some(Culprit::Provider),
            "beyond_provider" => Some(Culprit::BeyondProvider),
            "beyond_router" => Some(Culprit::BeyondRouter),
            _ => None,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Confidence {
    High,
    Low,
}

impl Confidence {
    pub fn as_f64(&self) -> f64 {
        match self {
            Confidence::High => 1.0,
            Confidence::Low => 0.0,
        }
    }

    pub fn from_f64(v: f64) -> Confidence {
        if v >= 0.5 {
            Confidence::High
        } else {
            Confidence::Low
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Mode {
    Now,
    Past,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayerResult {
    pub layer: Layer,
    pub judgement: Judgement,
    pub measured: String,
    pub evidence: String,
    pub hop_normal: bool,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    pub culprit: Culprit,
    pub confidence: Confidence,
    pub badge: String,
    pub headline: String,
    pub detail: String,
    /// Always 6 entries, in `LAYER_ORDER`.
    pub layers: Vec<LayerResult>,
}
