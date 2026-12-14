//! VP8, for the phones whose Telegram has no H.264 encoder (and for Telegram
//! Web): libvpx through the small bridge in `vp8.c`, which keeps every libvpx
//! structure on the C side. This is the only place of the prototype with
//! `unsafe`: five calls, each with lengths checked before it.
//!
//! The pictures here are I420 (Y, then U, then V, no padding, even sizes);
//! the camera helper's are BGRA, so the conversions live here too.

#![allow(unsafe_code)]

use std::ffi::c_int;

#[repr(C)]
struct RawEncoder {
    _private: [u8; 0],
}

#[repr(C)]
struct RawDecoder {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn zs_vp8_encoder_new(width: c_int, height: c_int, kbps: c_int, fps: c_int) -> *mut RawEncoder;
    fn zs_vp8_encode(
        encoder: *mut RawEncoder,
        i420: *const u8,
        at_ms: i64,
        force_key: c_int,
        out: *mut u8,
        capacity: c_int,
        key: *mut c_int,
    ) -> c_int;
    fn zs_vp8_encoder_free(encoder: *mut RawEncoder);
    fn zs_vp8_decoder_new() -> *mut RawDecoder;
    fn zs_vp8_decode(
        decoder: *mut RawDecoder,
        data: *const u8,
        length: c_int,
        out: *mut u8,
        capacity: c_int,
        width: *mut c_int,
        height: *mut c_int,
    ) -> c_int;
    fn zs_vp8_decoder_free(decoder: *mut RawDecoder);
}

/// The largest picture either side handles.
const LARGEST: usize = 1920 * 1088;

pub struct Encoder {
    raw: *mut RawEncoder,
    width: u32,
    height: u32,
    out: Vec<u8>,
}

