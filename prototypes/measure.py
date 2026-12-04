#!/usr/bin/env python3
"""Runs each prototype through the same scenarios and prints the numbers.

Every run follows the same timeline (the programs print it as JSON lines):

    0 s        process starts
    2 s        scroll scenario starts scrolling the 5,000 messages
    8 s        scrolling ends
    10 s       start of the idle window (nothing moves, nothing is asked of the window)
    18 s       end of the idle window           <- memory is read here
    20 s       the program exits by itself

Memory comes from the kernel (`proc_pid_rusage`, the same counters Activity
Monitor and `footprint` read), CPU from the program's own `getrusage`.

macOS stops drawing a window that is fully covered, which would flatter the
numbers, and (since macOS 14) a program started from the background cannot
come to the front on its own. So the programs are started with `--float`, and
this script asks the window server, from outside, how much of each window is
actually uncovered at every checkpoint. A run with a covered window is thrown
away and repeated. So is a run in which the mouse pointer moved over the window
in the idle window (or while scrolling), because any toolkit redraws for that.
Windows are pinned to one display (--at), since the display's refresh rate sets
how often a scrolling window is redrawn. The windows do appear on screen for 20 s
at a time.
"""

import argparse
import ctypes
import json
import os
import re
import statistics
import subprocess
import sys
import tempfile
import threading
import time

ROOT = os.path.dirname(os.path.abspath(__file__))
EGUI = f"{ROOT}/ui-egui/target/release/ui-egui"
SWIFT = f"{ROOT}/ui-swiftui/.build/release/UiSwiftUI"

# (label, command, scenarios, how this program lets go of its window in the `closed` scenario)
PROGRAMS = [
    ("egui", [EGUI], ["list", "chat", "scroll", "closed"], ["--hide-at", "4"]),
    ("egui, 1 quadro em voo", [EGUI, "--low-latency"], ["chat"], []),
    ("SwiftUI, LazyVStack", [SWIFT, "--messages", "lazy"], ["list", "chat", "scroll", "closed"], ["--close-at", "4"]),
    ("SwiftUI, List", [SWIFT, "--messages", "list"], ["chat", "scroll"], []),
]
EXIT_AFTER = 20
# Where windows open, from the top left of the main display. Pinned because a window that lands on
# the 120 Hz built-in display is redrawn twice as often as one on a 60 Hz display.
WINDOW_AT = "200,100"
MIN_VISIBLE = 0.85
ATTEMPTS = 4
MIB = 1024 * 1024

libproc = ctypes.CDLL("/usr/lib/libproc.dylib")
cf = ctypes.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
cg = ctypes.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")


class RusageV4(ctypes.Structure):
    """`struct rusage_info_v4` from <sys/resource.h>."""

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


def kernel_counters(pid):
    info = RusageV4()
    if libproc.proc_pid_rusage(pid, 4, ctypes.byref(info)) != 0:
        return None
    return {
        "footprint": info.phys_footprint,
        "peak_footprint": info.lifetime_max_phys_footprint,
        "resident": info.resident_size,
    }


# -- what the window server says about the windows -----------------------------------


class CGRect(ctypes.Structure):
    _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double), ("w", ctypes.c_double), ("h", ctypes.c_double)]


cg.CGDisplayBounds.restype = CGRect
cg.CGDisplayBounds.argtypes = [ctypes.c_uint32]


def display_refresh_hz(rect):
    """Refresh rate, in Hz, of the display that holds the middle of `rect`."""
    ids, count = (ctypes.c_uint32 * 16)(), ctypes.c_uint32()
    cg.CGGetActiveDisplayList(16, ids, ctypes.byref(count))
    cx, cy = rect.x + rect.w / 2, rect.y + rect.h / 2
    for display in ids[: count.value]:
        bounds = cg.CGDisplayBounds(display)
        if bounds.x <= cx < bounds.x + bounds.w and bounds.y <= cy < bounds.y + bounds.h:
            mode = cg.CGDisplayCopyDisplayMode(display)
            hz = cg.CGDisplayModeGetRefreshRate(mode)
            cf.CFRelease(mode)
            return hz
    return None


