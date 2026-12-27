#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#import <QuartzCore/QuartzCore.h>
#include <stdint.h>
#include <sys/sysctl.h>

bool aitm_system_reduce_motion(void) {
    return NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion;
}

void aitm_set_unbundled_dock_icon(const uint8_t *bytes, size_t len) {
    if ([NSBundle.mainBundle objectForInfoDictionaryKey:@"CFBundleIconFile"]) return;
    NSData *data = [NSData dataWithBytes:bytes length:len];
    NSImage *image = [[NSImage alloc] initWithData:data];
    if (image) NSApp.applicationIconImage = image;
}

typedef void (*AITMAction)(uint8_t, const char *, const char *);

static const CGFloat CapsuleHeight = 38;
static const CGFloat PanelWidth = 512;
static const CGFloat ScreenMargin = 8;
static const CGFloat NotchStatusWidth = 86;
static const CGFloat NotchControlWidth = 76;
static const CGFloat NotchEar = 8;
static const CGFloat WingLabelX = 35;
static const CGFloat WingLabelTrailing = 10;
static const uint32_t NotchSurface = 0x000000;
static const uint32_t PanelSurface = 0x141920;
static const uint32_t PanelText = 0xeaf0f4;
static const uint32_t PanelSecondary = 0xb7c4ce;
static const uint32_t PanelMuted = 0x96a6b4;
static const uint32_t PanelRule = 0x303943;

static NSColor *Color(uint32_t rgb) {
    return [NSColor colorWithSRGBRed:((rgb >> 16) & 255) / 255.0
                              green:((rgb >> 8) & 255) / 255.0
                               blue:(rgb & 255) / 255.0 alpha:1];
}

static NSColor *Accent(NSString *kind) {
    if ([kind isEqualToString:@"waiting"]) return Color(0xf0b24a);
    if ([kind isEqualToString:@"result"]) return Color(0x57d3f5);
    if ([kind isEqualToString:@"running"]) return Color(0x57d49a);
    return Color(PanelMuted);
}

static NSImage *Symbol(NSString *name, CGFloat size) {
    if (@available(macOS 11.0, *)) {
        NSImage *image = [NSImage imageWithSystemSymbolName:name accessibilityDescription:nil];
        return [image imageWithSymbolConfiguration:
            [NSImageSymbolConfiguration configurationWithPointSize:size weight:NSFontWeightSemibold]];
    }
    return nil;
}

@interface AITMView : NSView
@end
@implementation AITMView
- (BOOL)isFlipped { return YES; }
@end

@interface AITMButton : NSButton
@property(nonatomic) NSDictionary *session;
@property(nonatomic) BOOL hovered;
@property(nonatomic) NSTrackingArea *hoverTracking;
@end
@implementation AITMButton
- (BOOL)needsPanelToBecomeKey { return YES; }
- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    if (self.hoverTracking) [self removeTrackingArea:self.hoverTracking];
    self.hoverTracking = [[NSTrackingArea alloc] initWithRect:NSZeroRect
        options:NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways | NSTrackingInVisibleRect
        owner:self userInfo:nil];
    [self addTrackingArea:self.hoverTracking];
    self.hovered = self.window && NSPointInRect(
        [self convertPoint:self.window.mouseLocationOutsideOfEventStream fromView:nil], self.bounds);
    self.needsDisplay = YES;
}
- (void)mouseEntered:(NSEvent *)event { self.hovered = YES; self.needsDisplay = YES; }
- (void)mouseExited:(NSEvent *)event { self.hovered = NO; self.needsDisplay = YES; }
- (BOOL)becomeFirstResponder {
    BOOL result = [super becomeFirstResponder];
    if (result) {
        self.needsDisplay = YES;
        if (self.enclosingScrollView) [self scrollRectToVisible:self.bounds];
    }
    return result;
}
- (BOOL)resignFirstResponder {
    BOOL result = [super resignFirstResponder];
    self.needsDisplay = YES;
    return result;
}
- (void)drawRect:(NSRect)dirty {
    [super drawRect:dirty];
    NSBezierPath *outline = [NSBezierPath bezierPathWithRoundedRect:NSInsetRect(self.bounds, 1.5, 1.5)
        xRadius:7 yRadius:7];
    if (self.enabled && (self.hovered || self.highlighted)) {
        [[NSColor.whiteColor colorWithAlphaComponent:self.highlighted ? .15 : .08] setFill];
        [outline fill];
    }
    if (self.window.isKeyWindow && self.window.firstResponder == self) {
        [Color(0x78ddd1) setStroke];
        outline.lineWidth = 1.25;
        [outline stroke];
    }
}
- (void)resetCursorRects {
    if (self.enabled) [self addCursorRect:self.bounds cursor:NSCursor.pointingHandCursor];
}
@end

static AITMView *Surface(NSRect frame, CGFloat radius, NSColor *background, NSColor *border) {
    AITMView *view = [[AITMView alloc] initWithFrame:frame];
    view.wantsLayer = YES;
    view.layer.backgroundColor = background.CGColor;
    view.layer.cornerRadius = radius;
    view.layer.masksToBounds = YES;
    if (border) {
        view.layer.borderColor = border.CGColor;
        view.layer.borderWidth = 0.75;
    }
    return view;
}

static void ShapeNotch(NSView *view, CGFloat radius, CGFloat borderTop) {
    CGFloat width = NSWidth(view.bounds);
    CGFloat height = NSHeight(view.bounds);
    CGFloat minX = NotchEar;
    CGFloat maxX = width - NotchEar;
    CGMutablePathRef outline = CGPathCreateMutable();
    CGPathMoveToPoint(outline, NULL, 0, 0);
    CGPathAddLineToPoint(outline, NULL, width, 0);
    CGPathAddQuadCurveToPoint(outline, NULL, maxX, 0, maxX, NotchEar);
    CGPathAddArcToPoint(outline, NULL, maxX, height, minX, height, radius);
    CGPathAddArcToPoint(outline, NULL, minX, height, minX, 0, radius);
    CGPathAddLineToPoint(outline, NULL, minX, NotchEar);
    CGPathAddQuadCurveToPoint(outline, NULL, minX, 0, 0, 0);
    CGPathCloseSubpath(outline);
    CAShapeLayer *mask = [CAShapeLayer layer];
    mask.frame = view.bounds;
    mask.path = outline;
    view.layer.mask = mask;
    CGPathRelease(outline);
    if (borderTop > 0) {
        CGMutablePathRef edge = CGPathCreateMutable();
        CGPathMoveToPoint(edge, NULL, minX + .5, borderTop);
        CGPathAddArcToPoint(edge, NULL, minX + .5, height - .5, maxX, height - .5, radius);
        CGPathAddArcToPoint(edge, NULL, maxX - .5, height - .5, maxX - .5, borderTop, radius);
        CGPathAddLineToPoint(edge, NULL, maxX - .5, borderTop);
        CAShapeLayer *line = [CAShapeLayer layer];
        line.frame = view.bounds;
        line.path = edge;
        line.fillColor = NSColor.clearColor.CGColor;
        line.strokeColor = Color(PanelRule).CGColor;
        line.lineWidth = .75;
        [view.layer addSublayer:line];
        CGPathRelease(edge);
    }
}

static NSFont *TextFont(CGFloat size, NSFontWeight weight, BOOL digits) {
    return digits ? [NSFont monospacedDigitSystemFontOfSize:size weight:weight]
                  : [NSFont systemFontOfSize:size weight:weight];
}

