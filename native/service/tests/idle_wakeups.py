#!/usr/bin/env python3
"""The helper must sleep while it has nothing to do.

It used to poll its run loop every 3 ms: around 270 wake-ups a second for as long as the Mac was
on. This starts it in the hardware-prohibited test mode, leaves it alone and counts the wake-ups
the kernel charged to it (proc_pid_rusage, no root needed).
"""
import ctypes
import json
import pathlib
import socket
import subprocess
import sys
import tempfile
import time

LIMIT_PER_SECOND = 25
SECONDS = 5

libc = ctypes.CDLL("/usr/lib/libSystem.B.dylib", use_errno=True)


def wakeups(pid):
    buf = (ctypes.c_uint64 * 64)()
    if libc.proc_pid_rusage(pid, 4, ctypes.byref(buf)) != 0:
        raise OSError(ctypes.get_errno(), "proc_pid_rusage failed")
    # rusage_info_v4: a 16-byte uuid, then user time, system time, package idle wake-ups, interrupt wake-ups.
    return buf[4] + buf[5]


binary = pathlib.Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory(prefix="uk-idle-") as temp:
    path = str(pathlib.Path(temp) / "helper.sock")
    process = subprocess.Popen([str(binary), "--test-socket", path], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        for _ in range(100):
            if pathlib.Path(path).exists():
                break
            if process.poll() is not None:
                raise AssertionError(process.stderr.read().decode())
            time.sleep(0.02)
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
            client.settimeout(3)
            client.connect(path)
            client.sendall(json.dumps({"version": 1, "command": "status"}).encode() + b"\n")
            assert json.loads(client.makefile("rb").readline())["ok"]
        time.sleep(1)  # Let the start-up work settle.
        before, started = wakeups(process.pid), time.monotonic()
        time.sleep(SECONDS)
        rate = (wakeups(process.pid) - before) / (time.monotonic() - started)
        assert process.poll() is None, "the helper must still be running"
        assert rate < LIMIT_PER_SECOND, f"the idle helper woke {rate:.1f} times a second (limit {LIMIT_PER_SECOND})"
        print(f"Idle wake-ups passed: {rate:.1f} a second (limit {LIMIT_PER_SECOND}).")
    finally:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
