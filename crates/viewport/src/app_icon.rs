//! Application mark: the Forgia plate, shared by desktop, packaging and CLI. A near-black plate
//! that fills the square, a forged red plate on it with a chamfered corner, its bore ringed, and a
//! hot edge along the top and left. Geometry and colours are supplied here without reading
//! application environment variables.
type P = (f32, f32);

/// One filled shape: its outline in the mark's units, and the colours its linear fill runs between:
/// [`Shape::from`]'s colour at that point, [`Shape::to`]'s colour at that one.
struct Shape {
    outline: Vec<P>,
    from: (P, [u8; 3]),
    to: (P, [u8; 3]),
}

/// A flat fill: one colour everywhere.
fn solid(outline: Vec<P>, colour: [u8; 3]) -> Shape {
    Shape { outline, from: ((0.0, 0.0), colour), to: ((0.0, 0.0), colour) }
}

/// The mark's extent in its own units: left, top, width, height. The plate is full bleed, so this is
/// the whole square the mark is drawn in.
const BOUNDS: (f32, f32, f32, f32) = (0.0, 0.0, 1024.0, 1024.0);

/// Corner radius of the plate, which spans the whole square.
const PLATE_RADIUS: f32 = 224.0;
/// The bore's centre, its radius, and the radius the ring around it reaches.
const BORE_CENTRE: P = (512.0, 512.0);
const BORE_RADIUS: f32 = 121.0;
const RING_RADIUS: f32 = 135.0;
/// Steps per quarter turn: four times this is a whole circle, fine enough at the largest size.
const QUARTER_STEPS: usize = 48;

const PLATE: [u8; 3] = [0x15, 0x16, 0x1A];
const BORE: [u8; 3] = [0x15, 0x16, 0x1A];
const RING: [u8; 3] = [0x7E, 0x12, 0x16];
const HOT: [u8; 3] = [0xFF, 0x9B, 0x8F];
/// The forged plate's fill, brightest at the top-left corner and deepest at the bottom-right.
const FORGED_HOT: [u8; 3] = [0xFF, 0x6A, 0x57];
const FORGED_DEEP: [u8; 3] = [0xA6, 0x16, 0x1F];

/// Points along an arc, both ends included, in `steps` steps. Angles are radians, clockwise from
/// the +x axis, in the mark's y-down units.
fn arc(out: &mut Vec<P>, centre: P, radius: f32, from: f32, to: f32, steps: usize) {
    for i in 0..=steps {
        let angle = from + (to - from) * i as f32 / steps as f32;
        out.push((centre.0 + radius * angle.cos(), centre.1 + radius * angle.sin()));
    }
}

/// A square of `side` whose four corners are rounded by `radius`. Repeated points at the corners do
/// not change the fill: an edge of no height crosses no row.
fn rounded_square(side: f32, radius: f32) -> Vec<P> {
    let (near, far) = (radius, side - radius);
    let quarter = std::f32::consts::FRAC_PI_2;
    let mut outline = Vec::new();
    for (centre, from) in [((far, near), -quarter), ((far, far), 0.0), ((near, far), quarter), ((near, near), 2.0 * quarter)] {
        arc(&mut outline, centre, radius, from, from + quarter, QUARTER_STEPS);
    }
    outline
}

/// The forged plate: a rounded square whose top-right corner is chamfered instead.
fn forged_plate() -> Vec<P> {
    let quarter = std::f32::consts::FRAC_PI_2;
    let mut outline = vec![(352.0, 272.0), (642.0, 272.0), (752.0, 382.0), (752.0, 672.0)];
    arc(&mut outline, (672.0, 672.0), 80.0, 0.0, quarter, QUARTER_STEPS);
    outline.push((352.0, 752.0));
    arc(&mut outline, (352.0, 672.0), 80.0, quarter, 2.0 * quarter, QUARTER_STEPS);
    outline.push((272.0, 352.0));
    arc(&mut outline, (352.0, 352.0), 80.0, 2.0 * quarter, 3.0 * quarter, QUARTER_STEPS);
    outline
}