static CGFloat TextWidth(NSString *text, CGFloat size, NSFontWeight weight, BOOL digits) {
    if (!text.length) return 0;
    return ceil([text sizeWithAttributes:@{NSFontAttributeName: TextFont(size, weight, digits)}].width + 4);
}

static NSTextField *Label(NSString *text, CGFloat width, CGFloat size,
                           NSFontWeight weight, NSColor *color, BOOL digits) {
    NSTextField *label = [NSTextField wrappingLabelWithString:text ?: @""];
    label.font = TextFont(size, weight, digits);
    label.textColor = color;
    label.lineBreakMode = NSLineBreakByWordWrapping;
    label.maximumNumberOfLines = 0;
    label.preferredMaxLayoutWidth = width;
    label.frame = NSMakeRect(0, 0, width, 0);
    label.frameSize = NSMakeSize(width, ceil(label.intrinsicContentSize.height));
    return label;
}

static NSTextField *Text(NSView *parent, NSString *text, NSRect frame, CGFloat size,
                         NSFontWeight weight, NSColor *color, BOOL digits) {
    NSTextField *label = Label(text, NSWidth(frame), size, weight, color, digits);
    if (NSHeight(frame) > 0) frame.origin.y += floor((NSHeight(frame) - NSHeight(label.frame)) / 2);
    [label setFrameOrigin:frame.origin];
    [parent addSubview:label];
    return label;
}

static void Icon(NSView *parent, NSString *name, NSRect frame, CGFloat size, NSColor *color) {
    NSImageView *view = [[NSImageView alloc] initWithFrame:frame];
    view.image = Symbol(name, size);
    view.contentTintColor = color;
    view.imageScaling = NSImageScaleNone;
    [parent addSubview:view];
}

static AITMButton *Button(NSView *parent, NSString *title, NSRect frame, id target, SEL action) {
    AITMButton *button = [AITMButton buttonWithTitle:title target:target action:action];
    button.frame = frame;
    button.bezelStyle = NSBezelStyleAccessoryBarAction;
    button.focusRingType = NSFocusRingTypeNone;
    button.font = [NSFont systemFontOfSize:11 weight:NSFontWeightSemibold];
    [parent addSubview:button];
    return button;
}

static AITMButton *PanelAction(NSView *parent, NSRect frame, NSString *label, NSString *title,
                               NSString *icon, id target, SEL action) {
    if (title) {
        Text(parent, title, NSMakeRect(NSMinX(frame) + 4, NSMinY(frame) + 4, NSWidth(frame) - 21, 16),
             11, NSFontWeightSemibold, Color(PanelText), NO);
        Icon(parent, icon, NSMakeRect(NSMaxX(frame) - 16, NSMinY(frame) + 4, 14, 16), 9, Color(PanelSecondary));
    } else {
        Icon(parent, icon, frame, 12, Color(PanelSecondary));
    }
    AITMButton *hit = Button(parent, @"", frame, target, action);
    hit.bordered = NO;
    [hit setAccessibilityLabel:label];
    hit.toolTip = label;
    return hit;
}

@class AITMTopBar;
@interface AITMPanel : NSPanel
@property(nonatomic, weak) AITMTopBar *controller;
@property(nonatomic) BOOL attachedToNotch;
@end

@interface AITMNotchPanel : AITMPanel
@end

@interface AITMTrackedView : AITMView
@property(nonatomic, weak) AITMTopBar *controller;
@property(nonatomic) NSTrackingArea *tracking;
@property(nonatomic) NSScrollView *listScroll;
@end

@interface AITMTopBar : NSObject
@property(nonatomic) uint8_t mode;
@property(nonatomic) AITMAction action;
@property(nonatomic) NSDictionary *data;
@property(nonatomic) AITMPanel *panel;
@property(nonatomic) AITMNotchPanel *notchPanel;
@property(nonatomic) NSStatusItem *item;
@property(nonatomic) NSPopover *popover;
@property(nonatomic) id localMonitor;
@property(nonatomic) id mouseMonitor;
@property(nonatomic) BOOL expanded;
@property(nonatomic) BOOL hoverExpanded;
@property(nonatomic) NSUInteger hoverGeneration;
@property(nonatomic) NSRect anchor;
@property(nonatomic) CGFloat anchorX;
@property(nonatomic) NSNumber *capsuleDisplay;
@property(nonatomic) NSRect notch;
@property(nonatomic) NSSize notchAuxiliaryWidths;
- (void)collapse;
- (void)hoverEntered;
- (void)hoverExited;
- (void)refreshPlacement:(NSNotification *)notification;
- (void)update:(NSDictionary *)data mode:(uint8_t)mode;
- (void)stop;
@end

@implementation AITMNotchPanel
- (BOOL)canBecomeKeyWindow { return NO; }
@end

@implementation AITMPanel
- (BOOL)canBecomeKeyWindow { return YES; }
- (BOOL)canBecomeMainWindow { return NO; }
- (NSRect)constrainFrameRect:(NSRect)frame toScreen:(NSScreen *)screen {
    return self.attachedToNotch ? frame : [super constrainFrameRect:frame toScreen:screen];
}
- (void)cancelOperation:(id)sender { [self.controller collapse]; }
@end

@implementation AITMTrackedView
- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    if (self.tracking) [self removeTrackingArea:self.tracking];
    self.tracking = [[NSTrackingArea alloc] initWithRect:NSZeroRect
        options:NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways | NSTrackingInVisibleRect
        owner:self userInfo:nil];
    [self addTrackingArea:self.tracking];
}
- (void)mouseEntered:(NSEvent *)event { [self.controller hoverEntered]; }
- (void)mouseExited:(NSEvent *)event { [self.controller hoverExited]; }
@end

static void PreserveListScroll(NSView *before, NSView *after) {
    if (![before isKindOfClass:AITMTrackedView.class] || ![after isKindOfClass:AITMTrackedView.class]) return;
    AITMTrackedView *old = (AITMTrackedView *)before;
    AITMTrackedView *next = (AITMTrackedView *)after;
    if (!old.listScroll || !next.listScroll) return;
    NSScrollView *scroll = next.listScroll;
    CGFloat last = NSHeight(scroll.documentView.frame) - NSHeight(scroll.contentView.bounds);
    CGFloat y = MIN(MAX(0, NSMinY(old.listScroll.contentView.bounds)), MAX(0, last));
    [scroll.contentView scrollToPoint:NSMakePoint(0, y)];
    [scroll reflectScrolledClipView:scroll.contentView];
}

static BOOL HasLegacyNotch(void) {
    if (@available(macOS 27.0, *)) {
        // macOS 27 adds a separate system island. Use known hardware and then confirm the
        // camera geometry, so Auto never guesses from the cutout metrics alone.
        char name[64] = {0};
        size_t size = sizeof(name);
        if (sysctlbyname("hw.model", name, &size, NULL, 0) != 0) return NO;
        static NSSet<NSString *> *models;
        if (!models) {
            models = [NSSet setWithArray:@[@"MacBookPro18,1", @"MacBookPro18,2", @"MacBookPro18,3", @"MacBookPro18,4",
                @"Mac14,5", @"Mac14,6", @"Mac14,9", @"Mac14,10",
                @"Mac15,3", @"Mac15,6", @"Mac15,7", @"Mac15,8", @"Mac15,9", @"Mac15,10", @"Mac15,11",
                @"Mac16,1", @"Mac16,5", @"Mac16,6", @"Mac16,7", @"Mac16,8",
                @"Mac17,2", @"Mac17,5", @"Mac17,6", @"Mac17,7", @"Mac17,8", @"Mac18,1"]];
        }
        return [models containsObject:[NSString stringWithUTF8String:name]];
    }
    return YES;
}

