#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#include <stdbool.h>

static BOOL neverBecomeActive(id self, SEL _cmd) {
    (void)self;
    (void)_cmd;
    return NO;
}

// Without a key window AppKit has no default destination for the test
// driver's process-directed keyboard events. Forward only events delivered
// to this inactive QA application, never events from other applications.
static void routeBackgroundKeys(NSView *view) {
    static id monitor;
    if (monitor) [NSEvent removeMonitor:monitor];
    __weak NSView *target = view;
    monitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown | NSEventMaskKeyUp
        handler:^NSEvent *(NSEvent *event) {
            NSView *receiver = target;
            NSWindow *window = receiver.window;
            // AppKit can report active during delivery to a background PID.
            // Require that another process is actually in front.
            NSRunningApplication *front = NSWorkspace.sharedWorkspace.frontmostApplication;
            if (!window || NSApp.keyWindow || (event.window && event.window != window)
                || !front || front.processIdentifier == NSProcessInfo.processInfo.processIdentifier)
                return event;
            if (event.type == NSEventTypeKeyDown) [receiver keyDown:event];
            else [receiver keyUp:event];
            return nil;
        }];
}

// GPUI's focus=false only affects initial ordering. Keep the native window
// ineligible for keyboard/main status for its entire lifetime, including AX
// drill-downs. Subclass just this instance, leaving other windows untouched.
bool aitm_show_passive_window(void *nativeView) {
    NSWindow *window = ((__bridge NSView *)nativeView).window;
    if (!window || window.visible || window.keyWindow || window.mainWindow) return false;
    static Class passive;
    Class base = object_getClass(window);
    if (!passive) {
        Class cls = objc_allocateClassPair(base, "AITMPassiveQAWindow", 0);
        if (!cls) return false;
        SEL selectors[] = { @selector(canBecomeKeyWindow), @selector(canBecomeMainWindow) };
        for (unsigned i = 0; i < 2; ++i) {
            SEL selector = selectors[i];
            Method original = class_getInstanceMethod(base, selector);
            if (!original || !class_addMethod(cls, selector, (IMP)neverBecomeActive,
                                              method_getTypeEncoding(original))) {
                objc_disposeClassPair(cls);
                return false;
            }
        }
        objc_registerClassPair(cls);
        passive = cls;
    }
    if (class_getSuperclass(passive) != base) return false;
    object_setClass(window, passive);
    // GPUI looks up its window state on its own class during deallocation.
    // Restore that class once this passive window has begun closing.
    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    __block __weak id observer;
    observer = [center addObserverForName:NSWindowWillCloseNotification object:window queue:nil
                               usingBlock:^(NSNotification *note) {
        [NSNotificationCenter.defaultCenter removeObserver:observer];
        if (object_getClass(note.object) == passive) object_setClass(note.object, base);
    }];
    window.ignoresMouseEvents = YES;
    window.collectionBehavior |= NSWindowCollectionBehaviorIgnoresCycle;
    if (window.canBecomeKeyWindow || window.canBecomeMainWindow || !window.ignoresMouseEvents)
        return false;
    [window orderBack:nil];
    routeBackgroundKeys((__bridge NSView *)nativeView);
    return !window.keyWindow && !window.mainWindow && !NSApp.active;
}
