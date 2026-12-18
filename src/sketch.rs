//! Hand-drawn geometry: the path commands that draw a mark the way a pen would have.
//!
//! Everything here is in canvas coordinates and free of tiny-skia, `Screen` and the document types, so
//! the wander can be tested without a pixmap and the renderer keeps the only canvas-to-screen
//! conversion. A mark is generated from an element's stored geometry and a seed hashed from that
//! element's anchor, so the same element draws the same mark on every frame, at every zoom, on every
//! output, and after a restart. Nothing here is ever stored.

/// Rough.js's `roughness` default: the single knob the look is scaled by, kept at its reference value.
pub const SKETCH_ROUGHNESS: f32 = 1.0;

/// The wander of a trace away from the stored geometry, in canvas pixels: Rough.js's
/// `maxRandomnessOffset` at the reference roughness.
pub const SKETCH_OFFSET: f32 = 2.0 * SKETCH_ROUGHNESS;

/// The wander is floored at this fraction of the pen's own weight: a 2 px wander is invisible on a
/// 12 px pen, and the wander is what the eye reads as hand-drawn.
pub const SKETCH_WEIGHT: f32 = 0.5;

/// The cap on the wander, so a very heavy pen is rough rather than scribbled over.
pub const SKETCH_OFFSET_MAX: f32 = 6.0;

/// The cap on how far a straight edge bows away from the line between its ends, in canvas pixels. The bow
/// is the mark's middle opening out: a map's edges run hundreds of pixels, and at the wander of a short
/// line they bowed like a slack rope.
pub const SKETCH_BOW_MAX: f32 = 4.0;

/// The divisor for that bow: a longer edge bows further, up to the cap above. It is high enough that the
/// cap is what shapes the long edges a mind map is built from, and the divisor still shapes a short one.
pub const SKETCH_BOW_DIVISOR: f32 = 400.0;

/// How far the second trace moves relative to the first: half as much, which is what keeps the mark two
/// strokes through its middle. The traces are pinned to the geometry at both ends instead of forking
/// there, so the hand goes over an attachment once and only the middle opens. A forked end left a stub
/// of the edge hanging off the shape it touched.
pub const SKETCH_SECOND_PASS: f32 = 0.5;

/// How far a closed loop's centre may drift from the oval's, as a fraction of the wander.
const SKETCH_OVAL_DRIFT: f32 = 0.5;

/// The closed loop's radius wander: a harmonic, its amplitude, and the per-pass phase it is shifted by.
const SKETCH_OVAL_HARMONICS: [(f32, f32); 2] = [(3.0, 0.6), (5.0, 0.4)];

/// Where a trace's two control points sit along the chord, as fractions of it.
const SKETCH_CONTROL: [f32; 2] = [1.0 / 3.0, 2.0 / 3.0];

/// The divisor the short-mark rule shrinks the wander by: a mark shorter than ten wander-widths is
/// drawn more exactly, so it is not thickened into a blob.
const SKETCH_SHORT_DIVISOR: f32 = 10.0;

/// The seed bit that decides which side of a chord an edge bows to, so both traces bow the same way.
const BOW_SIDE_BIT: u64 = 0x80;

/// The samples a wandering closed loop is built from. Higher than Rough.js's nine because this
/// project joins samples through their midpoints rather than running a spline through them, and nine
/// midpoints let a large oval sag visibly towards a polygon.
pub const SKETCH_OVAL_STEPS: usize = 24;

/// How far any sketched ink can reach outside the geometry it was generated from: the wander and the bow
/// at their caps. A cubic never leaves the hull of its control points, so a control point pushed out by
/// both caps is the furthest a mark can go, and `canvas.rs` grows a element's *paint* box by exactly this
/// — never the box a selection frame or a marquee measures.
pub const SKETCH_SLACK: f32 = SKETCH_OFFSET_MAX + SKETCH_BOW_MAX;

/// The bound is the sum of the two caps by construction; a build that made it smaller would leave a
/// one-pixel trail behind the heaviest mark, which is exactly what the constant exists to prevent.
const _: () = assert!(SKETCH_SLACK >= SKETCH_OFFSET_MAX + SKETCH_BOW_MAX);

/// One path command. `render` walks these and emits them through the view; the module itself never
/// touches a `tiny_skia` type.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Move([f32; 2]),
    Line([f32; 2]),
    Quad([f32; 2], [f32; 2]),
    Cubic([f32; 2], [f32; 2], [f32; 2]),
}

/// The two traces of a straight edge between two points. Each trace is one cubic whose control points
/// carry the bow and the wander, so a trace is one command rather than a sampled chain.
///
/// Both traces start and end exactly on the edge's own ends: an edge meets a shape at its ends, and
/// the pen is over that attachment once. Only the control points wander, so the two traces part in the
/// middle — the hand going over the same edge twice — and meet again at both ends.
pub fn line(from: [f32; 2], to: [f32; 2], width: f32, seed: u64) -> Vec<Seg> {
    trace(from, to, width, seed, 0.0, 0.0)
}

