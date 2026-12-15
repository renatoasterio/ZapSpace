#!/usr/bin/env python3
"""Has zapspace-whisper write sounds down and checks what it says.

    scripts/check-whisper.py <path to zapspace-whisper> [--cache <folder>]

It brings the speech model from the address the window itself brings it from (read from
crates/zapspace-ui/src/speech.rs, with its size and SHA-256, so that the three are tried
as they are shipped) and a few seconds of speech in English that whisper.cpp publishes
with its source. Then it runs the helper the way the window does (see
crates/zapspace-whisper/src/main.rs) and fails unless the speech is written down in the
language it is spoken in, a tone gives no words, and a missing model and a file that is
no sound are told apart. Used by the Linux and Windows workflows against the installed
helper; what it brings is kept in --cache between runs.
"""
import hashlib
import math
import pathlib
import re
import struct
import subprocess
import sys
import tempfile
import time
import urllib.request
import wave

HERE = pathlib.Path(__file__).resolve().parent
SPEECH = HERE.parent / "crates" / "zapspace-ui" / "src" / "speech.rs"

# "And so my fellow Americans, ask not what your country can do for you...": a recording in
# the public domain, as whisper.cpp 1.8.3 (the version the helper is built from) carries it.
SAMPLE = "https://raw.githubusercontent.com/ggml-org/whisper.cpp/v1.8.3/samples/jfk.wav"
SAMPLE_SHA256 = "59dfb9a4acb36fe2a2affc14bacbee2920ff435cb13cc314a08c13f66ba7860e"


def shipped() -> tuple[str, int, str]:
    """The address, the size and the SHA-256 of the model, as the window has them."""
    source = SPEECH.read_text(encoding="utf-8")
    address = re.search(r'const ADDRESS: &str =\s*"((?:[^"\\]|\\\s*)*)";', source).group(1)
    address = re.sub(r"\\\s*", "", address)
    size = int(re.search(r"const SIZE: u64 = ([0-9_]+);", source).group(1).replace("_", ""))
    digest = re.search(r'const SHA256: &str = "([0-9a-f]{64})";', source).group(1)
    return address, size, digest


def sha256(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for block in iter(lambda: file.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def bring(address: str, to: pathlib.Path, digest: str, size: int | None = None) -> None:
    """Downloads `address` to `to`, unless what is there is already what is wanted."""
    if not (to.is_file() and sha256(to) == digest):
        print(f"bringing {to.name}", flush=True)
        request = urllib.request.Request(address, headers={"User-Agent": "ZapSpace-check"})
        part = to.with_name(to.name + ".part")
        with urllib.request.urlopen(request, timeout=60) as answer, part.open("wb") as file:
            for block in iter(lambda: answer.read(1 << 20), b""):
                file.write(block)
        part.replace(to)
    if size is not None and to.stat().st_size != size:
        raise SystemExit(f"{to.name} is {to.stat().st_size} bytes, not the {size} the window expects")
    if sha256(to) != digest:
        raise SystemExit(f"{to.name} is not the file the window expects: its SHA-256 is {sha256(to)}")


def tone(to: pathlib.Path) -> None:
    """Three seconds in which nobody speaks."""
    with wave.open(str(to), "wb") as file:
        file.setnchannels(1)
        file.setsampwidth(2)
        file.setframerate(16000)
        samples = (int(9000 * math.sin(2 * math.pi * 440 * n / 16000)) for n in range(48000))
        file.writeframes(b"".join(struct.pack("<h", sample) for sample in samples))


def run(helper: str, *args: str) -> tuple[int, str, str]:
    started = time.monotonic()
    done = subprocess.run([helper, *args], capture_output=True, timeout=600)
    out, err = done.stdout.decode("utf-8"), done.stderr.decode("utf-8").strip()
    print(f"  {done.returncode} in {time.monotonic() - started:.1f} s", flush=True)
    return done.returncode, out, err


def main() -> int:
    args = sys.argv[1:]
    if not args:
        print(__doc__)
        return 2
    helper = args[0]
    cache = pathlib.Path(args[args.index("--cache") + 1]) if "--cache" in args else pathlib.Path(tempfile.mkdtemp())
    cache.mkdir(parents=True, exist_ok=True)

    address, size, digest = shipped()
    model = cache / address.rsplit("/", 1)[1]
    bring(address, model, digest, size)
    speech = cache / "jfk.wav"
    bring(SAMPLE, speech, SAMPLE_SHA256)
    failures = []

    def check(what: str, ok: bool, seen: object) -> None:
        print(f"{'ok  ' if ok else 'FAIL'} {what}", flush=True)
        if not ok:
            failures.append(f"{what}: {seen!r}")

    with tempfile.TemporaryDirectory() as scratch:
        scratch = pathlib.Path(scratch)

        print("speech, with the language to be chosen")
        status, out, err = run(helper, "--model", str(model), str(speech), "pt-BR", "en-US")
        language, _, words = out.partition("\n")
        check("it is written down", status == 0 and "country" in words.lower(), (status, err, len(words)))
        check("in the language it is spoken in", language.strip() == "en-US", language)

        print("speech, with one language")
        status, out, err = run(helper, "--model", str(model), str(speech), "en-US")
        check("it is written down", status == 0 and "fellow americans" in out.lower(), (status, err, len(out)))

        print("a tone")
        silent = scratch / "tone.wav"
        tone(silent)
        status, out, err = run(helper, "--model", str(model), str(silent), "pt-BR", "en-US")
        check("no words are made up for it", status == 0 and out.strip() == "", (status, err, out))

        print("a model that is not there")
        status, out, err = run(helper, "--model", str(scratch / "nowhere.bin"), str(speech), "pt-BR", "en-US")
        check("it says so", status == 4 and err == "no-model" and out == "", (status, err, out))

        print("a file that is no sound")
        words_file = scratch / "words.wav"
        words_file.write_text("these are words, not a sound")
        status, out, err = run(helper, "--model", str(model), str(words_file), "pt-BR", "en-US")
        check("it says so", status == 1 and err == "unreadable" and out == "", (status, err, out))

    for failure in failures:
        print(failure)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
