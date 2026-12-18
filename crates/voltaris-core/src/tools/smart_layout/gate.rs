//! Engineering gate: the checks a design must pass on its real copper before
//! release, driven by the design spec the user locked before layout.
//!
//! - power: every track of a rail against IPC-2152 (pass) and IPC-2221 (hard
//!   minimum) for the rail's spec current, and the vias each layer change needs;
//! - thermal: a first-order junction and board temperature for every part the
//!   spec lists as dissipating power, from the same-net copper around it;
//! - return paths: fast signals with no plane on the adjacent layer, and fast
//!   layer changes with no ground via nearby;
//! - connectivity: pads cut off from the rest of their net, and a stitching
//!   plan that joins isolated ground pads to the main plane with a via.

use super::model::{Board, PadShape};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use voltaris_sexp::parser::SexpNode;

type P = (f64, f64);
type Rect = (f64, f64, f64, f64);

const MIL: f64 = 0.0254;
const OZ_MM: f64 = 0.035;

pub const IPC_BASIS: &str = "Track widths: IPC-2152 baseline chart (Brooks & Adam curve fit, no adjacent planes, so conservative) for PASS, and IPC-2221 (I = k·ΔT^0.44·A^0.725) as the hard minimum. Vias: IPC-2221 external constant applied to the plated barrel.";

pub fn ipc2152_area_mil2(i: f64, rise: f64) -> f64 {
    (117.555 * rise.powf(-0.913) + 1.15) * i.powf(0.84 * rise.powf(-0.108) + 1.159)
}

pub fn ipc2152_width_mm(i: f64, rise: f64, t: f64) -> f64 {
    ipc2152_area_mil2(i, rise) / (t / MIL) * MIL
}

pub fn ipc2221_width_mm(i: f64, rise: f64, t: f64, external: bool) -> f64 {
    let k = if external { 0.048 } else { 0.024 };
    let area = (i / (k * rise.powf(0.44))).powf(1.0 / 0.725);
    area / (t / MIL) * MIL
}

