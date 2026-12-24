//! Turning a decoded picture (a plane of light and one of colour, at half the size) into the
//! pixels the window draws: upright, no bigger than its room, blue first.

/// How the pictures of a film are laid out in memory, and how they are meant to be seen.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    /// The part that is seen, in the picture as it is stored.
    pub wide: usize,
    pub high: usize,
    pub left: usize,
    pub top: usize,
    /// Bytes from one row to the next.
    pub stride: usize,
    /// Rows of light before the colour starts: the decoder rounds them up.
    pub rows: usize,
    /// Two bytes for each value (P010), and not one (NV12).
    pub deep: bool,
    /// Quarter turns, clockwise, that put it upright (a phone held upright films lying down).
    pub turns: u8,
    /// How wide a pixel is for its height.
    pub aspect: (u32, u32),
    pub colours: Colours,
    /// Black is 0 and white 255, instead of 16 and 235.
    pub full: bool,
}

/// The standard the colours follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colours {
    Bt601,
    Bt709,
    Bt2020,
}

impl Shape {
    /// The size it is drawn at: as it is seen, shrunk to fit `room` and never stretched,
    /// with even sides, as the Mac's helper does it.
    pub fn fitted(&self, room: [u32; 2]) -> (usize, usize) {
        let wide = self.wide as f64 * f64::from(self.aspect.0.max(1)) / f64::from(self.aspect.1.max(1));
        let (wide, high) = if self.turns % 2 == 1 { (self.high as f64, wide) } else { (wide, self.high as f64) };
        let shrink = (f64::from(room[0]) / wide.max(1.0)).min(f64::from(room[1]) / high.max(1.0)).min(1.0);
        let even = |side: f64| ((side * shrink).round() as usize & !1).max(2);
        (even(wide), even(high))
    }

    /// Bytes a picture of this shape takes.
    fn length(&self) -> usize {
        self.stride * (self.rows + self.rows.div_ceil(2))
    }

    /// Whether what is said of it adds up, so that nothing is read outside of a picture.
    fn holds(&self) -> bool {
        let size = if self.deep { 2 } else { 1 };
        self.wide > 0
            && self.high > 0
            && (self.left + self.wide).next_multiple_of(2) * size <= self.stride
            && self.top + self.high <= self.rows
    }
}

/// What each value of light and colour adds to red, green and blue, in 1/65536.
struct Tables {
    light: [i32; 256],
    red: [i32; 256],
    green_u: [i32; 256],
    green_v: [i32; 256],
    blue: [i32; 256],
}

impl Tables {
    fn new(colours: Colours, full: bool) -> Self {
        let (kr, kb) = match colours {
            Colours::Bt601 => (0.299, 0.114),
            Colours::Bt709 => (0.2126, 0.0722),
            Colours::Bt2020 => (0.2627, 0.0593),
        };
        let kg = 1.0 - kr - kb;
        let (black, light, colour) = if full { (0.0, 1.0, 1.0) } else { (16.0, 255.0 / 219.0, 255.0 / 224.0) };
        let table = |zero: f64, by: f64| std::array::from_fn(|value| ((value as f64 - zero) * by * 65_536.0) as i32);
        Self {
            light: table(black, light),
            red: table(128.0, 2.0 * (1.0 - kr) * colour),
            green_u: table(128.0, -2.0 * (1.0 - kb) * kb / kg * colour),
            green_v: table(128.0, -2.0 * (1.0 - kr) * kr / kg * colour),
            blue: table(128.0, 2.0 * (1.0 - kb) * colour),
        }
    }
}

/// For each place along one side of what is drawn, how much it adds to the place of its
/// light (two of them, which are averaged when the picture shrinks) and of its colour.
struct Along {
    light: Vec<(usize, usize)>,
    colour: Vec<usize>,
}

