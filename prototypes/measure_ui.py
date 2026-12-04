#!/usr/bin/env python3
"""Launches the real window (zapspace-ui) and samples its memory and CPU.

usage: python3 prototypes/measure_ui.py BINARY SECONDS [zapspace-ui args...]

    python3 prototypes/measure_ui.py target/release/zapspace-ui 20 --demo --open 0:1 --float --at 200,100

Memory is the kernel's phys_footprint (what Activity Monitor calls "Memory"),
read with proc_pid_rusage every second. CPU is the process's own user+system
time between the first and the last sample taken after 6 s, when the window
has settled.

Three things change the numbers a lot, and none of them is the program:

* A window that is never drawn on the screen has no buffers: about 30 MiB less
  than a visible one on a Retina display. That is what a locked screen, a
  sleeping display, or a window that opens behind another one gives. Pass
  --float, and read the warning this script prints when the screen is locked.
* The mouse pointer moving over the window makes it redraw (any toolkit does),
  which shows up as CPU.
* The window in front with a text field in focus is not the same as the window
  in the background: say which one was measured.
"""

import ctypes
import statistics
import subprocess
import sys
import time

libproc = ctypes.CDLL("/usr/lib/libproc.dylib")
libsystem = ctypes.CDLL("/usr/lib/libSystem.dylib")


class Timebase(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]


timebase = Timebase()
libsystem.mach_timebase_info(ctypes.byref(timebase))


class RusageV4(ctypes.Structure):
    _fields_ = [("uuid", ctypes.c_uint8 * 16)] + [
        (name, ctypes.c_uint64)
        for name in (
            "user_time system_time pkg_idle_wkups interrupt_wkups pageins wired_size resident_size phys_footprint "
            "proc_start_abstime proc_exit_abstime child_user_time child_system_time child_pkg_idle_wkups "
            "child_interrupt_wkups child_pageins child_elapsed_abstime diskio_bytesread diskio_byteswritten "
            "cpu_time_qos_default cpu_time_qos_maintenance cpu_time_qos_background cpu_time_qos_utility "
            "cpu_time_qos_legacy cpu_time_qos_user_initiated cpu_time_qos_user_interactive billed_system_time "
            "serviced_system_time logical_writes lifetime_max_phys_footprint instructions cycles billed_energy "
            "serviced_energy interval_max_phys_footprint runnable_time"
        ).split()
    ]


def sample(pid):
    info = RusageV4()
    if libproc.proc_pid_rusage(pid, 4, ctypes.byref(info)) != 0:
        return None
    ticks = info.user_time + info.system_time
    return {
        "footprint": info.phys_footprint / 2**20,
        "peak": info.lifetime_max_phys_footprint / 2**20,
        "cpu_ms": ticks * timebase.numer / timebase.denom / 1e6,
    }


def screen_is_locked():
    listing = subprocess.run(["ioreg", "-n", "Root", "-d1"], capture_output=True, text=True).stdout
    return '"CGSSessionScreenIsLocked"=Yes' in listing


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    binary, seconds, extra = sys.argv[1], float(sys.argv[2]), sys.argv[3:]
    locked = screen_is_locked()
    if locked:
        print("the screen is locked: the window is not drawn on it, and this measures a window nobody sees")
    started = time.time()
    process = subprocess.Popen(
        [binary, "--exit-after", str(seconds + 3)] + extra,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        text=True,
    )
    samples = []
    while time.time() - started < seconds:
        time.sleep(1.0)
        if process.poll() is not None:
            break
        got = sample(process.pid)
        if got:
            got["t"] = time.time() - started
            samples.append(got)
    if process.poll() is None:
        process.terminate()
    try:
        _, errors = process.communicate(timeout=15)
    except subprocess.TimeoutExpired:
        process.kill()
        _, errors = process.communicate()
    if not samples:
        print("no samples; the program ended early")
        print(errors[-2000:])
        return
    steady = [s for s in samples if s["t"] >= 6]
    print(f"samples: {len(samples)}  window of {samples[0]['t']:.1f}s..{samples[-1]['t']:.1f}s")
    for label in ("footprint", "peak"):
        values = [s[label] for s in (steady or samples)]
        print(f"  {label:>9}: min {min(values):6.1f}  median {statistics.median(values):6.1f}  max {max(values):6.1f} MiB")
    if len(steady) >= 2:
        span = steady[-1]["t"] - steady[0]["t"]
        used = steady[-1]["cpu_ms"] - steady[0]["cpu_ms"]
        print(f"  cpu in {span:.0f}s of steady state: {used:.0f} ms  ({100 * used / 1000 / span:.2f}% of one core)")
    if locked != screen_is_locked():
        print("the screen was locked or unlocked during the run: repeat it")
    if errors.strip():
        print("stderr:", errors.strip()[-1500:])


main()