pub fn ipc2152_rise_c(i: f64, width: f64, t: f64) -> f64 {
    let area = (width / MIL) * (t / MIL);
    let (mut lo, mut hi) = (0.5_f64, 400.0_f64);
    if ipc2152_area_mil2(i, hi) > area {
        return hi;
    }
    for _ in 0..80 {
        let mid = (lo + hi) / 2.0;
        if ipc2152_area_mil2(i, mid) > area {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    (lo + hi) / 2.0
}

pub fn via_current_a(drill: f64, plating: f64, rise: f64) -> f64 {
    let area = std::f64::consts::PI * plating * (drill - plating);
    0.048 * rise.powf(0.44) * (area / (MIL * MIL)).powf(0.725)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Rail {
    pub net: String,
    #[serde(default)]
    pub voltage: Option<f64>,
    #[serde(default)]
    pub current_a: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HotPart {
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub vin: Option<f64>,
    #[serde(default)]
    pub vout: Option<f64>,
    #[serde(default)]
    pub current_a: Option<f64>,
    #[serde(default)]
    pub loss_w: Option<f64>,
    #[serde(default)]
    pub efficiency: Option<f64>,
    #[serde(default)]
    pub ohms: Option<f64>,
    #[serde(default)]
    pub rds_on_ohm: Option<f64>,
    #[serde(default)]
    pub vf: Option<f64>,
    #[serde(default)]
    pub theta_jc_c_w: Option<f64>,
    #[serde(default)]
    pub tj_max_c: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Copper {
    #[serde(default)]
    pub outer_oz: Option<f64>,
    #[serde(default)]
    pub inner_oz: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Spec {
    #[serde(default)]
    pub rails: Vec<Rail>,
    #[serde(default)]
    pub parts: Vec<HotPart>,
    #[serde(default)]
    pub copper: Copper,
    #[serde(default)]
    pub temp_rise_c: Option<f64>,
    #[serde(default)]
    pub ambient_c: Option<f64>,
    #[serde(default)]
    pub plating_mm: Option<f64>,
    #[serde(default)]
    pub fast_nets: Vec<String>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

fn base(net: &str) -> &str {
    net.rsplit('/').next().unwrap_or(net)
}

pub fn is_ground(net: &str) -> bool {
    let n = base(net).to_ascii_uppercase();
    let n = n.trim_start_matches(['A', 'D', 'P', 'S', 'C', 'E']);
    n.starts_with("GND")
        || base(net).to_ascii_uppercase().starts_with("VSS")
        || n == "0V"
        || base(net).eq_ignore_ascii_case("EARTH")
}

pub fn is_power(net: &str) -> bool {
    if is_ground(net) {
        return false;
    }
    let n = base(net).to_ascii_uppercase();
    let b = n.as_bytes();
    if n.starts_with('+') {
        return true;
    }
    let volt = |s: &str| {
        let mut chars = s.chars().peekable();
        let mut digits = 0;
        while chars.peek().is_some_and(|c| c.is_ascii_digit()) {
            chars.next();
            digits += 1;
        }
        digits > 0 && chars.next() == Some('V')
    };
    if volt(&n) || (b.first() == Some(&b'V') && volt(&n[1..])) {
        return true;
    }
    [
        "VCC", "VDD", "VBUS", "VIN", "VBAT", "VSYS", "VOUT", "VM", "VMOT", "VBUCK", "VLDO", "VIO",
        "VREF", "VUSB", "VEXT", "VMAIN", "VPP", "VDC", "AVDD", "DVDD", "PVDD", "VCORE",
    ]
    .iter()
    .any(|p| n.starts_with(p))
}

const HIGH_SPEED: &[&str] = &[
    "USB_D", "USBD", "XTAL", "XIN", "XOUT", "OSC", "RGMII", "RMII", "MDI", "LVDS", "HDMI", "MIPI",
    "EMMC", "DDR", "PCIE", "QSPI", "SDIO", "ETH_",
];
const EDGE_RATE: &[&str] = &["CLK", "SCK", "SCLK", "MOSI", "MISO", "SWCLK", "TCK"];

/// 2 = high-speed (USB data, crystals, Ethernet, memory buses): a gap in the
/// reference plane is an error; 1 = fast edges (SPI, debug clocks): a warning;
/// 0 = slow.
pub fn speed(net: &str, extra: &[String]) -> u8 {
    if is_power(net) || is_ground(net) {
        return 0;
    }
    let n = base(net).to_ascii_uppercase();
    let listed = extra.iter().any(|e| {
        let e = e
            .trim_matches(|c| c == '^' || c == '$')
            .to_ascii_uppercase();
        !e.is_empty() && n.contains(&e)
    });
    if listed
        || HIGH_SPEED.iter().any(|f| n.contains(f))
        || matches!(n.as_str(), "D+" | "D-" | "DP" | "DM" | "DN")
        || n.ends_with("_DP")
        || n.ends_with("_DN")
        || n.ends_with("_DM")
        || n.ends_with("D+")
        || n.ends_with("D-")
    {
        2
    } else if EDGE_RATE.iter().any(|f| n.contains(f)) {
        1
    } else {
        0
    }
}

pub fn is_fast(net: &str, extra: &[String]) -> bool {
    speed(net, extra) > 0
}

#[derive(Debug, Clone)]
pub struct Fill {
    pub net: String,
    pub layer: String,
    pub outline: Vec<P>,
    pub bbox: Rect,
    pub area: f64,
}

impl Fill {
    pub fn new(net: String, layer: String, outline: Vec<P>) -> Self {
        let bbox = bbox_of(&outline);
        let area = polygon_area(&outline);
        Self {
            net,
            layer,
            outline,
            bbox,
            area,
        }
    }
    pub fn contains(&self, p: P) -> bool {
        let b = self.bbox;
        p.0 >= b.0 && p.0 <= b.2 && p.1 >= b.1 && p.1 <= b.3 && inside(p, &self.outline)
    }
}

#[derive(Debug, Clone)]
pub struct GSeg {
    pub net: String,
    pub layer: String,
    pub a: P,
    pub b: P,
    pub width: f64,
}

#[derive(Debug, Clone)]
pub struct GVia {
    pub net: String,
    pub at: P,
    pub size: f64,
    pub drill: f64,
}

#[derive(Debug, Clone)]
pub struct GPad {
    pub reference: String,
    pub number: String,
    pub net: String,
    pub at: P,
    pub size: (f64, f64),
    pub rotation: f64,
    pub front: bool,
    pub back: bool,
    pub through: bool,
    pub round: bool,
}

#[derive(Debug, Clone)]
pub struct GPart {
    pub reference: String,
    pub at: P,
    pub back: bool,
    pub bbox: Rect,
}

#[derive(Debug, Clone)]
pub struct Model {
    pub layers: Vec<String>,
    pub segs: Vec<GSeg>,
    pub vias: Vec<GVia>,
    pub pads: Vec<GPad>,
    pub fills: Vec<Fill>,
    pub parts: Vec<GPart>,
}

fn zone_net(zone: &SexpNode, table: &HashMap<i64, String>) -> String {
    if let Some(n) = zone.find_str("net_name") {
        return n.to_string();
    }
    if let Some(net) = zone.find("net") {
        if let Some(s) = net.get(1).and_then(SexpNode::as_str) {
            if s.parse::<i64>().is_err() {
                return s.to_string();
            }
        }
        if let Some(s) = net.get(2).and_then(SexpNode::as_str) {
            return s.to_string();
        }
        if let Some(code) = net.get_f64(1) {
            return table.get(&(code as i64)).cloned().unwrap_or_default();
        }
    }
    String::new()
}

fn net_table(tree: &SexpNode) -> HashMap<i64, String> {
    let mut m = HashMap::new();
    for n in tree.children().unwrap_or(&[]) {
        if n.head() == Some("net") {
            if let (Some(code), Some(name)) = (n.get_f64(1), n.get(2).and_then(SexpNode::as_str)) {
                m.insert(code as i64, name.to_string());
            }
        }
    }
    m
}

impl Model {
    pub fn from_tree(tree: &SexpNode, board: &Board) -> Self {
        let table = net_table(tree);
        let segs = board
            .segments
            .iter()
            .map(|s| GSeg {
                net: s.net.clone().unwrap_or_default(),
                layer: s.layer.clone(),
                a: s.a,
                b: s.b,
                width: s.width,
            })
            .collect();
        let vias = voltaris_sexp::board::vias(tree)
            .items
            .into_iter()
            .map(|v| GVia {
                net: v.net.unwrap_or_default(),
                at: (v.x, v.y),
                size: v.size,
                drill: v.drill,
            })
            .collect();
        let pads = board
            .pads
            .iter()
            .map(|p| GPad {
                reference: p.reference.clone(),
                number: p.number.clone(),
                net: p.net.clone().unwrap_or_default(),
                at: p.at,
                size: if p.shape == PadShape::Circle {
                    (p.size.0.min(p.size.1), p.size.0.min(p.size.1))
                } else {
                    p.size
                },
                rotation: p.rotation,
                front: p.front,
                back: p.back,
                through: p.through_hole,
                round: p.shape == PadShape::Circle,
            })
            .collect();
        let mut fills = Vec::new();
        for zone in tree.find_all("zone") {
            if zone.find("keepout").is_some() {
                continue;
            }
            let net = zone_net(zone, &table);
            for fp in zone.find_all("filled_polygon") {
                let layer = fp.find_str("layer").unwrap_or("").to_string();
                let pts: Vec<P> = fp
                    .find("pts")
                    .map(|pts| {
                        pts.find_all("xy")
                            .into_iter()
                            .filter_map(|xy| Some((xy.get_f64(1)?, xy.get_f64(2)?)))
                            .collect()
                    })
                    .unwrap_or_default();
                if pts.len() >= 3 {
                    fills.push(Fill::new(net.clone(), layer, pts));
                }
            }
        }
        let parts = board
            .footprints
            .iter()
            .map(|f| GPart {
                reference: f.reference.clone(),
                at: f.at,
                back: f.back,
                bbox: f.courtyard,
            })
            .collect();
        Self {
            layers: board.copper_layers.clone(),
            segs,
            vias,
            pads,
            fills,
            parts,
        }
    }

    fn outer(&self, layer: &str) -> bool {
        self.layers.first().is_some_and(|l| l == layer)
            || self.layers.last().is_some_and(|l| l == layer)
    }

    fn thickness(&self, spec: &Spec, layer: &str) -> f64 {
        if self.outer(layer) {
            spec.copper.outer_oz.unwrap_or(1.0) * OZ_MM
        } else {
            spec.copper.inner_oz.unwrap_or(0.5) * OZ_MM
        }
    }
}

pub fn bbox_of(pts: &[P]) -> Rect {
    pts.iter()
        .fold((f64::MAX, f64::MAX, f64::MIN, f64::MIN), |b, p| {
            (b.0.min(p.0), b.1.min(p.1), b.2.max(p.0), b.3.max(p.1))
        })
}

pub fn polygon_area(pts: &[P]) -> f64 {
    let n = pts.len();
    let mut s = 0.0;
    for i in 0..n {
        let j = (i + n - 1) % n;
        s += (pts[j].0 + pts[i].0) * (pts[j].1 - pts[i].1);
    }
    s.abs() / 2.0
}

pub fn inside(p: P, poly: &[P]) -> bool {
    let mut c = false;
    let n = poly.len();
    let mut j = n.wrapping_sub(1);
    for i in 0..n {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        if (yi > p.1) != (yj > p.1) && p.0 < (xj - xi) * (p.1 - yi) / (yj - yi) + xi {
            c = !c;
        }
        j = i;
    }
    c
}

fn d(a: P, b: P) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

pub fn point_segment(p: P, a: P, b: P) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    d(p, (a.0 + t * dx, a.1 + t * dy))
}

fn orient(a: P, b: P, c: P) -> f64 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

pub fn segment_segment(a1: P, a2: P, b1: P, b2: P) -> f64 {
    let (d1, d2, d3, d4) = (
        orient(b1, b2, a1),
        orient(b1, b2, a2),
        orient(a1, a2, b1),
        orient(a1, a2, b2),
    );
    if ((d1 > 0.0) != (d2 > 0.0)) && ((d3 > 0.0) != (d4 > 0.0)) {
        return 0.0;
    }
    point_segment(a1, b1, b2)
        .min(point_segment(a2, b1, b2))
        .min(point_segment(b1, a1, a2))
        .min(point_segment(b2, a1, a2))
}

fn poly_gap_cap(poly: &[P], c: &Cap) -> f64 {
    if inside(c.a, poly) || inside(c.b, poly) {
        return -c.r;
    }
    let n = poly.len();
    (0..n)
        .map(|i| segment_segment(c.a, c.b, poly[(i + n - 1) % n], poly[i]))
        .fold(f64::MAX, f64::min)
        - c.r
}

fn poly_gap_poly(a: &[P], b: &[P]) -> f64 {
    if a.iter().any(|p| inside(*p, b)) || b.iter().any(|p| inside(*p, a)) {
        return 0.0;
    }
    let mut best = f64::MAX;
    for i in 0..a.len() {
        for j in 0..b.len() {
            best = best.min(segment_segment(
                a[(i + a.len() - 1) % a.len()],
                a[i],
                b[(j + b.len() - 1) % b.len()],
                b[j],
            ));
        }
    }
    best
}

#[derive(Debug, Clone, Copy)]
pub struct Cap {
    pub a: P,
    pub b: P,
    pub r: f64,
}

impl Cap {
    fn gap(&self, o: &Cap) -> f64 {
        segment_segment(self.a, self.b, o.a, o.b) - self.r - o.r
    }
    fn bbox(&self) -> Rect {
        (
            self.a.0.min(self.b.0) - self.r,
            self.a.1.min(self.b.1) - self.r,
            self.a.0.max(self.b.0) + self.r,
            self.a.1.max(self.b.1) + self.r,
        )
    }
}

fn pad_geo(p: &GPad) -> Geo {
    let (w, h) = p.size;
    if (w - h).abs() < 1e-9 && p.round {
        return Geo::Cap(Cap {
            a: p.at,
            b: p.at,
            r: w / 2.0,
        });
    }
    let corners = [
        (-w / 2.0, -h / 2.0),
        (w / 2.0, -h / 2.0),
        (w / 2.0, h / 2.0),
        (-w / 2.0, h / 2.0),
    ];
    Geo::Poly(
        corners
            .iter()
            .map(|&(x, y)| voltaris_sexp::geometry::transform_pad(x, y, p.at.0, p.at.1, p.rotation))
            .collect(),
    )
}

pub fn cap_touches_fill(c: &Cap, f: &Fill, extra: f64) -> bool {
    let r = c.r + extra;
    let b = f.bbox;
    if c.a.0.max(c.b.0) < b.0 - r
        || c.a.0.min(c.b.0) > b.2 + r
        || c.a.1.max(c.b.1) < b.1 - r
        || c.a.1.min(c.b.1) > b.3 + r
    {
        return false;
    }
    if f.contains(c.a) || f.contains(c.b) {
        return true;
    }
    let n = f.outline.len();
    (0..n).any(|i| segment_segment(c.a, c.b, f.outline[(i + n - 1) % n], f.outline[i]) <= r)
}

#[derive(Clone)]
enum Geo {
    Cap(Cap),
    Poly(Vec<P>),
    Fill(usize),
}

#[derive(Clone)]
struct Item {
    kind: &'static str,
    label: String,
    net: String,
    layers: Option<Vec<String>>,
    geo: Geo,
}

impl Item {
    fn on(&self, layer: &str) -> bool {
        self.layers
            .as_ref()
            .is_none_or(|l| l.iter().any(|x| x == layer))
    }
}

fn items(m: &Model) -> Vec<Item> {
    let mut out = Vec::new();
    for s in &m.segs {
        out.push(Item {
            kind: "track",
            label: String::new(),
            net: s.net.clone(),
            layers: Some(vec![s.layer.clone()]),
            geo: Geo::Cap(Cap {
                a: s.a,
                b: s.b,
                r: s.width / 2.0,
            }),
        });
    }
    for v in &m.vias {
        out.push(Item {
            kind: "via",
            label: String::new(),
            net: v.net.clone(),
            layers: None,
            geo: Geo::Cap(Cap {
                a: v.at,
                b: v.at,
                r: v.size / 2.0,
            }),
        });
    }
    for p in &m.pads {
        let layers = if p.through {
            None
        } else {
            let mut l = Vec::new();
            if p.front {
                l.push(m.layers.first().cloned().unwrap_or_else(|| "F.Cu".into()));
            }
            if p.back {
                l.push(m.layers.last().cloned().unwrap_or_else(|| "B.Cu".into()));
            }
            Some(l)
        };
        out.push(Item {
            kind: "pad",
            label: format!("{}.{}", p.reference, p.number),
            net: p.net.clone(),
            layers,
            geo: pad_geo(p),
        });
    }
    for (i, f) in m.fills.iter().enumerate() {
        out.push(Item {
            kind: "fill",
            label: String::new(),
            net: f.net.clone(),
            layers: Some(vec![f.layer.clone()]),
            geo: Geo::Fill(i),
        });
    }
    out
}

fn item_box(m: &Model, it: &Item) -> Rect {
    match &it.geo {
        Geo::Cap(c) => c.bbox(),
        Geo::Poly(p) => bbox_of(p),
        Geo::Fill(i) => m.fills[*i].bbox,
    }
}

fn fill_touches_poly(f: &Fill, poly: &[P], tol: f64) -> bool {
    let b = bbox_of(poly);
    if b.2 < f.bbox.0 - tol || b.0 > f.bbox.2 + tol || b.3 < f.bbox.1 - tol || b.1 > f.bbox.3 + tol
    {
        return false;
    }
    poly.iter().any(|p| f.contains(*p))
        || f.outline.iter().any(|p| inside(*p, poly))
        || poly_gap_poly(poly, &f.outline) <= tol
}

const TOL: f64 = 0.01;

fn touches(m: &Model, a: &Item, b: &Item) -> bool {
    let share = match (&a.layers, &b.layers) {
        (None, _) | (_, None) => true,
        (Some(x), Some(y)) => x.iter().any(|l| y.contains(l)),
    };
    if !share {
        return false;
    }
    let other = |f: usize| if matches!(a.geo, Geo::Fill(_)) { b } else { a }.on(&m.fills[f].layer);
    match (&a.geo, &b.geo) {
        (Geo::Cap(x), Geo::Cap(y)) => x.gap(y) <= TOL,
        (Geo::Cap(c), Geo::Poly(p)) | (Geo::Poly(p), Geo::Cap(c)) => poly_gap_cap(p, c) <= TOL,
        (Geo::Poly(x), Geo::Poly(y)) => poly_gap_poly(x, y) <= TOL,
        (Geo::Cap(c), Geo::Fill(f)) | (Geo::Fill(f), Geo::Cap(c)) => {
            other(*f) && cap_touches_fill(c, &m.fills[*f], TOL)
        }
        (Geo::Poly(p), Geo::Fill(f)) | (Geo::Fill(f), Geo::Poly(p)) => {
            other(*f) && fill_touches_poly(&m.fills[*f], p, TOL)
        }
        (Geo::Fill(x), Geo::Fill(y)) => {
            let (fx, fy) = (&m.fills[*x], &m.fills[*y]);
            fx.layer == fy.layer
                && (fx.outline.iter().any(|p| fy.contains(*p))
                    || fy.outline.iter().any(|p| fx.contains(*p)))
        }
    }
}

struct Dsu(Vec<usize>);
impl Dsu {
    fn find(&mut self, mut x: usize) -> usize {
        while self.0[x] != x {
            self.0[x] = self.0[self.0[x]];
            x = self.0[x];
        }
        x
    }
    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        self.0[ra] = rb;
    }
}

pub struct Connectivity {
    pub unconnected: Vec<Value>,
    pub dead: Vec<Value>,
    groups: BTreeMap<String, Vec<Vec<usize>>>,
    items: Vec<Item>,
}

pub fn connectivity(m: &Model) -> Connectivity {
    let items = items(m);
    let n = items.len();
    let mut dsu = Dsu((0..n).collect());
    let cell = 2.0;
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, it) in items.iter().enumerate() {
        if it.net.is_empty() {
            continue;
        }
        let b = item_box(m, it);
        for gx in (b.0 / cell).floor() as i64..=(b.2 / cell).floor() as i64 {
            for gy in (b.1 / cell).floor() as i64..=(b.3 / cell).floor() as i64 {
                grid.entry((gx, gy)).or_default().push(i);
            }
        }
    }
    let mut seen = BTreeSet::new();
    for list in grid.values() {
        for x in 0..list.len() {
            for y in x + 1..list.len() {
                let (i, j) = (list[x].min(list[y]), list[x].max(list[y]));
                if items[i].net != items[j].net || !seen.insert((i, j)) {
                    continue;
                }
                if touches(m, &items[i], &items[j]) {
                    dsu.union(i, j);
                }
            }
        }
    }
    let mut by_root: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, it) in items.iter().enumerate() {
        if !it.net.is_empty() {
            let r = dsu.find(i);
            by_root.entry(r).or_default().push(i);
        }
    }
    let mut groups: BTreeMap<String, Vec<Vec<usize>>> = BTreeMap::new();
    for g in by_root.into_values() {
        groups.entry(items[g[0]].net.clone()).or_default().push(g);
    }
    let score = |g: &Vec<usize>| -> f64 {
        g.iter()
            .map(|&i| match (&items[i].kind, &items[i].geo) {
                (&"pad", _) => 1.0,
                (_, Geo::Fill(f)) => m.fills[*f].area / 100.0,
                _ => 0.0,
            })
            .sum()
    };
    let mut unconnected = Vec::new();
    let mut dead = Vec::new();
    for (net, gs) in groups.iter_mut() {
        gs.sort_by(|a, b| {
            score(b)
                .partial_cmp(&score(a))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for g in gs.iter().skip(1) {
            let pads: Vec<String> = g
                .iter()
                .filter(|&&i| items[i].kind == "pad")
                .map(|&i| items[i].label.clone())
                .collect();
            if pads.is_empty() {
                dead.push(json!({ "net": net, "items": g.len() }));
            } else {
                unconnected.push(json!({ "net": net, "pads": pads }));
            }
        }
    }
    Connectivity {
        unconnected,
        dead,
        groups,
        items,
    }
}

fn finding(severity: &str, rule: &str, message: String, fix: String, at: Option<P>) -> Value {
    json!({ "severity": severity, "rule": rule, "message": message, "fix": fix, "at": at.map(|(x, y)| json!({ "x": r2(x), "y": r2(y) })) })
}

fn r2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
fn r1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn samples(a: P, b: P, step: f64) -> (f64, Vec<P>) {
    let len = d(a, b);
    let n = ((len / step).ceil() as usize).max(1);
    (
        len,
        (0..=n)
            .map(|i| {
                (
                    a.0 + (b.0 - a.0) * i as f64 / n as f64,
                    a.1 + (b.1 - a.1) * i as f64 / n as f64,
                )
            })
            .collect(),
    )
}

pub fn power_gate(m: &Model, spec: &Spec) -> Value {
    let rise = spec.temp_rise_c.unwrap_or(20.0);
    let mut currents: BTreeMap<String, f64> = spec
        .rails
        .iter()
        .filter_map(|r| r.current_a.filter(|i| *i > 0.0).map(|i| (r.net.clone(), i)))
        .collect();
    let nets: BTreeSet<String> = m
        .segs
        .iter()
        .map(|s| s.net.clone())
        .chain(m.pads.iter().map(|p| p.net.clone()))
        .filter(|n| !n.is_empty())
        .collect();
    let mut findings = Vec::new();
    let unknown: Vec<&String> = nets
        .iter()
        .filter(|n| is_power(n) && !currents.contains_key(*n))
        .collect();
    if !unknown.is_empty() {
        findings.push(finding(
            "blocked",
            "current_unknown",
            format!("No design current for {}.", unknown.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")),
            "Add each rail's real maximum current with set_design_spec (rails), then run the check again.".into(),
            None,
        ));
    }
    let supplies: Vec<f64> = currents
        .iter()
        .filter(|(n, _)| is_power(n))
        .map(|(_, i)| *i)
        .collect();
    if !supplies.is_empty() && !currents.keys().any(|n| is_ground(n)) {
        let max = supplies.iter().cloned().fold(0.0, f64::max);
        for g in nets.iter().filter(|n| is_ground(n)) {
            currents.insert(g.clone(), max);
        }
    }
    let mut rows = Vec::new();
    for (net, &current) in &currents {
        let fills: Vec<&Fill> = m.fills.iter().filter(|f| &f.net == net).collect();
        let mut worst: Option<(u8, f64, f64, f64, String, P)> = None;
        let (mut min_w, mut max_rise, mut checked) = (f64::MAX, 0.0_f64, 0);
        for s in m.segs.iter().filter(|s| &s.net == net) {
            let (_, pts) = samples(s.a, s.b, 0.5);
            let covered = pts
                .iter()
                .filter(|p| fills.iter().any(|f| f.layer == s.layer && f.contains(**p)))
                .count() as f64
                / pts.len() as f64;
            if covered >= 0.8 {
                continue;
            }
            checked += 1;
            let t = m.thickness(spec, &s.layer);
            let need52 = ipc2152_width_mm(current, rise, t);
            let need21 = ipc2221_width_mm(current, rise, t, m.outer(&s.layer));
            let rank = if s.width + 1e-6 >= need52 {
                0
            } else if s.width + 1e-6 >= need21 {
                1
            } else {
                2
            };
            max_rise = max_rise.max(ipc2152_rise_c(current, s.width, t));
            min_w = min_w.min(s.width);
            let mid = ((s.a.0 + s.b.0) / 2.0, (s.a.1 + s.b.1) / 2.0);
            if worst
                .as_ref()
                .is_none_or(|w| rank > w.0 || (rank == w.0 && s.width < w.1))
            {
                worst = Some((rank, s.width, need52, need21, s.layer.clone(), mid));
            }
        }
        let vias: Vec<&GVia> = m.vias.iter().filter(|v| &v.net == net).collect();
        let layers: BTreeSet<&String> = m
            .segs
            .iter()
            .filter(|s| &s.net == net)
            .map(|s| &s.layer)
            .chain(fills.iter().map(|f| &f.layer))
            .collect();
        let plating = spec.plating_mm.unwrap_or(0.018);
        let per_via = vias
            .iter()
            .map(|v| via_current_a(v.drill, plating, rise))
            .fold(f64::MAX, f64::min);
        let per_via = if per_via == f64::MAX {
            via_current_a(0.3, plating, rise)
        } else {
            per_via
        };
        let needed = if layers.len() > 1 {
            (current / per_via).ceil() as usize
        } else {
            0
        };
        let mut status = match worst.as_ref().map(|w| w.0) {
            Some(2) => "fail",
            Some(1) => "warn",
            _ => "pass",
        };
        if let Some((rank, w, n52, n21, layer, at)) = &worst {
            if *rank > 0 {
                let t = m.thickness(spec, layer);
                findings.push(finding(
                    if *rank == 2 { "error" } else { "warning" },
                    "track_current",
                    format!("{net} carries {current} A but has a {} mm track on {layer} (heats about {} °C).", r2(*w), r1(ipc2152_rise_c(current, *w, t))),
                    format!("Widen it to at least {} mm (IPC-2152, {rise} °C rise), never below {} mm (IPC-2221), or carry the rail in a pour.", r2(*n52), r2(*n21)),
                    Some(*at),
                ));
            }
        }
        if needed > vias.len() {
            status = "fail";
            findings.push(finding(
                "error",
                "via_current",
                format!("{net} changes layer with {} via(s); {current} A needs at least {needed} ({} A each).", vias.len(), r2(per_via)),
                format!("Add vias in parallel at each layer change, at least {needed} in total on {net}."),
                None,
            ));
        }
        rows.push(json!({
            "net": net, "current_a": current, "tracks_checked": checked,
            "narrowest_mm": if checked > 0 { Some(r2(min_w)) } else { None },
            "track_rise_c": if checked > 0 { Some(r1(max_rise)) } else { None },
            "vias": vias.len(), "vias_needed": needed, "status": status
        }));
    }
    json!({ "basis": IPC_BASIS, "temp_rise_c": rise, "nets": rows, "findings": findings })
}

fn part_loss(p: &HotPart) -> f64 {
    if let Some(l) = p.loss_w.filter(|l| *l > 0.0) {
        return l;
    }
    let i = p.current_a.unwrap_or(0.0);
    match p.kind.as_deref() {
        Some("ldo") => match (p.vin, p.vout) {
            (Some(a), Some(b)) if a > b => (a - b) * i,
            _ => 0.0,
        },
        Some("buck" | "boost" | "switcher") => p
            .vout
            .map(|v| v * i * (1.0 / p.efficiency.unwrap_or(0.9) - 1.0))
            .unwrap_or(0.0),
        Some("resistor") => p.ohms.map(|r| i * i * r).unwrap_or(0.0),
        Some("mosfet") => p.rds_on_ohm.map(|r| i * i * r).unwrap_or(0.0),
        Some("diode") => p.vf.map(|v| v * i).unwrap_or(0.0),
        _ => 0.0,
    }
}

pub fn thermal(m: &Model, spec: &Spec) -> Value {
    let ambient = spec.ambient_c.unwrap_or(40.0);
    let mut out = Vec::new();
    let mut findings = Vec::new();
    for p in &spec.parts {
        let loss = part_loss(p);
        if loss <= 0.0 {
            continue;
        }
        let Some(part) = m.parts.iter().find(|x| x.reference == p.reference) else {
            findings.push(finding(
                "blocked",
                "thermal_part_missing",
                format!("{} is in the spec but not on the board.", p.reference),
                "Fix the reference in set_design_spec.".into(),
                None,
            ));
            continue;
        };
        let nets: BTreeSet<&String> = m
            .pads
            .iter()
            .filter(|x| x.reference == p.reference && !x.net.is_empty())
            .map(|x| &x.net)
            .collect();
        let side = if part.back {
            m.layers.last()
        } else {
            m.layers.first()
        }
        .cloned()
        .unwrap_or_default();
        let other = if part.back {
            m.layers.first()
        } else {
            m.layers.last()
        }
        .cloned()
        .unwrap_or_default();
        let b = part.bbox;
        let vias = m
            .vias
            .iter()
            .filter(|v| {
                nets.contains(&v.net)
                    && v.at.0 > b.0 - 1.5
                    && v.at.0 < b.2 + 1.5
                    && v.at.1 > b.1 - 1.5
                    && v.at.1 < b.3 + 1.5
            })
            .count();
        let fills: Vec<&Fill> = m.fills.iter().filter(|f| nets.contains(&f.net)).collect();
        let segs: Vec<&GSeg> = m
            .segs
            .iter()
            .filter(|s| nets.contains(&s.net) && s.layer == side)
            .collect();
        let (r_max, step): (f64, f64) = (12.0, 0.5);
        let (mut top, mut bottom) = (0.0, 0.0);
        let mut x = -r_max;
        while x <= r_max {
            let mut y = -r_max;
            while y <= r_max {
                let r = (x * x + y * y).sqrt();
                if r <= r_max {
                    let w = 1.0 / (1.0 + (r / 6.0).powi(2));
                    let q = (part.at.0 + x, part.at.1 + y);
                    if fills.iter().any(|f| f.layer == side && f.contains(q))
                        || segs
                            .iter()
                            .any(|s| point_segment(q, s.a, s.b) <= s.width / 2.0)
                    {
                        top += w * step * step;
                    }
                    if fills.iter().any(|f| f.layer == other && f.contains(q)) {
                        bottom += w * step * step;
                    }
                }
                y += step;
            }
            x += step;
        }
        let body = ((b.2 - b.0) * (b.3 - b.1)).max(1.0);
        let via_factor = (vias as f64 / 6.0).min(1.0) * 0.8;
        let area = top + body + bottom * via_factor + 300.0;
        let theta_board = 1.0 / (12.0 * 2.0 * area * 1e-6);
        let theta_jc = p.theta_jc_c_w.unwrap_or(10.0);
        let board_c = ambient + loss * theta_board;
        let tj = ambient + loss * (theta_board + theta_jc);
        let tj_max = p.tj_max_c.unwrap_or(125.0);
        let status = if tj > tj_max - 10.0 || board_c > 105.0 {
            "fail"
        } else if tj > tj_max - 25.0 || board_c > 85.0 {
            "warn"
        } else {
            "pass"
        };
        out.push(json!({
            "ref": p.reference, "loss_w": r2(loss),
            "copper_mm2": { "same_side": top.round(), "other_side": bottom.round(), "thermal_vias": vias },
            "theta_board_c_w": r1(theta_board), "board_c": r1(board_c), "junction_c": r1(tj), "status": status
        }));
        if status != "pass" {
            let list: Vec<&str> = nets.iter().map(|s| base(s)).collect();
            findings.push(finding(
                if status == "fail" { "error" } else { "warning" },
                "thermal",
                format!("{} dissipates {} W: about {} °C junction, {} °C board at {ambient} °C ambient.", p.reference, r2(loss), r1(tj), r1(board_c)),
                format!(
                    "Add copper on {} around {}{}, or cut the loss (lower Vin, a switching regulator, a bigger package).",
                    list.join("/"),
                    p.reference,
                    if vias < 6 { ", thermal vias under its pad to the other side" } else { "" }
                ),
                Some(part.at),
            ));
        }
    }
    json!({
        "method": "First-order estimate (±30 %): heat spreads into same-net copper within 12 mm (weighted by distance), the other side through thermal vias, plus FR-4 spreading; 12 W/m²K per face. Use it to rank risks; confirm hot parts with a thermal camera on the first board.",
        "ambient_c": ambient, "parts": out, "findings": findings
    })
}

fn ref_layers(layers: &[String], l: &str) -> Vec<String> {
    let Some(i) = layers.iter().position(|x| x == l) else {
        return vec![];
    };
    if layers.len() <= 2 {
        return layers.iter().filter(|x| *x != l).cloned().collect();
    }
    [i.checked_sub(1), Some(i + 1)]
        .into_iter()
        .flatten()
        .filter_map(|k| layers.get(k).cloned())
        .collect()
}

pub fn return_paths(m: &Model, spec: &Spec) -> Value {
    let refs: Vec<&Fill> = m
        .fills
        .iter()
        .filter(|f| is_ground(&f.net) || is_power(&f.net))
        .collect();
    let mut by_net: BTreeMap<String, (f64, f64, Option<P>)> = BTreeMap::new();
    for s in m
        .segs
        .iter()
        .filter(|s| !s.net.is_empty() && !is_ground(&s.net) && !is_power(&s.net))
    {
        let rl = ref_layers(&m.layers, &s.layer);
        let (len, pts) = samples(s.a, s.b, 0.5);
        let step = len / (pts.len().max(2) - 1) as f64;
        let e = by_net.entry(s.net.clone()).or_insert((0.0, 0.0, None));
        e.0 += len;
        for p in pts {
            if !refs.iter().any(|f| rl.contains(&f.layer) && f.contains(p)) {
                e.1 += step;
                e.2.get_or_insert(p);
            }
        }
    }
    let mut findings = Vec::new();
    let mut fast_rows = Vec::new();
    let mut slow = Vec::new();
    for (net, (len, gap, at)) in &by_net {
        let sp = speed(net, &spec.fast_nets);
        if sp > 0 {
            fast_rows.push(json!({ "net": net, "class": if sp == 2 { "high-speed" } else { "fast edges" }, "length_mm": r1(*len), "unreferenced_mm": r1(*gap) }));
            if *gap > 1.0 {
                findings.push(finding(
                    if sp == 2 && *gap > 5.0 { "error" } else { "warning" },
                    "return_path",
                    format!("Fast net {net} runs {} mm with no ground or power plane next to it.", r1(*gap)),
                    "Route it over solid ground, close the gap in the plane, or add a ground pour under it.".into(),
                    *at,
                ));
            }
        } else if *gap > 3.0 {
            slow.push(json!({ "net": net, "unreferenced_mm": r1(*gap) }));
        }
    }
    let gnd: Vec<&GVia> = m.vias.iter().filter(|v| is_ground(&v.net)).collect();
    for v in m.vias.iter().filter(|v| is_fast(&v.net, &spec.fast_nets)) {
        let near = gnd.iter().map(|g| d(g.at, v.at)).fold(f64::MAX, f64::min);
        if near > 2.5 {
            findings.push(finding(
                "warning",
                "return_via",
                format!("{} changes layer with no ground via within 2.5 mm.", v.net),
                "Put a ground via right next to each layer change of a fast signal.".into(),
                Some(v.at),
            ));
        }
    }
    json!({ "nets": fast_rows, "slow_nets_off_plane": slow, "findings": findings })
}

#[derive(Debug, Clone, Serialize)]
pub struct Stitch {
    pub pad: String,
    pub net: String,
    pub via: P,
    pub layer: String,
    pub from: P,
}

pub fn stitch_plan(
    m: &Model,
    conn: &Connectivity,
    net: &str,
    via: f64,
    clearance: f64,
    track: f64,
) -> (Vec<Stitch>, Vec<String>) {
    let Some(groups) = conn.groups.get(net) else {
        return (vec![], vec![]);
    };
    if groups.len() < 2 {
        return (vec![], vec![]);
    }
    let items = &conn.items;
    let main: Vec<&Fill> = groups[0]
        .iter()
        .filter_map(|&i| {
            if let Geo::Fill(f) = items[i].geo {
                Some(&m.fills[f])
            } else {
                None
            }
        })
        .collect();
    let others: Vec<&Item> = items.iter().filter(|it| it.net != net).collect();
    let pads: Vec<&Item> = items.iter().filter(|it| it.kind == "pad").collect();
    let mut added: Vec<Cap> = Vec::new();
    let (mut plan, mut skipped) = (Vec::new(), Vec::new());
    let blocked = |cap: &Cap, layer: Option<&str>, added: &[Cap]| {
        others.iter().any(|o| {
            let on = layer.is_none_or(|l| o.on(l));
            on && match &o.geo {
                Geo::Cap(c) => cap.gap(c) < clearance,
                Geo::Poly(p) => poly_gap_cap(p, cap) < clearance,
                Geo::Fill(f) => {
                    let fill = &m.fills[*f];
                    layer.is_none_or(|l| l == fill.layer) && cap_touches_fill(cap, fill, clearance)
                }
            }
        }) || added.iter().any(|a| cap.gap(a) < clearance)
    };
    for g in groups.iter().skip(1) {
        let Some(&pi) = g.iter().find(|&&i| items[i].kind == "pad") else {
            continue;
        };
        let pad = m
            .pads
            .iter()
            .find(|p| format!("{}.{}", p.reference, p.number) == items[pi].label)
            .cloned();
        let Some(pad) = pad else { continue };
        let layer = if pad.front || pad.through {
            m.layers.first()
        } else {
            m.layers.last()
        }
        .cloned()
        .unwrap_or_default();
        let r0 = pad.size.0.max(pad.size.1) / 2.0 + via / 2.0 + clearance;
        let mut best: Option<P> = None;
        let mut r = r0;
        while r <= r0 + 2.5 && best.is_none() {
            for k in 0..24 {
                let a = k as f64 * std::f64::consts::PI / 12.0;
                let p = (pad.at.0 + r * a.cos(), pad.at.1 + r * a.sin());
                if !main.iter().any(|f| f.contains(p)) {
                    continue;
                }
                let v = Cap {
                    a: p,
                    b: p,
                    r: via / 2.0,
                };
                if blocked(&v, None, &added) {
                    continue;
                }
                if pads.iter().any(|o| match &o.geo {
                    Geo::Cap(c) => v.gap(c) < clearance,
                    Geo::Poly(p) => poly_gap_cap(p, &v) < clearance,
                    Geo::Fill(_) => false,
                }) {
                    continue;
                }
                let t = Cap {
                    a: pad.at,
                    b: p,
                    r: track / 2.0,
                };
                if blocked(&t, Some(&layer), &added) {
                    continue;
                }
                best = Some(p);
                break;
            }
            r += 0.25;
        }
        match best {
            Some(p) => {
                added.push(Cap {
                    a: p,
                    b: p,
                    r: via / 2.0,
                });
                plan.push(Stitch {
                    pad: items[pi].label.clone(),
                    net: net.to_string(),
                    via: (r2(p.0), r2(p.1)),
                    layer,
                    from: pad.at,
                });
            }
            None => skipped.push(items[pi].label.clone()),
        }
    }
    (plan, skipped)
}

pub fn verdict(sections: &[(&str, Option<&Value>)]) -> Value {
    let rank = |s: &str| match s {
        "pass" => 0,
        "warn" => 1,
        "fail" => 2,
        _ => 3,
    };
    let mut rows = Vec::new();
    let mut worst = "pass";
    for (name, v) in sections {
        let row = match v {
            None => json!({ "check": name, "status": "blocked", "note": "did not run" }),
            Some(v) => {
                let f = v["findings"].as_array().cloned().unwrap_or_default();
                let errors = f.iter().filter(|x| x["severity"] == "error").count() as u64
                    + v["errors"].as_u64().unwrap_or(0);
                let warnings = f.iter().filter(|x| x["severity"] == "warning").count() as u64
                    + v["warnings"].as_u64().unwrap_or(0);
                let blocked = f.iter().any(|x| x["severity"] == "blocked");
                let status = if blocked {
                    "blocked"
                } else if errors > 0 {
                    "fail"
                } else if warnings > 0 {
                    "warn"
                } else {
                    "pass"
                };
                json!({ "check": name, "status": status, "errors": errors, "warnings": warnings })
            }
        };
        let s = row["status"].as_str().unwrap_or("blocked").to_string();
        if rank(&s) > rank(worst) {
            worst = match s.as_str() {
                "warn" => "warn",
                "fail" => "fail",
                _ => "blocked",
            };
        }
        rows.push(row);
    }
    let verdict = match worst {
        "pass" => "READY",
        "warn" => "READY WITH WARNINGS",
        "fail" => "NOT READY",
        _ => "INCOMPLETE",
    };
    json!({ "verdict": verdict, "checks": rows })
}

pub fn connectivity_json(c: &Connectivity) -> Value {
    let mut findings: Vec<Value> = c
        .unconnected
        .iter()
        .map(|u| {
            let net = u["net"].as_str().unwrap_or("");
            finding(
                "error",
                "unconnected",
                format!(
                    "{} not connected to the rest of {net}.",
                    u["pads"]
                        .as_array()
                        .map(|a| a
                            .iter()
                            .filter_map(|x| x.as_str())
                            .collect::<Vec<_>>()
                            .join(", "))
                        .unwrap_or_default()
                ),
                if is_ground(net) {
                    "stitch_ground adds a via to the plane.".into()
                } else {
                    "Route it.".into()
                },
                None,
            )
        })
        .collect();
    findings.extend(c.dead.iter().map(|x| {
        finding(
            "warning",
            "dead_copper",
            format!(
                "{} piece(s) of {} copper connect to nothing.",
                x["items"],
                x["net"].as_str().unwrap_or("")
            ),
            "Delete them or refill_zones.".into(),
            None,
        )
    }));
    json!({ "unconnected": c.unconnected, "dead_copper": c.dead, "findings": findings })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<P> {
        vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
    }

    fn pad(r: &str, n: &str, net: &str, at: P) -> GPad {
        GPad {
            reference: r.into(),
            number: n.into(),
            net: net.into(),
            at,
            size: (1.0, 1.0),
            rotation: 0.0,
            front: true,
            back: false,
            through: false,
            round: false,
        }
    }

    fn model() -> Model {
        Model {
            layers: vec!["F.Cu".into(), "B.Cu".into()],
            segs: vec![
                GSeg {
                    net: "+5V".into(),
                    layer: "F.Cu".into(),
                    a: (5.0, 10.0),
                    b: (25.0, 10.0),
                    width: 0.5,
                },
                GSeg {
                    net: "USB_DP".into(),
                    layer: "F.Cu".into(),
                    a: (5.0, 20.0),
                    b: (35.0, 20.0),
                    width: 0.2,
                },
            ],
            vias: vec![],
            pads: vec![
                pad("J1", "1", "+5V", (5.0, 10.0)),
                pad("U1", "1", "+5V", (25.0, 10.0)),
                pad("U1", "2", "GND", (27.0, 14.0)),
                pad("C1", "2", "GND", (40.0, 4.0)),
            ],
            fills: vec![Fill::new(
                "GND".into(),
                "B.Cu".into(),
                rect(0.0, 0.0, 30.0, 40.0),
            )],
            parts: vec![GPart {
                reference: "U1".into(),
                at: (26.0, 12.0),
                back: false,
                bbox: (24.0, 9.0, 28.0, 15.0),
            }],
        }
    }

    #[test]
    fn ipc_widths_order_and_invert() {
        let (w52, w21) = (
            ipc2152_width_mm(10.0, 20.0, 0.035),
            ipc2221_width_mm(10.0, 20.0, 0.035, true),
        );
        assert!(w52 > w21 && w21 > 4.0 && w52 < 12.0, "{w52} {w21}");
        assert!((ipc2152_rise_c(10.0, w52, 0.035) - 20.0).abs() < 0.5);
        assert!(via_current_a(0.3, 0.018, 20.0) > 0.8);
    }

    #[test]
    fn net_kinds() {
        assert!(is_ground("GND") && is_ground("/Power/AGND") && !is_ground("VBUS"));
        assert!(
            is_power("+5V")
                && is_power("V3V3")
                && is_power("/Battery/VBAT")
                && is_power("3V3")
                && !is_power("SDA")
        );
        assert!(
            is_fast("USB_DP", &[])
                && is_fast("D+", &[])
                && !is_fast("LED", &[])
                && !is_fast("USB5V_EN", &[])
                && !is_fast("VUSB_IN", &[])
        );
        assert_eq!(speed("LCD_SCLK", &[]), 1);
    }

    #[test]
    fn power_gate_blocks_unknown_and_fails_thin_tracks() {
        let m = model();
        let blocked = power_gate(&m, &Spec::default());
        assert!(blocked["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["severity"] == "blocked"));
        let spec = Spec {
            rails: vec![Rail {
                net: "+5V".into(),
                voltage: None,
                current_a: Some(3.0),
            }],
            ..Default::default()
        };
        let r = power_gate(&m, &spec);
        assert!(r["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["rule"] == "track_current" && f["severity"] == "error"));
    }

    #[test]
    fn connectivity_and_stitching() {
        let m = model();
        let c = connectivity(&m);
        assert!(c.unconnected.iter().any(|u| u["pads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "C1.2")));
        let (plan, skipped) = stitch_plan(&m, &c, "GND", 0.6, 0.2, 0.3);
        assert!(plan.iter().any(|s| s.pad == "U1.2"));
        assert!(skipped.contains(&"C1.2".to_string()));
    }

    #[test]
    fn return_paths_and_thermal() {
        let m = model();
        let r = return_paths(&m, &Spec::default());
        let usb = r["nets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["net"] == "USB_DP")
            .unwrap()
            .clone();
        assert!(usb["unreferenced_mm"].as_f64().unwrap() > 4.0);
        let hot = Spec {
            parts: vec![HotPart {
                reference: "U1".into(),
                kind: Some("ldo".into()),
                vin: Some(12.0),
                vout: Some(3.3),
                current_a: Some(0.5),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(thermal(&m, &hot)["parts"][0]["status"], "fail");
    }

    #[test]
    fn verdict_never_passes_a_skipped_check() {
        let ok = json!({ "findings": [] });
        assert_eq!(
            verdict(&[("a", Some(&ok)), ("b", None)])["verdict"],
            "INCOMPLETE"
        );
        assert_eq!(verdict(&[("a", Some(&ok))])["verdict"], "READY");
    }
}

#[cfg(test)]
mod real_boards {
    use super::*;

    #[test]
    #[ignore]
    fn run_on_board_from_env() {
        let path = std::env::var("VOLTARIS_GATE_BOARD").expect("set VOLTARIS_GATE_BOARD");
        let text = std::fs::read_to_string(path).unwrap();
        let tree = voltaris_sexp::parse_sexp(&text).unwrap();
        let board = Board::from_tree(&tree);
        let t = std::time::Instant::now();
        let m = Model::from_tree(&tree, &board);
        let c = connectivity(&m);
        let (plan, skipped) = stitch_plan(&m, &c, "GND", 0.6, 0.2, 0.3);
        let spec: Spec = serde_json::from_str(
            &std::env::var("VOLTARIS_GATE_SPEC").unwrap_or_else(|_| "{}".into()),
        )
        .unwrap();
        let p = power_gate(&m, &spec);
        let r = return_paths(&m, &spec);
        let th = thermal(&m, &spec);
        println!(
            "layers {:?} segs {} vias {} pads {} fills {} parts {} in {:?}",
            m.layers,
            m.segs.len(),
            m.vias.len(),
            m.pads.len(),
            m.fills.len(),
            m.parts.len(),
            t.elapsed()
        );
        println!(
            "unconnected {}",
            serde_json::to_string(&c.unconnected).unwrap()
        );
        println!("dead {}", c.dead.len());
        println!("stitch {} skipped {:?}", plan.len(), skipped);
        println!("power {}", serde_json::to_string(&p).unwrap());
        println!(
            "return {}",
            serde_json::to_string(&r["findings"])
                .unwrap()
                .chars()
                .take(1500)
                .collect::<String>()
        );
        println!("thermal {}", serde_json::to_string(&th).unwrap());
    }
}
