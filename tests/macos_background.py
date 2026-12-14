"""Observe macOS activation during isolated desktop tests without taking focus."""

import ctypes
from contextlib import contextmanager
from functools import lru_cache
import threading
import time


class Accessibility:
    def __init__(self):
        self.ax = ctypes.CDLL("/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices")
        self.cf = ctypes.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
        pointer = ctypes.c_void_p
        integer = ctypes.c_int
        index = ctypes.c_long
        for library, name, result, args in (
            (self.ax, "AXUIElementCreateSystemWide", pointer, []),
            (self.ax, "AXUIElementCreateApplication", pointer, [integer]),
            (self.ax, "AXUIElementCopyAttributeValue", integer, [pointer, pointer, ctypes.POINTER(pointer)]),
            (self.ax, "AXUIElementPerformAction", integer, [pointer, pointer]),
            (self.ax, "AXUIElementGetPid", integer, [pointer, ctypes.POINTER(integer)]),
            (self.cf, "CFRelease", None, [pointer]),
            (self.cf, "CFArrayGetCount", index, [pointer]),
            (self.cf, "CFArrayGetValueAtIndex", pointer, [pointer, index]),
            (self.cf, "CFStringCreateWithCString", pointer, [pointer, ctypes.c_char_p, ctypes.c_uint]),
            (self.cf, "CFStringGetCString", ctypes.c_bool, [pointer, ctypes.c_char_p, index, ctypes.c_uint]),
        ):
            function = getattr(library, name)
            function.restype = result
            function.argtypes = args

    @lru_cache(maxsize=None)
    def string(self, name):
        return self.cf.CFStringCreateWithCString(None, name.encode(), 0x08000100)

    @contextmanager
    def attribute(self, element, name):
        result = ctypes.c_void_p()
        status = self.ax.AXUIElementCopyAttributeValue(element, self.string(name), ctypes.byref(result))
        try:
            yield result.value if status == 0 else None
        finally:
            if result.value:
                self.cf.CFRelease(result)

    def keyboard_pid(self, frontmost_pid):
        def focused_pid(element, attribute):
            with self.attribute(element, attribute) as focused:
                pid = ctypes.c_int()
                if focused and self.ax.AXUIElementGetPid(focused, ctypes.byref(pid)) == 0:
                    return pid.value
                return 0

        system = self.ax.AXUIElementCreateSystemWide()
        try:
            pid = focused_pid(system, "AXFocusedApplication")
        finally:
            self.cf.CFRelease(system)
        if pid or frontmost_pid <= 0:
            return pid
        app = self.ax.AXUIElementCreateApplication(frontmost_pid)
        try:
            return focused_pid(app, "AXFocusedUIElement")
        finally:
            self.cf.CFRelease(app)

    def elements(self, pid):
        def visit(element):
            with self.attribute(element, "AXIdentifier") as identifier:
                if identifier:
                    value = ctypes.create_string_buffer(512)
                    if self.cf.CFStringGetCString(identifier, value, len(value), 0x08000100):
                        yield value.value.decode(), element
            with self.attribute(element, "AXChildren") as children:
                if children:
                    for index in range(self.cf.CFArrayGetCount(children)):
                        yield from visit(self.cf.CFArrayGetValueAtIndex(children, index))

        app = self.ax.AXUIElementCreateApplication(pid)
        try:
            yield from visit(app)
        finally:
            self.cf.CFRelease(app)

    def press(self, element):
        status = self.ax.AXUIElementPerformAction(element, self.string("AXPress"))
        assert status == 0, f"AXPress failed ({status})"


def pointer_reader():
    class Point(ctypes.Structure):
        _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]

    cg = ctypes.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
    cf = ctypes.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
    cg.CGEventCreate.argtypes = cf.CFRelease.argtypes = [ctypes.c_void_p]
    cg.CGEventCreate.restype = ctypes.c_void_p
    cg.CGEventGetLocation.argtypes = [ctypes.c_void_p]
    cg.CGEventGetLocation.restype = Point

    def read():
        event = cg.CGEventCreate(None)
        try:
            point = cg.CGEventGetLocation(event)
            return point.x, point.y
        finally:
            cf.CFRelease(event)

    return read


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
        self.read_pointer = pointer_reader()
        self.accessibility = Accessibility()
        self.stop = threading.Event()
        self.lock = threading.Lock()
        self.observed = set()
        self.keyboard = set()
        self.pointer = set()
        self.test_pids = set()
        self.samples = 0
        self.missing = 0
        self.missing_keyboard = 0
        self.max_gap = 0.0
        self.first_sample = self.last_sample = None
        self.error = None
        self.thread = threading.Thread(target=self.sample_until_done)

    def sample(self):
        with self.lock:
            pid = self.read_pid()
            keyboard = self.accessibility.keyboard_pid(pid)
            self.pointer.add(self.read_pointer())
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
            if keyboard > 0:
                self.keyboard.add(keyboard)
            else:
                self.missing_keyboard += 1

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
            keyboard_tests = self.keyboard & self.test_pids
        if foreground_tests:
            raise AssertionError(f"Isolated test PIDs became frontmost: {sorted(foreground_tests)}")
        if keyboard_tests:
            raise AssertionError(f"Isolated test PIDs took keyboard focus: {sorted(keyboard_tests)}")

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
            f"{len(self.observed & self.test_pids)} test PIDs frontmost, "
            f"{len(self.keyboard & self.test_pids)} test PIDs with keyboard focus, "
            f"{len(self.observed)} foreground PIDs, {len(self.keyboard)} keyboard PIDs "
            f"({self.missing_keyboard} samples without a keyboard PID), "
            f"{len(self.pointer)} pointer positions.",
            flush=True,
        )
        self.check()