static NSRect NotchGuide(NSScreen *screen) {
    if (@available(macOS 12.0, *)) {
        CGDirectDisplayID display = [screen.deviceDescription[@"NSScreenNumber"] unsignedIntValue];
        if (!CGDisplayIsBuiltin(display) || screen.safeAreaInsets.top <= 0) return NSZeroRect;
        NSRect left = screen.auxiliaryTopLeftArea;
        NSRect right = screen.auxiliaryTopRightArea;
        CGFloat gap = NSMinX(right) - NSMaxX(left);
        CGFloat top = NSMaxY(screen.frame);
        if (NSWidth(left) < NotchStatusWidth || NSWidth(right) < NotchControlWidth || gap <= 0 ||
            fabs(NSMaxY(left) - top) > 1 || fabs(NSMaxY(right) - top) > 1) return NSZeroRect;
        return NSMakeRect(NSMaxX(left), top - screen.safeAreaInsets.top, gap, screen.safeAreaInsets.top);
    }
    return NSZeroRect;
}

// Read only window geometry. Never ask for Accessibility or screen recording
// access, and keep an unresponsive foreground app from blocking the main thread.
static CGRect FocusedWindowBounds(pid_t pid) {
    if (!AXIsProcessTrusted()) return CGRectZero;
    AXUIElementRef app = AXUIElementCreateApplication(pid);
    if (!app) return CGRectZero;
    AXUIElementSetMessagingTimeout(app, .05);
    CFTypeRef window = NULL;
    AXUIElementCopyAttributeValue(app, kAXFocusedWindowAttribute, &window);
    CFRelease(app);
    if (!window) return CGRectZero;
    CGRect bounds = CGRectZero;
    if (CFGetTypeID(window) == AXUIElementGetTypeID()) {
        AXUIElementSetMessagingTimeout(window, .05);
        CFTypeRef position = NULL, size = NULL;
        if (AXUIElementCopyAttributeValue(window, kAXPositionAttribute, &position) == kAXErrorSuccess &&
            AXUIElementCopyAttributeValue(window, kAXSizeAttribute, &size) == kAXErrorSuccess &&
            position && size && CFGetTypeID(position) == AXValueGetTypeID() &&
            CFGetTypeID(size) == AXValueGetTypeID() &&
            AXValueGetValue(position, kAXValueCGPointType, &bounds.origin)) {
            AXValueGetValue(size, kAXValueCGSizeType, &bounds.size);
        }
        if (position) CFRelease(position);
        if (size) CFRelease(size);
    }
    CFRelease(window);
    return bounds;
}

static CGRect FrontWindowBounds(NSArray<NSDictionary *> *windows, pid_t pid) {
    // WindowServer returns front-to-back order. Ignore overlays, including
    // our floating panels, and never borrow a window from a background app.
    for (NSDictionary *window in windows) {
        if ([window[(__bridge NSString *)kCGWindowOwnerPID] intValue] != pid ||
            [window[(__bridge NSString *)kCGWindowLayer] integerValue] != kCGNormalWindowLevel ||
            [window[(__bridge NSString *)kCGWindowAlpha] doubleValue] <= 0) continue;
        NSDictionary *bounds = window[(__bridge NSString *)kCGWindowBounds];
        CGRect rect;
        if (bounds && CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)bounds, &rect)
            && !CGRectIsEmpty(rect)) return rect;
    }
    return CGRectZero;
}

// Quartz and AX use global points from the top left of the primary display.
// AppKit uses bottom left. Do not apply a backing scale factor.
static NSRect AppKitFrame(CGRect rect, CGFloat primaryTop) {
    rect.origin.y = primaryTop - CGRectGetMaxY(rect);
    return rect;
}

static NSRect ForegroundFrame(CGFloat primaryTop) {
    pid_t pid = NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier;
    if (pid <= 0) return NSZeroRect;
    BOOL ownApp = pid == NSProcessInfo.processInfo.processIdentifier;
    if (ownApp) {
        NSWindow *window = NSApp.keyWindow;
        if (!window.isVisible || [window isKindOfClass:AITMPanel.class]) window = NSApp.mainWindow;
        if (window.isVisible && ![window isKindOfClass:AITMPanel.class]) return window.frame;
    }
    CGRect rect = ownApp ? CGRectZero : FocusedWindowBounds(pid);
    if (CGRectIsEmpty(rect)) {
        NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
        rect = FrontWindowBounds(windows, pid);
    }
    return AppKitFrame(rect, primaryTop);
}

static NSScreen *CapsuleScreen(NSArray<NSScreen *> *screens, NSNumber *pinnedDisplay,
                               NSPoint pointer, NSRect (*foregroundFrame)(CGFloat)) {
    if (screens.count < 2) return screens.firstObject;
    if (pinnedDisplay) {
        for (NSScreen *screen in screens) {
            if ([pinnedDisplay isEqual:screen.deviceDescription[@"NSScreenNumber"]]) return screen;
        }
    }
    NSRect window = foregroundFrame(NSMaxY(screens.firstObject.frame));
    NSScreen *best = nil, *underPointer = nil;
    CGFloat largest = 0;
    for (NSScreen *screen in screens) {
        NSRect overlap = NSIntersectionRect(screen.frame, window);
        CGFloat area = NSWidth(overlap) * NSHeight(overlap);
        if (area > largest) {
            best = screen;
            largest = area;
        }
        if (NSPointInRect(pointer, screen.frame)) underPointer = screen;
    }
    return best ?: underPointer ?: screens.firstObject;
}

static NSRect CapsuleArea(NSScreen *screen, CGFloat menuHeight) {
    NSEdgeInsets insets = NSEdgeInsetsMake(0, 0, 0, 0);
    if (@available(macOS 12.0, *)) insets = screen.safeAreaInsets;
    // Reserve the menu even when it auto-hides. visibleFrame already excludes the Dock.
    insets.top = MAX(insets.top, menuHeight);
    NSRect frame = screen.frame;
    NSRect safe = NSMakeRect(NSMinX(frame) + insets.left, NSMinY(frame) + insets.bottom,
                             NSWidth(frame) - insets.left - insets.right,
                             NSHeight(frame) - insets.top - insets.bottom);
    return NSInsetRect(NSIntersectionRect(screen.visibleFrame, safe), ScreenMargin, ScreenMargin);
}

static NSRect CapsuleFrame(NSRect area, CGFloat screenCenter, NSSize size, NSNumber *position) {
    // Match CapsulePosition::GRID, with AppKit's Y axis pointing up.
    NSInteger index = [position isKindOfClass:NSNumber.class] ? position.integerValue : 1;
    if (index < 0 || index > 8) index = 1;
    CGFloat width = MIN(size.width, NSWidth(area)), height = MIN(size.height, NSHeight(area));
    // Preserve the original physical display center even with a side Dock.
    CGFloat x = MAX(NSMinX(area), MIN(screenCenter - width / 2, NSMaxX(area) - width));
    if (index % 3 == 0) x = NSMinX(area);
    if (index % 3 == 2) x = NSMaxX(area) - width;
    CGFloat y = NSMaxY(area) - height;
    if (index / 3 == 1) y = NSMidY(area) - height / 2;
    if (index / 3 == 2) y = NSMinY(area);
    return NSMakeRect(x, y, width, height);
}

static CGFloat PanelHeightForRoom(CGFloat room) {
    return MIN(room, MIN(560, MAX(300, floor(room * .62))));
}