cf.CFArrayGetCount.restype = ctypes.c_long
cf.CFArrayGetCount.argtypes = [ctypes.c_void_p]
cf.CFArrayGetValueAtIndex.restype = ctypes.c_void_p
cf.CFArrayGetValueAtIndex.argtypes = [ctypes.c_void_p, ctypes.c_long]
cf.CFDictionaryGetValue.restype = ctypes.c_void_p
cf.CFDictionaryGetValue.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
cf.CFStringCreateWithCString.restype = ctypes.c_void_p
cf.CFStringCreateWithCString.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_uint32]
cf.CFStringGetCString.restype = ctypes.c_bool
cf.CFStringGetCString.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_long, ctypes.c_uint32]
cf.CFNumberGetValue.restype = ctypes.c_bool
cf.CFNumberGetValue.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_void_p]
cf.CFRelease.argtypes = [ctypes.c_void_p]
class CGPoint(ctypes.Structure):
    _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]


cg.CGEventCreate.restype = ctypes.c_void_p
cg.CGEventCreate.argtypes = [ctypes.c_void_p]
cg.CGEventGetLocation.restype = CGPoint
cg.CGEventGetLocation.argtypes = [ctypes.c_void_p]
cg.CGGetActiveDisplayList.argtypes = [ctypes.c_uint32, ctypes.POINTER(ctypes.c_uint32), ctypes.POINTER(ctypes.c_uint32)]
cg.CGDisplayCopyDisplayMode.restype = ctypes.c_void_p
cg.CGDisplayCopyDisplayMode.argtypes = [ctypes.c_uint32]
cg.CGDisplayModeGetRefreshRate.restype = ctypes.c_double
cg.CGDisplayModeGetRefreshRate.argtypes = [ctypes.c_void_p]
cg.CGWindowListCopyWindowInfo.restype = ctypes.c_void_p
cg.CGWindowListCopyWindowInfo.argtypes = [ctypes.c_uint32, ctypes.c_uint32]
cg.CGRectMakeWithDictionaryRepresentation.restype = ctypes.c_bool
cg.CGRectMakeWithDictionaryRepresentation.argtypes = [ctypes.c_void_p, ctypes.c_void_p]

UTF8 = 0x08000100
KEYS = {
    name: cf.CFStringCreateWithCString(None, name.encode(), UTF8)
    for name in ("kCGWindowOwnerPID", "kCGWindowOwnerName", "kCGWindowLayer", "kCGWindowBounds", "kCGWindowAlpha")
}


def _number(value, kind, ctype):
    out = ctype()
    cf.CFNumberGetValue(value, kind, ctypes.byref(out))
    return out.value


def on_screen_windows():
    """Windows on screen, front to back: (pid, owner, layer, alpha, rect)."""
    array = cg.CGWindowListCopyWindowInfo(1, 0)  # on screen only, every window
    windows = []
    for index in range(cf.CFArrayGetCount(array)):
        entry = cf.CFArrayGetValueAtIndex(array, index)
        get = lambda key: cf.CFDictionaryGetValue(entry, KEYS[key])
        name = ctypes.create_string_buffer(256)
        owner = get("kCGWindowOwnerName")
        cf.CFStringGetCString(owner, name, 256, UTF8) if owner else None
        rect = CGRect()
        cg.CGRectMakeWithDictionaryRepresentation(get("kCGWindowBounds"), ctypes.byref(rect))
        windows.append(
            (
                _number(get("kCGWindowOwnerPID"), 3, ctypes.c_int32),
                name.value.decode(errors="replace"),
                _number(get("kCGWindowLayer"), 3, ctypes.c_int32),
                _number(get("kCGWindowAlpha"), 13, ctypes.c_double),
                rect,
            )
        )
    cf.CFRelease(array)
    return windows


def visible_fraction(pid):
    """What the window server says about `pid`'s big window: the share that no other
    window covers, what covers the rest, and where the window is (None if it is not on screen)."""
    windows = on_screen_windows()
    ours = [(i, w) for i, w in enumerate(windows) if w[0] == pid and w[4].w >= 600 and w[4].h >= 400]
    if not ours:
        return 0.0, ["(a janela não está na tela)"], None
    index, (_, _, _, _, rect) = max(ours, key=lambda item: item[1][4].w * item[1][4].h)
    # Layers from 20 up are the Dock's invisible full-screen window, the menu bar and the like.
    above = [w for w in windows[:index] if w[0] != pid and w[3] > 0.05 and w[2] < 20 and w[4].w > 8 and w[4].h > 8]
    cols, rows = 24, 16
    seen, coverers = 0, set()
    for i in range(cols):
        for j in range(rows):
            x, y = rect.x + (i + 0.5) * rect.w / cols, rect.y + (j + 0.5) * rect.h / rows
            cover = next((w for w in above if w[4].x <= x < w[4].x + w[4].w and w[4].y <= y < w[4].y + w[4].h), None)
            if cover is None:
                seen += 1
            else:
                coverers.add(cover[1])
    return seen / (cols * rows), sorted(coverers), rect


