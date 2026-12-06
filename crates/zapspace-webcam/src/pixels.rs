//! Pictures in the two shapes this helper moves them in: planar YUV 4:2:0 (what the
//! encoder takes and the decoder gives) and blue-first BGRA (what the window reads).
//! The colour arithmetic is BT.601 with the limited range, as cameras and H.264 use it.

/// One plane of a picture and its stride.
pub type Plane<'a> = (&'a [u8], usize);
/// The Y, U and V planes of a picture.
pub type Planes<'a> = (Plane<'a>, Plane<'a>, Plane<'a>);

/// A picture in planar YUV 4:2:0: the full-size Y plane, then the quarter-size U and V.
/// Width and height are even.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planar {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

impl Planar {
    pub fn new(width: usize, height: usize) -> Self {
        let (width, height) = (width & !1, height & !1);
        Self { width, height, data: vec![0; width * height * 3 / 2] }
    }

    /// The three planes, each with its width (its stride).
    pub fn planes(&self) -> Planes<'_> {
        let (luma, chroma) = (self.width * self.height, self.width * self.height / 4);
        let (y, rest) = self.data.split_at(luma);
        let (u, v) = rest.split_at(chroma);
        ((y, self.width), (u, self.width / 2), (v, self.width / 2))
    }

    fn planes_mut(&mut self) -> (&mut [u8], &mut [u8], &mut [u8]) {
        let (luma, chroma) = (self.width * self.height, self.width * self.height / 4);
        let (y, rest) = self.data.split_at_mut(luma);
        let (u, v) = rest.split_at_mut(chroma);
        (y, u, v)
    }
}

fn clamp(value: i32) -> u8 {
    value.clamp(0, 255) as u8
}

/// One pixel from red, green and blue to Y, U and V.
pub fn yuv(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let (r, g, b) = (i32::from(r), i32::from(g), i32::from(b));
    let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
    let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
    let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
    (clamp(y), clamp(u), clamp(v))
}

/// One pixel from Y, U and V to blue, green and red.
pub fn bgr(y: u8, u: u8, v: u8) -> [u8; 3] {
    let c = 298 * (i32::from(y) - 16);
    let (d, e) = (i32::from(u) - 128, i32::from(v) - 128);
    let r = (c + 409 * e + 128) >> 8;
    let g = (c - 100 * d - 208 * e + 128) >> 8;
    let b = (c + 516 * d + 128) >> 8;
    [clamp(b), clamp(g), clamp(r)]
}

/// A packed YUYV picture (Y0 U Y1 V for each two pixels), as most webcams give it, made
/// planar. `stride` is the length of one of its rows in bytes.
#[cfg_attr(
    not(any(target_os = "linux", windows)),
    allow(dead_code, reason = "Linux and Windows cameras; tested everywhere")
)]
pub fn from_yuyv(data: &[u8], width: usize, height: usize, stride: usize) -> Option<Planar> {
    let mut out = Planar::new(width, height);
    let (w, h) = (out.width, out.height);
    if w == 0 || h == 0 || stride < w * 2 || data.len() < stride * (h - 1) + w * 2 {
        return None;
    }
    let (ys, us, vs) = out.planes_mut();
    for row in 0..h {
        let line = &data[row * stride..row * stride + w * 2];
        ys[row * w..(row + 1) * w].iter_mut().zip(line.iter().step_by(2)).for_each(|(y, from)| *y = *from);
        // Colour is kept once for each two rows: the first row of the pair gives it.
        if row % 2 == 0 {
            let half = w / 2;
            for (x, pair) in line.as_chunks::<4>().0.iter().enumerate().take(half) {
                us[row / 2 * half + x] = pair[1];
                vs[row / 2 * half + x] = pair[3];
            }
        }
    }
    Some(out)
}

/// An NV12 picture (the Y plane, then U and V interleaved at a quarter of the size), as
/// most webcams give it on Windows, made planar. `stride` is the length of one of its rows
/// in bytes, in both planes.
#[cfg_attr(not(windows), allow(dead_code, reason = "Windows cameras; tested everywhere"))]
pub fn from_nv12(data: &[u8], width: usize, height: usize, stride: usize) -> Option<Planar> {
    let mut out = Planar::new(width, height);
    let (w, h) = (out.width, out.height);
    if w == 0 || h == 0 || stride < w || data.len() < stride * (h + h / 2 - 1) + w {
        return None;
    }
    let (ys, us, vs) = out.planes_mut();
    for row in 0..h {
        ys[row * w..(row + 1) * w].copy_from_slice(&data[row * stride..row * stride + w]);
    }
    let (half, chroma) = (w / 2, &data[stride * h..]);
    for row in 0..h / 2 {
        let line = &chroma[row * stride..row * stride + w];
        for (x, pair) in line.as_chunks::<2>().0.iter().enumerate() {
            us[row * half + x] = pair[0];
            vs[row * half + x] = pair[1];
        }
    }
    Some(out)
}

/// A picture in red-green-blue, three bytes a pixel, made planar.
#[cfg_attr(
    not(any(target_os = "linux", windows)),
    allow(dead_code, reason = "Linux and Windows cameras; tested everywhere")
)]
pub fn from_rgb(data: &[u8], width: usize, height: usize) -> Option<Planar> {
    let mut out = Planar::new(width, height);
    let (w, h) = (out.width, out.height);
    if w == 0 || h == 0 || data.len() < width * height * 3 {
        return None;
    }
    let (ys, us, vs) = out.planes_mut();
    for row in 0..h {
        for x in 0..w {
            let at = (row * width + x) * 3;
            let (y, u, v) = yuv(data[at], data[at + 1], data[at + 2]);
            ys[row * w + x] = y;
            if row % 2 == 0 && x % 2 == 0 {
                us[row / 2 * (w / 2) + x / 2] = u;
                vs[row / 2 * (w / 2) + x / 2] = v;
            }
        }
    }
    Some(out)
}