@implementation AITMTopBar
- (instancetype)init {
    self = [super init];
    if (!self) return nil;
    NSNotificationCenter *app = [NSNotificationCenter defaultCenter];
    [app addObserver:self selector:@selector(refreshPlacement:) name:NSApplicationDidChangeScreenParametersNotification object:nil];
    [app addObserver:self selector:@selector(refreshPlacement:) name:NSApplicationWillUnhideNotification object:nil];
    NSNotificationCenter *workspace = NSWorkspace.sharedWorkspace.notificationCenter;
    [workspace addObserver:self selector:@selector(refreshPlacement:) name:NSWorkspaceActiveSpaceDidChangeNotification object:nil];
    [workspace addObserver:self selector:@selector(refreshPlacement:) name:NSWorkspaceDidWakeNotification object:nil];
    return self;
}

- (BOOL)reduceMotion {
    return [self.data[@"reduced"] boolValue] || [NSWorkspace sharedWorkspace].accessibilityDisplayShouldReduceMotion;
}

- (NSInteger)runningCount {
    return MAX(0, [self.data[@"runningCount"] integerValue]);
}

- (NSString *)localized:(NSString *)key fallback:(NSString *)fallback {
    NSDictionary *strings = self.data[@"strings"];
    if ([strings isKindOfClass:NSDictionary.class]) {
        id val = strings[key];
        if ([val isKindOfClass:NSString.class] && ((NSString *)val).length > 0) {
            return (NSString *)val;
        }
    }
    return fallback;
}

- (void)preparePanel {
    if (self.panel) return;
    AITMPanel *panel = [[AITMPanel alloc] initWithContentRect:NSMakeRect(0, 0, 232, CapsuleHeight)
        styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
        backing:NSBackingStoreBuffered defer:NO];
    panel.controller = self;
    panel.title = [self localized:@"panelTitle" fallback:@"AITM"];
    panel.opaque = NO;
    panel.backgroundColor = NSColor.clearColor;
    panel.appearance = [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua];
    panel.hasShadow = YES;
    panel.level = NSFloatingWindowLevel;
    panel.hidesOnDeactivate = NO;
    panel.becomesKeyOnlyIfNeeded = YES;
    panel.collectionBehavior = NSWindowCollectionBehaviorMoveToActiveSpace |
        NSWindowCollectionBehaviorTransient | NSWindowCollectionBehaviorFullScreenNone |
        NSWindowCollectionBehaviorIgnoresCycle;
    self.panel = panel;
}

- (void)prepareNotchPanel {
    if (self.notchPanel) return;
    AITMNotchPanel *panel = [[AITMNotchPanel alloc] initWithContentRect:NSMakeRect(0, 0, 1, 1)
        styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
        backing:NSBackingStoreBuffered defer:NO];
    panel.title = [self localized:@"notchPanelTitle" fallback:@"AITM"];
    panel.attachedToNotch = YES;
    panel.opaque = NO;
    panel.backgroundColor = NSColor.clearColor;
    panel.hasShadow = NO;
    panel.level = NSStatusWindowLevel;
    panel.hidesOnDeactivate = NO;
    panel.collectionBehavior = NSWindowCollectionBehaviorMoveToActiveSpace |
        NSWindowCollectionBehaviorTransient | NSWindowCollectionBehaviorFullScreenNone |
        NSWindowCollectionBehaviorIgnoresCycle;
    self.notchPanel = panel;
}

- (void)prepareMenu {
    if (self.item) return;
    self.item = [[NSStatusBar systemStatusBar] statusItemWithLength:NSVariableStatusItemLength];
    NSStatusBarButton *button = self.item.button;
    button.target = self;
    button.action = @selector(togglePopover:);
    [button sendActionOn:NSEventMaskLeftMouseUp | NSEventMaskRightMouseUp];
    button.image = Symbol(@"waveform.path", 15);
    button.imagePosition = NSImageLeft;
    [button setAccessibilityLabel:[self localized:@"menuA11y" fallback:@"AITM"]];
}

- (NSSize)notchWingWidths {
    NSDictionary *lead = self.data[@"lead"];
    CGFloat fitted = WingLabelX + TextWidth(lead[@"label"], 11, NSFontWeightMedium, NO) + WingLabelTrailing;
    CGFloat maxLeft = MIN(floor(self.notchAuxiliaryWidths.width) - 16,
                          MAX(120, floor(self.notchAuxiliaryWidths.width * .42)));
    CGFloat left = MIN(maxLeft, MAX(NotchStatusWidth, fitted));
    if (left <= WingLabelX + WingLabelTrailing) return NSZeroSize;
    NSTextField *label = Label(lead[@"label"], left - WingLabelX - WingLabelTrailing,
                               11, NSFontWeightMedium, Color(PanelText), NO);
    if (NSHeight(label.frame) > NSHeight(self.notch) - 2) return NSZeroSize;
    CGFloat right = MAX(NotchControlWidth, floor(left * .72));
    NSInteger count = [lead[@"count"] integerValue];
    CGFloat contentWidth = 14; // chevron
    if (count > 0) {
        contentWidth += TextWidth([@(count) stringValue], 12, NSFontWeightSemibold, YES) + 4;
    }
    if (count > 0) contentWidth += 8;
    right = MAX(right, contentWidth + 28);
    if (right > floor(self.notchAuxiliaryWidths.height) - 16) return NSZeroSize;
    return NSMakeSize(left, right);
}

- (NSView *)notchWing:(NSRect)frame leading:(BOOL)leading {
    NSDictionary *lead = self.data[@"lead"];
    NSInteger count = [lead[@"count"] integerValue];
    NSColor *tone = Accent(lead[@"kind"]);
    NSSize size = frame.size;
    CGFloat middle = size.height / 2;
    AITMView *view = [[AITMView alloc] initWithFrame:frame];
    if (leading) {
        Icon(view, lead[@"icon"], NSMakeRect(16, middle - 9, 14, 18), 12, tone);
        Text(view, lead[@"label"], NSMakeRect(WingLabelX, 0, size.width - WingLabelX - WingLabelTrailing, size.height), 11,
             NSFontWeightMedium, Color(PanelText), NO);
    } else {
        NSString *countStr = count > 0 ? [@(count) stringValue] : nil;
        CGFloat countWidth = countStr ? TextWidth(countStr, 12, NSFontWeightSemibold, YES) + 4 : 0;
        CGFloat contentWidth = countWidth
            + ((countWidth > 0) ? 8 : 0)
            + 14;
        CGFloat x = MAX(6, floor((size.width - NotchEar - contentWidth) / 2));
        if (countWidth > 0) {
            NSTextField *number = Text(view, countStr, NSMakeRect(x, 0, countWidth, size.height), 12,
                                       NSFontWeightSemibold, tone, YES);
            number.alignment = NSTextAlignmentCenter;
            x += countWidth;
        }
        if (countWidth > 0) x += 8;
        Icon(view, @"chevron.down", NSMakeRect(x, middle - 8, 14, 16), 9, Color(PanelSecondary));
    }
    AITMButton *hit = Button(view, @"", view.bounds, self, @selector(toggleNotch:));
    hit.bordered = NO;
    [hit setAccessibilityLabel:[self localized:@"summaryA11y" fallback:lead[@"label"] ?: @"AITM"]];
    return view;
}

