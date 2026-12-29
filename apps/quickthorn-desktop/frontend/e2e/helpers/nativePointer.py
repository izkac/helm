"""Real XTest input, restricted to the exact fixture process's GTK window."""
import ctypes as C
import json
import subprocess
import sys
import time

def window_for(pid, title):
    """The X window titled `title` (quoted, as xwininfo prints it) owned by `pid`."""
    for line in subprocess.check_output(["xwininfo", "-root", "-tree"], text=True).splitlines():
        if title not in line:
            continue
        candidate = line.strip().split()[0]
        owner = subprocess.check_output(["xprop", "-id", candidate, "_NET_WM_PID"], text=True)
        if owner.strip().endswith("= " + str(pid)):
            return int(candidate, 16)
    return None

args = json.loads(sys.argv[1])
window = window_for(args["pid"], '"Quickthorn"')
if window is None:
    raise RuntimeError("The exact fixture window is unavailable")
x = C.CDLL("libX11.so.6")
xt = C.CDLL("libXtst.so.6")
x.XOpenDisplay.argtypes = [C.c_char_p]
x.XOpenDisplay.restype = C.c_void_p
d = x.XOpenDisplay(None)
if not d:
    raise RuntimeError("The X11 display is unavailable")
x.XDefaultRootWindow.argtypes = [C.c_void_p]
x.XDefaultRootWindow.restype = C.c_ulong
x.XFlush.argtypes = [C.c_void_p]
x.XCloseDisplay.argtypes = [C.c_void_p]
x.XRaiseWindow.argtypes = [C.c_void_p, C.c_ulong]
x.XSetInputFocus.argtypes = [C.c_void_p, C.c_ulong, C.c_int, C.c_ulong]
x.XTranslateCoordinates.argtypes = [C.c_void_p, C.c_ulong, C.c_ulong, C.c_int, C.c_int, C.POINTER(C.c_int), C.POINTER(C.c_int), C.POINTER(C.c_ulong)]
ox, oy, child = C.c_int(), C.c_int(), C.c_ulong()
x.XTranslateCoordinates(d, window, x.XDefaultRootWindow(d), 0, 0, C.byref(ox), C.byref(oy), C.byref(child))
xt.XTestFakeMotionEvent.argtypes = [C.c_void_p, C.c_int, C.c_int, C.c_int, C.c_ulong]
xt.XTestFakeButtonEvent.argtypes = [C.c_void_p, C.c_uint, C.c_int, C.c_ulong]
xt.XTestFakeKeyEvent.argtypes = [C.c_void_p, C.c_uint, C.c_int, C.c_ulong]
x.XStringToKeysym.argtypes = [C.c_char_p]
x.XStringToKeysym.restype = C.c_ulong
x.XKeysymToKeycode.argtypes = [C.c_void_p, C.c_ulong]
x.XKeysymToKeycode.restype = C.c_uint

def key(name, down):
    xt.XTestFakeKeyEvent(d, x.XKeysymToKeycode(d, x.XStringToKeysym(name.encode())), down, 0)

def modifiers():
    key("Alt_L", args.get("altKey", False))
    key("Shift_L", args.get("shiftKey", False))
    key("Control_L", args.get("ctrlKey", False))

def move(point):
    scale = args.get("scale", 1)
    xt.XTestFakeMotionEvent(d, -1, round(ox.value + point[0] * scale), round(oy.value + point[1] * scale), 0)
    x.XFlush(d)

def move_root(point):
    xt.XTestFakeMotionEvent(d, -1, round(point[0]), round(point[1]), 0)
    x.XFlush(d)

