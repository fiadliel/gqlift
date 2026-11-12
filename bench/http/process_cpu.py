"""Cumulative server process CPU counters, including all threads, without ps smoothing."""

import ctypes
from dataclasses import dataclass
import os
from pathlib import Path
import sys


@dataclass(frozen=True)
class Sample:
    user_ns: int
    system_ns: int
    identity: str
    source: str


def linux_sample(raw, ticks):
    # comm is parenthesized and may itself contain spaces or closing parentheses.
    fields = raw[raw.rindex(")") + 2:].split()
    return Sample(int(fields[11]) * 1_000_000_000 // ticks,
                  int(fields[12]) * 1_000_000_000 // ticks,
                  fields[19], "Linux /proc/PID/stat")


def read(pid):
    if sys.platform.startswith("linux"):
        return linux_sample(Path("/proc/%d/stat" % pid).read_text(), os.sysconf("SC_CLK_TCK"))
    if sys.platform == "darwin":
        # RUSAGE_INFO_V0 from Darwin sys/resource.h. CPU fields use Mach absolute
        # time units; convert using this machine's timebase (not always 1:1).
        class RusageInfo(ctypes.Structure):
            _fields_ = [("uuid", ctypes.c_uint8 * 16)] + [
                (name, ctypes.c_uint64) for name in (
                    "user", "system", "idle_wakeups", "interrupt_wakeups", "pageins",
                    "wired", "resident", "footprint", "start", "exit")]
        library = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
        library.proc_pid_rusage.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_void_p]
        library.proc_pid_rusage.restype = ctypes.c_int
        info = RusageInfo()
        if library.proc_pid_rusage(pid, 0, ctypes.byref(info)) != 0:
            error = ctypes.get_errno()
            raise OSError(error, os.strerror(error), "proc_pid_rusage(%d)" % pid)
        class Timebase(ctypes.Structure):
            _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]
        system = ctypes.CDLL(None)
        system.mach_timebase_info.argtypes = [ctypes.POINTER(Timebase)]
        system.mach_timebase_info.restype = ctypes.c_int
        timebase = Timebase()
        if system.mach_timebase_info(ctypes.byref(timebase)) != 0 or timebase.denom == 0:
            raise RuntimeError("cannot read Mach CPU timebase")
        return Sample(info.user * timebase.numer // timebase.denom,
                      info.system * timebase.numer // timebase.denom,
                      str(info.start), "Darwin proc_pid_rusage v0 + mach_timebase_info")
    raise RuntimeError("Process CPU accounting requires macOS or Linux")


def delta(before, after, requests, duration):
    if before.identity != after.identity or before.source != after.source:
        raise RuntimeError("server process identity changed during measurement")
    user = after.user_ns - before.user_ns
    system = after.system_ns - before.system_ns
    if user < 0 or system < 0 or requests <= 0 or duration <= 0:
        raise ValueError("invalid CPU accounting interval")
    return {"source": before.source, "user_seconds": user / 1e9,
            "system_seconds": system / 1e9, "total_seconds": (user + system) / 1e9,
            "microseconds_per_request": (user + system) / 1000 / requests,
            "average_cores": (user + system) / 1e9 / duration,
            "scope": "server process, all threads; excludes generator; counters bracket timed generator invocation"}