- (void)renderNotchPanel:(BOOL)visible {
    NSSize widths = visible ? [self notchWingWidths] : NSZeroSize;
    if (NSEqualSizes(widths, NSZeroSize)) {
        [self.notchPanel orderOut:nil];
        return;
    }
    [self prepareNotchPanel];
    self.notchPanel.title = [self localized:@"notchPanelTitle" fallback:@"AITM"];
    CGFloat x = ceil(NSMinX(self.notch)) - widths.width;
    CGFloat rightX = floor(NSMaxX(self.notch)) - x;
    CGFloat width = rightX + widths.height;
    CGFloat height = NSHeight(self.notch);
    AITMTrackedView *view = [[AITMTrackedView alloc] initWithFrame:NSMakeRect(0, 0, width, height)];
    view.controller = self;
    view.wantsLayer = YES;
    view.layer.backgroundColor = Color(NotchSurface).CGColor;
    ShapeNotch(view, MIN(10, height / 2), 0);
    // The controls flank the camera on a continuous black surface.
    [view addSubview:[self notchWing:NSMakeRect(0, 0, widths.width, height) leading:YES]];
    [view addSubview:[self notchWing:NSMakeRect(rightX, 0, widths.height, height) leading:NO]];
    [self.notchPanel setFrame:NSMakeRect(x, NSMinY(self.notch), width, height) display:NO];
    self.notchPanel.contentView = view;
    if (!self.notchPanel.isVisible) [self.notchPanel orderFrontRegardless];
}

- (CGFloat)capsuleCountWidth {
    NSNumber *count = self.data[@"lead"][@"count"];
    return count.integerValue > 0 ? TextWidth(count.stringValue, 12, NSFontWeightBold, YES) + 10 : 0;
}

- (CGFloat)capsuleTrailingClusterWidth {
    CGFloat countWidth = [self capsuleCountWidth];
    return countWidth > 0 ? countWidth + 6 : 0;
}

- (NSView *)compactPanel:(CGFloat)width {
    NSDictionary *lead = self.data[@"lead"];
    NSColor *tone = Accent(lead[@"kind"]);
    NSColor *white = Color(PanelText);
    CGFloat countWidth = [self capsuleCountWidth];
    CGFloat rightCluster = [self capsuleTrailingClusterWidth];
    CGFloat labelWidth = MAX(40, width - 72 - rightCluster);
    NSTextField *label = Label(lead[@"label"], labelWidth, 13, NSFontWeightSemibold, white, NO);
    CGFloat height = MAX(CapsuleHeight, NSHeight(label.frame) + 16);
    CGFloat middle = height / 2;
    AITMTrackedView *view = [[AITMTrackedView alloc] initWithFrame:NSMakeRect(0, 0, width, height)];
    view.controller = self;
    view.wantsLayer = YES;
    view.layer.backgroundColor = Color(PanelSurface).CGColor;
    view.layer.cornerRadius = CapsuleHeight / 2;
    view.layer.borderColor = Color(PanelRule).CGColor;
    view.layer.borderWidth = 1;
    view.layer.masksToBounds = YES;
    Icon(view, lead[@"icon"], NSMakeRect(12, middle - 11, 23, 22), 14, tone);
    [label setFrameOrigin:NSMakePoint(41, floor(middle - NSHeight(label.frame) / 2))];
    [view addSubview:label];
    CGFloat rightX = width - 31;
    if (countWidth > 0) {
        AITMView *badge = Surface(NSMakeRect(rightX - countWidth, middle - 11, countWidth, 22),
                                  8, [tone colorWithAlphaComponent:.15], nil);
        [view addSubview:badge];
        NSTextField *number = Text(badge, [lead[@"count"] stringValue], badge.bounds, 12,
                                   NSFontWeightBold, tone, YES);
        number.alignment = NSTextAlignmentCenter;
    }
    Icon(view, @"chevron.down", NSMakeRect(width - 26, middle - 9, 16, 18), 9, Color(PanelSecondary));
    AITMButton *hit = Button(view, @"", view.bounds, self, @selector(expand:));
    hit.bordered = NO;
    [hit setAccessibilityLabel:[self localized:@"summaryA11y" fallback:lead[@"label"] ?: @"AITM"]];
    return view;
}

- (NSView *)sessionList:(NSArray<NSDictionary *> *)rows width:(CGFloat)width message:(NSString *)message {
    AITMView *list = [[AITMView alloc] initWithFrame:NSMakeRect(0, 0, width, 0)];
    if (rows.count == 0) {
        NSTextField *empty = Text(list, message, NSMakeRect(5, 5, width - 10, 0), 12,
                                  NSFontWeightMedium, Color(PanelSecondary), NO);
        list.frameSize = NSMakeSize(width, MAX(35, NSMaxY(empty.frame) + 5));
        return list;
    }

    CGFloat y = 0;
    for (NSDictionary *row in rows) {
        const CGFloat left = 31, top = 7, trailing = 24;
        NSColor *tint = Accent(row[@"kind"]);
        NSString *metric = [row[@"metric"] isKindOfClass:NSString.class] ? row[@"metric"] : nil;
        CGFloat statusWidth = MAX(TextWidth(row[@"status"], 11, NSFontWeightSemibold, NO),
                                  TextWidth(metric, 10, NSFontWeightMedium, YES));
        statusWidth = MIN(statusWidth, floor(width * .4));
        CGFloat bodyWidth = width - trailing - statusWidth - 10 - left;
        BOOL stacked = bodyWidth < 210;
        if (stacked) bodyWidth = width - trailing - left;
        AITMView *entry = Surface(NSMakeRect(0, y, width, 0), 8, Color(PanelSurface), nil);
        [list addSubview:entry];
        Icon(entry, row[@"icon"], NSMakeRect(8, top, 19, 17), 11, tint);
        NSTextField *title = Text(entry, row[@"title"], NSMakeRect(left, top, bodyWidth, 0),
                                  12, NSFontWeightSemibold, Color(PanelText), NO);
        NSTextField *meta = Text(entry, row[@"meta"], NSMakeRect(left, NSMaxY(title.frame) + 2, bodyWidth, 0),
                                 10, NSFontWeightRegular, Color(PanelSecondary), NO);
        CGFloat statusX = stacked ? left : width - trailing - statusWidth;
        CGFloat statusY = stacked ? NSMaxY(meta.frame) + 5 : top;
        NSTextField *status = Text(entry, row[@"status"], NSMakeRect(statusX, statusY, statusWidth, 0),
                                   11, NSFontWeightSemibold, tint, NO);
        status.alignment = stacked ? NSTextAlignmentLeft : NSTextAlignmentRight;
        CGFloat bottom = MAX(NSMaxY(meta.frame), NSMaxY(status.frame));
        if (metric.length) {
            NSColor *metricColor = [row[@"warn"] boolValue] ? Accent(@"waiting") : Color(PanelSecondary);
            NSRect frame = NSMakeRect(statusX, NSMaxY(status.frame) + 2, statusWidth, 0);
            if (stacked && NSMaxX(status.frame) + 8 < width - trailing) {
                frame.origin = NSMakePoint(NSMaxX(status.frame) + 8, statusY);
                frame.size.width = width - trailing - NSMinX(frame);
            }
            NSTextField *value = Text(entry, metric, frame, 10, NSFontWeightMedium, metricColor, YES);
            value.alignment = stacked ? NSTextAlignmentLeft : NSTextAlignmentRight;
            bottom = MAX(bottom, NSMaxY(value.frame));
        }
        CGFloat height = MAX(43, bottom + top);
        entry.frameSize = NSMakeSize(width, height);
        Icon(entry, @"arrow.up.right", NSMakeRect(width - 20, stacked ? height - 23 : top, 13, 17), 9, Color(PanelMuted));
        AITMButton *hit = Button(entry, @"", entry.bounds, self, @selector(openSession:));
        hit.bordered = NO;
        hit.session = row;
        hit.identifier = [NSString stringWithFormat:@"session:%@:%@", row[@"source"], row[@"session"]];
        NSString *rowA11y = [row[@"a11y"] isKindOfClass:NSString.class]
            ? row[@"a11y"]
            : [NSString stringWithFormat:@"%@ · %@ · %@", row[@"title"], row[@"meta"], row[@"status"]];
        [hit setAccessibilityLabel:rowA11y];
        y += height + 4;
    }
    list.frameSize = NSMakeSize(width, y - 4);
    return list;
}