/// The same two traces with the ends left loose, which is what a closed shape's sides want. An edge
/// between two shapes passes zeros: its ends are pinned to what it touches, so the pen goes over the
/// attachment once. A closed shape's side is not an attachment — its ends meet the neighbouring sides at
/// a corner, and the pen does not stop on a corner: the two ends come out a wander apart, so the sides
/// cross there instead of meeting at a point.
///
/// * `loose` is the share of the wander the ends themselves take; the control points always wander.
/// * `spread` displaces the two traces to opposite sides of the chord, so a side reads as two strokes
///   rather than one thick one. It is a share of the same wander, so a closed shape's ink stays inside
///   the slack the paint box reserves.
fn trace(from: [f32; 2], to: [f32; 2], width: f32, seed: u64, loose: f32, spread: f32) -> Vec<Seg> {
    let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
    let len = (dx * dx + dy * dy).sqrt();
    if len <= f32::EPSILON {
        return Vec::new();
    }
    let offset = wander(width, len);
    let bow = bow(offset, len);
    // Both traces bow to the same side: a hand that goes over a line twice bulges it the same way, and
    // the side is taken from the seed rather than from the stream so it does not depend on draw order.
    let side = if seed & BOW_SIDE_BIT == 0 { -1.0 } else { 1.0 };
    let (nx, ny) = (-dy / len * side, dx / len * side);
    let mut segs = Vec::with_capacity(4);
    for pass in 0..2u64 {
        // The second trace moves half as much, so the two are not one line drawn thick.
        let amount = if pass == 0 {
            offset
        } else {
            offset * SKETCH_SECOND_PASS
        };
        let mut rng = Rng::new(seed ^ PASS_SALT[pass as usize]);
        let shift = if pass == 0 { spread } else { -spread };
        let control = |frac: f32, rng: &mut Rng| {
            [
                from[0] + dx * frac + nx * (bow + shift) + rng.bipolar(amount),
                from[1] + dy * frac + ny * (bow + shift) + rng.bipolar(amount),
            ]
        };
        let first = control(SKETCH_CONTROL[0], &mut rng);
        let second = control(SKETCH_CONTROL[1], &mut rng);
        let end_amount = amount * loose;
        let start = [
            from[0] + nx * shift + rng.bipolar(end_amount),
            from[1] + ny * shift + rng.bipolar(end_amount),
        ];
        let end = [
            to[0] + nx * shift + rng.bipolar(end_amount),
            to[1] + ny * shift + rng.bipolar(end_amount),
        ];
        segs.push(Seg::Move(start));
        segs.push(Seg::Cubic(first, second, end));
    }
    segs
}

/// A smooth curve through all of a linear element's points, the same idea as Excalidraw's
/// `generator.curve`: a Catmull-Rom spline is sampled into a freehand trace, so moving one vertex
/// bends both neighbouring segments instead of leaving a straight corner. The stored vertices are
/// never replaced by control points; they are the points the curve passes through.
pub fn rounded_line(points: &[[f32; 2]], width: f32, seed: u64) -> Vec<Seg> {
    if points.len() < 2 {
        return Vec::new();
    }
    if points.len() == 2 {
        return line(points[0], points[1], width, seed);
    }
    stroke(&curved_samples(points), width, seed)
}

/// The points of the Catmull-Rom curve `rounded_line` strokes, for a caller that needs the curve's
/// geometry rather than its draw commands: crossing rules and hit tests can sample the ink itself.
pub fn curved_samples(points: &[[f32; 2]]) -> Vec<[f32; 2]> {
    if points.len() < 2 {
        return Vec::new();
    }
    if points.len() == 2 {
        return points.to_vec();
    }
    let mut samples = Vec::new();
    for index in 0..points.len() - 1 {
        let p0 = points[index.saturating_sub(1)];
        let p1 = points[index];
        let p2 = points[index + 1];
        let p3 = points[(index + 2).min(points.len() - 1)];
        let length = (p2[0] - p1[0]).hypot(p2[1] - p1[1]);
        let steps = ((length / 12.0).ceil() as usize).clamp(4, 32);
        for step in 0..steps {
            let t = step as f32 / steps as f32;
            samples.push(catmull_rom(p0, p1, p2, p3, t));
        }
    }
    samples.push(points[points.len() - 1]);
    samples
}

/// The smooth-curve point halfway along one vertex-to-vertex segment, by arc length. Excalidraw's
/// `getSegmentMidPoint` uses `curvePointAtLength(segment, 0.5)` for a curved linear element; a
/// chord midpoint would sit off the visible line and make a dragged insertion jump.
pub fn curve_midpoint(points: &[[f32; 2]], segment: usize) -> Option<[f32; 2]> {
    if points.len() < 2 || segment + 1 >= points.len() {
        return None;
    }
    let p0 = points[segment.saturating_sub(1)];
    let p1 = points[segment];
    let p2 = points[segment + 1];
    let p3 = points[(segment + 2).min(points.len() - 1)];
    const STEPS: usize = 32;
    let mut samples = Vec::with_capacity(STEPS + 1);
    for step in 0..=STEPS {
        samples.push(catmull_rom(p0, p1, p2, p3, step as f32 / STEPS as f32));
    }
    let total: f32 = samples
        .windows(2)
        .map(|pair| (pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]))
        .sum();
    let mut left = total / 2.0;
    for pair in samples.windows(2) {
        let length = (pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]);
        if left <= length && length > f32::EPSILON {
            let t = left / length;
            return Some([
                pair[0][0] + (pair[1][0] - pair[0][0]) * t,
                pair[0][1] + (pair[1][1] - pair[0][1]) * t,
            ]);
        }
        left -= length;
    }
    Some(samples[STEPS / 2])
}

fn catmull_rom(p0: [f32; 2], p1: [f32; 2], p2: [f32; 2], p3: [f32; 2], t: f32) -> [f32; 2] {
    let t2 = t * t;
    let t3 = t2 * t;
    let at = |a: f32, b: f32, c: f32, d: f32| {
        0.5 * (2.0 * b
            + (-a + c) * t
            + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2
            + (-a + 3.0 * b - 3.0 * c + d) * t3)
    };
    [
        at(p0[0], p1[0], p2[0], p3[0]),
        at(p0[1], p1[1], p2[1], p3[1]),
    ]
}

