//! Native gradient-filtered adaptive-k CIELAB + sRGB/linear-RGB de-matting tracer.
//! Mirrors `scripts/vectorize_dematted.py`: works identically on light and `#1d222b`
//! dark grounds, preserves subtle details (gills, chanterelle ridges, bark moss) via
//! adaptive flat-interior clustering, and invokes `potrace` for Bezier tracing.

use anyhow::{Context, Result, anyhow, bail};
use image::{DynamicImage, ImageReader, RgbImage};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::almanac::PlateColor;
use crate::oklch::{format_hex, srgb_to_lin};

/// The most colors a trace may use: labels and edge tables are sized by it.
pub const MAX_K: usize = 16;

/// Curve and detail presets for botanical tracing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TracePreset {
    Sharp,
    Lacy,
    Organic,
}

impl TracePreset {
    pub fn from_str_ci(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sharp" => Some(Self::Sharp),
            "lacy" => Some(Self::Lacy),
            "organic" => Some(Self::Organic),
            _ => None,
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        Self::from_str_ci(raw).ok_or_else(|| {
            anyhow!("unknown trace preset `{raw}` (expected sharp, lacy, or organic)")
        })
    }

    pub fn alphamax(self) -> f64 {
        match self {
            Self::Sharp => 0.55,
            Self::Lacy => 0.70,
            Self::Organic => 1.0,
        }
    }

    pub fn opttolerance(self) -> f64 {
        match self {
            Self::Sharp => 0.15,
            Self::Lacy => 0.18,
            Self::Organic => 0.25,
        }
    }

