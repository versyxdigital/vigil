//! The outlines and native-DPI bitmaps of the compact window's sparklines:
//! 1 m, 5 m, or 15 m of readings as a smooth monotone line, newest at the
//! right edge, with the soft fade under it and an optional secondary series,
//! plus hover cursor lookup and visible-span summary statistics.
//!
//! The same picture as web/src/components/compact/SparkLine.vue draws
//! with d3: a monotone curve through the points (one that never
//! overshoots a reading), in a box whose top follows the tallest reading
//! unless the series has a fixed one. Long multi-minute series are decimated
//! with min/max buckets bounded by pixel width so software rendering stays
//! lightweight while preserving spikes, whereas hover inspection always reads
//! the full undecimated series. Rasterising the secondary line, soft tint,
//! and primary line into one physical-pixel RGBA image avoids SVG path
//! reparsing on every tick and guarantees exact partial dirty-rect clipping
//! under Slint's ``ReusedBuffer`` software renderer when the hover crosshair
//! moves across a sparkline.

#[cfg(test)]
use std::fmt::Write;

/// Default sparkline window: one minute at the usual 1 s tick rate.
const HISTORY: usize = 60;
/// Room left above the tallest and below the lowest reading, so the line's
/// own thickness isn't cut off.
const PAD: f32 = 2.3;
/// Bounds on decimated curve vertices so 5 m / 15 m spans keep SVG paths tiny
/// while 1 m (<= 60 points) stays completely undecimated.
const MIN_DECIMATE_VERTICES: usize = HISTORY;
const MAX_DECIMATE_VERTICES: usize = 160;

/// Where the top of a sparkline's scale is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scale {
    /// A fixed top, for readings that have one (a percent).
    Top(f64),
    /// The tallest reading and a little more, but never below this, so an
    /// idle line stays flat instead of being magnified noise.
    AtLeast(f64),
}

impl Scale {
    /// The top of the scale for these readings. ``together`` are the
    /// series drawn in the same box, which share a scale.
    pub fn top(self, together: &[&[f64]]) -> f64 {
        match self {
            Scale::Top(top) => top,
            Scale::AtLeast(floor) => {
                let tallest = together
                    .iter()
                    .flat_map(|series| series.iter())
                    .filter(|v| v.is_finite() && **v > 0.0)
                    .fold(0.0_f64, |tallest, v| tallest.max(*v));
                (tallest * 1.15).max(floor)
            }
        }
    }
}

/// Result of hovering a sparkline at a normalised horizontal cursor ratio
/// (``0.0..=1.0``), computed over the full undecimated visible window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SparkInspection {
    /// Logical x coordinate of the snapped sample inside the sparkline box.
    pub x: f32,
    /// Logical y coordinate of the snapped sample inside the sparkline box.
    pub y: f32,
    /// Index into the visible tail slice (``values[len - min(len, slots)..]``).
    pub sample_index: usize,
    /// Value at ``sample_index``.
    pub value: f64,
    /// Mean of all valid samples in the visible window.
    pub avg: f64,
    /// Peak of all valid samples in the visible window.
    pub peak: f64,
    /// Milliseconds elapsed between ``sample_index`` and the newest sample.
    pub age_ms: u64,
}

/// Slices ``values`` to the trailing ``slots`` entries and pairs each retained
/// point with its index inside that visible tail. In ``sparse`` mode (used for
/// temperature sensors), non-finite or non-positive entries are omitted so
/// missing sensors never plot bogus drops to zero; in dense mode, non-finite
/// and negative values clamp to ``0.0``.
fn collect_indexed(values: &[f64], slots: usize, sparse: bool) -> (usize, Vec<(usize, f64)>) {
    let slots = slots.max(2);
    let visible = &values[values.len().saturating_sub(slots)..];
    let count = visible.len();
    let mut out = Vec::with_capacity(count);
    for (idx, &v) in visible.iter().enumerate() {
        if sparse {
            if v.is_finite() && v > 0.0 {
                out.push((idx, v));
            }
        } else {
            out.push((idx, if v.is_finite() { v.max(0.0) } else { 0.0 }));
        }
    }
    (count, out)
}

/// Reduces a long series to at most ``max_vertices`` points using per-bucket
/// min/max pairs in strict chronological index order so peaks and troughs stay
/// sharp while SVG path complexity stays bounded by display width.
fn decimate_indexed(indexed: &[(usize, f64)], max_vertices: usize) -> Vec<(usize, f64)> {
    if max_vertices < 4 || indexed.len() <= max_vertices {
        return indexed.to_vec();
    }
    let buckets = ((max_vertices - 2) / 2).max(1);
    let inner = indexed.len() - 2;
    let step = inner as f64 / buckets as f64;
    let mut out = Vec::with_capacity(max_vertices);
    out.push(indexed[0]);

    for b in 0..buckets {
        let start = 1 + (b as f64 * step).floor() as usize;
        let end = if b + 1 == buckets {
            indexed.len() - 1
        } else {
            (1 + ((b + 1) as f64 * step).floor() as usize).min(indexed.len() - 1)
        };
        if start >= end {
            continue;
        }
        let mut min_i = start;
        let mut max_i = start;
        for i in (start + 1)..end {
            if indexed[i].1 < indexed[min_i].1 {
                min_i = i;
            }
            if indexed[i].1 > indexed[max_i].1 {
                max_i = i;
            }
        }
        if min_i == max_i {
            out.push(indexed[min_i]);
        } else if min_i < max_i {
            out.push(indexed[min_i]);
            out.push(indexed[max_i]);
        } else {
            out.push(indexed[max_i]);
            out.push(indexed[min_i]);
        }
    }

    out.push(indexed[indexed.len() - 1]);
    out
}