class PointerWatch(threading.Thread):
    """Samples the mouse pointer ten times a second while a run lasts.

    A pointer moving over a window makes any toolkit redraw it, which is not what
    the idle window is meant to measure; the runs where that happened are thrown away.
    """

    def __init__(self):
        super().__init__(daemon=True)
        self.samples = []  # (monotonic seconds, x, y)
        self.done = threading.Event()

    def run(self):
        while not self.done.is_set():
            event = cg.CGEventCreate(None)
            point = cg.CGEventGetLocation(event)
            cf.CFRelease(event)
            self.samples.append((time.monotonic(), point.x, point.y))
            self.done.wait(0.1)


def pointer_moved_over(samples, start, end, rect):
    """Did the pointer move while on the window, or cross its edge, between `start` and `end`?"""
    if rect is None:
        return False
    inside = lambda x, y: rect.x <= x < rect.x + rect.w and rect.y <= y < rect.y + rect.h
    during = [sample for sample in samples if start - 0.1 <= sample[0] <= end]
    return any(
        (x0, y0) != (x1, y1) and (inside(x0, y0) or inside(x1, y1))
        for (_, x0, y0), (_, x1, y1) in zip(during, during[1:])
    )


# -- one run --------------------------------------------------------------------------


def parse_size(text):
    number, unit = re.match(r"([\d.]+)\s*([KMG]?)B", text).groups()
    return float(number) * {"": 1, "K": 1024, "M": MIB, "G": 1024 * MIB}[unit]


def footprint_breakdown(pid):
    """The biggest dirty categories, as `footprint` prints them."""
    try:
        text = subprocess.run(["footprint", "-p", str(pid)], capture_output=True, text=True, timeout=20).stdout
    except (OSError, subprocess.SubprocessError):
        return []
    rows = []
    for line in text.splitlines():
        match = re.match(r"\s*([\d.]+ [KMG]?B)\s+[\d.]+ [KMG]?B\s+[\d.]+ [KMG]?B\s+\d+\s+(\S.*)$", line)
        if match:
            rows.append((match.group(2).strip(), parse_size(match.group(1))))
    return sorted(rows, key=lambda row: -row[1])[:6]


def run_once(command, scenario, exit_after=EXIT_AFTER, breakdown=False, closing=(), at=WINDOW_AT):
    # `closed` is `chat` with the window let go of at 4 s: what stays resident when it is closed.
    name, extra = ("chat", list(closing)) if scenario == "closed" else (scenario, [])
    with tempfile.TemporaryFile("w+") as errors:
        process = subprocess.Popen(
            command + ["--scenario", name, "--exit-after", str(exit_after), "--float", "--at", at] + extra,
            stdout=subprocess.PIPE,
            stderr=errors,
            text=True,
        )
        run = {"checkpoints": {}, "counters": {}, "visible": {}, "coverers": set(), "arrived": {}}
        rects = {}
        watch = PointerWatch()
        watch.start()
        for line in process.stdout:
            try:
                event = json.loads(line)
            except ValueError:
                continue
            kind = event["event"]
            if kind == "first_frame":
                run["first_frame_ms"] = event["ms"]
            elif kind == "opened":
                run["checksum"] = event["checksum"]
            elif kind == "cpu":
                t = int(event["t"])
                run["arrived"][t] = time.monotonic()
                run["checkpoints"][t] = event
                run["counters"][t] = kernel_counters(process.pid)
                run["visible"][t], covering, where = visible_fraction(process.pid)
                run["coverers"].update(covering)
                rects[t] = where
                if t == 2 and where is not None:
                    run["display_hz"] = display_refresh_hz(where)
                if t == 18 and breakdown:
                    run["breakdown"] = footprint_breakdown(process.pid)
        process.wait()
        watch.done.set()
        if 10 in run["arrived"] and 18 in run["arrived"]:
            run["pointer_moved"] = pointer_moved_over(watch.samples, run["arrived"][10], run["arrived"][18], rects.get(10))
        if 2 in run["arrived"] and 8 in run["arrived"]:
            run["pointer_moved_scroll"] = pointer_moved_over(watch.samples, run["arrived"][2], run["arrived"][8], rects.get(2))
        errors.seek(0)
        run["stderr"] = errors.read()[-2000:]
    return run


