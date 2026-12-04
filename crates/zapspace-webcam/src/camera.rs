//! Where the pictures come from: the webcam (Video4Linux2), or pictures made up with
//! `--pretend`. Either way one thread takes them, at most thirty a second, and hands each
//! to [`crate::take`]; it opens the camera when told to and lets it go when told to
//! close (its light goes out).

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crate::pixels::{Planar, yuv};

/// What the thread is told.
pub enum Order {
    Open,
    Close,
}

/// The shortest time between two pictures: thirty a second at most.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux cameras"))]
const EVERY: Duration = Duration::from_nanos(1_000_000_000 / 30 - 6_000_000);

/// The width and height asked of the camera. It may give another size.
const WIDE: u32 = 640;
const HIGH: u32 = 480;

/// Why the camera gives nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux cameras"))]
pub enum Trouble {
    /// The system does not let this user open it.
    Denied,
    NoCamera,
}

/// Runs the source until the window goes away. `take` gets each picture with when it
/// was taken; `trouble` is told once why the camera cannot be opened.
pub fn run(pretend: bool, orders: &Receiver<Order>, mut take: impl FnMut(Planar, Instant), trouble: impl Fn(Trouble)) {
    let mut open = true;
    let mut told = false;
    let mut pretender = Pretender::default();
    loop {
        if !open {
            // Closed: nothing to do until told to open again.
            match orders.recv() {
                Ok(Order::Open) => open = true,
                Ok(Order::Close) => {}
                Err(_) => return,
            }
            continue;
        }
        if pretend {
            let started = Instant::now();
            take(pretender.make(), started);
            match orders.recv_timeout(Duration::from_millis(33).saturating_sub(started.elapsed())) {
                Ok(Order::Close) => open = false,
                Ok(Order::Open) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
            continue;
        }
        match webcam::capture(orders, &mut take) {
            Ok(webcam::Stopped::Closed) => open = false,
            Ok(webcam::Stopped::Gone) => return,
            Err(why) => {
                if !told {
                    told = true;
                    trouble(why);
                }
                // Nothing to show: wait for the window to close the camera or to go.
                open = false;
            }
        }
    }
}

/// Whether the window said anything: `Some(true)` to go on, `Some(false)` to close,
/// `None` when it went away.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only"))]
fn heard(orders: &Receiver<Order>) -> Option<bool> {
    loop {
        match orders.try_recv() {
            Ok(Order::Open) => {}
            Ok(Order::Close) => return Some(false),
            Err(TryRecvError::Empty) => return Some(true),
            Err(TryRecvError::Disconnected) => return None,
        }
    }
}

/// Pictures made up, for when the camera is not to be touched: a sky with a sun that moves.
#[derive(Default)]
struct Pretender {
    index: usize,
}

impl Pretender {
    fn make(&mut self) -> Planar {
        let (w, h) = (WIDE as usize, HIGH as usize);
        let mut out = Planar::new(w, h);
        let sun = (self.index * 3) % (w + 160);
        let luma = w * h;
        for row in 0..h {
            let depth = row * 255 / h;
            for x in 0..w {
                let near = (x as i64 + 80 - sun as i64).pow(2) + (row as i64 - 150).pow(2) < 46 * 46;
                let (r, g, b) = if row > 330 {
                    (80, (110 + 40 * depth / 255) as u8, 70)
                } else if near {
                    (250, 230, 170)
                } else {
                    (110, (160 + 40 * depth / 255) as u8, (230 - 90 * depth / 255) as u8)
                };
                let (y, u, v) = yuv(r, g, b);
                out.data[row * w + x] = y;
                if row % 2 == 0 && x % 2 == 0 {
                    out.data[luma + row / 2 * (w / 2) + x / 2] = u;
                    out.data[luma + luma / 4 + row / 2 * (w / 2) + x / 2] = v;
                }
            }
        }
        self.index += 1;
        out
    }
}

#[cfg(target_os = "linux")]
mod webcam {
    use std::io;
    use std::sync::mpsc::Receiver;
    use std::time::Instant;

    use linuxvideo::format::{PixFormat, PixelFormat};
    use linuxvideo::{BufType, Device, Fract};

    use super::{EVERY, HIGH, Order, Trouble, WIDE, heard};
    use crate::pixels::{self, Planar};

    pub enum Stopped {
        /// The window closed the camera.
        Closed,
        /// The window went away.
        Gone,
    }

    /// The shapes this helper reads, the plainest first.
    const READS: [PixelFormat; 2] = [PixelFormat::YUYV, PixelFormat::MJPG];

    fn trouble_of(error: &io::Error) -> Trouble {
        if error.kind() == io::ErrorKind::PermissionDenied { Trouble::Denied } else { Trouble::NoCamera }
    }

    /// The first camera of the machine that gives a shape this helper reads, with that shape.
    /// Devices that only carry metadata (a webcam often shows up twice) are passed over.
    fn find() -> Result<(Device, PixelFormat), Trouble> {
        let mut trouble = Trouble::NoCamera;
        let mut found: Vec<(std::path::PathBuf, Device, PixelFormat)> = Vec::new();
        for device in linuxvideo::list().map_err(|error| trouble_of(&error))? {
            let device = match device {
                Ok(device) => device,
                Err(error) => {
                    if trouble_of(&error) == Trouble::Denied {
                        trouble = Trouble::Denied;
                    }
                    continue;
                }
            };
            if !device.supported_buf_types().contains(linuxvideo::BufTypes::VIDEO_CAPTURE) {
                continue;
            }
            let shapes: Vec<PixelFormat> = device
                .formats(BufType::VIDEO_CAPTURE)
                .filter_map(|desc| desc.ok().map(|desc| desc.pixel_format()))
                .collect();
            let Some(shape) = READS.into_iter().find(|wanted| shapes.contains(wanted)) else {
                continue;
            };
            let path = device.path().unwrap_or_default();
            found.push((path, device, shape));
        }
        // `/dev/video0` before `/dev/video2`: the built-in camera usually comes first.
        found.sort_by(|a, b| a.0.cmp(&b.0));
        found.into_iter().next().map(|(_, device, shape)| (device, shape)).ok_or(trouble)
    }

    /// Opens the camera and hands its pictures over until the window closes it or goes.
    pub fn capture(orders: &Receiver<Order>, take: &mut impl FnMut(Planar, Instant)) -> Result<Stopped, Trouble> {
        let (device, shape) = find()?;
        let capture = device.video_capture(PixFormat::new(WIDE, HIGH, shape)).map_err(|error| trouble_of(&error))?;
        let _ = capture.set_frame_interval(Fract::new(1, 30));
        let format = capture.format();
        let (width, height) = (format.width() as usize, format.height() as usize);
        let stride = format.bytes_per_line() as usize;
        let shape = format.pixel_format();
        if !READS.contains(&shape) {
            return Err(Trouble::NoCamera);
        }
        let mut stream = capture.into_stream().map_err(|error| trouble_of(&error))?;
        let mut last: Option<Instant> = None;
        loop {
            match heard(orders) {
                Some(true) => {}
                Some(false) => return Ok(Stopped::Closed),
                None => return Ok(Stopped::Gone),
            }
            let picture = stream.dequeue(|buffer| {
                if buffer.is_error() {
                    return Ok(None);
                }
                let at = Instant::now();
                if last.is_some_and(|last| at.duration_since(last) < EVERY) {
                    return Ok(None);
                }
                let data = &*buffer;
                let picture = if shape == PixelFormat::YUYV {
                    pixels::from_yuyv(data, width, height, stride.max(width * 2))
                } else {
                    from_jpeg(data)
                };
                Ok(picture.map(|picture| (picture, at)))
            });
            match picture {
                Ok(Some((picture, at))) => {
                    last = Some(at);
                    take(picture, at);
                }
                Ok(None) => {}
                // The camera was unplugged, or stopped giving pictures.
                Err(_) => return Err(Trouble::NoCamera),
            }
        }
    }

    /// One picture of a camera that only gives Motion JPEG.
    fn from_jpeg(data: &[u8]) -> Option<Planar> {
        let picture = image::load_from_memory_with_format(data, image::ImageFormat::Jpeg).ok()?.into_rgb8();
        let (width, height) = (picture.width() as usize, picture.height() as usize);
        pixels::from_rgb(picture.as_raw(), width, height)
    }
}

#[cfg(not(target_os = "linux"))]
mod webcam {
    use std::sync::mpsc::Receiver;
    use std::time::Instant;

    use super::{Order, Trouble};
    use crate::pixels::Planar;

    #[allow(dead_code, reason = "Linux cameras")]
    pub enum Stopped {
        Closed,
        Gone,
    }

    /// This helper reads cameras on Linux only: the Mac has its own helper.
    pub fn capture(_orders: &Receiver<Order>, _take: &mut impl FnMut(Planar, Instant)) -> Result<Stopped, Trouble> {
        Err(Trouble::NoCamera)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use super::*;

    #[test]
    fn made_up_pictures_come_until_closed_and_again_once_opened() {
        let (orders, heard) = channel();
        let (seen, taken) = channel();
        let worker = std::thread::spawn(move || {
            run(true, &heard, |picture, _| seen.send(picture.width).unwrap(), |_| panic!("no trouble"));
        });
        assert_eq!(taken.recv().unwrap(), 640);
        orders.send(Order::Close).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        while taken.try_recv().is_ok() {}
        std::thread::sleep(Duration::from_millis(100));
        assert!(taken.try_recv().is_err(), "nothing while closed");
        orders.send(Order::Open).unwrap();
        assert_eq!(taken.recv().unwrap(), 640);
        drop(orders);
        worker.join().unwrap();
    }
}