fn max_vertices_for_width(logical_width: f32) -> usize {
    if !logical_width.is_finite() || logical_width <= 0.0 {
        return MIN_DECIMATE_VERTICES;
    }
    (logical_width.ceil() as usize).clamp(MIN_DECIMATE_VERTICES, MAX_DECIMATE_VERTICES)
}

fn value_to_y(value: f64, top: f64, height: f32, pad: f32) -> f32 {
    let pad = pad.clamp(0.0, height * 0.5);
    let share = if top > 0.0 && value.is_finite() {
        (value.clamp(0.0, top) / top) as f32
    } else {
        0.0
    };
    height - pad - share * (height - 2.0 * pad)
}

fn index_to_x(index: usize, count: usize, slots: usize, width: f32) -> f32 {
    let step = width / (slots.max(2) - 1) as f32;
    width - (count - 1 - index) as f32 * step
}

/// Maps ``indexed`` samples from a ``count``-length visible tail inside a
/// ``slots``-wide window into box coordinates ``(x, y)``.
fn place_indexed(
    indexed: &[(usize, f64)],
    count: usize,
    slots: usize,
    top: f64,
    width: f32,
    height: f32,
    pad: f32,
) -> Vec<(f32, f32)> {
    indexed
        .iter()
        .map(|&(index, value)| {
            (
                index_to_x(index, count, slots, width),
                value_to_y(value, top, height, pad),
            )
        })
        .collect()
}

/// Where each reading goes in a box ``width`` by ``height``: one step
/// apart from the right edge leftwards, and up from the bottom by its
/// share of ``top``, keeping ``pad`` clear above and below.
#[cfg(test)]
fn points(values: &[f64], top: f64, width: f32, height: f32, pad: f32) -> Vec<(f32, f32)> {
    let (count, indexed) = collect_indexed(values, HISTORY, false);
    place_indexed(&indexed, count, HISTORY, top, width, height, pad)
}

/// One stretch of the curve between two neighbouring readings: where it
/// starts and ends, and its slope at each end.
#[derive(Clone, Copy, Debug)]
struct Segment {
    from: (f32, f32),
    to: (f32, f32),
    slopes: (f32, f32),
}

impl Segment {
    /// The heights of the two handles that give the stretch its slopes,
    /// a third of the way in from each end.
    fn handles(&self) -> (f32, f32) {
        let dx = (self.to.0 - self.from.0) / 3.0;
        (
            self.from.1 + dx * self.slopes.0,
            self.to.1 - dx * self.slopes.1,
        )
    }

