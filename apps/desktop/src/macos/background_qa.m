#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#include <stdbool.h>

static BOOL neverBecomeActive(id self, SEL _cmd) {
    (void)self;
    (void)_cmd;
    return NO;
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
    window.ignoresMouseEvents = YES;
    window.collectionBehavior |= NSWindowCollectionBehaviorIgnoresCycle;
    if (window.canBecomeKeyWindow || window.canBecomeMainWindow || !window.ignoresMouseEvents)
        return false;
    [window orderBack:nil];
    return !window.keyWindow && !window.mainWindow && !NSApp.active;
}