/// A planar picture (given by its planes and their strides) in BGRA for the window, no
/// wider than `most`, mirrored when it is the user's own. Returns the width, the height
/// and the pixels.
pub fn to_bgra(
    planes: Planes<'_>,
    width: usize,
    height: usize,
    most: usize,
    mirrored: bool,
) -> Option<(usize, usize, Vec<u8>)> {
    let ((ys, y_stride), (us, u_stride), (vs, v_stride)) = planes;
    if width < 2 || height < 2 || most == 0 {
        return None;
    }
    let step = width.div_ceil(most).max(1);
    let (out_w, out_h) = (width / step, height / step);
    let mut pixels = vec![0u8; out_w * out_h * 4];
    for row in 0..out_h {
        let sy = row * step;
        for x in 0..out_w {
            let sx = if mirrored { (out_w - 1 - x) * step } else { x * step };
            let y = *ys.get(sy * y_stride + sx)?;
            let u = *us.get(sy / 2 * u_stride + sx / 2)?;
            let v = *vs.get(sy / 2 * v_stride + sx / 2)?;
            let [b, g, r] = bgr(y, u, v);
            let at = (row * out_w + x) * 4;
            pixels[at..at + 4].copy_from_slice(&[b, g, r, 255]);
        }
    }
    Some((out_w, out_h, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_colour_goes_to_yuv_and_comes_back_near_itself() {
        for (r, g, b) in [(0, 0, 0), (255, 255, 255), (200, 40, 30), (20, 180, 90), (60, 70, 230)] {
            let (y, u, v) = yuv(r, g, b);
            let [b2, g2, r2] = bgr(y, u, v);
            for (want, got) in [(r, r2), (g, g2), (b, b2)] {
                assert!(want.abs_diff(got) <= 3, "{:?} came back as {:?}", (r, g, b), (r2, g2, b2));
            }
        }
    }

    #[test]
    fn a_yuyv_picture_is_unpacked_row_by_row_with_the_colour_of_every_other_row() {
        // 4 by 2 pixels, rows padded to 10 bytes.
        let data = [
            10, 100, 11, 200, 12, 101, 13, 201, 0, 0, //
            20, 110, 21, 210, 22, 111, 23, 211, 0, 0,
        ];
        let planar = from_yuyv(&data, 4, 2, 10).unwrap();
        let ((y, _), (u, _), (v, _)) = planar.planes();
        assert_eq!(y, [10, 11, 12, 13, 20, 21, 22, 23]);
        assert_eq!(u, [100, 101]);
        assert_eq!(v, [200, 201]);
        assert!(from_yuyv(&data[..15], 4, 2, 10).is_none(), "too short for what it says it is");
        assert!(from_yuyv(&data, 4, 2, 6).is_none(), "a row shorter than its pixels");
    }

    #[test]
    fn the_users_own_picture_is_small_and_mirrored() {
        let mut planar = Planar::new(8, 4);
        let (ys, us, vs) = planar.planes_mut();
        for (at, y) in ys.iter_mut().enumerate() {
            *y = if at % 8 < 4 { 16 } else { 235 }; // black on the left, white on the right
        }
        us.fill(128);
        vs.fill(128);
        let (w, h, pixels) = to_bgra(planar.planes(), 8, 4, 4, true).unwrap();
        assert_eq!((w, h), (4, 2), "half the size, to fit four wide");
        assert_eq!(&pixels[..4], &[255, 255, 255, 255], "white comes first: it is mirrored");
        assert_eq!(&pixels[12..16], &[0, 0, 0, 255]);
        let (_, _, plain) = to_bgra(planar.planes(), 8, 4, 8, false).unwrap();
        assert_eq!(&plain[..4], &[0, 0, 0, 255]);
    }

    #[test]
    fn an_nv12_picture_is_split_into_its_planes() {
        // 4 by 2 pixels, rows padded to 6 bytes: two rows of Y, one of U and V in turn.
        let data = [
            10, 11, 12, 13, 0, 0, //
            20, 21, 22, 23, 0, 0, //
            100, 200, 101, 201, 0, 0,
        ];
        let planar = from_nv12(&data, 4, 2, 6).unwrap();
        let ((y, _), (u, _), (v, _)) = planar.planes();
        assert_eq!(y, [10, 11, 12, 13, 20, 21, 22, 23]);
        assert_eq!(u, [100, 101]);
        assert_eq!(v, [200, 201]);
        assert!(from_nv12(&data[..15], 4, 2, 6).is_none(), "too short for what it says it is");
        assert!(from_nv12(&data, 4, 2, 3).is_none(), "a row shorter than its pixels");
    }

    #[test]
    fn red_green_blue_is_made_planar() {
        let red = [255u8, 0, 0].repeat(4);
        let planar = from_rgb(&red, 2, 2).unwrap();
        let ((y, _), (u, _), (v, _)) = planar.planes();
        assert_eq!((y[0], u[0], v[0]), yuv(255, 0, 0));
        assert!(from_rgb(&red[..6], 2, 2).is_none());
    }
}