    /// The curve's height at ``x``, somewhere along the stretch. The
    /// handles sit at even thirds, so going along it is going along x.
    fn height_at(&self, x: f32) -> f32 {
        let span = self.to.0 - self.from.0;
        let t = if span > 0.0 {
            ((x - self.from.0) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (h0, h1) = self.handles();
        let u = 1.0 - t;
        u * u * u * self.from.1
            + 3.0 * u * u * t * h0
            + 3.0 * u * t * t * h1
            + t * t * t * self.to.1
    }
}

/// A smooth curve through ``points`` that keeps to their ups and downs:
/// between two readings it never goes above the higher or below the
/// lower. This is d3-shape's ``curveMonotoneX`` (after Steffen, 1990),
/// step for step, so the line is the web dashboard's. Fewer than two
/// points make no curve.
fn monotone(points: &[(f32, f32)]) -> Vec<Segment> {
    let (Some(&first), Some(&second)) = (points.first(), points.get(1)) else {
        return Vec::new();
    };
    if points.len() == 2 {
        let slope = (second.1 - first.1) / (second.0 - first.0);
        let slope = if slope.is_finite() { slope } else { 0.0 };
        return vec![Segment {
            from: first,
            to: second,
            slopes: (slope, slope),
        }];
    }
    // The slope at the middle of three points.
    let slope3 = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| {
        let (h0, h1) = (b.0 - a.0, c.0 - b.0);
        let (s0, s1) = ((b.1 - a.1) / h0, (c.1 - b.1) / h1);
        let p = (s0 * h1 + s1 * h0) / (h0 + h1);
        let sign = |s: f32| if s < 0.0 { -1.0 } else { 1.0 };
        let t = (sign(s0) + sign(s1)) * s0.abs().min(s1.abs()).min(0.5 * p.abs());
        if t.is_finite() { t } else { 0.0 }
    };
    // The slope at one end of a stretch, given the slope at its other.
    let slope2 = |a: (f32, f32), b: (f32, f32), t: f32| {
        let h = b.0 - a.0;
        if h != 0.0 {
            (3.0 * (b.1 - a.1) / h - t) / 2.0
        } else {
            t
        }
    };
    let mut segments = Vec::with_capacity(points.len() - 1);
    let (mut from, mut to, mut slope) = (first, second, 0.0);
    for (index, &next) in points.iter().enumerate().skip(2) {
        let ahead = slope3(from, to, next);
        if index == 2 {
            slope = slope2(from, to, ahead);
        }
        segments.push(Segment {
            from,
            to,
            slopes: (slope, ahead),
        });
        (from, to, slope) = (to, next, ahead);
    }
    segments.push(Segment {
        from,
        to,
        slopes: (slope, slope2(from, to, slope)),
    });
    segments
}

/// The line through the readings as an SVG path in a box ``width`` by
/// ``height``, or nothing while there are fewer than two of them.
#[cfg(test)]
pub fn line(values: &[f64], top: f64, width: f32, height: f32) -> String {
    line_in(values, HISTORY, false, top, width, height)
}

/// Generalised ``line`` supporting configurable ``slots`` (60 / 300 / 900) and
/// ``sparse`` temperature series, with automatic min/max decimation for wide
/// sample spans.
#[cfg(test)]
pub fn line_in(
    values: &[f64],
    slots: usize,
    sparse: bool,
    top: f64,
    width: f32,
    height: f32,
) -> String {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return String::new();
    }
    let slots = slots.max(2);
    let (count, indexed) = collect_indexed(values, slots, sparse);
    let reduced = decimate_indexed(&indexed, max_vertices_for_width(width));
    let segments = monotone(&place_indexed(
        &reduced, count, slots, top, width, height, PAD,
    ));
    let mut path = String::new();
    if let Some(first) = segments.first() {
        let _ = write!(path, "M{:.2} {:.2}", first.from.0, first.from.1);
    }
    for segment in &segments {
        let (h0, h1) = segment.handles();
        let dx = (segment.to.0 - segment.from.0) / 3.0;
        let _ = write!(
            path,
            "C{:.2} {h0:.2} {:.2} {h1:.2} {:.2} {:.2}",
            segment.from.0 + dx,
            segment.to.0 - dx,
            segment.to.0,
            segment.to.1
        );
    }
    path
}

/// How strong the tint under a line is at the line's highest point before
/// the layout's fill opacity. It fades evenly from there to nothing at the
/// bottom of the box.
const TINT: f32 = 0.28;
/// Effective fill opacity matching the web dashboard's translucent sparkline
/// gradient fill (``0.28 * 0.45``).
const TINT_OPACITY: f32 = 0.45;
/// Stroke widths in logical pixels matching the web dashboard's sparklines.
const PRIMARY_STROKE: f32 = 1.5;
const SECONDARY_STROKE: f32 = 1.0;
/// Hard ceiling on rasterised sparkline pixels so pathological sizes can never
/// trigger an OOM abort in release builds.
const MAX_RENDER_PIXELS: usize = 2_000_000;

/// Inputs for ``render``: primary series, optional secondary series (e.g.
/// Network TX behind RX), visible ``slots``, sparse-sensor mode, shared scale
/// ``top``, physical bitmap size, display ``scale``, and series colours.
pub struct RenderSpec<'a> {
    pub primary: &'a [f64],
    pub secondary: Option<&'a [f64]>,
    pub slots: usize,
    pub sparse: bool,
    pub top: f64,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub primary_rgb: [u8; 3],
    pub secondary_rgb: [u8; 3],
}

fn build_segments(
    values: &[f64],
    slots: usize,
    sparse: bool,
    top: f64,
    width: f32,
    height: f32,
    scale: f32,
) -> Vec<Segment> {
    let slots = slots.max(2);
    let (count, indexed) = collect_indexed(values, slots, sparse);
    let reduced = decimate_indexed(&indexed, max_vertices_for_width(width / scale));
    monotone(&place_indexed(
        &reduced,
        count,
        slots,
        top,
        width,
        height,
        PAD * scale,
    ))
}

fn point_segment_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let dx = bx - ax;
    let dy = by - ay;
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq > f32::EPSILON {
        (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cx = ax + t * dx;
    let cy = ay + t * dy;
    ((px - cx) * (px - cx) + (py - cy) * (py - cy)).sqrt()
}

fn rasterise_stroke(
    segments: &[Segment],
    width: u32,
    height: u32,
    stroke_width: f32,
    coverage: &mut [f32],
) {
    coverage.fill(0.0);
    if segments.is_empty() || stroke_width <= 0.0 {
        return;
    }
    let half_w = stroke_width * 0.5;
    let radius = half_w + 0.5;
    let max_x = width.saturating_sub(1) as i32;
    let max_y = height.saturating_sub(1) as i32;
    let w_usize = width as usize;

    for seg in segments {
        let span_x = (seg.to.0 - seg.from.0).abs();
        let span_y = (seg.to.1 - seg.from.1).abs();
        let approx_len = span_x.hypot(span_y);
        let steps = (approx_len * 1.5).ceil().clamp(1.0, 32.0) as usize;
        let mut prev = seg.from;
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            let x = seg.from.0 + (seg.to.0 - seg.from.0) * t;
            let y = if step == steps {
                seg.to.1
            } else {
                seg.height_at(x)
            };
            let next = (x, y);
            let x0 = ((prev.0.min(next.0) - radius).floor() as i32).clamp(0, max_x);
            let x1 = ((prev.0.max(next.0) + radius).ceil() as i32).clamp(0, max_x);
            let y0 = ((prev.1.min(next.1) - radius).floor() as i32).clamp(0, max_y);
            let y1 = ((prev.1.max(next.1) + radius).ceil() as i32).clamp(0, max_y);
            for row in y0..=y1 {
                let py = row as f32 + 0.5;
                let row_off = row as usize * w_usize;
                for col in x0..=x1 {
                    let px = col as f32 + 0.5;
                    let dist = point_segment_dist(px, py, prev.0, prev.1, next.0, next.1);
                    let cov = (radius - dist).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        let cell = &mut coverage[row_off + col as usize];
                        if cov > *cell {
                            *cell = cov;
                        }
                    }
                }
            }
            prev = next;
        }
    }
}