/// The per-trace salts, so trace two sees a different stream from trace one under the same seed.
const PASS_SALT: [u64; 2] = [0x243f_6a88_85a3_08d3, 0x1319_8a2e_0370_7344];

/// A closed shape as each of its edges traced twice. `rect` and `diamond` are the same function given
/// different corners, so which corners a kind has stays in the one place that already knows the kind.
/// The edges are separate traces rather than one closed loop, which is what a hand does and what the
/// round caps join.
pub fn closed(corners: &[[f32; 2]], width: f32, seed: u64) -> Vec<Seg> {
    if corners.len() < 3 {
        return Vec::new();
    }
    let mut segs = Vec::with_capacity(corners.len() * 4);
    for (index, (from, to)) in corners
        .iter()
        .zip(corners.iter().cycle().skip(1))
        .take(corners.len())
        .enumerate()
    {
        let len = (to[0] - from[0]).hypot(to[1] - from[1]);
        let loose = wander(width, len);
        segs.extend(trace(
            *from,
            *to,
            width,
            seed ^ EDGE_SALT.wrapping_mul(index as u64 + 1),
            1.0,
            loose * CLOSED_SPREAD,
        ));
    }
    segs
}

/// The polygon a closed shape's colour fills: one point per corner, each where the sides' *first*
/// hand-drawn trace begins. Filling the machine-perfect corners instead leaves a crisp curve inside the
/// wobbling border, which reads as a second outline; the fill has to stop on the border the reader sees.
pub fn closed_fill(corners: &[[f32; 2]], width: f32, seed: u64) -> Vec<[f32; 2]> {
    if corners.len() < 3 {
        return Vec::new();
    }
    corners
        .iter()
        .zip(corners.iter().cycle().skip(1))
        .take(corners.len())
        .enumerate()
        .filter_map(|(index, (from, to))| {
            let len = (to[0] - from[0]).hypot(to[1] - from[1]);
            let loose = wander(width, len);
            let segs = trace(
                *from,
                *to,
                width,
                seed ^ EDGE_SALT.wrapping_mul(index as u64 + 1),
                1.0,
                loose * CLOSED_SPREAD,
            );
            match segs.first() {
                Some(Seg::Move(point)) => Some(*point),
                _ => None,
            }
        })
        .collect()
}

const EDGE_SALT: u64 = 0x2545_f491_4f6c_dd1d;

/// How far the two traces of a closed shape's side are displaced to either side of it, as a share of the
/// wander: the side reads as two strokes rather than one thick one. An edge between two shapes is not
/// displaced — its two traces meet at both ends.
const CLOSED_SPREAD: f32 = 0.5;

/// A closed loop around a centre, traced twice. The loop is sampled at `SKETCH_OVAL_STEPS` points whose
/// radius wanders with two harmonics of the angle and whose centre drifts a little, then joined through
/// the midpoints of consecutive samples — the same construction a freehand stroke uses, which keeps the
/// whole loop inside the hull of its samples and therefore inside the slack the renderer reserves.
/// Running one spline through nine jittered points instead (Rough.js's sampling) bulges a large oval
/// outside the element's bounds.
pub fn ellipse(centre: [f32; 2], radii: [f32; 2], width: f32, seed: u64) -> Vec<Seg> {
    if radii[0].abs() <= f32::EPSILON && radii[1].abs() <= f32::EPSILON {
        return Vec::new();
    }
    let mut segs = Vec::with_capacity(SKETCH_OVAL_STEPS * 4);
    for pass in 0..2u64 {
        segs.extend(ring(&oval_samples(centre, radii, width, seed, pass)));
    }
    segs
}

/// The polygon a circle's or oval's colour fills: the same loop the first trace runs around.
pub fn ellipse_fill(centre: [f32; 2], radii: [f32; 2], width: f32, seed: u64) -> Vec<[f32; 2]> {
    if radii[0].abs() <= f32::EPSILON && radii[1].abs() <= f32::EPSILON {
        return Vec::new();
    }
    oval_samples(centre, radii, width, seed, 0)
}

/// The samples one pass of `ellipse` traces: the oval's radius wandering with two harmonics of the
/// angle, and its centre drifting a little.
fn oval_samples(
    centre: [f32; 2],
    radii: [f32; 2],
    width: f32,
    seed: u64,
    pass: u64,
) -> Vec<[f32; 2]> {
    let (rx, ry) = (radii[0].abs(), radii[1].abs());
    let offset = wander(width, 2.0 * rx.max(ry));
    let amount = if pass == 0 {
        offset
    } else {
        offset * SKETCH_SECOND_PASS
    };
    let mut rng = Rng::new(seed ^ PASS_SALT[pass as usize]);
    let phase = [rng.unit() * TAU, rng.unit() * TAU];
    let drift = [
        rng.bipolar(amount * SKETCH_OVAL_DRIFT),
        rng.bipolar(amount * SKETCH_OVAL_DRIFT),
    ];
    (0..SKETCH_OVAL_STEPS)
        .map(|step| {
            let angle = step as f32 / SKETCH_OVAL_STEPS as f32 * TAU;
            let wobble = SKETCH_OVAL_HARMONICS
                .iter()
                .zip(phase)
                .map(|((harmonic, amplitude), phase)| amplitude * (harmonic * angle + phase).sin())
                .sum::<f32>();
            let wander = amount * wobble;
            [
                centre[0] + drift[0] + (rx + wander) * angle.cos(),
                centre[1] + drift[1] + (ry + wander) * angle.sin(),
            ]
        })
        .collect()
}

const TAU: f32 = std::f32::consts::TAU;