/// A filled circle of `radius` around `centre`.
fn circle(centre: P, radius: f32) -> Vec<P> {
    let mut outline = Vec::new();
    arc(&mut outline, centre, radius, 0.0, 2.0 * std::f32::consts::PI, 4 * QUARTER_STEPS);
    outline
}

/// The mark's shapes, in the order they are painted: the plate, the forged plate, the bore's ring,
/// the bore, and the hot edge along the top and the left.
fn shapes() -> Vec<Shape> {
    let side = BOUNDS.2.min(BOUNDS.3);
    vec![
        solid(rounded_square(side, PLATE_RADIUS), PLATE),
        Shape { outline: forged_plate(), from: ((272.0, 272.0), FORGED_HOT), to: ((752.0, 752.0), FORGED_DEEP) },
        solid(circle(BORE_CENTRE, RING_RADIUS), RING),
        solid(circle(BORE_CENTRE, BORE_RADIUS), BORE),
        solid(vec![(352.0, 272.0), (642.0, 272.0), (642.0, 296.0), (352.0, 296.0)], HOT),
        solid(vec![(272.0, 352.0), (296.0, 352.0), (296.0, 640.0), (272.0, 640.0)], HOT),
    ]
}

/// Fill one shape into the sample buffer, as even-odd spans per row so its concave corners come out
/// right, each sample taking its colour from the shape's gradient.
fn fill(buf: &mut [[u8; 4]], n: usize, s: f32, ox: f32, oy: f32, shape: &Shape) {
    let v: Vec<P> = shape.outline.iter().map(|p| (ox + p.0 * s, oy + p.1 * s)).collect();
    let (((fx, fy), c0), ((tx, ty), c1)) = (shape.from, shape.to);
    let (gx, gy) = (tx - fx, ty - fy);
    let g2 = gx * gx + gy * gy;
    let (top, bottom) = v.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
    let mut xs = Vec::with_capacity(v.len());
    for y in ((top - 0.5).ceil() as i32).max(0)..=((bottom - 0.5).floor() as i32).min(n as i32 - 1) {
        let cy = y as f32 + 0.5;
        xs.clear();
        for i in 0..v.len() {
            let (a, b) = (v[i], v[(i + 1) % v.len()]);
            if (a.1 <= cy) != (b.1 <= cy) {
                xs.push(a.0 + (cy - a.1) / (b.1 - a.1) * (b.0 - a.0));
            }
        }
        xs.sort_by(f32::total_cmp);
        for &[from, to] in xs.as_chunks::<2>().0 {
            for x in ((from - 0.5).ceil() as i32).max(0)..=((to - 0.5).floor() as i32).min(n as i32 - 1) {
                // The sample's place along the gradient, in mark units; a flat fill has no run to
                // measure against, so it takes the one colour.
                let (px, py) = ((x as f32 + 0.5 - ox) / s, (cy - oy) / s);
                let t = if g2 > 0.0 { (((px - fx) * gx + (py - fy) * gy) / g2).clamp(0.0, 1.0) } else { 0.0 };
                let mix = |k: usize| (f32::from(c0[k]) + (f32::from(c1[k]) - f32::from(c0[k])) * t).round() as u8;
                buf[y as usize * n + x as usize] = [mix(0), mix(1), mix(2), 255];
            }
        }
    }
}