fn composite_over(dst: &mut [f32; 4], rgb: [u8; 3], alpha: f32) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let inv = 1.0 - a;
    dst[0] = (rgb[0] as f32 / 255.0) * a + dst[0] * inv;
    dst[1] = (rgb[1] as f32 / 255.0) * a + dst[1] * inv;
    dst[2] = (rgb[2] as f32 / 255.0) * a + dst[2] * inv;
    dst[3] = a + dst[3] * inv;
}

/// Renders a complete native-DPI sparkline bitmap (optional secondary series
/// stroke, primary vertical fade tint, and primary antialiased monotone line)
/// as straight RGBA8 bytes. Returns an empty ``Vec`` while neither series has
/// at least two readings or dimensions are zero.
pub fn render(spec: &RenderSpec<'_>) -> Vec<u8> {
    if spec.width == 0 || spec.height == 0 {
        return Vec::new();
    }
    let (w, h) = (spec.width as f32, spec.height as f32);
    let scale = if spec.scale.is_finite() && spec.scale > 0.0 {
        spec.scale
    } else {
        1.0
    };
    let primary_segs = build_segments(spec.primary, spec.slots, spec.sparse, spec.top, w, h, scale);
    let secondary_segs = spec
        .secondary
        .map(|vals| build_segments(vals, spec.slots, false, spec.top, w, h, scale))
        .unwrap_or_default();
    if primary_segs.is_empty() && secondary_segs.is_empty() {
        return Vec::new();
    }
    let Some(pixel_count) = (spec.width as usize)
        .checked_mul(spec.height as usize)
        .filter(|&px| px <= MAX_RENDER_PIXELS)
    else {
        return Vec::new();
    };
    let Some(bytes) = pixel_count.checked_mul(4) else {
        return Vec::new();
    };
    let mut canvas = vec![[0.0_f32; 4]; pixel_count];
    let mut coverage = vec![0.0_f32; pixel_count];

    // 1. Secondary series stroke (drawn first so primary tint and curve lie over it).
    if !secondary_segs.is_empty() {
        rasterise_stroke(
            &secondary_segs,
            spec.width,
            spec.height,
            SECONDARY_STROKE * scale,
            &mut coverage,
        );
        for (dst, &cov) in canvas.iter_mut().zip(coverage.iter()) {
            if cov > 0.0 {
                composite_over(dst, spec.secondary_rgb, cov);
            }
        }
    }

    // 2. Primary area fade tint.
    if let (Some(first), Some(last)) = (primary_segs.first(), primary_segs.last()) {
        let (left, right) = (first.from.0, last.to.0);
        let peak = primary_segs
            .iter()
            .fold(h, |peak, s| peak.min(s.from.1).min(s.to.1));
        let fall = (h - peak).max(f32::EPSILON);
        let max_tint = TINT * TINT_OPACITY;
        let mut segment = 0;
        for column in 0..spec.width {
            let x = column as f32 + 0.5;
            if x < left || x > right {
                continue;
            }
            while segment + 1 < primary_segs.len() && x > primary_segs[segment].to.0 {
                segment += 1;
            }
            let line = primary_segs[segment].height_at(x);
            for row in line.floor().max(0.0) as u32..spec.height {
                let covered = (row as f32 + 1.0 - line).clamp(0.0, 1.0);
                let depth = ((row as f32 + 0.5 - peak) / fall).clamp(0.0, 1.0);
                let opacity = covered * max_tint * (1.0 - depth);
                if opacity > 0.0 {
                    let idx = row as usize * spec.width as usize + column as usize;
                    composite_over(&mut canvas[idx], spec.primary_rgb, opacity);
                }
            }
        }

        // 3. Primary antialiased monotone stroke.
        rasterise_stroke(
            &primary_segs,
            spec.width,
            spec.height,
            PRIMARY_STROKE * scale,
            &mut coverage,
        );
        for (dst, &cov) in canvas.iter_mut().zip(coverage.iter()) {
            if cov > 0.0 {
                composite_over(dst, spec.primary_rgb, cov);
            }
        }
    }

    // Convert premultiplied linear canvas to straight RGBA8 for Slint ``Image``.
    let mut picture = vec![0_u8; bytes];
    for (idx, px) in canvas.iter().enumerate() {
        let a = px[3].clamp(0.0, 1.0);
        if a > 0.0 {
            let at = idx * 4;
            picture[at] = ((px[0] / a).clamp(0.0, 1.0) * 255.0).round() as u8;
            picture[at + 1] = ((px[1] / a).clamp(0.0, 1.0) * 255.0).round() as u8;
            picture[at + 2] = ((px[2] / a).clamp(0.0, 1.0) * 255.0).round() as u8;
            picture[at + 3] = (a * 255.0).round() as u8;
        }
    }
    picture
}