- (NSView *)dashboard:(CGFloat)width detached:(BOOL)detached {
    NSUInteger rowLimit = MAX(1U, [self.data[@"rowLimit"] unsignedIntegerValue]);
    NSInteger runningTotal = [self runningCount];
    NSMutableArray<NSDictionary *> *rows = [NSMutableArray arrayWithCapacity:rowLimit];
    for (NSDictionary *row in self.data[@"rows"]) {
        if (![row[@"kind"] isEqualToString:@"running"]) continue;
        if (rows.count == rowLimit) break;
        [rows addObject:row];
    }
    NSUInteger overflow = runningTotal > (NSInteger)rows.count ? (NSUInteger)runningTotal - rows.count : 0;
    BOOL attached = !detached && !NSIsEmptyRect(self.notch);
    CGFloat header = attached ? NSHeight(self.notch) : 38;
    CGFloat padding = 16;
    CGFloat listWidth = width - 2 * padding;
    CGFloat stripY = header + 6;
    CGFloat stripHeight = 24;
    CGFloat listY = stripY + stripHeight + 6;

    NSDictionary *strings = [self.data[@"strings"] isKindOfClass:NSDictionary.class] ? self.data[@"strings"] : nil;
    NSString *moreTitle = (overflow && [strings[@"moreTitle"] isKindOfClass:NSString.class])
        ? strings[@"moreTitle"]
        : nil;
    NSTextField *moreLabel = moreTitle ? Label(moreTitle, listWidth - 36, 11, NSFontWeightMedium, Color(PanelSecondary), NO) : nil;
    CGFloat bottom = moreLabel ? 12 + MAX(23, NSHeight(moreLabel.frame) + 7) : 12;
    NSScreen *screen = self.item.button.window.screen ?: NSScreen.screens.firstObject;
    CGFloat room = !detached && !NSIsEmptyRect(self.anchor)
        ? (attached ? NSMaxY(self.notch) : NSMaxY(self.anchor)) - NSMinY(self.anchor)
        : NSHeight(screen.visibleFrame);
    // The floating capsule area already includes the bottom margin.
    if (attached || detached) room -= ScreenMargin;
    CGFloat listMaxHeight = MAX(1, PanelHeightForRoom(room) - listY - bottom);
    NSString *message = [self localized:@"emptyMessage" fallback:@""];
    NSView *list = [self sessionList:rows width:listWidth message:message];
    BOOL scrolls = NSHeight(list.frame) > listMaxHeight;
    if (scrolls) {
        CGFloat scrollerWidth = [NSScroller scrollerWidthForControlSize:NSControlSizeSmall
                                                         scrollerStyle:NSScrollerStyleOverlay];
        list = [self sessionList:rows width:listWidth - scrollerWidth - 2 message:message];
    }
    CGFloat visibleListHeight = MIN(NSHeight(list.frame), listMaxHeight);
    CGFloat height = listY + visibleListHeight + bottom;
    AITMTrackedView *tracked = [[AITMTrackedView alloc] initWithFrame:NSMakeRect(0, 0, width, height)];
    if (!detached) tracked.controller = self;
    tracked.wantsLayer = YES;
    AITMView *view = Surface(tracked.bounds, attached ? 0 : 16, Color(attached ? NotchSurface : 0x10141a),
                             attached ? nil : Color(PanelRule));
    [tracked addSubview:view];
    if (attached) ShapeNotch(view, 17, header);

    CGFloat headerY = (header - 24) / 2;
    CGFloat titleWidth = attached ? (width - NSWidth(self.notch)) / 2 - padding - 8 : width - 160;
    CGFloat brandWidth = TextWidth(@"AITM", 12, NSFontWeightSemibold, NO);
    NSString *count = [self localized:@"headerCount" fallback:@""];
    CGFloat countWidth = TextWidth(count, 10, NSFontWeightMedium, YES);
    BOOL stackCount = titleWidth < brandWidth + 6 + countWidth;
    Text(view, @"AITM", NSMakeRect(padding, stackCount ? 1 : headerY, brandWidth, stackCount ? 0 : 24),
         12, NSFontWeightSemibold, Color(PanelText), NO);
    CGFloat countX = stackCount ? padding : padding + brandWidth + 6;
    Text(view, count, NSMakeRect(countX, stackCount ? header - 14 : headerY,
                                 stackCount ? titleWidth : countWidth, stackCount ? 0 : 24),
         10, NSFontWeightMedium, runningTotal > 0 ? Accent(@"running") : Color(PanelMuted), YES);

    CGFloat actionSize = 22;
    CGFloat actionX = width - padding - actionSize;
    if (!detached) {
        AITMButton *collapse = PanelAction(view, NSMakeRect(actionX, headerY, actionSize, 24),
                                           [self localized:@"collapseStatus" fallback:@""],
                                           nil, @"chevron.up", self, @selector(collapseButton:));
        collapse.identifier = @"collapse";
        actionX -= actionSize + 1;
    }
    AITMButton *settings = PanelAction(view, NSMakeRect(actionX, headerY, actionSize, 24),
                                       [self localized:@"topBarSettings" fallback:@""],
                                       nil, @"gearshape", self, @selector(openSettings:));
    settings.identifier = @"settings";
    NSString *monitorLabel = [self localized:@"explorerLabel" fallback:@"AITM"];
    CGFloat monitorWidth = 21 + TextWidth(monitorLabel, 11, NSFontWeightSemibold, NO);
    BOOL monitorIconOnly = attached && actionX - monitorWidth - 1 < (width + NSWidth(self.notch)) / 2 + 8;
    if (monitorIconOnly) monitorWidth = actionSize;
    AITMButton *monitor = PanelAction(view, NSMakeRect(actionX - monitorWidth - 1, headerY, monitorWidth, 24),
                                      [self localized:@"openExplorer" fallback:monitorLabel],
                                      monitorIconOnly ? nil : monitorLabel, @"arrow.up.right", self,
                                      @selector(openMonitor:));
    monitor.identifier = @"monitor";

    NSColor *green = runningTotal > 0 ? Accent(@"running") : Color(PanelMuted);
    Icon(view, @"circle.fill", NSMakeRect(padding + 2, stripY + floor((stripHeight - 8) / 2), 8, 8), 5.5, green);
    NSString *sectionTitle = [self localized:@"sectionTitle" fallback:@""];
    CGFloat sectionMaxWidth = listWidth - 16;
    Text(view, sectionTitle, NSMakeRect(padding + 14, stripY, MAX(60, sectionMaxWidth), stripHeight),
         11, NSFontWeightSemibold, Color(PanelSecondary), YES);

    if (scrolls) {
        NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(padding, listY, listWidth, visibleListHeight)];
        scroll.drawsBackground = NO;
        scroll.automaticallyAdjustsContentInsets = NO;
        scroll.scrollerStyle = NSScrollerStyleOverlay;
        scroll.hasVerticalScroller = YES;
        scroll.verticalScroller.controlSize = NSControlSizeSmall;
        scroll.documentView = list;
        tracked.listScroll = scroll;
        [view addSubview:scroll];
    } else {
        [list setFrameOrigin:NSMakePoint(padding, listY)];
        [view addSubview:list];
    }
    if (moreLabel) {
        CGFloat footer = listY + visibleListHeight + 5;
        CGFloat footerHeight = bottom - 12;
        [moreLabel setFrameOrigin:NSMakePoint(padding + 7, footer + (footerHeight - NSHeight(moreLabel.frame)) / 2)];
        [view addSubview:moreLabel];
        Icon(view, @"arrow.right", NSMakeRect(width - padding - 22, footer + (footerHeight - 18) / 2, 16, 18),
             10, Color(PanelSecondary));
        AITMButton *more = Button(view, @"", NSMakeRect(padding, footer, listWidth, footerHeight), self, @selector(openMonitor:));
        more.bordered = NO;
        more.identifier = @"more";
        [more setAccessibilityLabel:moreTitle];
    }
    return tracked;
}

