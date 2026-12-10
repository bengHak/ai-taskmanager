"""Observe macOS activation during isolated desktop tests without taking focus."""

import ctypes
import threading
import time


def frontmost_reader():
    ctypes.CDLL("/System/Library/Frameworks/AppKit.framework/AppKit")
    objc = ctypes.CDLL("/usr/lib/libobjc.A.dylib")
    pointer = ctypes.c_void_p
    objc.objc_getClass.argtypes = objc.sel_registerName.argtypes = [ctypes.c_char_p]
    objc.objc_getClass.restype = objc.sel_registerName.restype = pointer
    send_pointer = ctypes.CFUNCTYPE(pointer, pointer, pointer)(("objc_msgSend", objc))
    send_pid = ctypes.CFUNCTYPE(ctypes.c_int, pointer, pointer)(("objc_msgSend", objc))
    send_void = ctypes.CFUNCTYPE(None, pointer, pointer)(("objc_msgSend", objc))
    selector = objc.sel_registerName
    workspace = send_pointer(objc.objc_getClass(b"NSWorkspace"), selector(b"sharedWorkspace"))
    pool_class = objc.objc_getClass(b"NSAutoreleasePool")
    new_pool = selector(b"new")
    drain_pool = selector(b"drain")
    frontmost = selector(b"frontmostApplication")
    identifier = selector(b"processIdentifier")

    def read():
        pool = send_pointer(pool_class, new_pool)
        try:
            return send_pid(send_pointer(workspace, frontmost), identifier)
        finally:
            send_void(pool, drain_pool)

    return read


class ForegroundCheck:
    def __init__(self):
        self.read_pid = frontmost_reader()
        self.stop = threading.Event()
        self.lock = threading.Lock()
        self.observed = set()
        self.test_pids = set()
        self.samples = 0
        self.missing = 0
        self.max_gap = 0.0
        self.first_sample = self.last_sample = None
        self.error = None
        self.thread = threading.Thread(target=self.sample_until_done)

    def sample(self):
        with self.lock:
            pid = self.read_pid()
            instant = time.monotonic()
            if self.first_sample is None:
                self.first_sample = instant
            if self.last_sample is not None:
                self.max_gap = max(self.max_gap, instant - self.last_sample)
            self.last_sample = instant
            self.samples += 1
            if pid > 0:
                self.observed.add(pid)
            else:
                self.missing += 1

    def sample_until_done(self):
        while not self.stop.wait(.02):
            try:
                self.sample()
            except Exception as error:
                self.error = error
                return

    def track(self, pid):
        # The process may have reached the foreground before Popen returned.
        self.test_pids.add(pid)
        self.check()

    def check(self):
        if self.error is not None:
            raise RuntimeError("Frontmost-app sampling failed") from self.error
        with self.lock:
            foreground_tests = self.observed & self.test_pids
        if foreground_tests:
            raise AssertionError(f"Isolated test PIDs became frontmost: {sorted(foreground_tests)}")

    def __enter__(self):
        self.sample()
        if not self.observed:
            raise RuntimeError("Cannot observe the frontmost macOS application")
        self.thread.start()
        return self

    def __exit__(self, *_):
        self.stop.set()
        self.thread.join()
        self.sample()
        print(
            f"Frontmost-app check: {self.samples} samples over "
            f"{self.last_sample - self.first_sample:.1f}s, "
            f"maximum interval {1000 * self.max_gap:.0f}ms, "
            f"{self.missing} without a PID, {len(self.test_pids)} tracked test PIDs, "
            f"{len(self.observed & self.test_pids)} test PIDs frontmost.",
            flush=True,
        )
        self.check()