// The encoder is used by one thread at a time; libvpx keeps no thread-bound state.
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn new(width: u32, height: u32, kbps: u32, fps: u32) -> Option<Self> {
        if width == 0 || height == 0 || width % 2 == 1 || height % 2 == 1 || (width * height) as usize > LARGEST {
            return None;
        }
        // SAFETY: plain integers; the bridge checks them again and returns null on failure.
        let raw = unsafe { zs_vp8_encoder_new(width as c_int, height as c_int, kbps as c_int, fps as c_int) };
        (!raw.is_null()).then(|| Self { raw, width, height, out: vec![0; LARGEST] })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Encodes one I420 picture of this encoder's size. `None` when the
    /// encoder dropped it; the frame and whether it stands alone otherwise.
    pub fn encode(&mut self, i420: &[u8], at_ms: i64, force_key: bool) -> Result<Option<(Vec<u8>, bool)>, String> {
        let needed = self.width as usize * self.height as usize * 3 / 2;
        if i420.len() != needed {
            return Err(format!("imagem de {} bytes, esperados {needed}", i420.len()));
        }
        let mut key: c_int = 0;
        // SAFETY: `i420` holds exactly the picture the encoder was made for,
        // `out` is writable for `capacity` bytes, `key` is a valid int.
        let length = unsafe {
            zs_vp8_encode(
                self.raw,
                i420.as_ptr(),
                at_ms,
                c_int::from(force_key),
                self.out.as_mut_ptr(),
                self.out.len() as c_int,
                &mut key,
            )
        };
        match length {
            0 => Ok(None),
            length if length > 0 => Ok(Some((self.out[..length as usize].to_vec(), key != 0))),
            -2 => Err("quadro VP8 maior que o espaço".into()),
            _ => Err("o codificador VP8 falhou".into()),
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: made by zs_vp8_encoder_new, freed once.
        unsafe { zs_vp8_encoder_free(self.raw) }
    }
}

pub struct Decoder {
    raw: *mut RawDecoder,
    out: Vec<u8>,
}

unsafe impl Send for Decoder {}

/// What came of one frame of the other side.
pub enum Decoded {
    Picture {
        width: u32,
        height: u32,
        i420: Vec<u8>,
    },
    Nothing,
    /// The frame needs one before it that is missing: ask for a whole picture.
    Broken,
}

impl Decoder {
    pub fn new() -> Option<Self> {
        // SAFETY: no arguments; null on failure.
        let raw = unsafe { zs_vp8_decoder_new() };
        (!raw.is_null()).then(|| Self { raw, out: vec![0; LARGEST * 3 / 2] })
    }

    pub fn decode(&mut self, frame: &[u8]) -> Decoded {
        if frame.is_empty() || frame.len() > (4 << 20) {
            return Decoded::Broken;
        }
        let (mut width, mut height): (c_int, c_int) = (0, 0);
        // SAFETY: `frame` is readable for its length, `out` writable for its
        // capacity, the sizes are valid ints.
        let result = unsafe {
            zs_vp8_decode(
                self.raw,
                frame.as_ptr(),
                frame.len() as c_int,
                self.out.as_mut_ptr(),
                self.out.len() as c_int,
                &mut width,
                &mut height,
            )
        };
        match result {
            1 if width > 0 && height > 0 => {
                let size = width as usize * height as usize * 3 / 2;
                Decoded::Picture { width: width as u32, height: height as u32, i420: self.out[..size].to_vec() }
            }
            0 => Decoded::Nothing,
            _ => Decoded::Broken,
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: made by zs_vp8_decoder_new, freed once.
        unsafe { zs_vp8_decoder_free(self.raw) }
    }
}

/// BGRA (the helper's pictures) to I420, cut to even sizes, mirrored back
/// when the picture came mirrored.
pub fn bgra_to_i420(bgra: &[u8], width: u32, height: u32, mirrored: bool) -> (u32, u32, Vec<u8>) {
    let (w, h) = ((width & !1) as usize, (height & !1) as usize);
    let stride = width as usize * 4;
    let mut out = vec![0u8; w * h * 3 / 2];
    let (luma, chroma) = out.split_at_mut(w * h);
    let (u_plane, v_plane) = chroma.split_at_mut(w * h / 4);
    let pixel = |x: usize, y: usize| {
        let x = if mirrored { w - 1 - x } else { x };
        let at = y * stride + x * 4;
        (i32::from(bgra[at + 2]), i32::from(bgra[at + 1]), i32::from(bgra[at]))
    };
    for y in 0..h {
        for x in 0..w {
            let (r, g, b) = pixel(x, y);
            luma[y * w + x] = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(0, 255) as u8;
        }
    }
    for y in 0..h / 2 {
        for x in 0..w / 2 {
            let (mut r, mut g, mut b) = (0, 0, 0);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (pr, pg, pb) = pixel(2 * x + dx, 2 * y + dy);
                (r, g, b) = (r + pr, g + pg, b + pb);
            }
            let (r, g, b) = (r / 4, g / 4, b / 4);
            u_plane[y * (w / 2) + x] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
            v_plane[y * (w / 2) + x] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
        }
    }
    (w as u32, h as u32, out)
}

/// I420 to RGBA, for saving a picture.
pub fn i420_to_rgba(i420: &[u8], width: u32, height: u32) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let (luma, chroma) = i420.split_at(w * h);
    let (u_plane, v_plane) = chroma.split_at(w * h / 4);
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let c = i32::from(luma[y * w + x]) - 16;
            let d = i32::from(u_plane[(y / 2) * (w / 2) + x / 2]) - 128;
            let e = i32::from(v_plane[(y / 2) * (w / 2) + x / 2]) - 128;
            let at = (y * w + x) * 4;
            out[at] = ((298 * c + 409 * e + 128) >> 8).clamp(0, 255) as u8;
            out[at + 1] = ((298 * c - 100 * d - 208 * e + 128) >> 8).clamp(0, 255) as u8;
            out[at + 2] = ((298 * c + 516 * d + 128) >> 8).clamp(0, 255) as u8;
            out[at + 3] = 255;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(width: u32, height: u32, shift: u32) -> Vec<u8> {
        let mut bgra = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let at = ((y * width + x) * 4) as usize;
                bgra[at] = ((x + shift) % 256) as u8;
                bgra[at + 1] = (y % 256) as u8;
                bgra[at + 2] = 200;
                bgra[at + 3] = 255;
            }
        }
        bgra
    }

    #[test]
    fn pictures_go_through_vp8_and_come_back() {
        let (width, height) = (240, 180);
        let mut encoder = Encoder::new(width, height, 300, 15).expect("encoder");
        let mut decoder = Decoder::new().expect("decoder");
        let mut decoded = 0;
        let mut keys = 0;
        for index in 0..20u32 {
            let (w, h, i420) = bgra_to_i420(&picture(width, height, index * 3), width, height, false);
            assert_eq!((w, h), (width, height));
            let Some((frame, key)) = encoder.encode(&i420, i64::from(index) * 66, index == 10).expect("encode") else {
                continue;
            };
            keys += u32::from(key);
            if let Decoded::Picture { width: got_w, height: got_h, i420: back } = decoder.decode(&frame) {
                assert_eq!((got_w, got_h), (width, height));
                // The red that went in comes out close to it.
                let rgba = i420_to_rgba(&back, got_w, got_h);
                let middle = ((got_h / 2 * got_w + got_w / 2) * 4) as usize;
                assert!((i32::from(rgba[middle]) - 200).abs() < 24, "red {}", rgba[middle]);
                decoded += 1;
            }
        }
        assert!(decoded >= 15, "decoded {decoded}");
        assert!(keys >= 2, "keys {keys}");
    }

    #[test]
    fn mirrored_pictures_are_turned_back() {
        let mut bgra = vec![0u8; 4 * 2 * 4];
        // The left column bright, in a mirrored picture: it was the right one.
        for y in 0..2 {
            let at = y * 4 * 4;
            bgra[at..at + 3].copy_from_slice(&[255, 255, 255]);
        }
        let (_, _, i420) = bgra_to_i420(&bgra, 4, 2, true);
        assert!(i420[3] > 200 && i420[0] < 40);
    }

    #[test]
    fn a_broken_frame_asks_for_a_whole_picture() {
        let mut decoder = Decoder::new().expect("decoder");
        assert!(matches!(decoder.decode(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]), Decoded::Broken));
    }
}