- (void)restoreFocus:(NSString *)identifier inView:(NSView *)view {
    if (!identifier.length) return;
    if ([view.identifier isEqualToString:identifier] && [view isKindOfClass:NSButton.class]) {
        [self.panel makeFirstResponder:view];
        return;
    }
    for (NSView *child in view.subviews) [self restoreFocus:identifier inView:child];
}

- (void)renderPanel:(BOOL)animate retainingDisplay:(NSNumber *)display {
    if (self.mode == 2) {
        // Re-read usable bounds on resize or preference changes, without following focus.
        if (self.panel.isVisible) display = self.capsuleDisplay;
        NSScreen *screen = CapsuleScreen(NSScreen.screens, display, NSEvent.mouseLocation, ForegroundFrame);
        self.capsuleDisplay = screen.deviceDescription[@"NSScreenNumber"];
        self.anchor = NSZeroRect;
        if (screen) {
            self.anchor = CapsuleArea(screen, NSStatusBar.systemStatusBar.thickness);
            self.anchorX = NSMidX(screen.frame);
        }
    }
    BOOL attached = !NSIsEmptyRect(self.notch);
    BOOL hidden = NSIsEmptyRect(self.anchor) ||
        (self.mode == 1 && !self.expanded && [self.data[@"lead"][@"empty"] boolValue]);
    [self renderNotchPanel:attached && !hidden && !self.expanded];
    if (hidden || (attached && !self.expanded)) {
        [self.panel orderOut:nil];
        return;
    }
    [self preparePanel];
    self.panel.title = [self localized:@"panelTitle" fallback:@"AITM"];
    self.panel.attachedToNotch = attached;
    self.panel.level = attached ? NSStatusWindowLevel : NSFloatingWindowLevel;
    self.panel.hasShadow = !attached;
    CGFloat available = NSWidth(self.anchor) - (attached ? 2 * ScreenMargin : 0);
    CGFloat capsuleWidth = 72 + TextWidth(self.data[@"lead"][@"label"], 13, NSFontWeightSemibold, NO)
        + [self capsuleTrailingClusterWidth];
    CGFloat preferred = self.expanded ? PanelWidth : MAX(180, capsuleWidth);
    CGFloat width = MIN(available, attached ? MAX(preferred, NSWidth(self.notch) + 256) : preferred);
    NSView *content = self.expanded ? [self dashboard:width detached:NO] : [self compactPanel:width];
    NSView *previous = self.panel.isVisible ? self.panel.contentView : nil;
    NSResponder *focused = self.panel.firstResponder;
    NSString *identifier = [focused isKindOfClass:NSView.class] ? ((NSView *)focused).identifier : nil;
    NSRect frame;
    if (attached) {
        CGFloat x = MAX(NSMinX(self.anchor) + ScreenMargin, MIN(self.anchorX - width / 2,
                        NSMaxX(self.anchor) - ScreenMargin - width));
        frame = NSMakeRect(x, NSMaxY(self.notch) - NSHeight(content.frame), width, NSHeight(content.frame));
    } else {
        frame = CapsuleFrame(self.anchor, self.anchorX, content.frame.size, self.data[@"capsulePosition"]);
    }
    BOOL motion = animate && ![self reduceMotion];
    BOOL resize = motion && self.panel.isVisible && !NSEqualRects(self.panel.frame, frame);
    if (!resize) [self.panel setFrame:frame display:NO];
    self.panel.contentView = content;
    if (resize) {
        [NSAnimationContext runAnimationGroup:^(NSAnimationContext *context) {
            context.duration = .18;
            context.timingFunction = [CAMediaTimingFunction functionWithControlPoints:.18 :.84 :.27 :1];
            [[self.panel animator] setFrame:frame display:YES];
        } completionHandler:nil];
    }
    if (motion && !self.panel.isVisible) {
        CABasicAnimation *fade = [CABasicAnimation animationWithKeyPath:@"opacity"];
        fade.fromValue = @0.82;
        fade.toValue = @1;
        fade.duration = .14;
        [content.layer addAnimation:fade forKey:@"appear"];
    }
    if (!self.panel.isVisible) [self.panel orderFrontRegardless];
    if (self.panel.isKeyWindow) [self restoreFocus:identifier inView:content];
    PreserveListScroll(previous, content);
}

- (void)refreshPlacement:(NSNotification *)notification {
    BOOL unhiding = [notification.name isEqual:NSApplicationWillUnhideNotification];
    if (unhiding && self.mode != 2) return;
    self.expanded = NO;
    self.hoverExpanded = NO;
    self.hoverGeneration++;
    [self removeMonitors];
    [self.popover close];
    // A geometry refresh is not a new show. Retain the visible capsule's
    // display when screens are rearranged, unless it was disconnected.
    NSNumber *display = self.mode == 2 && !unhiding && self.panel.isVisible && !self.panel.attachedToNotch
        ? self.capsuleDisplay : nil;
    [self.panel orderOut:nil];
    [self renderNotchPanel:NO];
    self.anchor = NSZeroRect;
    self.notch = NSZeroRect;
    self.notchAuxiliaryWidths = NSZeroSize;
    if (self.mode == 1 && HasLegacyNotch()) {
        for (NSScreen *screen in NSScreen.screens) {
            NSRect notch = NotchGuide(screen);
            if (NSIsEmptyRect(notch)) continue;
            NSRect visible = screen.visibleFrame;
            visible.size.height = MIN(NSMaxY(visible), NSMinY(notch)) - NSMinY(visible);
            self.anchor = visible;
            self.anchorX = NSMidX(notch);
            self.notch = notch;
            if (@available(macOS 12.0, *)) {
                self.notchAuxiliaryWidths = NSMakeSize(NSWidth(screen.auxiliaryTopLeftArea),
                                                       NSWidth(screen.auxiliaryTopRightArea));
            }
            break;
        }
    }
    [self renderPanel:NO retainingDisplay:display];
    [self updateMenuBadge];
}

- (void)updateMenuBadge {
    NSDictionary *lead = self.data[@"lead"];
    NSInteger running = [self runningCount];
    BOOL menuOnly = NSIsEmptyRect(self.anchor) || (!NSIsEmptyRect(self.notch) && !self.expanded && !self.notchPanel.isVisible);
    if (menuOnly && running > 0) {
        NSFont *font = [NSFont monospacedDigitSystemFontOfSize:12 weight:NSFontWeightMedium];
        self.item.button.attributedTitle = [[NSAttributedString alloc]
            initWithString:[NSString stringWithFormat:@" %ld", (long)running]
                attributes:@{NSFontAttributeName: font}];
    } else {
        self.item.button.attributedTitle = [[NSAttributedString alloc] initWithString:@""];
        self.item.button.title = @"";
    }
    self.item.button.contentTintColor = Accent(lead[@"kind"]);
    NSString *tip = [self localized:@"menuTooltip" fallback:@"AITM"];
    self.item.button.toolTip = self.item.button.accessibilityLabel = tip;
}

