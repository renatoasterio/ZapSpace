//! What the measurement script needs from inside the process.

use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the kernel created this process.
pub fn since_process_start() -> f64 {
    // SAFETY: plain FFI into libproc with a correctly sized, zeroed out-buffer.
    unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let got = libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        );
        if got != size {
            return f64::NAN;
        }
        let started = info.pbi_start_tvsec as f64 * 1e3 + info.pbi_start_tvusec as f64 / 1e3;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |elapsed| elapsed.as_secs_f64() * 1e3);
        now - started
    }
}

/// User and system CPU time of the whole process so far, in microseconds.
pub fn cpu_micros() -> (u64, u64) {
    // SAFETY: `getrusage` fills the zeroed struct it is given.
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        let micros = |time: libc::timeval| time.tv_sec as u64 * 1_000_000 + time.tv_usec as u64;
        (micros(usage.ru_utime), micros(usage.ru_stime))
    }
}