/// A closed chain through the midpoints of consecutive samples, with the samples as control points.
fn ring(samples: &[[f32; 2]]) -> Vec<Seg> {
    let Some(first) = samples.first() else {
        return Vec::new();
    };
    let last = samples[samples.len() - 1];
    let mut segs = Vec::with_capacity(samples.len() + 1);
    segs.push(Seg::Move(midpoint(last, *first)));
    for (index, sample) in samples.iter().enumerate() {
        let next = samples[(index + 1) % samples.len()];
        segs.push(Seg::Quad(*sample, midpoint(*sample, next)));
    }
    segs
}

fn midpoint(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]
}

/// How far apart consecutive outline samples are kept, in canvas pixels. A coarser polygon reads as
/// corners rather than a hand-drawn curve once the trace jitters it.
const OUTLINE_STEP: f32 = 12.0;

/// A closed, densified outline traced as ONE continuous hand-drawn loop: every sample is jittered a
/// little and the jittered samples are joined through their midpoints with quads (the same
/// construction `ellipse` uses), twice, the second pass at `SKETCH_SECOND_PASS`.
///
/// The ring never leaves the hull of its control points, and every control point stays within
/// `wander(width, size) * sqrt(2)` of the outline it came from, so the whole trace stays inside
/// `SKETCH_SLACK` of the geometry — the bound the renderer's paint box reserves.
pub fn outline(samples: &[[f32; 2]], width: f32, seed: u64) -> Vec<Seg> {
    if samples.len() < 2 {
        return Vec::new();
    }
    let (mut min_x, mut max_x) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
    for sample in samples {
        min_x = min_x.min(sample[0]);
        max_x = max_x.max(sample[0]);
        min_y = min_y.min(sample[1]);
        max_y = max_y.max(sample[1]);
    }
    let offset = wander(width, (max_x - min_x).max(max_y - min_y));
    let mut segs = Vec::with_capacity(samples.len() * 2 + 2);
    for pass in 0..2u64 {
        segs.extend(ring(&outline_samples(samples, offset, seed, pass)));
    }
    segs
}

/// The polygon a rounded shape's colour fills: the same loop the first trace runs around.
pub fn outline_fill(samples: &[[f32; 2]], width: f32, seed: u64) -> Vec<[f32; 2]> {
    if samples.len() < 2 {
        return Vec::new();
    }
    let (mut min_x, mut max_x) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
    for sample in samples {
        min_x = min_x.min(sample[0]);
        max_x = max_x.max(sample[0]);
        min_y = min_y.min(sample[1]);
        max_y = max_y.max(sample[1]);
    }
    let offset = wander(width, (max_x - min_x).max(max_y - min_y));
    outline_samples(samples, offset, seed, 0)
}

/// One pass of `outline`: the samples moved by the pen's wander.
fn outline_samples(samples: &[[f32; 2]], offset: f32, seed: u64, pass: u64) -> Vec<[f32; 2]> {
    let amount = if pass == 0 {
        offset
    } else {
        offset * SKETCH_SECOND_PASS
    };
    let mut rng = Rng::new(seed ^ PASS_SALT[pass as usize]);
    samples
        .iter()
        .map(|sample| {
            [
                sample[0] + rng.bipolar(amount),
                sample[1] + rng.bipolar(amount),
            ]
        })
        .collect()
}

/// The outline of a rectangle whose four corners are arcs of `radius`, walked clockwise from the end
/// of the top-left arc. Straight runs and arcs are both sampled so consecutive samples are at most
/// `OUTLINE_STEP` apart, and each arc's two tangent points are exact — a hand trace through these
/// samples reads as a rounded curve instead of four straight edges with cut corners.
pub fn rounded_rect_outline(box_: crate::canvas::Rect, radius: f32) -> Vec<[f32; 2]> {
    let (x, y, w, h) = (box_.x, box_.y, box_.w, box_.h);
    if w <= 0.0 || h <= 0.0 {
        return Vec::new();
    }
    let r = radius.max(0.0).min(w.min(h) / 2.0);
    let mut samples = Vec::new();
    push_line(&mut samples, [x + r, y], [x + w - r, y]);
    push_arc(
        &mut samples,
        [x + w - r, y + r],
        r,
        -std::f32::consts::FRAC_PI_2,
        0.0,
    );
    push_line(&mut samples, [x + w, y + r], [x + w, y + h - r]);
    push_arc(
        &mut samples,
        [x + w - r, y + h - r],
        r,
        0.0,
        std::f32::consts::FRAC_PI_2,
    );
    push_line(&mut samples, [x + w - r, y + h], [x + r, y + h]);
    push_arc(
        &mut samples,
        [x + r, y + h - r],
        r,
        std::f32::consts::FRAC_PI_2,
        std::f32::consts::PI,
    );
    push_line(&mut samples, [x, y + h - r], [x, y + r]);
    push_arc(
        &mut samples,
        [x + r, y + r],
        r,
        std::f32::consts::PI,
        std::f32::consts::PI + std::f32::consts::FRAC_PI_2,
    );
    samples
}

/// Append the samples of a straight run, its start included and its end left to the next run so no
/// vertex is repeated.
fn push_line(samples: &mut Vec<[f32; 2]>, from: [f32; 2], to: [f32; 2]) {
    let len = (to[0] - from[0]).hypot(to[1] - from[1]);
    let steps = ((len / OUTLINE_STEP).ceil() as usize).max(1);
    for step in 0..steps {
        let t = step as f32 / steps as f32;
        samples.push([
            from[0] + (to[0] - from[0]) * t,
            from[1] + (to[1] - from[1]) * t,
        ]);
    }
}