/// The tint under the line, as a picture ``width`` by ``height`` real
/// pixels at ``scale`` real pixels per logical pixel: row after row from
/// the top, four bytes a pixel (red, green, blue and opacity, the colour
/// not yet multiplied by the opacity). Empty while there are fewer than
/// two readings or no room to draw in.
#[cfg(test)]
pub fn tint(
    values: &[f64],
    top: f64,
    width: u32,
    height: u32,
    scale: f32,
    rgb: [u8; 3],
) -> Vec<u8> {
    tint_in(values, HISTORY, false, top, width, height, scale, rgb)
}

/// Generalised ``tint`` supporting configurable ``slots`` (60 / 300 / 900) and
/// ``sparse`` temperature series, decimating against logical width so stroke
/// and fill stay aligned at every DPI.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn tint_in(
    values: &[f64],
    slots: usize,
    sparse: bool,
    top: f64,
    width: u32,
    height: u32,
    scale: f32,
    rgb: [u8; 3],
) -> Vec<u8> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let (w, h) = (width as f32, height as f32);
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let slots = slots.max(2);
    let (count, indexed) = collect_indexed(values, slots, sparse);
    let reduced = decimate_indexed(&indexed, max_vertices_for_width(w / scale));
    let segments = monotone(&place_indexed(
        &reduced,
        count,
        slots,
        top,
        w,
        h,
        PAD * scale,
    ));
    let (Some(first), Some(last)) = (segments.first(), segments.last()) else {
        return Vec::new();
    };
    let (left, right) = (first.from.0, last.to.0);
    // The fade runs from the line's highest point down to the bottom.
    let peak = segments
        .iter()
        .fold(h, |peak, s| peak.min(s.from.1).min(s.to.1));
    let fall = (h - peak).max(f32::EPSILON);

    let Some(bytes) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return Vec::new();
    };
    let mut picture = vec![0_u8; bytes];
    let mut segment = 0;
    for column in 0..width {
        let x = column as f32 + 0.5;
        if x < left || x > right {
            continue;
        }
        while segment + 1 < segments.len() && x > segments[segment].to.0 {
            segment += 1;
        }
        let line = segments[segment].height_at(x);
        for row in line.floor().max(0.0) as u32..height {
            // How much of this pixel lies under the line.
            let covered = (row as f32 + 1.0 - line).clamp(0.0, 1.0);
            let depth = ((row as f32 + 0.5 - peak) / fall).clamp(0.0, 1.0);
            let opacity = covered * TINT * (1.0 - depth);
            let at = (row as usize * width as usize + column as usize) * 4;
            picture[at..at + 3].copy_from_slice(&rgb);
            picture[at + 3] = (opacity * 255.0).round() as u8;
        }
    }
    picture
}

/// Inspects ``values`` at normalised horizontal cursor position ``ratio``
/// (``0.0..=1.0``), returning the snapped curve coordinates, cursor value,
/// sample age (tail-aligned against ``ts_ms``), and visible-window ``avg`` and
/// ``peak`` computed over the full undecimated series.
#[allow(clippy::too_many_arguments)]
pub fn inspect(
    values: &[f64],
    ts_ms: &[u64],
    slots: usize,
    sparse: bool,
    top: f64,
    width: f32,
    height: f32,
    ratio: f32,
) -> Option<SparkInspection> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let slots = slots.max(2);
    let (count, indexed) = collect_indexed(values, slots, sparse);
    if indexed.len() < 2 {
        return None;
    }

    let ratio = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let target_x = ratio * width;

    // Single pass for visible-window avg, peak, and nearest valid sample to ``target_x``.
    let mut sum = 0.0_f64;
    let mut peak = f64::NEG_INFINITY;
    let mut best = indexed[0];
    let mut best_x = index_to_x(best.0, count, slots, width);
    let mut best_dist = (best_x - target_x).abs();

    for &(idx, val) in &indexed {
        sum += val;
        if val > peak {
            peak = val;
        }
        let sx = index_to_x(idx, count, slots, width);
        let dist = (sx - target_x).abs();
        if dist < best_dist || (dist == best_dist && idx > best.0) {
            best = (idx, val);
            best_x = sx;
            best_dist = dist;
        }
    }

    let avg = sum / indexed.len() as f64;
    let y = value_to_y(best.1, top, height, PAD);

    // Tail-align ``ts_ms`` so hot-plugged disks or secondary GPUs with shorter
    // history still compute truthful ages from the newest sample.
    let age_ms = if let (Some(&newest_ts), Some(ts_offset)) =
        (ts_ms.last(), ts_ms.len().checked_sub(count))
    {
        ts_ms
            .get(ts_offset + best.0)
            .map_or(0, |&t| newest_ts.saturating_sub(t))
    } else {
        (count - 1 - best.0) as u64 * 1_000
    };

    Some(SparkInspection {
        x: best_x,
        y,
        sample_index: best.0,
        value: best.1,
        avg,
        peak,
        age_ms,
    })
}