phase = args["phase"]
button = int(args.get("button", 1))
keep_down = False
skip_extra_up = False
try:
    if phase == "begin":
        x.XRaiseWindow(d, window)
        x.XSetInputFocus(d, window, 1, 0)
        modifiers()
        move(args["source"])
        time.sleep(.1)
        xt.XTestFakeButtonEvent(d, 1, True, 0)
        x.XFlush(d)
        time.sleep(.1)
        a, b = args["source"], args["target"]
        for step in range(1, 36):
            move([a[0] + (b[0] - a[0]) * step / 35, a[1] + (b[1] - a[1]) * step / 35])
            time.sleep(.025)
        keep_down = True
    elif phase == "external":
        # A foreign X client (the e2e-only `e2e_drag_source` example) is the
        # drag source; Quickthorn is only the destination. Press inside that window
        # at `source` (its own unscaled pixels), cross the root window into
        # Quickthorn's `target` (Quickthorn-relative, scaled like the other phases), and
        # keep the button down so `over`/`drop`/`end` finish the gesture.
        source_window = window_for(args["sourcePid"], '"quickthorn-e2e-drag-source"')
        if source_window is None:
            raise RuntimeError("The external drag source window is unavailable")
        sx, sy = C.c_int(), C.c_int()
        x.XTranslateCoordinates(d, source_window, x.XDefaultRootWindow(d), 0, 0, C.byref(sx), C.byref(sy), C.byref(child))
        g_root, g_x, g_y = C.c_ulong(), C.c_int(), C.c_int()
        g_width, g_height, g_border, g_depth = C.c_uint(), C.c_uint(), C.c_uint(), C.c_uint()
        x.XGetGeometry.argtypes = [C.c_void_p, C.c_ulong, C.POINTER(C.c_ulong), C.POINTER(C.c_int), C.POINTER(C.c_int), C.POINTER(C.c_uint), C.POINTER(C.c_uint), C.POINTER(C.c_uint), C.POINTER(C.c_uint)]
        x.XGetGeometry(d, source_window, C.byref(g_root), C.byref(g_x), C.byref(g_y), C.byref(g_width), C.byref(g_height), C.byref(g_border), C.byref(g_depth))
        scale = args.get("scale", 1)
        start = [sx.value + args["source"][0], sy.value + args["source"][1]]
        end = [ox.value + args["target"][0] * scale, oy.value + args["target"][1] * scale]
        if sx.value <= end[0] < sx.value + g_width.value and sy.value <= end[1] < sy.value + g_height.value:
            raise RuntimeError("The drop point is covered by the external drag source window")
        x.XRaiseWindow(d, source_window)
        modifiers()
        move_root(start)
        time.sleep(.15)
        xt.XTestFakeButtonEvent(d, 1, True, 0)
        x.XFlush(d)
        time.sleep(.1)
        # Past GTK's drag threshold inside the source window first.
        for step in range(1, 7):
            move_root([start[0] + step * 3, start[1]])
            time.sleep(.03)
        a = [start[0] + 18, start[1]]
        for step in range(1, 51):
            move_root([a[0] + (end[0] - a[0]) * step / 50, a[1] + (end[1] - a[1]) * step / 50])
            time.sleep(.025)
        time.sleep(.2)
        keep_down = True
    elif phase == "dwell":
        duration = args["durationMs"]
        if not isinstance(duration, (int, float)) or not 0 <= duration <= 10000:
            raise ValueError("Native dwell must be between 0 and 10000 ms")
        # No motion, modifier or button events: this proves elapsed hover.
        started = time.monotonic()
        time.sleep(duration / 1000)
        print(json.dumps({"requestedMs": duration, "elapsedMs": (time.monotonic() - started) * 1000}))
        keep_down = True
    elif phase in ("over", "waypoint"):
        modifiers()
        move([args["target"][0] + 1, args["target"][1]])
        move(args["target"])
        time.sleep(.1)
        keep_down = True
    elif phase == "drop":
        modifiers()
        move(args["target"])
        time.sleep(.1)
    elif phase == "click":
        x.XRaiseWindow(d, window)
        x.XSetInputFocus(d, window, 1, 0)
        modifiers()
        move(args["target"])
        time.sleep(.1)
        xt.XTestFakeButtonEvent(d, button, True, 0)
        x.XFlush(d)
        time.sleep(.05)
    elif phase == "dblclick":
        # Two complete button cycles inside GTK/GDK double-click time
        # (typically 250–400ms). Playwright locator.dblclick is not a substitute.
        x.XRaiseWindow(d, window)
        x.XSetInputFocus(d, window, 1, 0)
        modifiers()
        move(args["target"])
        time.sleep(.15)
        for index in range(2):
            xt.XTestFakeButtonEvent(d, button, True, 0)
            x.XFlush(d)
            time.sleep(.05)
            xt.XTestFakeButtonEvent(d, button, False, 0)
            x.XFlush(d)
            if index == 0:
                time.sleep(.1)
        skip_extra_up = True
    elif phase == "key":
        x.XRaiseWindow(d, window)
        x.XSetInputFocus(d, window, 1, 0)
        modifiers()
        time.sleep(.05)
        for name in args.get("keys") or [args["key"]]:
            key(name, True)
            x.XFlush(d)
            time.sleep(.05)
            key(name, False)
            x.XFlush(d)
            time.sleep(.05)
    elif phase == "wheel":
        # XTest has no native wheel event; X11's convention (honored by GDK's
        # X11 backend) is button 4 = scroll up/away, button 5 = scroll
        # down/toward — one press+release per wheel "tick" at the target
        # point, no button held between ticks.
        x.XRaiseWindow(d, window)
        x.XSetInputFocus(d, window, 1, 0)
        modifiers()
        move(args["target"])
        time.sleep(.05)
        wheel_button = 5 if args.get("direction", "down") == "down" else 4
        for _ in range(int(args.get("ticks", 1))):
            xt.XTestFakeButtonEvent(d, wheel_button, True, 0)
            x.XFlush(d)
            time.sleep(.02)
            xt.XTestFakeButtonEvent(d, wheel_button, False, 0)
            x.XFlush(d)
            time.sleep(.02)
        skip_extra_up = True
    else:
        key("Escape", True)
        key("Escape", False)
finally:
    if not keep_down:
        if not skip_extra_up:
            xt.XTestFakeButtonEvent(d, button if phase in ("click", "dblclick") else 1, False, 0)
            x.XFlush(d)
        time.sleep(.25)
        key("Shift_L", False)
        key("Control_L", False)
        key("Alt_L", False)
    x.XFlush(d)
    x.XCloseDisplay(d)