DISCARDED = {"incompleta": 0, "coberta": 0, "ponteiro": 0}


def problems(run, closed=False, scrolling=False):
    """What makes a run unusable, as (kind, explanation) pairs."""
    found = []
    # With the window closed on purpose, only the first checkpoint has a window to look at.
    seen = [fraction for t, fraction in run["visible"].items() if t <= 2 or not closed]
    if not all(t in run["checkpoints"] for t in (2, 8, 10, 18)):
        found.append(("incompleta", f"incompleta; o programa disse: {run['stderr'].strip()[-300:]}"))
    elif min(seen) < MIN_VISIBLE:
        covered_by = ", ".join(sorted(run["coverers"])) or "?"
        found.append(("coberta", f"janela só {min(seen):.0%} visível (coberta por: {covered_by})"))
    if run.get("pointer_moved") and not closed:
        found.append(("ponteiro", "o ponteiro do mouse se mexeu sobre a janela no período parado"))
    if run.get("pointer_moved_scroll") and scrolling:
        found.append(("ponteiro", "o ponteiro do mouse se mexeu sobre a janela durante a rolagem"))
    return found


def run_valid(command, scenario, **kwargs):
    for attempt in range(1, ATTEMPTS + 1):
        run = run_once(command, scenario, **kwargs)
        found = problems(run, closed=(scenario == "closed"), scrolling=(scenario == "scroll"))
        if not found:
            run["attempts"] = attempt
            return run
        for kind, _ in found:
            DISCARDED[kind] += 1
        print(f"    execução descartada ({'; '.join(text for _, text in found)})", file=sys.stderr, flush=True)
    return None


def cpu_percent(run, start, end):
    first, last = run["checkpoints"][start], run["checkpoints"][end]
    used = (last["user_us"] + last["sys_us"]) - (first["user_us"] + first["sys_us"])
    return used / 1e6 / (end - start) * 100


def summarize(run):
    at_end = run["counters"][18]
    return {
        "first_frame_ms": run.get("first_frame_ms"),
        "footprint_mib": at_end["footprint"] / MIB,
        "peak_footprint_mib": at_end["peak_footprint"] / MIB,
        "rss_mib": at_end["resident"] / MIB,
        "idle_cpu_ms": cpu_percent(run, 10, 18) / 100 * 8 * 1000,
        "scroll_cpu_pct": cpu_percent(run, 2, 8),
        "scroll_frames": run["checkpoints"][8]["frames"] - run["checkpoints"][2]["frames"],
        "idle_frames": run["checkpoints"][18]["frames"] - run["checkpoints"][10]["frames"],
        "display_hz": run.get("display_hz"),
        "min_visible": min(run["visible"].values()),
        "idle_frames_note": "frames while idle; non-zero means the window was still redrawing",
        "attempts": run["attempts"],
        "checksum": run.get("checksum"),
    }