/// Reads the value and logical ``y`` coordinate at ``sample_index`` inside the
/// trailing ``slots`` slice of a companion series (such as Network TX paired
/// with RX on the same sparkline).
pub fn sample_at(
    values: &[f64],
    slots: usize,
    sparse: bool,
    top: f64,
    height: f32,
    sample_index: usize,
) -> Option<(f64, f32)> {
    if !height.is_finite() || height <= 0.0 {
        return None;
    }
    let slots = slots.max(2);
    let visible = &values[values.len().saturating_sub(slots)..];
    let &raw = visible.get(sample_index)?;
    let value = if sparse {
        if !raw.is_finite() || raw <= 0.0 {
            return None;
        }
        raw
    } else if raw.is_finite() {
        raw.max(0.0)
    } else {
        0.0
    };
    Some((value, value_to_y(value, top, height, PAD)))
}

/// Formats a sparkline hover sample age concisely (``"now"``, ``"-14s"``,
/// ``"-2m 15s"``, ``"-5m"``).
pub fn format_age(age_ms: u64) -> String {
    let secs = age_ms / 1_000;
    if secs == 0 {
        "now".into()
    } else if secs < 60 {
        format!("-{secs}s")
    } else {
        let mins = secs / 60;
        let rem = secs % 60;
        if rem == 0 {
            format!("-{mins}m")
        } else {
            format!("-{mins}m {rem}s")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        HISTORY, PAD, RenderSpec, Scale, decimate_indexed, format_age, inspect, line, line_in,
        points, render, sample_at, tint, tint_in,
    };

    #[test]
    fn a_fixed_scale_ignores_the_readings() {
        assert_eq!(Scale::Top(100.0).top(&[&[250.0]]), 100.0);
    }

    #[test]
    fn a_following_scale_has_headroom_and_a_floor() {
        let scale = Scale::AtLeast(25.0);
        assert_eq!(scale.top(&[&[1.0, 2.0]]), 25.0);
        assert_eq!(scale.top(&[&[1.0, 2.0], &[40.0]]), 40.0 * 1.15);
        assert_eq!(scale.top(&[]), 25.0);
        assert_eq!(scale.top(&[&[f64::NAN, f64::INFINITY, 30.0]]), 30.0 * 1.15);
    }

    #[test]
    fn the_newest_reading_is_at_the_right_edge() {
        let placed = points(&[0.0, 50.0, 100.0], 100.0, 118.0, 26.0, PAD);
        assert_eq!(placed.len(), 3);
        assert_eq!(placed[2].0, 118.0);
        // One step apart, as if the minute were full.
        assert_eq!(placed[1].0, 118.0 - 118.0 / (HISTORY - 1) as f32);
        // Bottom, middle and top of the box, inside its padding.
        assert!((placed[0].1 - 23.7).abs() < 0.01);
        assert!((placed[1].1 - 13.0).abs() < 0.01);
        assert!((placed[2].1 - 2.3).abs() < 0.01);
    }

    #[test]
    fn readings_beyond_the_scale_stay_in_the_box() {
        let placed = points(&[-5.0, 500.0, f64::NAN], 100.0, 100.0, 26.0, PAD);
        assert!((placed[0].1 - 23.7).abs() < 0.01);
        assert!((placed[1].1 - 2.3).abs() < 0.01);
        assert!(placed[2].1.is_finite());
    }

    #[test]
    fn nothing_is_drawn_for_fewer_than_two_readings() {
        assert_eq!(line(&[], 100.0, 100.0, 26.0), "");
        assert_eq!(line(&[5.0], 100.0, 100.0, 26.0), "");
        assert!(tint(&[5.0], 100.0, 100, 26, 1.0, [255, 0, 0]).is_empty());
    }

    #[test]
    fn two_readings_are_a_straight_line() {
        // From the bottom left corner of the last step to its top right:
        // the handles lie on the line between them.
        let path = line(&[0.0, 100.0], 100.0, 59.0 * 3.0, 26.0);
        assert_eq!(path, "M174.00 23.70C175.00 16.57 176.00 9.43 177.00 2.30");
    }

    #[test]
    fn a_flat_run_stays_flat() {
        // A monotone curve may not dip or bulge between equal readings.
        let path = line(&[10.0; 5], 100.0, 118.0, 26.0);
        let ys: Vec<&str> = path
            .split(['M', 'C', 'L', ' '])
            .filter(|s| !s.is_empty())
            .skip(1)
            .step_by(2)
            .collect();
        assert!(ys.len() > 5);
        assert!(ys.iter().all(|y| *y == ys[0]), "{path}");
    }

    #[test]
    fn the_tint_lies_under_the_line_and_fades_downwards() {
        // A level line a quarter of the way down a 60 by 40 box.
        let (width, height) = (60, 40);
        let picture = tint(&[75.0; 60], 100.0, width, height, 1.0, [10, 20, 30]);
        let opacity = |x: usize, y: usize| picture[(y * width as usize + x) * 4 + 3];
        // Nothing above the line.
        assert_eq!(opacity(30, 2), 0);
        // Strongest just under it, weaker further down, gone at the bottom.
        assert!(opacity(30, 13) > opacity(30, 25));
        assert!(opacity(30, 25) > opacity(30, 38));
        assert!(opacity(30, 13) <= 72);
        assert!(opacity(30, 39) <= 1);
        // In the series' colour.
        let at = (13 * width as usize + 30) * 4;
        assert_eq!(&picture[at..at + 3], &[10, 20, 30]);
    }

    #[test]
    fn the_tint_starts_where_the_readings_do() {
        // Half a minute of readings fill the right half of the box.
        let picture = tint(&[50.0; 30], 100.0, 59, 20, 1.0, [0, 0, 0]);
        let opacity = |x: usize, y: usize| picture[(y * 59 + x) * 4 + 3];
        assert_eq!(opacity(10, 15), 0);
        assert!(opacity(45, 12) > 0);
    }

    #[test]
    fn tint_scales_padding_to_match_line_on_dense_displays() {
        // At 200% DPI a 26 logical px box is 52 real px high, and the 100% line
        // sits at PAD * 2.0 = 4.6 real px from the top rather than 2.3.
        let (width, height) = (120, 52);
        let picture = tint(&[100.0; 60], 100.0, width, height, 2.0, [167, 139, 250]);
        let opacity = |x: usize, y: usize| picture[(y * width as usize + x) * 4 + 3];
        assert_eq!(opacity(60, 3), 0);
        assert!(opacity(60, 5) > 0);
    }

    #[test]
    fn decimation_preserves_endpoints_spikes_and_monotonic_indices() {
        let mut raw: Vec<(usize, f64)> = (0..900).map(|i| (i, 20.0)).collect();
        raw[317].1 = 98.5;
        raw[612].1 = 2.0;

        let reduced = decimate_indexed(&raw, 100);
        assert!(reduced.len() <= 100);
        assert_eq!(reduced.first(), Some(&(0, 20.0)));
        assert_eq!(reduced.last(), Some(&(899, 20.0)));
        assert!(reduced.iter().any(|&(i, v)| i == 317 && v == 98.5));
        assert!(reduced.iter().any(|&(i, v)| i == 612 && v == 2.0));
        assert!(reduced.windows(2).all(|w| w[0].0 < w[1].0));

        // 900-point line_in and tint_in stay bounded and render cleanly across DPIs.
        let values: Vec<f64> = raw.iter().map(|&(_, v)| v).collect();
        let path = line_in(&values, 900, false, 100.0, 100.0, 26.0);
        assert!(path.starts_with("M0.00"));
        assert!(path.matches('C').count() <= 100);
        let pic = tint_in(&values, 900, false, 100.0, 200, 52, 2.0, [167, 139, 250]);
        assert_eq!(pic.len(), 200 * 52 * 4);
    }

    #[test]
    fn sparse_temperature_series_omits_missing_samples_without_zero_drops() {
        let temps = [f64::NAN, 50.0, f64::NAN, 50.0, 50.0];
        let path = line_in(&temps, 60, true, 100.0, 118.0, 26.0);
        assert!(!path.is_empty());
        // Every y coordinate stays flat at 50% (y = 13.00), never dropping to 23.70.
        let ys: Vec<&str> = path
            .split(['M', 'C', ' '])
            .filter(|s| !s.is_empty())
            .skip(1)
            .step_by(2)
            .collect();
        assert!(ys.iter().all(|&y| y == "13.00"), "{path}");

        // Fewer than two finite temperature readings render nothing.
        assert_eq!(
            line_in(&[f64::NAN, 50.0, f64::NAN], 60, true, 100.0, 100.0, 26.0),
            ""
        );
    }

    #[test]
    fn inspect_finds_nearest_sample_computes_avg_peak_and_tail_aligns_timestamps() {
        let values = [10.0, 40.0, 80.0, 30.0];
        // Pretend global timestamps have 10 ticks while this hot-plugged series has 4.
        let ts_ms: Vec<u64> = (1..=10).map(|s| s * 1_000).collect();

        // Hover at right edge snaps to newest sample (30.0, age 0 ms).
        let right = inspect(&values, &ts_ms, 60, false, 100.0, 118.0, 26.0, 1.0).unwrap();
        assert_eq!(right.sample_index, 3);
        assert_eq!(right.value, 30.0);
        assert_eq!(right.avg, 40.0);
        assert_eq!(right.peak, 80.0);
        assert_eq!(right.age_ms, 0);
        assert!((right.x - 118.0).abs() < 0.01);

        // Hover on the empty left half clamps to oldest sample in the series (10.0, 3s ago).
        let left = inspect(&values, &ts_ms, 60, false, 100.0, 118.0, 26.0, 0.0).unwrap();
        assert_eq!(left.sample_index, 0);
        assert_eq!(left.value, 10.0);
        assert_eq!(left.age_ms, 3_000);

        // Companion series lookup shares the exact same sample_index.
        let tx = [5.0, 15.0, 25.0, 35.0];
        let (tx_val, tx_y) = sample_at(&tx, 60, false, 100.0, 26.0, left.sample_index).unwrap();
        assert_eq!(tx_val, 5.0);
        assert!(tx_y.is_finite());

        // Sparse temperature series ignores NaNs in avg/peak and skips them on hover.
        let sparse = [f64::NAN, 45.0, f64::NAN, 55.0];
        let s = inspect(&sparse, &ts_ms, 60, true, 100.0, 118.0, 26.0, 0.0).unwrap();
        assert_eq!(s.sample_index, 1);
        assert_eq!(s.value, 45.0);
        assert_eq!(s.avg, 50.0);
        assert_eq!(s.peak, 55.0);
        assert_eq!(s.age_ms, 2_000);
        assert!(sample_at(&sparse, 60, true, 100.0, 26.0, 0).is_none());

        // Fewer than 2 valid samples yields None.
        assert!(inspect(&[10.0], &ts_ms, 60, false, 100.0, 118.0, 26.0, 0.5).is_none());

        // 900-sample buffer sliced to a 60-sample 1m span aligns timestamps to the tail,
        // clamps negative dense inputs to 0, and falls back cleanly when ts_ms is empty.
        let long_vals: Vec<f64> = (0..900).map(|i| i as f64).collect();
        let long_ts: Vec<u64> = (0..900).map(|i| i as u64 * 1_000).collect();
        let slice_left =
            inspect(&long_vals, &long_ts, 60, false, 1000.0, 118.0, 26.0, 0.0).unwrap();
        assert_eq!(slice_left.sample_index, 0);
        assert_eq!(slice_left.value, 840.0);
        assert_eq!(slice_left.age_ms, 59_000);
        let no_ts = inspect(&[-10.0, 20.0], &[], 60, false, 100.0, 118.0, 26.0, 0.0).unwrap();
        assert_eq!(no_ts.value, 0.0);
        assert_eq!(no_ts.avg, 10.0);
        assert_eq!(no_ts.age_ms, 1_000);

        // Sparse temperature rejects 0.0 and negative readings as missing.
        assert!(inspect(&[0.0, -5.0, 52.0], &[], 60, true, 100.0, 118.0, 26.0, 0.5).is_none());
        assert!(sample_at(&[0.0, 52.0], 60, true, 100.0, 26.0, 0).is_none());
    }

    #[test]
    fn format_age_formats_relative_offsets_concisely() {
        assert_eq!(format_age(0), "now");
        assert_eq!(format_age(999), "now");
        assert_eq!(format_age(1_000), "-1s");
        assert_eq!(format_age(42_500), "-42s");
        assert_eq!(format_age(60_000), "-1m");
        assert_eq!(format_age(135_000), "-2m 15s");
        assert_eq!(format_age(900_000), "-15m");
    }

    #[test]
    fn render_composites_secondary_tint_and_primary_stroke_cleanly() {
        let primary = [75.0; 60];
        let secondary = [25.0; 60];
        let pic = render(&RenderSpec {
            primary: &primary,
            secondary: Some(&secondary),
            slots: 60,
            sparse: false,
            top: 100.0,
            width: 120,
            height: 40,
            scale: 1.0,
            primary_rgb: [167, 139, 250],
            secondary_rgb: [196, 181, 253],
        });
        assert_eq!(pic.len(), 120 * 40 * 4);
        let px = |x: usize, y: usize| {
            let at = (y * 120 + x) * 4;
            [pic[at], pic[at + 1], pic[at + 2], pic[at + 3]]
        };
        // Above both lines is transparent.
        assert_eq!(px(60, 2)[3], 0);
        // Primary line near 75% (y ~ 11) is opaque in primary colour.
        assert!(px(60, 11)[3] > 200);
        assert_eq!(&px(60, 11)[..3], &[167, 139, 250]);
        // Fade tint beneath primary line is soft and translucent.
        assert!(px(60, 20)[3] > 0 && px(60, 20)[3] < 40);
        // Secondary line near 25% (y ~ 28.85) splits its 1 px antialiased mass across rows 28..=29.
        assert!(u16::from(px(60, 28)[3]) + u16::from(px(60, 29)[3]) > 220);

        // Fewer than two samples or oversized dimensions return empty cleanly.
        assert!(
            render(&RenderSpec {
                primary: &[50.0],
                secondary: None,
                slots: 60,
                sparse: false,
                top: 100.0,
                width: 120,
                height: 40,
                scale: 1.0,
                primary_rgb: [167, 139, 250],
                secondary_rgb: [196, 181, 253],
            })
            .is_empty()
        );
        assert!(
            render(&RenderSpec {
                primary: &primary,
                secondary: None,
                slots: 60,
                sparse: false,
                top: 100.0,
                width: 4_000,
                height: 1_000,
                scale: 1.0,
                primary_rgb: [167, 139, 250],
                secondary_rgb: [196, 181, 253],
            })
            .is_empty()
        );
    }
}