/// `out` places drawn over `side` stored ones, from the end when `back`; `first` is what the
/// picture leaves out before them, and `light` and `colour` the bytes between neighbours.
fn along(out: usize, side: usize, first: usize, back: bool, light: usize, colour: usize) -> Along {
    let at = |place: f64| {
        let stored = ((place * side as f64 / out as f64) as usize).min(side - 1);
        first + if back { side - 1 - stored } else { stored }
    };
    Along {
        light: (0..out).map(|n| (at(n as f64 + 0.25) * light, at(n as f64 + 0.75) * light)).collect(),
        colour: (0..out).map(|n| at(n as f64 + 0.5) / 2 * colour).collect(),
    }
}

/// Draws `data`, a picture of this `shape`, at `size` (wide, high) into `into`. `false` when
/// the picture is not what its shape says.
pub fn draw(data: &[u8], shape: &Shape, size: (usize, usize), into: &mut Vec<u8>) -> bool {
    if !shape.holds() || data.len() < shape.length() || size.0 == 0 || size.1 == 0 {
        return false;
    }
    let bytes = if shape.deep { 2 } else { 1 };
    // The high half of a value of two bytes is the value of one byte.
    let light_plane = &data[bytes - 1..];
    let colour_plane = &data[shape.stride * shape.rows + bytes - 1..];
    let (wide, high) = size;
    let turns = shape.turns % 4;
    // Along a stored row and down the stored rows, each on the side of the drawing it is on.
    let row = |out, back| along(out, shape.wide, shape.left, back, bytes, 2 * bytes);
    let down = |out, back| along(out, shape.high, shape.top, back, shape.stride, shape.stride);
    let (across, below) = match turns {
        0 => (row(wide, false), down(high, false)),
        1 => (down(wide, true), row(high, false)),
        2 => (row(wide, true), down(high, true)),
        _ => (down(wide, false), row(high, true)),
    };
    let tables = Tables::new(shape.colours, shape.full);
    into.clear();
    into.resize(wide * high * 4, 255);
    for (line, (&(one, two), &colour)) in into.chunks_exact_mut(wide * 4).zip(below.light.iter().zip(&below.colour)) {
        for (pixel, (&(left, right), &tint)) in
            line.as_chunks_mut::<4>().0.iter_mut().zip(across.light.iter().zip(&across.colour))
        {
            let light = |place: usize| u32::from(light_plane[place]);
            let mean = (light(one + left) + light(one + right) + light(two + left) + light(two + right) + 2) / 4;
            let base = tables.light[mean as usize] + 32_768;
            let u = usize::from(colour_plane[colour + tint]);
            let v = usize::from(colour_plane[colour + tint + bytes]);
            let shade = |value: i32| (value >> 16).clamp(0, 255) as u8;
            pixel[0] = shade(base + tables.blue[u]);
            pixel[1] = shade(base + tables.green_u[u] + tables.green_v[v]);
            pixel[2] = shade(base + tables.red[v]);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(wide: usize, high: usize) -> Shape {
        Shape {
            wide,
            high,
            left: 0,
            top: 0,
            stride: wide,
            rows: high,
            deep: false,
            turns: 0,
            aspect: (1, 1),
            colours: Colours::Bt709,
            full: false,
        }
    }

    /// 4 x 2: white on the left, black on the right.
    const HALVES: [u8; 12] = [235, 235, 16, 16, 235, 235, 16, 16, 128, 128, 128, 128];

    fn greens(pixels: &[u8]) -> Vec<u8> {
        pixels.iter().skip(1).step_by(4).copied().collect()
    }

    #[test]
    fn a_picture_is_shrunk_to_its_room_and_never_stretched() {
        let whole = shape(1920, 1080);
        assert_eq!(whole.fitted([4000, 4000]), (1920, 1080));
        assert_eq!(whole.fitted([960, 4000]), (960, 540));
        let upright = Shape { turns: 1, ..whole.clone() };
        assert_eq!(upright.fitted([4000, 960]), (540, 960));
        let stretched = Shape { aspect: (4, 3), ..shape(1440, 1080) };
        assert_eq!(stretched.fitted([4000, 4000]), (1920, 1080));
        assert_eq!(whole.fitted([2, 2]), (2, 2));
    }

    #[test]
    fn black_white_and_the_colours_come_out_as_they_went_in() {
        let mut drawn = Vec::new();
        assert!(draw(&HALVES, &shape(4, 2), (4, 2), &mut drawn));
        assert_eq!(drawn[..4], [255, 255, 255, 255]);
        assert_eq!(drawn[8..12], [0, 0, 0, 255]);
        // Pure red, in the studio range of BT.709 and of BT.601.
        for (colours, red) in [(Colours::Bt709, [63u8, 102, 240]), (Colours::Bt601, [81, 90, 240])] {
            let data = [red[0], red[0], red[0], red[0], red[1], red[2]];
            assert!(draw(&data, &Shape { colours, ..shape(2, 2) }, (2, 2), &mut drawn));
            assert!(drawn[0] <= 2 && drawn[1] <= 2 && drawn[2] >= 253, "{colours:?}: {:?}", &drawn[..4]);
        }
        assert!(draw(&[200, 200, 200, 200, 128, 128], &Shape { full: true, ..shape(2, 2) }, (2, 2), &mut drawn));
        assert_eq!(drawn[..3], [200, 200, 200]);
    }

    #[test]
    fn a_picture_is_turned_upright() {
        let mut drawn = Vec::new();
        let mut turned = |turns| {
            let shape = Shape { turns, ..shape(4, 2) };
            assert!(draw(&HALVES, &shape, shape.fitted([100, 100]), &mut drawn));
            greens(&drawn)
        };
        assert_eq!(turned(0), [255, 255, 0, 0, 255, 255, 0, 0]);
        // A quarter turn clockwise: the left side goes to the top.
        assert_eq!(turned(1), [255, 255, 255, 255, 0, 0, 0, 0]);
        assert_eq!(turned(2), [0, 0, 255, 255, 0, 0, 255, 255]);
        assert_eq!(turned(3), [0, 0, 0, 0, 255, 255, 255, 255]);
        // The top goes to the right, and not to the left.
        let top = [235, 235, 16, 16, 128, 128];
        let mut drawn = Vec::new();
        assert!(draw(&top, &Shape { turns: 1, ..shape(2, 2) }, (2, 2), &mut drawn));
        assert_eq!(greens(&drawn), [0, 255, 0, 255]);
    }

    #[test]
    fn what_the_decoder_adds_around_a_picture_is_left_out() {
        // 2 x 2 seen, stored in rows of 6 bytes, four of them, after two columns of 99.
        let mut data = vec![99u8; 6 * 6];
        for at in [2, 3, 8, 9] {
            data[at] = 235;
        }
        (data[26], data[27]) = (128, 128);
        let padded = Shape { left: 2, stride: 6, rows: 4, ..shape(2, 2) };
        let mut drawn = Vec::new();
        assert!(draw(&data, &padded, (2, 2), &mut drawn));
        assert_eq!(greens(&drawn), [255; 4]);
    }

    #[test]
    fn values_of_two_bytes_are_read_by_their_high_half() {
        let wide: Vec<u8> = HALVES.iter().flat_map(|value| [0xc0, *value]).collect();
        let deep = Shape { deep: true, stride: 8, ..shape(4, 2) };
        let mut drawn = Vec::new();
        assert!(draw(&wide, &deep, (4, 2), &mut drawn));
        assert_eq!(greens(&drawn), [255, 255, 0, 0, 255, 255, 0, 0]);
    }

    #[test]
    fn a_picture_cut_short_or_that_does_not_add_up_is_refused() {
        let mut drawn = Vec::new();
        assert!(!draw(&HALVES[..11], &shape(4, 2), (4, 2), &mut drawn));
        assert!(!draw(&HALVES, &Shape { left: 2, ..shape(4, 2) }, (4, 2), &mut drawn));
        assert!(!draw(&HALVES, &Shape { rows: 1, ..shape(4, 2) }, (4, 2), &mut drawn));
        assert!(!draw(&[], &shape(0, 0), (2, 2), &mut drawn));
    }
}