/// Render the application mark as row-major, straight-alpha RGBA pixels.
///
/// Returns an error unless `size` is in `1..=2048`; the image is `size` pixels square.
pub fn rgba(size: usize) -> Result<Vec<u8>, String> {
    if !(1..=2048).contains(&size) {
        return Err("icon size must be 1..=2048".into());
    }
    // Coverage buffer at 4x4 samples per pixel (2x2 for big sizes), averaged down at the end.
    let ss = if size > 512 { 2 } else { 4 };
    let n = size * ss;
    let mut buf = vec![[0u8; 4]; n * n];
    let (bx, by, bw, bh) = BOUNDS;
    let s = n as f32 / bh; // mark units -> samples: the mark fills the height
    let (ox, oy) = ((n as f32 - bw * s) / 2.0 - bx * s, -by * s); // and is centred sideways
    for shape in shapes() {
        fill(&mut buf, n, s, ox, oy, &shape);
    }
    // Average each ss x ss block down to one pixel (straight alpha = covered share).
    let mut rgba = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            let (mut sum, mut cnt) = ([0u32; 3], 0u32);
            for j in 0..ss {
                for i in 0..ss {
                    let p = buf[(y * ss + j) * n + x * ss + i];
                    if p[3] != 0 {
                        cnt += 1;
                        for k in 0..3 {
                            sum[k] += u32::from(p[k]);
                        }
                    }
                }
            }
            if cnt == 0 {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                let a = 255 * cnt / (ss * ss) as u32;
                rgba.extend_from_slice(&[(sum[0] / cnt) as u8, (sum[1] / cnt) as u8, (sum[2] / cnt) as u8, a as u8]);
            }
        }
    }
    Ok(rgba)
}

#[cfg(test)]
mod tests {
    /// The pixel an RGBA buffer holds at one point of the mark's units.
    fn pixel_at(pixels: &[u8], size: usize, u: f32, v: f32) -> [u8; 4] {
        let (x, y) = ((u / 1024.0 * size as f32) as usize, (v / 1024.0 * size as f32) as usize);
        pixels.as_chunks::<4>().0[y * size + x]
    }

    #[test]
    fn shared_mark_is_the_forgia_plate_at_window_and_package_sizes() {
        for size in [16, 24, 32, 48, 64, 128, 256] {
            let pixels = super::rgba(size).expect("valid size");
            assert_eq!(pixels.len(), size * size * 4);
            // The plate's rounded corners leave the square's own corners see-through, and the
            // middle of the plate is opaque.
            assert_eq!(pixel_at(&pixels, size, 10.0, 10.0)[3], 0, "a corner of the square is outside the plate");
            assert_eq!(pixel_at(&pixels, size, 512.0, 512.0)[3], 255, "the bore is opaque");
        }
        assert!(super::rgba(0).is_err());
        assert!(super::rgba(2049).is_err());
    }

    #[test]
    fn shared_mark_paints_plate_bore_ring_forged_fill_and_hot_edge() {
        let size = 256;
        let pixels = super::rgba(size).expect("valid size");
        let at = |u: f32, v: f32| pixel_at(&pixels, size, u, v);
        assert_eq!(at(100.0, 100.0), [0x15, 0x16, 0x1A, 255], "the plate is near black");
        assert_eq!(at(512.0, 512.0), [0x15, 0x16, 0x1A, 255], "the bore is near black");
        assert_eq!(at(512.0, 384.0), [0x7E, 0x12, 0x16, 255], "the ring around the bore is dark red");
        assert_eq!(at(500.0, 284.0), [0xFF, 0x9B, 0x8F, 255], "the top edge is hot");
        assert_eq!(at(284.0, 500.0), [0xFF, 0x9B, 0x8F, 255], "the left edge is hot");
        let forged = at(620.0, 620.0);
        assert_eq!(forged[3], 255);
        assert!(forged[0] > 0xB0 && forged[0] > forged[1] + 0x50 && forged[0] > forged[2] + 0x50, "the forged plate is red: {forged:?}");
    }

    /// The hot edge runs along the top and the left only: the forged plate's bottom and right edges
    /// stay red, so the mark reads as one plate rather than a bevelled one.
    #[test]
    fn shared_mark_hot_edge_stays_on_the_top_and_left() {
        let size = 256;
        let pixels = super::rgba(size).expect("valid size");
        let at = |u: f32, v: f32| pixel_at(&pixels, size, u, v);
        for (u, v) in [(620.0, 700.0), (700.0, 620.0)] {
            let p = at(u, v);
            assert!(p[0] > p[1] + 0x50 && p[0] > p[2] + 0x50, "({u}, {v}) is forged red, not hot: {p:?}");
        }
    }
}