/// Append the samples of a circular arc, its start included and its end left to the next run.
fn push_arc(samples: &mut Vec<[f32; 2]>, centre: [f32; 2], radius: f32, from: f32, to: f32) {
    let len = radius * (to - from).abs();
    let steps = ((len / OUTLINE_STEP).ceil() as usize).max(1);
    for step in 0..steps {
        let angle = from + (to - from) * step as f32 / steps as f32;
        samples.push([
            centre[0] + radius * angle.cos(),
            centre[1] + radius * angle.sin(),
        ]);
    }
}

/// A freehand stroke as one smooth trace through the quad-through-midpoints construction. A stroke
/// of fewer than two samples draws nothing here: a dot has no direction to smooth, so `render` keeps
/// drawing it as an exact disc of the pen's own width.
pub fn stroke(points: &[[f32; 2]], _width: f32, _seed: u64) -> Vec<Seg> {
    if points.len() < 2 {
        return Vec::new();
    }
    // A pen is a single smooth trace, not the double jittered trace used by shapes. A light
    // three-point average damps pointer jitter, and the quad-through-midpoints construction is C1
    // at every join, so high-rate samples no longer become visible saw teeth. The stored raw points
    // stay untouched.
    let mut smoothed = points.to_vec();
    for index in 1..smoothed.len().saturating_sub(1) {
        let (before, current, after) = (points[index - 1], points[index], points[index + 1]);
        smoothed[index] = [
            (before[0] + 2.0 * current[0] + after[0]) / 4.0,
            (before[1] + 2.0 * current[1] + after[1]) / 4.0,
        ];
    }
    let mut segs = Vec::with_capacity(smoothed.len() * 2);
    segs.push(Seg::Move(smoothed[0]));
    for pair in smoothed.windows(2) {
        segs.push(Seg::Quad(pair[0], midpoint(pair[0], pair[1])));
    }
    segs.push(Seg::Line(smoothed[smoothed.len() - 1]));
    segs
}

/// How far a trace may wander from the geometry it is generated from: the style's offset, raised to a
/// fraction of a heavy pen's weight and capped, then shrunk for a mark so short that the offset would
/// be its whole length.
fn wander(width: f32, len: f32) -> f32 {
    let offset = SKETCH_OFFSET
        .max(width * SKETCH_WEIGHT)
        .min(SKETCH_OFFSET_MAX);
    if offset * offset * 100.0 > len * len {
        len / SKETCH_SHORT_DIVISOR
    } else {
        offset
    }
}

/// How far a straight edge's middle bows away from the chord between its ends: a longer edge bows
/// further, up to the cap, so the mark stays a line rather than a slack rope.
fn bow(offset: f32, len: f32) -> f32 {
    (offset * len / SKETCH_BOW_DIVISOR).min(SKETCH_BOW_MAX)
}

/// The seed a mark is drawn from: the element's kind, colour and width, and the single anchor it was
/// started from — the first sample of a stroke, the `from` point of a shape. Not the whole geometry,
/// because a stroke gains a sample per motion event and the mark must not re-roll under the hand.
pub fn seed_for(kind: u8, color: &str, width: f32, anchor: [f32; 2]) -> u64 {
    // FNV-1a over the element's own description. Nothing derived is stored, so this hash is what makes
    // the mark reproducible across frames, views and runs.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(&[kind]);
    feed(color.as_bytes());
    feed(&width.to_bits().to_le_bytes());
    feed(&anchor[0].to_bits().to_le_bytes());
    feed(&anchor[1].to_bits().to_le_bytes());
    hash
}

/// The seed one straight segment of a polyline is drawn from: a hash of its two endpoints alone.
/// Two elements that share a segment — a diagram's common trunk, say — therefore draw the identical
/// wobble on it and it reads as one line, while every distinct segment still gets its own mark.
pub fn segment_seed(from: [f32; 2], to: [f32; 2]) -> u64 {
    // FNV-1a like `seed_for`, salted so a segment seed cannot collide with an element's anchor seed
    // on the same two points.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(b"segment");
    feed(&from[0].to_bits().to_le_bytes());
    feed(&from[1].to_bits().to_le_bytes());
    feed(&to[0].to_bits().to_le_bytes());
    feed(&to[1].to_bits().to_le_bytes());
    hash
}