def median(values):
    values = [value for value in values if value is not None]
    return statistics.median(values) if values else None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--reps", type=int, default=3, help="runs per configuration (default 3)")
    parser.add_argument("--only", help="only the program with exactly this label")
    parser.add_argument("--json", default=f"{ROOT}/results.json", help="where to save every run")
    parser.add_argument("--scenarios", help="only these scenarios, separated by commas (e.g. scroll)")
    parser.add_argument(
        "--at", default=WINDOW_AT, help="where windows open, X,Y in points from the main display's top left corner"
    )
    args = parser.parse_args()

    results = {}
    for label, command, scenarios, closing in PROGRAMS:
        if args.only and args.only.lower() != label.lower():
            continue
        if not os.path.exists(command[0]):
            sys.exit(f"missing {command[0]}: build the prototype first (see README.md)")
        if args.scenarios and not set(scenarios) & set(args.scenarios.split(",")):
            continue
        print(f"[{label}] warm-up", file=sys.stderr, flush=True)
        run_once(command, "list", exit_after=4, at=args.at)  # the first launch compiles shaders and warms caches
        for scenario in scenarios:
            if args.scenarios and scenario not in args.scenarios.split(","):
                continue
            runs = []
            for rep in range(args.reps):
                load = os.getloadavg()[0]
                print(f"[{label}] {scenario} #{rep + 1} (load {load:.2f})", file=sys.stderr, flush=True)
                run = run_valid(command, scenario, breakdown=(rep == 0), closing=closing, at=args.at)
                if run is None:
                    print(f"[{label}] {scenario} #{rep + 1}: sem execução válida em {ATTEMPTS} tentativas", file=sys.stderr, flush=True)
                    continue
                runs.append({"summary": summarize(run), "breakdown": run.get("breakdown", []), "load": load})
            results[f"{label}|{scenario}"] = {"binary_bytes": os.path.getsize(command[0]), "runs": runs, "wanted": args.reps}
            with open(args.json, "w") as out:  # kept as it goes: a long run should not lose what it has
                json.dump(results, out, indent=1)

    with open(args.json, "w") as out:
        json.dump(results, out, indent=1)

    columns = [  # (field, header, format, only measured while scrolling)
        ("first_frame_ms", "abre (ms)", "{:.0f}", False),
        ("footprint_mib", "memória (MiB)", "{:.1f}", False),
        ("peak_footprint_mib", "pico (MiB)", "{:.1f}", False),
        ("rss_mib", "RSS (MiB)", "{:.1f}", False),
        ("idle_cpu_ms", "CPU parado (ms em 8 s)", "{:.0f}", False),
        ("scroll_cpu_pct", "CPU rolando (% de 1 núcleo)", "{:.0f}", True),
        ("scroll_frames", "quadros rolando", "{:.0f}", True),
        ("display_hz", "tela (Hz)", "{:.0f}", True),
    ]
    print()
    print("| programa | cenário | " + " | ".join(name for _, name, _, _ in columns) + " |")
    print("| --- | --- | " + " | ".join("---" for _ in columns) + " |")
    checksums = set()
    for key, data in results.items():
        label, scenario = key.split("|")
        summaries = [run["summary"] for run in data["runs"]]
        if not summaries:
            print(f"| {label} | {scenario} | " + " | ".join("sem execução válida" for _ in columns) + " |")
            continue
        cells = []
        for field, _, fmt, scroll_only in columns:
            value = median(s[field] for s in summaries) if (scenario == "scroll" or not scroll_only) else None
            cells.append("–" if value is None else fmt.format(value))
        flag = "" if len(summaries) == data["wanted"] else f" ({len(summaries)} de {data['wanted']} execuções)"
        print(f"| {label} | {scenario}{flag} | " + " | ".join(cells) + " |")
        checksums.update(s["checksum"] for s in summaries if s["checksum"])
    print()
    print(f"mensagens idênticas em todos os programas: {'sim' if len(checksums) == 1 else 'NÃO: ' + str(checksums)}")
    print(
        "execuções descartadas e repetidas: "
        f"{DISCARDED['coberta']} por janela coberta, {DISCARDED['ponteiro']} por ponteiro sobre a janela, "
        f"{DISCARDED['incompleta']} incompletas"
    )
    for key, data in results.items():
        label, scenario = key.split("|")
        spread = [run["summary"]["footprint_mib"] for run in data["runs"]]
        if spread:
            print(f"variação da memória, {label} / {scenario}: {min(spread):.1f} a {max(spread):.1f} MiB")
    for key, data in results.items():
        label, scenario = key.split("|")
        if scenario == "chat" and data["runs"]:
            top = ", ".join(f"{name} {size / MIB:.1f}" for name, size in data["runs"][0]["breakdown"][:5])
            print(f"maiores categorias de memória, {label}: {top}")
    for label, command, _, _ in PROGRAMS:
        if os.path.exists(command[0]):
            print(f"binário, {label}: {os.path.getsize(command[0]) / MIB:.1f} MiB")


if __name__ == "__main__":
    main()