    pub fn default_min_area(self, n_px: usize) -> usize {
        let hi = n_px > 1_500_000;
        match self {
            Self::Sharp => {
                if hi {
                    10
                } else {
                    4
                }
            }
            Self::Lacy => {
                if hi {
                    8
                } else {
                    3
                }
            }
            Self::Organic => {
                if hi {
                    16
                } else {
                    5
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TraceOptions {
    pub max_k: usize,
    pub fixed_k: Option<usize>,
    pub apply_demat: bool,
    pub turdsize: Option<usize>,
    pub preset: Option<TracePreset>,
    pub alphamax: f64,
    pub opttolerance: f64,
    pub min_area: Option<usize>,
    pub min_de: f64,
    pub overlap: bool,
}

impl Default for TraceOptions {
    fn default() -> Self {
        Self {
            max_k: 12,
            fixed_k: None,
            apply_demat: true,
            turdsize: None,
            preset: None,
            alphamax: 0.85,
            opttolerance: 0.22,
            min_area: None,
            min_de: 8.5,
            overlap: true,
        }
    }
}

impl TraceOptions {
    /// Apply a preset's curve and detail defaults before explicit overrides.
    pub fn apply_preset(&mut self, preset: TracePreset) {
        self.preset = Some(preset);
        self.alphamax = preset.alphamax();
        self.opttolerance = preset.opttolerance();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceResult {
    pub width: u32,
    pub height: u32,
    pub bg_hex: String,
    pub colors: Vec<PlateColor>,
    pub k_selected: usize,
    pub contours: usize,
    pub svg_bytes: usize,
    pub fg_mean_de: f64,
    pub reassigned_to_bg: usize,
    pub reassigned_to_fg: usize,
    pub svg: String,
}

#[inline]
fn srgb_pixel_to_lab(r_u8: u8, g_u8: u8, b_u8: u8) -> [f64; 3] {
    let r = srgb_to_lin(r_u8 as f64 / 255.0);
    let g = srgb_to_lin(g_u8 as f64 / 255.0);
    let b = srgb_to_lin(b_u8 as f64 / 255.0);
    let x = (0.4124564 * r + 0.3575761 * g + 0.1804375 * b) / 0.95047;
    let y = 0.2126729 * r + 0.7151522 * g + 0.0721750 * b;
    let z = (0.0193339 * r + 0.1191920 * g + 0.9503041 * b) / 1.08883;

    let eps = 216.0 / 24389.0;
    let kappa = 24389.0 / 27.0;
    let f = |t: f64| if t > eps { t.cbrt() } else { (kappa * t + 16.0) / 116.0 };
    let fx = f(x);
    let fy = f(y);
    let fz = f(z);
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

#[inline]
fn dist_sq3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dl = a[0] - b[0];
    let da = a[1] - b[1];
    let db = a[2] - b[2];
    dl * dl + da * da + db * db
}

#[inline]
fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    dist_sq3(a, b).sqrt()
}

fn median_of(vals: &mut [f64]) -> f64 {
    vals.sort_by(|a, b| a.total_cmp(b));
    let n = vals.len();
    if n == 0 {
        0.0
    } else if n % 2 == 1 {
        vals[n / 2]
    } else {
        0.5 * (vals[n / 2 - 1] + vals[n / 2])
    }
}

fn detect_modal_border_bg(lab: &[[f64; 3]], w: usize, h: usize, pad: usize) -> [f64; 3] {
    let mut border_pts = Vec::new();
    // Ordered, so equally common grounds always resolve the same way.
    let mut bins: BTreeMap<(i32, i32, i32), Vec<[f64; 3]>> = BTreeMap::new();
    for y in 0..h {
        for x in 0..w {
            if y < pad || y >= h.saturating_sub(pad) || x < pad || x >= w.saturating_sub(pad) {
                let p = lab[y * w + x];
                border_pts.push(p);
                let key = (
                    (p[0] / 4.0).round() as i32,
                    (p[1] / 4.0).round() as i32,
                    (p[2] / 4.0).round() as i32,
                );
                bins.entry(key).or_default().push(p);
            }
        }
    }

    let modal = bins
        .values()
        .max_by_key(|v| v.len())
        .map(|v| {
            let n = v.len() as f64;
            let sum =
                v.iter().fold([0.0; 3], |acc, p| [acc[0] + p[0], acc[1] + p[1], acc[2] + p[2]]);
            [sum[0] / n, sum[1] / n, sum[2] / n]
        })
        .unwrap_or([15.0, 0.0, -7.0]);

    let inliers: Vec<[f64; 3]> =
        border_pts.iter().copied().filter(|p| dist3(*p, modal) <= 7.0).collect();
    let src = if inliers.is_empty() { &border_pts } else { &inliers };
    let mut ls: Vec<f64> = src.iter().map(|p| p[0]).collect();
    let mut as_: Vec<f64> = src.iter().map(|p| p[1]).collect();
    let mut bs: Vec<f64> = src.iter().map(|p| p[2]).collect();
    [median_of(&mut ls), median_of(&mut as_), median_of(&mut bs)]
}

fn erode_mask(mask: &[bool], w: usize, h: usize, r: usize) -> Vec<bool> {
    let mut out = vec![false; w * h];
    for y in r..h.saturating_sub(r) {
        for x in r..w.saturating_sub(r) {
            let mut ok = true;
            'outer: for dy in -(r as isize)..=(r as isize) {
                let row = (y as isize + dy) as usize * w;
                for dx in -(r as isize)..=(r as isize) {
                    if !mask[row + (x as isize + dx) as usize] {
                        ok = false;
                        break 'outer;
                    }
                }
            }
            out[y * w + x] = ok;
        }
    }
    out
}

fn dilate_mask(mask: &[bool], w: usize, h: usize, r: usize) -> Vec<bool> {
    let mut out = vec![false; w * h];
    for y in 0..h {
        let y0 = y.saturating_sub(r);
        let y1 = (y + r).min(h - 1);
        for x in 0..w {
            let x0 = x.saturating_sub(r);
            let x1 = (x + r).min(w - 1);
            let mut hit = false;
            'outer: for ny in y0..=y1 {
                let row = ny * w;
                for nx in x0..=x1 {
                    if mask[row + nx] {
                        hit = true;
                        break 'outer;
                    }
                }
            }
            out[y * w + x] = hit;
        }
    }
    out
}

fn local_max_de(lab: &[[f64; 3]], w: usize, h: usize) -> Vec<f64> {
    let mut out = vec![0.0; w * h];
    for y in 0..h {
        for x in 0..w {
            let c = lab[y * w + x];
            let mut m = 0.0f64;
            for (dy, dx) in [(-1isize, 0isize), (1, 0), (0, -1), (0, 1)] {
                let ny = (y as isize + dy).clamp(0, h as isize - 1) as usize;
                let nx = (x as isize + dx).clamp(0, w as isize - 1) as usize;
                m = m.max(dist3(c, lab[ny * w + nx]));
            }
            out[y * w + x] = m;
        }
    }
    out
}

struct QuantizedBins {
    labs: Vec<[f64; 3]>,
    counts: Vec<f64>,
}

fn build_rgb_bins(rgb: &[u8], lab: &[[f64; 3]], mask: &[bool], min_count: usize) -> QuantizedBins {
    let mut acc: BTreeMap<u32, ([f64; 3], usize)> = BTreeMap::new();
    for (idx, &keep) in mask.iter().enumerate() {
        if !keep {
            continue;
        }
        let r = (rgb[idx * 3] as u32 * 24) / 256;
        let g = (rgb[idx * 3 + 1] as u32 * 24) / 256;
        let b = (rgb[idx * 3 + 2] as u32 * 24) / 256;
        let key = (r * 24 + g) * 24 + b;
        let p = lab[idx];
        let entry = acc.entry(key).or_insert(([0.0; 3], 0));
        entry.0[0] += p[0];
        entry.0[1] += p[1];
        entry.0[2] += p[2];
        entry.1 += 1;
    }

    let mut labs = Vec::new();
    let mut counts = Vec::new();
    for &min_c in &[min_count, 5, 1] {
        labs.clear();
        counts.clear();
        for (sum, cnt) in acc.values() {
            if *cnt >= min_c {
                let n = *cnt as f64;
                labs.push([sum[0] / n, sum[1] / n, sum[2] / n]);
                counts.push(n);
            }
        }
        if labs.len() >= 4 || min_c == 1 {
            break;
        }
    }
    QuantizedBins { labs, counts }
}

fn discover_palette(
    rgb: &[u8],
    lab: &[[f64; 3]],
    fg_mask: &[bool],
    w: usize,
    h: usize,
    opts: &TraceOptions,
) -> (Vec<[f64; 3]>, Vec<bool>) {
    let max_k = opts.max_k;
    let fixed_k = opts.fixed_k;
    let min_de_merge = opts.min_de;
    let mut eroded = erode_mask(fg_mask, w, h, 2);
    if eroded.iter().filter(|&&b| b).count() < 2000 {
        eroded = erode_mask(fg_mask, w, h, 1);
    }

    let flat_int = if fixed_k.is_some() {
        eroded
    } else {
        let grad = local_max_de(lab, w, h);
        let mut f: Vec<bool> =
            eroded.iter().enumerate().map(|(i, &e)| e && grad[i] < 8.0).collect();
        if f.iter().filter(|&&b| b).count() < 2000 {
            f = eroded.iter().enumerate().map(|(i, &e)| e && grad[i] < 14.0).collect();
        }
        if f.iter().filter(|&&b| b).count() < 500 { eroded } else { f }
    };

    // Line art thinner than the erosion leaves no interior to sample.
    let flat_int = if flat_int.contains(&true) { flat_int } else { fg_mask.to_vec() };

    let min_bin = if fixed_k.is_some() { 12 } else { 25 };
    let bins = build_rgb_bins(rgb, lab, &flat_int, min_bin);
    let weights: Vec<f64> = bins
        .labs
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if fixed_k.is_some() {
                bins.counts[i].sqrt() * (1.0 + p[1].hypot(p[2]) / 25.0)
            } else {
                bins.counts[i].powf(0.75)
            }
        })
        .collect();

    let target_max = fixed_k.unwrap_or(max_k).max(2);
    let first_idx =
        weights.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map(|(i, _)| i).unwrap_or(0);
    let mut centers = vec![bins.labs[first_idx]];

    for _ in 1..target_max {
        let mut best_i = 0usize;
        let mut best_score = -1.0f64;
        let mut best_d2 = 0.0f64;
        for (i, &p) in bins.labs.iter().enumerate() {
            let d2 = centers.iter().map(|&c| dist_sq3(p, c)).fold(f64::INFINITY, f64::min);
            let sc = d2 * weights[i];
            if sc > best_score {
                best_score = sc;
                best_i = i;
                best_d2 = d2;
            }
        }
        if fixed_k.is_none() && best_d2.sqrt() < min_de_merge {
            break;
        }
        centers.push(bins.labs[best_i]);
    }

    for _ in 0..25 {
        let k = centers.len();
        let mut sums = vec![[0.0f64; 3]; k];
        let mut w_sums = vec![0.0f64; k];
        for (i, &p) in bins.labs.iter().enumerate() {
            let best_c = (0..k)
                .min_by(|&a, &b| dist_sq3(p, centers[a]).total_cmp(&dist_sq3(p, centers[b])))
                .unwrap_or(0);
            let bw = if fixed_k.is_some() { weights[i] } else { bins.counts[i] };
            sums[best_c][0] += p[0] * bw;
            sums[best_c][1] += p[1] * bw;
            sums[best_c][2] += p[2] * bw;
            w_sums[best_c] += bw;
        }
        let mut max_shift = 0.0f64;
        for ci in 0..k {
            if w_sums[ci] > 0.0 {
                let nc =
                    [sums[ci][0] / w_sums[ci], sums[ci][1] / w_sums[ci], sums[ci][2] / w_sums[ci]];
                max_shift = max_shift.max(dist3(nc, centers[ci]));
                centers[ci] = nc;
            }
        }
        if max_shift < 1e-4 {
            break;
        }
    }

    let flat_pts: Vec<[f64; 3]> =
        flat_int.iter().enumerate().filter(|&(_, &m)| m).map(|(i, _)| lab[i]).collect();

    if fixed_k.is_none() {
        let total_px = (w * h).max(1) as f64;
        let min_pct = 0.18;
        while centers.len() > 2 && !flat_pts.is_empty() {
            let k = centers.len();
            let mut cnts = vec![0usize; k];
            for &p in &flat_pts {
                let c = (0..k)
                    .min_by(|&a, &b| dist_sq3(p, centers[a]).total_cmp(&dist_sq3(p, centers[b])))
                    .unwrap_or(0);
                cnts[c] += 1;
            }
            let mut best_pair = (0, 1);
            let mut best_d = f64::INFINITY;
            for i in 0..k {
                for j in (i + 1)..k {
                    let d = dist3(centers[i], centers[j]);
                    if d < best_d {
                        best_d = d;
                        best_pair = (i, j);
                    }
                }
            }
            let min_ci = (0..k).min_by_key(|&i| cnts[i]).unwrap_or(0);
            if best_d < min_de_merge {
                let (i, j) = best_pair;
                let tot = (cnts[i] + cnts[j]).max(1) as f64;
                centers[i] = [
                    (centers[i][0] * cnts[i] as f64 + centers[j][0] * cnts[j] as f64) / tot,
                    (centers[i][1] * cnts[i] as f64 + centers[j][1] as f64 * cnts[j] as f64) / tot,
                    (centers[i][2] * cnts[i] as f64 + centers[j][2] as f64 * cnts[j] as f64) / tot,
                ];
                centers.remove(j);
            } else if (100.0 * cnts[min_ci] as f64 / total_px) < min_pct && centers.len() > 4 {
                centers.remove(min_ci);
            } else {
                break;
            }
        }

        let k = centers.len();
        let mut sums = vec![[0.0f64; 3]; k];
        let mut cnts = vec![0usize; k];
        for &p in &flat_pts {
            let c = (0..k)
                .min_by(|&a, &b| dist_sq3(p, centers[a]).total_cmp(&dist_sq3(p, centers[b])))
                .unwrap_or(0);
            sums[c][0] += p[0];
            sums[c][1] += p[1];
            sums[c][2] += p[2];
            cnts[c] += 1;
        }
        for ci in 0..k {
            if cnts[ci] > 0 {
                let n = cnts[ci] as f64;
                centers[ci] = [sums[ci][0] / n, sums[ci][1] / n, sums[ci][2] / n];
            }
        }
    }

    (centers, flat_int)
}

#[inline]
fn segment_projection(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> Option<(f64, f64)> {
    let v = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let v2 = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if v2 < 1e-8 {
        return None;
    }
    let d = [p[0] - a[0], p[1] - a[1], p[2] - a[2]];
    let t = ((d[0] * v[0] + d[1] * v[1] + d[2] * v[2]) / v2).clamp(0.0, 1.0);
    let err = dist3(p, [a[0] + t * v[0], a[1] + t * v[1], a[2] + t * v[2]]);
    Some((t, err))
}

fn demat_edges(rgb: &[u8], labels: &mut [u8], w: usize, h: usize, k: usize) -> (usize, usize) {
    let n_px = w * h;
    let mut srgb01 = Vec::with_capacity(n_px);
    let mut lin01 = Vec::with_capacity(n_px);
    for i in 0..n_px {
        let s = [
            rgb[i * 3] as f64 / 255.0,
            rgb[i * 3 + 1] as f64 / 255.0,
            rgb[i * 3 + 2] as f64 / 255.0,
        ];
        lin01.push([srgb_to_lin(s[0]), srgb_to_lin(s[1]), srgb_to_lin(s[2])]);
        srgb01.push(s);
    }

    let r_bg = if w < 2000 { 3 } else { 4 };
    let rad = if w < 2000 { 4isize } else { 6isize };
    let mut to_bg = 0usize;
    let mut to_fg = 0usize;

    for _pass in 0..2 {
        let bg_mask: Vec<bool> = labels.iter().map(|&l| l == 255).collect();
        let bg_cnt = bg_mask.iter().filter(|&&b| b).count();
        if bg_cnt == 0 {
            break;
        }
        let mut bg_s = [0.0; 3];
        let mut bg_l = [0.0; 3];
        for (i, &is_bg) in bg_mask.iter().enumerate() {
            if is_bg {
                for ch in 0..3 {
                    bg_s[ch] += srgb01[i][ch];
                    bg_l[ch] += lin01[i][ch];
                }
            }
        }
        for ch in 0..3 {
            bg_s[ch] /= bg_cnt as f64;
            bg_l[ch] /= bg_cnt as f64;
        }

        let mut fg_s = vec![[0.0; 3]; k];
        let mut fg_l = vec![[0.0; 3]; k];
        let mut fg_cnt = vec![0usize; k];
        for (i, &lbl) in labels.iter().enumerate() {
            let ci = lbl as usize;
            if ci < k {
                fg_cnt[ci] += 1;
                for ch in 0..3 {
                    fg_s[ci][ch] += srgb01[i][ch];
                    fg_l[ci][ch] += lin01[i][ch];
                }
            }
        }
        for ci in 0..k {
            if fg_cnt[ci] > 0 {
                for ch in 0..3 {
                    fg_s[ci][ch] /= fg_cnt[ci] as f64;
                    fg_l[ci][ch] /= fg_cnt[ci] as f64;
                }
            }
        }

        let near_bg = dilate_mask(&bg_mask, w, h, r_bg);
        let snap = labels.to_vec();
        let mut changed = false;

        for y in 0..h {
            for x in 0..w {
                let idx = y * w + x;
                let cur = snap[idx];
                if cur == 255 || !near_bg[idx] {
                    continue;
                }
                let ps = srgb01[idx];
                let pl = lin01[idx];
                let d_cur_s = dist3(ps, fg_s[cur as usize]);
                let d_cur_l = dist3(pl, fg_l[cur as usize]);

                let mut nbr_cnts = [0usize; MAX_K];
                let y0 = (y as isize - rad).max(0) as usize;
                let y1 = (y as isize + rad).min(h as isize - 1) as usize;
                let x0 = (x as isize - rad).max(0) as usize;
                let x1 = (x as isize + rad).min(w as isize - 1) as usize;
                for ny in y0..=y1 {
                    for nx in x0..=x1 {
                        let nl = snap[ny * w + nx] as usize;
                        if nl < k {
                            nbr_cnts[nl] += 1;
                        }
                    }
                }

                let mut best_action = cur;
                let mut best_err = f64::INFINITY;
                for (ci, &cnt) in nbr_cnts.iter().enumerate().take(k) {
                    if ci as u8 == cur || cnt < 4 || fg_cnt[ci] == 0 {
                        continue;
                    }
                    let Some((t_s, err_s)) = segment_projection(ps, fg_s[ci], bg_s) else {
                        continue;
                    };
                    let (t_l, err_l) = segment_projection(pl, fg_l[ci], bg_l).unwrap_or((t_s, 1e9));
                    let hit_s = err_s < 0.065 && t_s > 0.08 && t_s < 0.96 && err_s < d_cur_s * 0.80;
                    let hit_l = err_l < 0.065 && t_l > 0.08 && t_l < 0.96 && err_l < d_cur_l * 0.80;
                    if !hit_s && !hit_l {
                        continue;
                    }
                    let use_l = hit_l && (!hit_s || err_l < err_s);
                    let err_eff = if use_l { err_l } else { err_s };
                    let t_eff = if use_l { t_l } else { t_s };
                    if err_eff < best_err {
                        best_err = err_eff;
                        best_action = if t_eff > 0.45 { 255 } else { ci as u8 };
                    }
                }

                if best_action != cur {
                    labels[idx] = best_action;
                    changed = true;
                    if best_action == 255 {
                        to_bg += 1;
                    } else {
                        to_fg += 1;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    to_fg += demat_fg_fg(&srgb01, &lin01, labels, w, h, k);

    (to_bg, to_fg)
}

/// Remove false third-color anti-aliased bands along interior foreground-to-foreground seams.
fn demat_fg_fg(
    srgb01: &[[f64; 3]],
    lin01: &[[f64; 3]],
    labels: &mut [u8],
    w: usize,
    h: usize,
    k: usize,
) -> usize {
    if k < 3 {
        return 0;
    }

    let rad = if w < 2000 { 3isize } else { 4isize };
    let mut reassigned = 0usize;

    for _pass in 0..2 {
        let mut fg_s = vec![[0.0; 3]; k];
        let mut fg_l = vec![[0.0; 3]; k];
        let mut fg_cnt = vec![0usize; k];
        for (i, &lbl) in labels.iter().enumerate() {
            let ci = lbl as usize;
            if ci < k {
                fg_cnt[ci] += 1;
                for ch in 0..3 {
                    fg_s[ci][ch] += srgb01[i][ch];
                    fg_l[ci][ch] += lin01[i][ch];
                }
            }
        }
        for ci in 0..k {
            if fg_cnt[ci] > 0 {
                for ch in 0..3 {
                    fg_s[ci][ch] /= fg_cnt[ci] as f64;
                    fg_l[ci][ch] /= fg_cnt[ci] as f64;
                }
            }
        }

        let snap = labels.to_vec();
        let mut changed = false;

        for y in 0..h {
            let row = y * w;
            for x in 0..w {
                let idx = row + x;
                let cur = snap[idx] as usize;
                if cur >= k {
                    continue;
                }

                // Only pixels touching another foreground color (4-connected) sit on an interior seam.
                let touches_other_fg = (y > 0 && {
                    let nl = snap[idx - w] as usize;
                    nl < k && nl != cur
                }) || (y + 1 < h && {
                    let nl = snap[idx + w] as usize;
                    nl < k && nl != cur
                }) || (x > 0 && {
                    let nl = snap[idx - 1] as usize;
                    nl < k && nl != cur
                }) || (x + 1 < w && {
                    let nl = snap[idx + 1] as usize;
                    nl < k && nl != cur
                });
                if !touches_other_fg {
                    continue;
                }

                let mut nbr_cnts = [0usize; MAX_K];
                let y0 = (y as isize - rad).max(0) as usize;
                let y1 = (y as isize + rad).min(h as isize - 1) as usize;
                let x0 = (x as isize - rad).max(0) as usize;
                let x1 = (x as isize + rad).min(w as isize - 1) as usize;
                for ny in y0..=y1 {
                    let nrow = ny * w;
                    for nx in x0..=x1 {
                        let nl = snap[nrow + nx] as usize;
                        if nl < k && nl != cur {
                            nbr_cnts[nl] += 1;
                        }
                    }
                }

                let mut cands = [0usize; MAX_K];
                let mut n_cands = 0usize;
                for (ci, &cnt) in nbr_cnts.iter().enumerate().take(k) {
                    if cnt >= 4 && fg_cnt[ci] > 0 {
                        cands[n_cands] = ci;
                        n_cands += 1;
                    }
                }
                if n_cands < 2 {
                    continue;
                }

                let ps = srgb01[idx];
                let pl = lin01[idx];
                let d_cur_s = dist3(ps, fg_s[cur]);
                let d_cur_l = dist3(pl, fg_l[cur]);

                let mut best_lbl = cur as u8;
                let mut best_err = f64::INFINITY;
                for ia in 0..n_cands {
                    let a = cands[ia];
                    for &b in &cands[(ia + 1)..n_cands] {
                        let (t_s, err_s, hit_s) = match segment_projection(ps, fg_s[a], fg_s[b]) {
                            Some((t, err)) => (
                                t,
                                err,
                                err < 0.065 && t > 0.08 && t < 0.92 && err < d_cur_s * 0.78,
                            ),
                            None => (0.0, f64::INFINITY, false),
                        };
                        let (t_l, err_l, hit_l) = match segment_projection(pl, fg_l[a], fg_l[b]) {
                            Some((t, err)) => (
                                t,
                                err,
                                err < 0.065 && t > 0.08 && t < 0.92 && err < d_cur_l * 0.78,
                            ),
                            None => (0.0, f64::INFINITY, false),
                        };
                        if !hit_s && !hit_l {
                            continue;
                        }
                        let use_l = hit_l && (!hit_s || err_l < err_s);
                        let err_eff = if use_l { err_l } else { err_s };
                        let t_eff = if use_l { t_l } else { t_s };
                        if err_eff < best_err {
                            best_err = err_eff;
                            best_lbl = if t_eff < 0.5 { a as u8 } else { b as u8 };
                        }
                    }
                }

                if best_lbl != cur as u8 {
                    labels[idx] = best_lbl;
                    reassigned += 1;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    reassigned
}

/// Absorb tiny 4-connected label specks and enclosed interior background pinholes before tracing.
fn absorb_speckles(labels: &mut [u8], w: usize, h: usize, k: usize, min_area: usize) {
    if min_area <= 1 || w == 0 || h == 0 {
        return;
    }

    let n_px = w * h;
    let mut visited = vec![false; n_px];
    let mut queue = Vec::new();
    let mut comp = Vec::new();

    for _pass in 0..2 {
        let snap = labels.to_vec();
        visited.fill(false);
        let mut changed = false;

        for start in 0..n_px {
            if visited[start] {
                continue;
            }
            let lbl = snap[start];
            if lbl != 255 && (lbl as usize) >= k {
                visited[start] = true;
                continue;
            }

            visited[start] = true;
            queue.clear();
            comp.clear();
            queue.push(start);
            comp.push(start);

            let mut touches_border = false;
            let mut fg_nbrs = [0usize; MAX_K];
            let mut bg_nbrs = 0usize;
            let mut q_head = 0usize;

            while q_head < queue.len() {
                let idx = queue[q_head];
                q_head += 1;
                let y = idx / w;
                let x = idx % w;
                if y == 0 || y + 1 == h || x == 0 || x + 1 == w {
                    touches_border = true;
                }

                let track_nbrs = comp.len() < min_area;
                let mut visit_nbr = |nidx: usize| {
                    let nl = snap[nidx];
                    if nl == lbl {
                        if !visited[nidx] {
                            visited[nidx] = true;
                            queue.push(nidx);
                            if comp.len() < min_area {
                                comp.push(nidx);
                            }
                        }
                    } else if track_nbrs {
                        if nl == 255 {
                            bg_nbrs += 1;
                        } else if (nl as usize) < k {
                            fg_nbrs[nl as usize] += 1;
                        }
                    }
                };

                if y > 0 {
                    visit_nbr(idx - w);
                }
                if y + 1 < h {
                    visit_nbr(idx + w);
                }
                if x > 0 {
                    visit_nbr(idx - 1);
                }
                if x + 1 < w {
                    visit_nbr(idx + 1);
                }
            }

            if comp.len() >= min_area {
                continue;
            }

            let target = if lbl == 255 {
                if touches_border {
                    continue;
                }
                let mut best_fg = None;
                let mut best_cnt = 0usize;
                for (ci, &cnt) in fg_nbrs.iter().enumerate().take(k) {
                    if cnt > best_cnt {
                        best_cnt = cnt;
                        best_fg = Some(ci as u8);
                    }
                }
                match best_fg {
                    Some(c) => c,
                    None => continue,
                }
            } else {
                let mut best_lbl = lbl;
                let mut best_cnt = 0usize;
                for (ci, &cnt) in fg_nbrs.iter().enumerate().take(k) {
                    if cnt > best_cnt {
                        best_cnt = cnt;
                        best_lbl = ci as u8;
                    }
                }
                if bg_nbrs > best_cnt {
                    best_lbl = 255;
                }
                if best_lbl == lbl {
                    continue;
                }
                best_lbl
            };

            for &idx in &comp {
                labels[idx] = target;
            }
            changed = true;
        }

        if !changed {
            break;
        }
    }
}

/// Expand a lower layer's mask strictly under higher interior layers, staying away from background.
fn expand_layer_mask(
    mask: &mut [bool],
    labels: &[u8],
    touches_bg: &[bool],
    (w, h): (usize, usize),
    ci: usize,
    k: usize,
    pad: usize,
) {
    if ci + 1 >= k || pad == 0 {
        return;
    }
    let mut prev = vec![false; mask.len()];
    for _ in 0..pad {
        prev.copy_from_slice(mask);
        let mut expanded = false;
        for y in 0..h {
            let y0 = y.saturating_sub(1);
            let y1 = (y + 1).min(h - 1);
            let row = y * w;
            for x in 0..w {
                let idx = row + x;
                if prev[idx] || touches_bg[idx] {
                    continue;
                }
                let lbl = labels[idx] as usize;
                if lbl <= ci || lbl >= k {
                    continue;
                }
                let x0 = x.saturating_sub(1);
                let x1 = (x + 1).min(w - 1);
                'nbr: for ny in y0..=y1 {
                    let nrow = ny * w;
                    for nx in x0..=x1 {
                        if prev[nrow + nx] {
                            mask[idx] = true;
                            expanded = true;
                            break 'nbr;
                        }
                    }
                }
            }
        }
        if !expanded {
            break;
        }
    }
}

fn pack_pbm(mask: &[bool], w: usize, h: usize) -> Vec<u8> {
    let header = format!("P4\n{w} {h}\n");
    let row_bytes = w.div_ceil(8);
    let mut out = Vec::with_capacity(header.len() + row_bytes * h);
    out.extend_from_slice(header.as_bytes());
    for y in 0..h {
        let row = &mask[y * w..(y + 1) * w];
        for bx in 0..row_bytes {
            let mut byte = 0u8;
            for bit in 0..8 {
                let x = bx * 8 + bit;
                if x < w && row[x] {
                    byte |= 1 << (7 - bit);
                }
            }
            out.push(byte);
        }
    }
    out
}

fn trace_mask_potrace(
    mask: &[bool],
    w: usize,
    h: usize,
    turd: usize,
    alphamax: f64,
    opt: f64,
) -> Result<(String, Vec<String>, f64)> {
    use std::io::Write;
    let pbm = pack_pbm(mask, w, h);
    let mut child = Command::new("potrace")
        .args([
            "-s",
            "--flat",
            "--turdsize",
            &turd.to_string(),
            "--alphamax",
            &format!("{alphamax:.3}"),
            "--opttolerance",
            &format!("{opt:.3}"),
            "-u",
            "1",
            "-o",
            "-",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("spawning potrace (is potrace installed?)")?;

    // A potrace that quits early breaks the pipe; its own message says why.
    let fed = child.stdin.take().map(|mut stdin| stdin.write_all(&pbm));
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        bail!("potrace exited with {}: {err}", output.status);
    }
    fed.transpose().context("feeding potrace")?;

    let svg = String::from_utf8(output.stdout).context("potrace emitted non-UTF-8 SVG")?;
    let g_start = match svg.find("<g ") {
        Some(i) => i,
        None => return Ok((String::new(), Vec::new(), 0.6)),
    };
    let transform = if let Some(t_pos) = svg[g_start..].find("transform=\"") {
        let after = &svg[g_start + t_pos + 11..];
        after.find('"').map(|e| after[..e].to_string()).unwrap_or_default()
    } else {
        format!("translate(0,{h}) scale(1.0,-1.0)")
    };

    let sx = transform
        .split("scale(")
        .nth(1)
        .and_then(|s| s.split([',', ')', ' ']).next())
        .and_then(|n| n.parse::<f64>().ok())
        .unwrap_or(1.0);
    let stroke_w = ((0.6 * (w as f64 / 1000.0) / sx.abs().max(1e-6)) * 100.0).round() / 100.0;

    let mut paths = Vec::new();
    let mut search = &svg[g_start..];
    while let Some(p_idx) = search.find("<path ") {
        let sub = &search[p_idx..];
        if let Some(d_idx) = sub.find("d=\"") {
            let d_after = &sub[d_idx + 3..];
            if let Some(d_end) = d_after.find('"') {
                let d_str = d_after[..d_end].trim();
                if !d_str.is_empty() {
                    paths.push(d_str.to_string());
                }
                search = &d_after[d_end + 1..];
                continue;
            }
        }
        break;
    }

    Ok((transform, paths, stroke_w))
}

fn build_svg(
    labels: &[u8],
    (w, h): (usize, usize),
    bg_hex: &str,
    colors: &[PlateColor],
    turd: usize,
    opt: f64,
    opts: &TraceOptions,
) -> Result<(String, usize)> {
    let alphamax = opts.alphamax;
    let overlap = opts.overlap;
    // Defaults, so the plate also draws on its own in a browser or editor.
    let vars: String =
        colors.iter().map(|c| format!(" --{}: {};", c.slot, c.hex)).collect::<Vec<_>>().concat();
    let mut lines = vec![
        format!(
            "<svg viewBox=\"0 0 {w} {h}\" preserveAspectRatio=\"xMidYMid slice\" xmlns=\"http://www.w3.org/2000/svg\">"
        ),
        format!("  <style>:root {{ --bg: {bg_hex};{vars} }}</style>"),
        format!("  <rect width=\"{w}\" height=\"{h}\" fill=\"var(--bg)\"/>"),
    ];
    let k = colors.len();
    let touches_bg = if overlap {
        let bg_mask: Vec<bool> = labels.iter().map(|&l| l == 255).collect();
        dilate_mask(&bg_mask, w, h, 1)
    } else {
        Vec::new()
    };
    let pad = if w >= 2000 { 2 } else { 1 };
    let mut contours = 0usize;
    for ci in 0..k {
        let mut mask: Vec<bool> = labels.iter().map(|&l| l == ci as u8).collect();
        if !mask.iter().any(|&b| b) {
            continue;
        }
        if overlap {
            expand_layer_mask(&mut mask, labels, &touches_bg, (w, h), ci, k, pad);
        }
        let (transform, paths, stroke_w) = trace_mask_potrace(&mask, w, h, turd, alphamax, opt)?;
        if paths.is_empty() {
            continue;
        }
        if overlap {
            lines.push(format!(
                "  <g transform=\"{transform}\" fill=\"var(--c{ci})\" stroke=\"none\">"
            ));
        } else {
            lines.push(format!(
                "  <g transform=\"{transform}\" fill=\"var(--c{ci})\" stroke=\"var(--c{ci})\" stroke-width=\"{stroke_w:.2}\" stroke-linejoin=\"round\">"
            ));
        }
        for d in &paths {
            contours += d.bytes().filter(|&b| b == b'M' || b == b'm').count();
            lines.push(format!("    <path d=\"{d}\"/>"));
        }
        lines.push("  </g>".to_string());
    }
    lines.push("</svg>\n".to_string());
    Ok((lines.join("\n"), contours))
}

/// Trace an `RgbImage` into a multi-layer OKLCH-themeable SVG + palette metadata.
pub fn trace_rgb_image(img: &RgbImage, opts: &TraceOptions) -> Result<TraceResult> {
    let w = img.width() as usize;
    let h = img.height() as usize;
    if w < 32 || h < 32 {
        bail!("image too small to trace ({w}x{h})");
    }
    for (name, k) in [("--max-k", Some(opts.max_k)), ("--k", opts.fixed_k)] {
        if let Some(k) = k.filter(|k| !(2..=MAX_K).contains(k)) {
            bail!("{name} must be from 2 to {MAX_K} (got {k})");
        }
    }
    if !(0.0..=1.34).contains(&opts.alphamax) {
        bail!("--alphamax must be from 0.0 to 1.34 (got {})", opts.alphamax);
    }
    if !(0.0..=2.0).contains(&opts.opttolerance) {
        bail!("--opttolerance must be from 0.0 to 2.0 (got {})", opts.opttolerance);
    }
    if !(0.0..=40.0).contains(&opts.min_de) {
        bail!("--min-de must be from 0.0 to 40.0 (got {})", opts.min_de);
    }

    let raw = img.as_raw();
    let n_px = w * h;
    let mut lab = Vec::with_capacity(n_px);
    for i in 0..n_px {
        lab.push(srgb_pixel_to_lab(raw[i * 3], raw[i * 3 + 1], raw[i * 3 + 2]));
    }

    let bg_lab = detect_modal_border_bg(&lab, w, h, 12);
    let de_thr = if bg_lab[0] < 35.0 { 8.5 } else { 11.0 };
    let mut bg_mask = vec![false; n_px];
    let mut fg_mask = vec![false; n_px];
    for i in 0..n_px {
        let is_bg = dist3(lab[i], bg_lab) < de_thr;
        bg_mask[i] = is_bg;
        fg_mask[i] = !is_bg;
    }

    if !fg_mask.iter().any(|&b| b) {
        return Err(anyhow!("no foreground artwork found against border background"));
    }

    let (centers, flat_int) = discover_palette(raw, &lab, &fg_mask, w, h, opts);
    let k = centers.len();

    let mut full_lbl = vec![255u8; n_px];
    for (i, &is_flat) in flat_int.iter().enumerate() {
        if is_flat {
            let p = lab[i];
            let best_c = (0..k)
                .min_by(|&a, &b| dist_sq3(p, centers[a]).total_cmp(&dist_sq3(p, centers[b])))
                .unwrap_or(0);
            full_lbl[i] = best_c as u8;
        }
    }

    let near_bg3 = dilate_mask(&bg_mask, w, h, 3);
    let flat_snap = full_lbl.clone();

    let assign_edge = |y: usize, x: usize, idx: usize| -> u8 {
        let p = lab[idx];
        let d_bg = dist3(p, bg_lab);
        let mut d_fg = [0.0f64; MAX_K];
        let mut nearest = 0usize;
        let mut d_nearest = f64::INFINITY;
        for ci in 0..k {
            let d = dist3(p, centers[ci]);
            d_fg[ci] = d;
            if d < d_nearest {
                d_nearest = d;
                nearest = ci;
            }
        }
        let is_near_bg = near_bg3[idx];
        let mut local_lbl = nearest;
        let mut local_dist = f64::INFINITY;
        let mut has_local = false;

        let search = |rad: isize, only_outer: bool, ll: &mut usize, ld: &mut f64, hl: &mut bool| {
            let y0 = (y as isize - rad).max(0) as usize;
            let y1 = (y as isize + rad).min(h as isize - 1) as usize;
            let x0 = (x as isize - rad).max(0) as usize;
            let x1 = (x as isize + rad).min(w as isize - 1) as usize;
            for ny in y0..=y1 {
                for nx in x0..=x1 {
                    if ny == y && nx == x {
                        continue;
                    }
                    let nl = flat_snap[ny * w + nx] as usize;
                    if nl < k {
                        let cand_d = d_fg[nl];
                        let allow = is_near_bg || only_outer || cand_d < d_nearest + 10.0;
                        if allow && cand_d < *ld {
                            *ld = cand_d;
                            *ll = nl;
                            *hl = true;
                        }
                    }
                }
            }
        };

        search(3, false, &mut local_lbl, &mut local_dist, &mut has_local);
        if is_near_bg && !has_local {
            search(5, true, &mut local_lbl, &mut local_dist, &mut has_local);
        }

        let d_eff = if is_near_bg && has_local { local_dist } else { d_nearest };
        let keep_fg = !is_near_bg || d_bg >= d_eff * 0.92;
        if keep_fg { if has_local { local_lbl as u8 } else { nearest as u8 } } else { 255 }
    };

    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            if fg_mask[idx] && !flat_int[idx] {
                full_lbl[idx] = assign_edge(y, x, idx);
            }
        }
    }

    let (to_bg, to_fg) =
        if opts.apply_demat { demat_edges(raw, &mut full_lbl, w, h, k) } else { (0, 0) };

    let min_area = opts.min_area.unwrap_or_else(|| match opts.preset {
        Some(p) => p.default_min_area(n_px),
        None => {
            if n_px > 1_500_000 {
                12
            } else {
                4
            }
        }
    });
    absorb_speckles(&mut full_lbl, w, h, k, min_area);

    // Sort active foreground clusters descending by pixel count cleanly.
    let mut counts = vec![0usize; k];
    for &l in &full_lbl {
        if (l as usize) < k {
            counts[l as usize] += 1;
        }
    }
    let mut order: Vec<usize> = (0..k).filter(|&ci| counts[ci] > 0).collect();
    order.sort_by(|&a, &b| counts[b].cmp(&counts[a]));
    let mut remap = vec![255u8; k];
    for (new_ci, &old_ci) in order.iter().enumerate() {
        remap[old_ci] = new_ci as u8;
    }
    for l in &mut full_lbl {
        if (*l as usize) < k {
            *l = remap[*l as usize];
        }
    }
    let k_final = order.len();

    let mut bg_sum = [0u64; 3];
    let mut bg_n = 0u64;
    let mut fg_sum = vec![[0u64; 3]; k_final];
    let mut fg_n = vec![0u64; k_final];
    for (i, &l) in full_lbl.iter().enumerate() {
        if l == 255 {
            bg_sum[0] += raw[i * 3] as u64;
            bg_sum[1] += raw[i * 3 + 1] as u64;
            bg_sum[2] += raw[i * 3 + 2] as u64;
            bg_n += 1;
        } else if (l as usize) < k_final {
            let ci = l as usize;
            fg_sum[ci][0] += raw[i * 3] as u64;
            fg_sum[ci][1] += raw[i * 3 + 1] as u64;
            fg_sum[ci][2] += raw[i * 3 + 2] as u64;
            fg_n[ci] += 1;
        }
    }

    let bg_hex = if bg_n > 0 {
        format_hex([
            (bg_sum[0] as f64 / bg_n as f64).round() as u8,
            (bg_sum[1] as f64 / bg_n as f64).round() as u8,
            (bg_sum[2] as f64 / bg_n as f64).round() as u8,
        ])
    } else {
        "#1d222b".to_string()
    };

    let mut colors = Vec::with_capacity(k_final);
    let mut cluster_labs = Vec::with_capacity(k_final);
    for ci in 0..k_final {
        let n = fg_n[ci].max(1) as f64;
        let mr = (fg_sum[ci][0] as f64 / n).round() as u8;
        let mg = (fg_sum[ci][1] as f64 / n).round() as u8;
        let mb = (fg_sum[ci][2] as f64 / n).round() as u8;
        cluster_labs.push(srgb_pixel_to_lab(mr, mg, mb));
        colors.push(PlateColor { slot: format!("c{ci}"), hex: format_hex([mr, mg, mb]) });
    }

    let mut de_sum = 0.0f64;
    let mut fg_tot = 0usize;
    for (i, &l) in full_lbl.iter().enumerate() {
        if (l as usize) < k_final {
            de_sum += dist3(lab[i], cluster_labs[l as usize]);
            fg_tot += 1;
        }
    }
    let fg_mean_de =
        if fg_tot > 0 { ((de_sum / fg_tot as f64) * 100.0).round() / 100.0 } else { 0.0 };

    let base_turd = opts.turdsize.unwrap_or_else(|| {
        if min_area > 0 {
            0
        } else if n_px <= 2_000_000 {
            6
        } else {
            ((6.0 * n_px as f64) / (1000.0 * 562.0)).round().max(6.0) as usize
        }
    });
    let svg_cap = if n_px > 2_000_000 { 225_280 } else { 143_360 };
    let (mut svg, mut contours) =
        build_svg(&full_lbl, (w, h), &bg_hex, &colors, base_turd, opts.opttolerance, opts)?;
    if svg.len() > svg_cap {
        let relaxed_opt = (opts.opttolerance + 0.12).min(0.60);
        if relaxed_opt > opts.opttolerance {
            (svg, contours) =
                build_svg(&full_lbl, (w, h), &bg_hex, &colors, base_turd, relaxed_opt, opts)?;
        }
    }

    Ok(TraceResult {
        width: w as u32,
        height: h as u32,
        bg_hex,
        colors,
        k_selected: k_final,
        contours,
        svg_bytes: svg.len(),
        fg_mean_de,
        reassigned_to_bg: to_bg,
        reassigned_to_fg: to_fg,
        svg,
    })
}

pub fn trace_file(src: &Path, opts: &TraceOptions) -> Result<TraceResult> {
    // Content decides the format; plenty of JPEGs are named .png.
    let img = ImageReader::open(src)
        .and_then(ImageReader::with_guessed_format)
        .with_context(|| format!("opening raster {}", src.display()))?
        .decode()
        .with_context(|| format!("decoding raster {}", src.display()))?;
    trace_rgb_image(&flatten(img), opts)
}

/// Put artwork with transparency on a plain ground it stands out from.
fn flatten(img: DynamicImage) -> RgbImage {
    if !img.color().has_alpha() {
        return img.to_rgb8();
    }
    let rgba = img.to_rgba8();
    let (mut lum, mut weight) = (0.0f64, 0.0f64);
    for p in rgba.pixels() {
        let a = f64::from(p[3]) / 255.0;
        lum += a * srgb_pixel_to_lab(p[0], p[1], p[2])[0];
        weight += a;
    }
    let ground: [u8; 3] =
        if weight > 0.0 && lum / weight > 60.0 { [0x1d, 0x22, 0x2b] } else { [0xf4, 0xed, 0xe1] };
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let p = rgba.get_pixel(x, y);
        let a = f64::from(p[3]) / 255.0;
        let over =
            |c: usize| (f64::from(p[c]) * a + f64::from(ground[c]) * (1.0 - a)).round() as u8;
        image::Rgb([over(0), over(1), over(2)])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traces_two_tone_botanical_on_dark_ground() {
        let w = 160u32;
        let h = 90u32;
        let mut img = RgbImage::from_pixel(w, h, image::Rgb([29, 34, 43]));
        for y in 20..70 {
            for x in 90..140 {
                let col = if y < 45 { [214, 51, 38] } else { [227, 143, 36] };
                img.put_pixel(x, y, image::Rgb(col));
            }
        }
        let res = trace_rgb_image(&img, &TraceOptions::default()).unwrap();
        assert_eq!(res.bg_hex, "#1d222b");
        assert!(res.k_selected >= 2);
        assert!(res.contours >= 2);
        assert!(res.svg.contains("var(--bg)"));
        assert!(res.svg.contains("var(--c0)"));
        assert!(res.svg.contains(":root { --bg: #1d222b; --c0: #"));
    }

    /// Two equally common grounds around a grid of swatches: all ties.
    fn swatches() -> RgbImage {
        RgbImage::from_fn(192, 96, |x, y| {
            if !(16..176).contains(&x) || !(16..80).contains(&y) {
                let dark = x < 96;
                return image::Rgb(if dark { [29, 34, 43] } else { [244, 237, 225] });
            }
            let (cx, cy) = (((x - 16) / 20) as u8, ((y - 16) / 16) as u8);
            image::Rgb([cx * 30 + 10, cy * 60 + 20, 200 - cx * 20])
        })
    }

    #[test]
    fn the_same_image_always_traces_the_same() {
        let first = trace_rgb_image(&swatches(), &TraceOptions::default()).unwrap();
        for _ in 0..4 {
            let again = trace_rgb_image(&swatches(), &TraceOptions::default()).unwrap();
            assert_eq!((&again.bg_hex, &again.svg), (&first.bg_hex, &first.svg));
        }
    }

    #[test]
    fn color_counts_outside_the_tables_are_refused() {
        for (max_k, fixed_k) in [(17, None), (0, None), (12, Some(17)), (12, Some(1))] {
            let opts = TraceOptions { max_k, fixed_k, ..TraceOptions::default() };
            let err = trace_rgb_image(&swatches(), &opts).unwrap_err().to_string();
            assert!(err.contains("from 2 to 16"), "{err}");
        }
        let opts = TraceOptions { max_k: MAX_K, fixed_k: Some(MAX_K), ..TraceOptions::default() };
        assert!(trace_rgb_image(&swatches(), &opts).unwrap().k_selected <= MAX_K);
    }

    #[test]
    fn one_pixel_line_art_traces_without_an_interior() {
        let mut img = RgbImage::from_pixel(120, 120, image::Rgb([244, 237, 225]));
        for i in 30..90 {
            img.put_pixel(i, i, image::Rgb([20, 20, 20]));
            img.put_pixel(i, 119 - i, image::Rgb([20, 20, 20]));
        }
        let res = trace_rgb_image(&img, &TraceOptions::default()).unwrap();
        assert!(res.k_selected >= 1);
    }

    #[test]
    fn transparency_is_ground_and_the_file_name_is_not_the_format() {
        let dir = crate::fsutil::TestDir::new("trace-alpha");
        let path = dir.0.join("art.png");
        for (ink, ground) in [([0u8, 0, 0], "#f4ede1"), ([240, 240, 240], "#1d222b")] {
            // The hidden color under alpha 0 must not show up in the trace.
            let mut img = image::RgbaImage::from_pixel(120, 90, image::Rgba([0, 0, 255, 0]));
            for y in 25..65 {
                for x in 40..80 {
                    img.put_pixel(x, y, image::Rgba([ink[0], ink[1], ink[2], 255]));
                }
            }
            img.save(&path).unwrap();
            let res = trace_file(&path, &TraceOptions::default()).unwrap();
            assert_eq!((res.bg_hex.as_str(), res.contours), (ground, 1));
        }
        let mut rgb = RgbImage::from_pixel(120, 90, image::Rgb([244, 237, 225]));
        for y in 25..65 {
            for x in 40..80 {
                rgb.put_pixel(x, y, image::Rgb([160, 20, 20]));
            }
        }
        rgb.save_with_format(&path, image::ImageFormat::Jpeg).unwrap();
        assert!(trace_file(&path, &TraceOptions::default()).is_ok());
    }

    #[test]
    fn fg_fg_dematting_removes_third_color_seam_between_two_foregrounds() {
        let (w, h) = (60usize, 40usize);
        let red = [220u8, 40, 40];
        let green = [40u8, 200, 60];
        let brown = [150u8, 95, 35];
        // 45/55 sRGB blend of red and green: lies on the red-green segment, away from brown.
        let seam = [121u8, 128, 51];

        let mut rgb = vec![0u8; w * h * 3];
        let mut labels = vec![255u8; w * h];
        for y in 4..36 {
            for x in 4..56 {
                let idx = y * w + x;
                let (col, lbl) = if y < 14 && x < 24 {
                    (brown, 2u8)
                } else if x < 29 {
                    (red, 0u8)
                } else if x < 31 {
                    (seam, 2u8)
                } else {
                    (green, 1u8)
                };
                rgb[idx * 3] = col[0];
                rgb[idx * 3 + 1] = col[1];
                rgb[idx * 3 + 2] = col[2];
                labels[idx] = lbl;
            }
        }

        let mut srgb01 = Vec::with_capacity(w * h);
        let mut lin01 = Vec::with_capacity(w * h);
        for i in 0..(w * h) {
            let s = [
                rgb[i * 3] as f64 / 255.0,
                rgb[i * 3 + 1] as f64 / 255.0,
                rgb[i * 3 + 2] as f64 / 255.0,
            ];
            lin01.push([srgb_to_lin(s[0]), srgb_to_lin(s[1]), srgb_to_lin(s[2])]);
            srgb01.push(s);
        }

        let moved = demat_fg_fg(&srgb01, &lin01, &mut labels, w, h, 3);
        assert!(moved >= 40, "expected seam band to be snapped, moved={moved}");
        for y in 16..34 {
            for x in 29..31 {
                let l = labels[y * w + x];
                assert!(l == 0 || l == 1, "seam pixel ({x},{y}) kept false third label {l}");
            }
        }
        // Real brown swatch remains intact away from the seam.
        assert_eq!(labels[8 * w + 10], 2);
    }

    #[test]
    fn speckle_absorption_closes_interior_pinholes_and_keeps_outer_bg() {
        let (w, h) = (24usize, 24usize);
        let mut labels = vec![255u8; w * h];
        for y in 4..20 {
            for x in 4..20 {
                labels[y * w + x] = 0;
            }
        }
        // Enclosed 2x2 background pinhole inside label 0.
        for y in 10..12 {
            for x in 10..12 {
                labels[y * w + x] = 255;
            }
        }
        // Tiny 2px interior foreground speck of label 1 inside label 0.
        labels[6 * w + 14] = 1;
        labels[6 * w + 15] = 1;
        // Tiny 2px stray dust speck floating in outer background.
        labels[w + 1] = 1;
        labels[w + 2] = 1;

        absorb_speckles(&mut labels, w, h, 2, 6);

        for y in 10..12 {
            for x in 10..12 {
                assert_eq!(labels[y * w + x], 0, "interior pinhole ({x},{y}) should close");
            }
        }
        assert_eq!(labels[6 * w + 14], 0);
        assert_eq!(labels[6 * w + 15], 0);
        assert_eq!(labels[w + 1], 255);
        assert_eq!(labels[w + 2], 255);
        // Outer background must stay untouched.
        assert_eq!(labels[0], 255);
        assert_eq!(labels[3 * w + 10], 255);

        // End-to-end: a solid square with a 2x1 bg pinhole traces as 1 closed contour.
        let mut img = RgbImage::from_pixel(120, 90, image::Rgb([29, 34, 43]));
        for y in 20..70 {
            for x in 35..85 {
                img.put_pixel(x, y, image::Rgb([214, 51, 38]));
            }
        }
        img.put_pixel(60, 45, image::Rgb([29, 34, 43]));
        img.put_pixel(61, 45, image::Rgb([29, 34, 43]));
        let res = trace_rgb_image(&img, &TraceOptions::default()).unwrap();
        assert_eq!(res.contours, 1);
    }

    #[test]
    fn interior_overlap_stays_inside_silhouette_and_emits_no_stroke() {
        let (w, h) = (20usize, 20usize);
        let mut labels = vec![255u8; w * h];
        // Foreground block (4..16, 4..16): left half c0, right half c1.
        for y in 4..16 {
            for x in 4..16 {
                labels[y * w + x] = if x < 10 { 0 } else { 1 };
            }
        }
        let bg_mask: Vec<bool> = labels.iter().map(|&l| l == 255).collect();
        let touches_bg = dilate_mask(&bg_mask, w, h, 1);
        let mut mask0: Vec<bool> = labels.iter().map(|&l| l == 0).collect();

        expand_layer_mask(&mut mask0, &labels, &touches_bg, (w, h), 0, 2, 1);

        // Expanded 1px into interior c1 (x == 10, y in 5..15).
        assert!(mask0[10 * w + 10], "c0 should tuck under interior c1");
        // Never expanded into background or into c1 pixels touching background (y == 4 or y == 15).
        assert!(!mask0[4 * w + 10], "c0 must not expand into silhouette rim of c1");
        assert!(!mask0[15 * w + 10], "c0 must not expand into bottom silhouette rim of c1");
        for (idx, &m) in mask0.iter().enumerate() {
            if m {
                assert_ne!(labels[idx], 255, "overlap leaked onto background at {idx}");
            }
        }

        // End-to-end: default overlap emits stroke="none" and is deterministic; --no-overlap keeps stroke.
        let mut img = RgbImage::from_pixel(160, 90, image::Rgb([29, 34, 43]));
        for y in 20..70 {
            for x in 60..140 {
                let col = if x < 100 { [214, 51, 38] } else { [227, 143, 36] };
                img.put_pixel(x, y, image::Rgb(col));
            }
        }
        let a = trace_rgb_image(&img, &TraceOptions::default()).unwrap();
        let b = trace_rgb_image(&img, &TraceOptions::default()).unwrap();
        assert_eq!(a.svg, b.svg);
        assert!(a.svg.contains("stroke=\"none\""));
        assert!(!a.svg.contains("stroke-width="));

        let no_ov = TraceOptions { overlap: false, ..TraceOptions::default() };
        let c = trace_rgb_image(&img, &no_ov).unwrap();
        assert!(c.svg.contains("stroke=\"var(--c0)\""));
        assert!(c.svg.contains("stroke-width="));
    }

    #[test]
    fn validates_curve_controls_and_presets() {
        assert_eq!(TracePreset::parse("Sharp").unwrap(), TracePreset::Sharp);
        assert_eq!(TracePreset::parse("lacy").unwrap(), TracePreset::Lacy);
        assert_eq!(TracePreset::parse("ORGANIC").unwrap(), TracePreset::Organic);
        assert!(TracePreset::parse("fuzzy").is_err());

        let img = swatches();
        for bad in [
            TraceOptions { alphamax: -0.1, ..TraceOptions::default() },
            TraceOptions { alphamax: 1.5, ..TraceOptions::default() },
            TraceOptions { alphamax: f64::NAN, ..TraceOptions::default() },
            TraceOptions { opttolerance: -0.1, ..TraceOptions::default() },
            TraceOptions { opttolerance: 2.5, ..TraceOptions::default() },
            TraceOptions { min_de: -1.0, ..TraceOptions::default() },
            TraceOptions { min_de: 41.0, ..TraceOptions::default() },
        ] {
            assert!(trace_rgb_image(&img, &bad).is_err());
        }
    }
}