/// A deterministic stream. `SplitMix64`, so a jitter is a pure function of the seed and how many values
/// were drawn before it — no shared mutable state anywhere.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Rng(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A value in `[0, 1)`.
    pub(crate) fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u32 << 24) as f32
    }

    /// A value uniformly spread over `[-offset, offset]`.
    pub(crate) fn bipolar(&mut self, offset: f32) -> f32 {
        (self.unit() * 2.0 - 1.0) * offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: f32 = 3.0;
    const FROM: [f32; 2] = [10.0, 20.0];
    const TO: [f32; 2] = [210.0, 220.0];

    #[test]
    fn the_same_seed_draws_the_same_mark() {
        let seed = seed_for(0, "#e01b24", WIDTH, FROM);
        assert_eq!(line(FROM, TO, WIDTH, seed), line(FROM, TO, WIDTH, seed));
    }

    #[test]
    fn a_different_seed_draws_a_different_mark() {
        let one = line(FROM, TO, WIDTH, seed_for(0, "#e01b24", WIDTH, FROM));
        let other = line(FROM, TO, WIDTH, seed_for(0, "#e01b24", WIDTH, TO));
        assert_ne!(one, other);
    }

    #[test]
    fn a_mark_is_not_disturbed_by_another_mark_drawn_between_them() {
        let seed = seed_for(0, "#e01b24", WIDTH, FROM);
        let first = line(FROM, TO, WIDTH, seed);
        let _other = line([0.0, 0.0], [1.0, 1.0], WIDTH, seed ^ 0x5eed);
        assert_eq!(first, line(FROM, TO, WIDTH, seed));
    }

    #[test]
    fn a_rounded_polyline_bends_at_its_vertices() {
        let points = [[0.0, 0.0], [100.0, 100.0], [200.0, 0.0]];
        let segs = rounded_line(&points, WIDTH, seed_for(0, "#e01b24", WIDTH, points[0]));
        assert!(
            segs.iter().any(|seg| matches!(seg, Seg::Quad(_, _))),
            "the rounded polyline has no corner bend"
        );
    }

    #[test]
    fn a_curved_segment_midpoint_is_on_the_arc_not_the_chord() {
        let points = [[0.0, 0.0], [100.0, 100.0], [200.0, 0.0]];
        let midpoint = curve_midpoint(&points, 0).expect("no curved segment midpoint");
        let chord = [50.0, 50.0];
        let gap = (midpoint[0] - chord[0]).hypot(midpoint[1] - chord[1]);
        assert!(gap > 2.0, "the handle stayed on the chord: {midpoint:?}");
    }

    #[test]
    fn the_seed_follows_kind_colour_weight_and_anchor() {
        let base = seed_for(0, "#e01b24", WIDTH, FROM);
        assert_eq!(base, seed_for(0, "#e01b24", WIDTH, FROM));
        assert_ne!(base, seed_for(1, "#e01b24", WIDTH, FROM));
        assert_ne!(base, seed_for(0, "#33d17a", WIDTH, FROM));
        assert_ne!(base, seed_for(0, "#e01b24", WIDTH + 1.0, FROM));
        assert_ne!(base, seed_for(0, "#e01b24", WIDTH, TO));
    }

    /// Every point the emitted commands actually draw, with each curve sampled — not just the control
    /// points, which legitimately sit further out than the curve they bend.
    fn drawn(segs: &[Seg]) -> Vec<[f32; 2]> {
        let mut out = Vec::new();
        let mut at = [0.0, 0.0];
        for seg in segs {
            match *seg {
                Seg::Move(p) | Seg::Line(p) => {
                    at = p;
                    out.push(p);
                }
                Seg::Quad(c, p) => {
                    for step in 0..=16 {
                        let t = step as f32 / 16.0;
                        out.push(lerp2(lerp2(at, c, t), lerp2(c, p, t), t));
                    }
                    at = p;
                }
                Seg::Cubic(c1, c2, p) => {
                    for step in 0..=16 {
                        let t = step as f32 / 16.0;
                        let a = lerp2(at, c1, t);
                        let b = lerp2(c1, c2, t);
                        let c = lerp2(c2, p, t);
                        out.push(lerp2(lerp2(a, b, t), lerp2(b, c, t), t));
                    }
                    at = p;
                }
            }
        }
        out
    }

    fn lerp2(a: [f32; 2], b: [f32; 2], t: f32) -> [f32; 2] {
        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
    }

    /// How far the furthest drawn point sits from the line between `from` and `to`.
    fn reach(segs: &[Seg], from: [f32; 2], to: [f32; 2]) -> f32 {
        let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
        let len = (dx * dx + dy * dy).sqrt().max(f32::EPSILON);
        drawn(segs)
            .into_iter()
            .map(|p| ((p[0] - from[0]) * dy - (p[1] - from[1]) * dx).abs() / len)
            .fold(0.0f32, f32::max)
    }

    fn line_reach(from: [f32; 2], to: [f32; 2], width: f32) -> f32 {
        let seed = seed_for(0, "#e01b24", width, from);
        reach(&line(from, to, width, seed), from, to)
    }

    #[test]
    fn a_line_is_traced_twice() {
        let segs = line(FROM, TO, WIDTH, seed_for(0, "#e01b24", WIDTH, FROM));
        let traces = segs.iter().filter(|s| matches!(s, Seg::Move(_))).count();
        assert_eq!(traces, 2, "a mark is a pen going over the same line twice");
        assert!(
            line_reach(FROM, TO, WIDTH) > 0.0,
            "and neither trace is exact"
        );
    }

    #[test]
    fn a_line_stays_inside_the_slack_it_declares() {
        for (from, to) in [
            (FROM, TO),
            ([0.0, 0.0], [4000.0, 0.0]),
            ([0.0, 0.0], [6.0, 3.0]),
            ([100.0, 100.0], [100.0, 140.0]),
        ] {
            for width in [1.0, 3.0, 20.0] {
                assert!(
                    line_reach(from, to, width) <= SKETCH_SLACK,
                    "{from:?}..{to:?} at width {width} reached further than the declared slack"
                );
            }
        }
    }

    #[test]
    fn a_short_edge_is_not_moved_like_a_long_one() {
        let short = line_reach([0.0, 0.0], [10.0, 0.0], WIDTH);
        let long = line_reach([0.0, 0.0], [1000.0, 0.0], WIDTH);
        assert!(short < long, "short {short} long {long}");
        assert!(
            short < 2.0,
            "a 10 px edge is not thickened into a blob: {short}"
        );
    }

    #[test]
    fn a_heavy_line_wanders_further_than_a_light_one() {
        let light = line_reach(FROM, TO, 1.0);
        let heavy = line_reach(FROM, TO, 24.0);
        assert!(heavy > light, "heavy {heavy} light {light}");
    }

    /// Every trace of a line as the pair it runs between: the `Move` it starts at and the end of the
    /// command that closes it.
    fn trace_ends(segs: &[Seg]) -> Vec<([f32; 2], [f32; 2])> {
        let mut out = Vec::new();
        let mut start = None;
        for seg in segs {
            match *seg {
                Seg::Move(p) => start = Some(p),
                Seg::Cubic(_, _, p) | Seg::Quad(_, p) | Seg::Line(p) => {
                    if let Some(from) = start.take() {
                        out.push((from, p));
                    }
                }
            }
        }
        out
    }

    #[test]
    fn the_two_traces_of_a_line_meet_at_both_ends() {
        // An edge's ends are where it touches what it connects, and the pen is over there once: two
        // traces that end a wander's width apart leave a forked stub on the shape they meet.
        for seed in [7u64, 0x1234_5678, u64::MAX / 3] {
            let ends = trace_ends(&line(FROM, TO, WIDTH, seed));
            assert_eq!(ends.len(), 2, "seed {seed}: a mark is traced twice");
            for (start, end) in ends {
                assert_eq!(start, FROM, "seed {seed}: a trace started off the end");
                assert_eq!(end, TO, "seed {seed}: a trace ended off the end");
            }
        }
    }

    #[test]
    fn the_two_traces_of_a_line_still_part_in_the_middle() {
        // The ends being pinned must not flatten the double trace into one line: what is left is the
        // hand going over the same edge twice, which the eye reads as two strokes in the middle.
        let segs = line(FROM, TO, WIDTH, seed_for(0, "#e01b24", WIDTH, FROM));
        let mut middles = Vec::new();
        let mut from = None;
        for seg in &segs {
            match *seg {
                Seg::Move(p) => from = Some(p),
                Seg::Cubic(one, two, end) => {
                    let start = from.take().expect("a cubic before its move");
                    let at = lerp2(
                        lerp2(lerp2(start, one, 0.5), lerp2(one, two, 0.5), 0.5),
                        lerp2(lerp2(one, two, 0.5), lerp2(two, end, 0.5), 0.5),
                        0.5,
                    );
                    middles.push(at);
                }
                _ => {}
            }
        }
        assert_eq!(middles.len(), 2, "a mark is traced twice");
        let apart = (middles[0][0] - middles[1][0]).hypot(middles[0][1] - middles[1][1]);
        assert!(apart > 0.5, "the two traces run as one line: {apart}");
    }

    #[test]
    fn a_long_edge_bows_no_further_than_its_cap() {
        let heavy = |len: f32| bow(wander(24.0, len), len);
        for len in [200.0f32, 800.0, 4000.0, 40_000.0] {
            let bowed = heavy(len);
            assert!(
                bowed <= SKETCH_BOW_MAX,
                "a {len} px edge bowed {bowed} past the declared cap"
            );
            assert!(bowed <= 4.0, "a {len} px edge bowed {bowed}");
        }
        assert!(
            heavy(200.0) < SKETCH_BOW_MAX,
            "the cap already holds at 200 px, so the divisor no longer shapes a short edge's bow"
        );
    }

    #[test]
    fn a_line_with_no_length_draws_nothing() {
        assert!(line(FROM, FROM, WIDTH, 7).is_empty());
    }

    fn box_corners(from: [f32; 2], to: [f32; 2]) -> Vec<[f32; 2]> {
        vec![from, [to[0], from[1]], to, [from[0], to[1]]]
    }

    #[test]
    fn a_closed_shape_is_its_edges_traced_twice() {
        let corners = box_corners(FROM, TO);
        let segs = closed(&corners, WIDTH, seed_for(1, "#e01b24", WIDTH, FROM));
        let traces = segs.iter().filter(|s| matches!(s, Seg::Move(_))).count();
        assert_eq!(traces, corners.len() * 2);
    }

    #[test]
    fn a_closed_shape_stays_inside_the_box_and_its_slack() {
        let corners = box_corners(FROM, TO);
        let segs = closed(&corners, WIDTH, seed_for(1, "#e01b24", WIDTH, FROM));
        for p in drawn(&segs) {
            assert!(
                p[0] >= FROM[0] - SKETCH_SLACK
                    && p[0] <= TO[0] + SKETCH_SLACK
                    && p[1] >= FROM[1] - SKETCH_SLACK
                    && p[1] <= TO[1] + SKETCH_SLACK,
                "{p:?} left the box's slack"
            );
        }
    }

    #[test]
    fn a_closed_shape_actually_reaches_every_corner() {
        let corners = box_corners(FROM, TO);
        let segs = closed(&corners, WIDTH, seed_for(1, "#e01b24", WIDTH, FROM));
        let points = drawn(&segs);
        for corner in &corners {
            let nearest = points
                .iter()
                .map(|p| ((p[0] - corner[0]).powi(2) + (p[1] - corner[1]).powi(2)).sqrt())
                .fold(f32::INFINITY, f32::min);
            assert!(
                nearest <= SKETCH_SLACK,
                "{corner:?} was missed by {nearest}"
            );
        }
    }

    #[test]
    fn a_closed_shape_with_two_corners_draws_nothing() {
        assert!(closed(&[FROM, TO], WIDTH, 7).is_empty());
    }

    const CENTRE: [f32; 2] = [400.0, 300.0];
    const RADII: [f32; 2] = [200.0, 120.0];

    fn oval_segs() -> Vec<Seg> {
        ellipse(CENTRE, RADII, WIDTH, seed_for(2, "#e01b24", WIDTH, FROM))
    }

    /// The loop's traced points, with the exact oval's normalised radius beside each.
    fn oval_reach(p: [f32; 2]) -> f32 {
        let x = (p[0] - CENTRE[0]) / RADII[0];
        let y = (p[1] - CENTRE[1]) / RADII[1];
        (x * x + y * y).sqrt()
    }

    #[test]
    fn an_oval_is_a_closed_loop_traced_twice() {
        let segs = oval_segs();
        let traces = segs.iter().filter(|s| matches!(s, Seg::Move(_))).count();
        assert_eq!(traces, 2);
        // Each loop has to come back to where it started, or the wander leaves a visible gap.
        let mut start = None;
        let mut last = [0.0, 0.0];
        for seg in &segs {
            match *seg {
                Seg::Move(p) => {
                    if let Some((first, end)) = start {
                        assert!(
                            close(first, end),
                            "a loop came back to {end:?} not {first:?}"
                        );
                    }
                    start = Some((p, p));
                    last = p;
                }
                Seg::Quad(_, p) | Seg::Line(p) | Seg::Cubic(_, _, p) => {
                    last = p;
                }
            }
        }
        let first = start.map(|(first, _)| first).unwrap_or(last);
        assert!(
            close(first, last),
            "the loops came back to {last:?} not {first:?}"
        );
    }

    fn close(a: [f32; 2], b: [f32; 2]) -> bool {
        (a[0] - b[0]).abs() < 0.01 && (a[1] - b[1]).abs() < 0.01
    }

    #[test]
    fn an_oval_wanders_off_the_exact_oval() {
        let furthest = drawn(&oval_segs())
            .into_iter()
            .map(|p| (oval_reach(p) - 1.0).abs())
            .fold(0.0f32, f32::max);
        assert!(furthest > 0.005, "the loop was the exact oval: {furthest}");
    }

    #[test]
    fn an_oval_stays_inside_its_box_and_its_slack() {
        for p in drawn(&oval_segs()) {
            let (dx, dy) = ((p[0] - CENTRE[0]).abs(), (p[1] - CENTRE[1]).abs());
            assert!(
                dx <= RADII[0] + SKETCH_SLACK && dy <= RADII[1] + SKETCH_SLACK,
                "{p:?} left the box's slack"
            );
        }
    }

    #[test]
    fn an_oval_with_no_size_draws_nothing() {
        assert!(ellipse(CENTRE, [0.0, 0.0], WIDTH, 7).is_empty());
    }

    fn sample_points() -> Vec<[f32; 2]> {
        (0..24)
            .map(|i| {
                let t = i as f32 / 23.0;
                [20.0 + t * 400.0, 300.0 + (t * 6.0).sin() * 80.0]
            })
            .collect()
    }

    fn distance_to_polyline(p: [f32; 2], points: &[[f32; 2]]) -> f32 {
        points
            .windows(2)
            .map(|w| {
                let (a, b) = (w[0], w[1]);
                let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                let len2 = dx * dx + dy * dy;
                let t = if len2 <= f32::EPSILON {
                    0.0
                } else {
                    (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0)
                };
                let (x, y) = (a[0] + dx * t, a[1] + dy * t);
                ((p[0] - x).powi(2) + (p[1] - y).powi(2)).sqrt()
            })
            .fold(f32::INFINITY, f32::min)
    }

    #[test]
    fn a_stroke_is_one_smooth_trace() {
        let points = sample_points();
        let segs = stroke(&points, WIDTH, seed_for(0, "#e01b24", WIDTH, points[0]));
        let traces = segs.iter().filter(|s| matches!(s, Seg::Move(_))).count();
        assert_eq!(traces, 1, "the pen still paints two jittered traces");
    }

    #[test]
    fn a_stroke_stays_near_its_samples() {
        let points = sample_points();
        for width in [1.0, 3.0, 24.0] {
            let segs = stroke(&points, width, seed_for(0, "#e01b24", width, points[0]));
            let furthest = drawn(&segs)
                .into_iter()
                .map(|p| distance_to_polyline(p, &points))
                .fold(0.0f32, f32::max);
            assert!(
                furthest <= SKETCH_SLACK,
                "width {width} wandered {furthest} off its samples"
            );
        }
    }

    #[test]
    fn a_stroke_reaches_its_two_ends() {
        let points = sample_points();
        let segs = stroke(&points, WIDTH, seed_for(0, "#e01b24", WIDTH, points[0]));
        let drawn = drawn(&segs);
        for end in [points[0], points[points.len() - 1]] {
            let nearest = drawn
                .iter()
                .map(|p| ((p[0] - end[0]).powi(2) + (p[1] - end[1]).powi(2)).sqrt())
                .fold(f32::INFINITY, f32::min);
            assert!(
                nearest <= SKETCH_SLACK,
                "the trace missed {end:?} by {nearest}"
            );
        }
    }

    #[test]
    fn the_declared_slack_covers_the_worst_mark_the_style_can_draw() {
        // The heaviest pen the style allows, on a long edge, over many seeds: the wander and the bow
        // both reach their caps, and the curve stays inside the hull of its control points, so this is
        // what `SKETCH_SLACK` has to hold. One seed cannot prove a bound; every seed can only falsify it.
        let (from, to) = ([0.0, 0.0], [4000.0, 0.0]);
        let mut worst = 0.0f32;
        for seed in 0..512u64 {
            let segs = line(from, to, 24.0, seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let reach = drawn(&segs)
                .into_iter()
                .map(|p| p[1].abs())
                .fold(0.0f32, f32::max);
            worst = worst.max(reach);
        }
        // A cubic never leaves the hull of its control points, and a control point is pushed out by at
        // most the wander plus the bow, both at their caps: that is the bound `SKETCH_SLACK` declares
        // (pinned by the const assertion above). One seed cannot prove a bound; sweeping them falsifies
        // one, which is what a regression in the geometry would show up as.
        assert!(
            worst <= SKETCH_SLACK,
            "a mark reached {worst} past its geometry, outside the declared {SKETCH_SLACK}"
        );
    }

    #[test]
    fn a_stroke_with_fewer_than_two_samples_is_the_callers_dot() {
        // A dot has no direction to wander: `render` keeps drawing it as an exact disc of the pen's
        // width, and this module has nothing to add to it.
        assert!(stroke(&[], WIDTH, 7).is_empty());
        assert!(stroke(&[FROM], WIDTH, 7).is_empty());
    }
}