- (void)update:(NSDictionary *)data mode:(uint8_t)mode {
    BOOL placementChanged = self.mode != mode;
    self.mode = mode;
    self.data = data;
    [self prepareMenu];
    if (placementChanged) {
        [self refreshPlacement:nil];
    } else {
        [self renderPanel:NO retainingDisplay:nil];
        [self updateMenuBadge];
    }
    if (self.popover.isShown) [self replacePopoverContent];
}

- (void)installMonitors {
    if (self.localMonitor) return;
    __weak AITMTopBar *weakSelf = self;
    NSEventMask clicks = NSEventMaskLeftMouseDown | NSEventMaskRightMouseDown;
    self.localMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:clicks | NSEventMaskKeyDown handler:^NSEvent *(NSEvent *event) {
        AITMTopBar *bar = weakSelf;
        if (event.type == NSEventTypeKeyDown) {
            if (event.keyCode == 53 && event.window == bar.panel) {
                [bar collapse];
                return nil;
            }
        } else if (!event.window || (event.window != bar.panel && event.window != bar.notchPanel)) {
            [bar collapse];
        }
        return event;
    }];
    self.mouseMonitor = [NSEvent addGlobalMonitorForEventsMatchingMask:clicks handler:^(NSEvent *event __unused) {
        [weakSelf collapse];
    }];
}

- (void)removeMonitors {
    if (self.localMonitor) [NSEvent removeMonitor:self.localMonitor];
    if (self.mouseMonitor) [NSEvent removeMonitor:self.mouseMonitor];
    self.localMonitor = nil;
    self.mouseMonitor = nil;
}

- (void)expand:(id)sender {
    if (self.expanded) return;
    self.hoverGeneration++;
    self.expanded = YES;
    self.hoverExpanded = sender == nil;
    [self renderPanel:YES retainingDisplay:nil];
    [self installMonitors];
    if (sender) {
        [self.panel makeKeyWindow];
        [self restoreFocus:@"monitor" inView:self.panel.contentView];
    }
}

- (void)toggleNotch:(id)sender {
    if (!self.expanded) {
        [self expand:sender];
    } else if (self.hoverExpanded) {
        self.hoverExpanded = NO;
        [self.panel makeKeyWindow];
        [self restoreFocus:@"monitor" inView:self.panel.contentView];
    } else {
        [self collapse];
    }
}

- (void)collapse {
    if (!self.expanded) return;
    self.expanded = NO;
    self.hoverExpanded = NO;
    self.hoverGeneration++;
    [self removeMonitors];
    [self.panel resignKeyWindow];
    [self renderPanel:YES retainingDisplay:nil];
}

- (void)collapseButton:(id)sender { [self collapse]; }

- (BOOL)pointerOverTopBar {
    NSPoint point = NSEvent.mouseLocation;
    return (self.panel.isVisible && NSPointInRect(point, self.panel.frame)) ||
           (self.notchPanel.isVisible && NSPointInRect(point, self.notchPanel.frame));
}

- (void)hoverEntered {
    if (self.expanded || ![self.data[@"hover"] boolValue]) return;
    NSUInteger generation = ++self.hoverGeneration;
    __weak AITMTopBar *weakSelf = self;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 240 * NSEC_PER_MSEC), dispatch_get_main_queue(), ^{
        AITMTopBar *bar = weakSelf;
        if (bar && bar.hoverGeneration == generation && [bar.data[@"hover"] boolValue] &&
            [bar pointerOverTopBar]) [bar expand:nil];
    });
}

- (void)hoverExited {
    if (self.expanded && !self.hoverExpanded) return;
    NSUInteger generation = ++self.hoverGeneration;
    __weak AITMTopBar *weakSelf = self;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 300 * NSEC_PER_MSEC), dispatch_get_main_queue(), ^{
        AITMTopBar *bar = weakSelf;
        if (bar && bar.hoverGeneration == generation && bar.hoverExpanded &&
            ![bar pointerOverTopBar]) [bar collapse];
    });
}

- (void)replacePopoverContent {
    NSScreen *screen = self.item.button.window.screen ?: NSScreen.screens.firstObject;
    CGFloat width = MIN(PanelWidth, NSWidth(screen.visibleFrame) - 2 * ScreenMargin);
    NSView *old = self.popover.isShown ? self.popover.contentViewController.view : nil;
    NSView *dashboard = [self dashboard:width detached:YES];
    self.popover.contentViewController.view = dashboard;
    self.popover.contentSize = dashboard.frame.size;
    PreserveListScroll(old, dashboard);
}

- (void)togglePopover:(id)sender {
    if (NSApp.currentEvent.type == NSEventTypeRightMouseUp) {
        NSMenu *menu = [[NSMenu alloc] init];
        NSArray<NSString *> *titles = @[
            [self localized:@"openExplorer" fallback:@"AITM"],
            [self localized:@"topBarSettings" fallback:@"AITM"],
            [self localized:@"quitAitm" fallback:@"Quit AITM"],
        ];
        SEL selections[] = {@selector(openMonitor:), @selector(openSettings:), @selector(quit:)};
        for (NSUInteger i = 0; i < titles.count; i++) {
            NSMenuItem *entry = [menu addItemWithTitle:titles[i] action:selections[i] keyEquivalent:@""];
            entry.target = self;
        }
        [menu popUpMenuPositioningItem:nil atLocation:NSMakePoint(0, NSHeight(self.item.button.bounds)) inView:self.item.button];
        return;
    }
    if (self.popover.isShown) {
        [self.popover close];
        return;
    }
    [self collapse];
    if (!self.popover) {
        self.popover = [[NSPopover alloc] init];
        self.popover.behavior = NSPopoverBehaviorTransient;
        self.popover.contentViewController = [[NSViewController alloc] init];
        self.popover.appearance = [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua];
    }
    self.popover.animates = ![self reduceMotion];
    [self replacePopoverContent];
    [self.popover showRelativeToRect:self.item.button.bounds ofView:self.item.button preferredEdge:NSRectEdgeMinY];
}

- (void)send:(uint8_t)kind session:(NSDictionary *)session {
    [self.popover close];
    [self collapse];
    self.action(kind, [session[@"source"] UTF8String], [session[@"session"] UTF8String]);
}

- (void)openSession:(AITMButton *)sender { [self send:3 session:sender.session]; }
- (void)openMonitor:(id)sender { [self send:0 session:nil]; }
- (void)openSettings:(id)sender { [self send:1 session:nil]; }
- (void)quit:(id)sender { [self send:2 session:nil]; }

- (void)stop {
    self.hoverGeneration++;
    [self removeMonitors];
    [self.popover close];
    [self.panel orderOut:nil];
    [self renderNotchPanel:NO];
    if (self.item) [[NSStatusBar systemStatusBar] removeStatusItem:self.item];
    [NSNotificationCenter.defaultCenter removeObserver:self];
    [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:self];
}
@end

static AITMTopBar *TopBar;

void aitm_top_bar_update(uint8_t mode, const uint8_t *bytes, size_t length, AITMAction action) {
    @autoreleasepool {
        NSDictionary *data = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:bytes length:length]
            options:0 error:NULL];
        if (![data isKindOfClass:NSDictionary.class]) return;
        if (!TopBar) TopBar = [[AITMTopBar alloc] init];
        TopBar.action = action;
        [TopBar update:data mode:mode];
    }
}

void aitm_top_bar_close(void) {
    [TopBar stop];
    TopBar = nil;
}
