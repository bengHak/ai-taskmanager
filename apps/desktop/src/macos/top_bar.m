#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#include <stdint.h>
#include <sys/sysctl.h>

typedef void (*AITMAction)(uint8_t, const char *, const char *);

static const CGFloat CapsuleHeight = 38;
static const CGFloat PanelWidth = 428;
static const CGFloat ScreenMargin = 8;
static const CGFloat NotchStatusWidth = 104;
static const CGFloat NotchControlWidth = 50;

static NSColor *Color(uint32_t rgb) {
    return [NSColor colorWithSRGBRed:((rgb >> 16) & 255) / 255.0
                              green:((rgb >> 8) & 255) / 255.0
                               blue:(rgb & 255) / 255.0 alpha:1];
}

static NSColor *Accent(NSString *kind) {
    if ([kind isEqualToString:@"waiting"]) return Color(0xffcb75);
    if ([kind isEqualToString:@"lost"]) return Color(0xff929d);
    if ([kind isEqualToString:@"result"]) return Color(0x78daff);
    if ([kind isEqualToString:@"running"]) return Color(0x78edba);
    return Color(0xc4b1ff);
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
@property(nonatomic, copy) NSString *group;
@end
@implementation AITMButton
- (BOOL)needsPanelToBecomeKey { return YES; }
- (BOOL)becomeFirstResponder {
    BOOL result = [super becomeFirstResponder];
    if (result) self.needsDisplay = YES;
    return result;
}
- (BOOL)resignFirstResponder {
    BOOL result = [super resignFirstResponder];
    self.needsDisplay = YES;
    return result;
}
- (void)drawRect:(NSRect)dirty {
    [super drawRect:dirty];
    if (self.window.isKeyWindow && self.window.firstResponder == self) {
        [Color(0xcebcff) setStroke];
        NSBezierPath *outline = [NSBezierPath bezierPathWithRoundedRect:NSInsetRect(self.bounds, 1.5, 1.5)
            xRadius:8 yRadius:8];
        outline.lineWidth = 1.5;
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

static CAGradientLayer *Gradient(NSView *view, NSRect frame, NSArray *colors, BOOL radial) {
    CAGradientLayer *gradient = [CAGradientLayer layer];
    gradient.frame = frame;
    gradient.colors = colors;
    if (radial) {
        gradient.type = kCAGradientLayerRadial;
        gradient.startPoint = CGPointMake(0.11, 0.0);
        gradient.endPoint = CGPointMake(0.76, 0.85);
    } else {
        gradient.startPoint = CGPointMake(0, .5);
        gradient.endPoint = CGPointMake(1, .5);
        gradient.cornerRadius = frame.size.height / 2;
    }
    [view.layer addSublayer:gradient];
    return gradient;
}

static void Ribbon(NSView *view, CGFloat width, CGFloat y) {
    Gradient(view, NSMakeRect(16, y, width - 32, 1.5),
             @[(__bridge id)Color(0x7059fb).CGColor, (__bridge id)Color(0xd797ff).CGColor,
               (__bridge id)Color(0xffbc91).CGColor, (__bridge id)Color(0x71e5cf).CGColor], NO);
}

static void AttachToNotch(NSView *view, CGFloat notchWidth, CGFloat shoulder, CGFloat radius) {
    NSRect bounds = view.bounds;
    CGFloat width = NSWidth(bounds);
    CGFloat height = NSHeight(bounds);
    CGFloat inset = MAX(0, (width - notchWidth) / 2);
    CGFloat neck = floor(shoulder / 3);
    CGFloat curve = (shoulder - neck) * .4;
    CGMutablePathRef outline = CGPathCreateMutable();
    CGPathMoveToPoint(outline, NULL, inset, 0);
    // In flipped coordinates, these curves join the hardware at the top edge
    // and ease outward before the panel's sides become vertical.
    CGPathAddLineToPoint(outline, NULL, inset, neck);
    CGPathAddCurveToPoint(outline, NULL, inset, neck + curve, 0, shoulder - curve, 0, shoulder);
    CGPathAddLineToPoint(outline, NULL, 0, height - radius);
    CGPathAddQuadCurveToPoint(outline, NULL, 0, height, radius, height);
    CGPathAddLineToPoint(outline, NULL, width - radius, height);
    CGPathAddQuadCurveToPoint(outline, NULL, width, height, width, height - radius);
    CGPathAddLineToPoint(outline, NULL, width, shoulder);
    CGPathAddCurveToPoint(outline, NULL, width, shoulder - curve, width - inset, neck + curve,
                         width - inset, neck);
    CGPathAddLineToPoint(outline, NULL, width - inset, 0);

    CAShapeLayer *mask = [CAShapeLayer layer];
    mask.frame = bounds;
    mask.path = outline;
    view.layer.mask = mask;
    CAShapeLayer *edge = [CAShapeLayer layer];
    edge.frame = bounds;
    edge.path = outline;
    edge.fillColor = NSColor.clearColor.CGColor;
    edge.strokeColor = Color(0x63537c).CGColor;
    edge.lineWidth = 1.5;
    [view.layer addSublayer:edge];
    CGPathRelease(outline);

    CAGradientLayer *seam = [CAGradientLayer layer];
    seam.frame = NSMakeRect(0, 0, width, shoulder);
    seam.colors = @[(__bridge id)NSColor.blackColor.CGColor,
                    (__bridge id)[NSColor.blackColor colorWithAlphaComponent:0].CGColor];
    seam.startPoint = CGPointMake(.5, 0);
    seam.endPoint = CGPointMake(.5, 1);
    [view.layer addSublayer:seam];
}

static NSTextField *Text(NSView *parent, NSString *text, NSRect frame, CGFloat size,
                         NSFontWeight weight, NSColor *color, BOOL digits) {
    NSTextField *label = [NSTextField labelWithString:text ?: @""];
    label.frame = frame;
    label.font = digits ? [NSFont monospacedDigitSystemFontOfSize:size weight:weight]
                        : [NSFont systemFontOfSize:size weight:weight];
    label.textColor = color;
    label.lineBreakMode = NSLineBreakByTruncatingTail;
    label.maximumNumberOfLines = 1;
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

@class AITMTopBar;
@interface AITMPanel : NSPanel
@property(nonatomic, weak) AITMTopBar *controller;
@end

@interface AITMNotchWing : AITMPanel
@end

@interface AITMTrackedView : AITMView
@property(nonatomic, weak) AITMTopBar *controller;
@property(nonatomic) NSTrackingArea *tracking;
@end

@interface AITMTopBar : NSObject
@property(nonatomic) uint8_t mode;
@property(nonatomic) AITMAction action;
@property(nonatomic) NSDictionary *data;
@property(nonatomic) AITMPanel *panel;
@property(nonatomic) AITMNotchWing *leftWing;
@property(nonatomic) AITMNotchWing *rightWing;
@property(nonatomic) NSStatusItem *item;
@property(nonatomic) NSPopover *popover;
@property(nonatomic) id localMonitor;
@property(nonatomic) id mouseMonitor;
@property(nonatomic) BOOL expanded;
@property(nonatomic) BOOL hoverExpanded;
@property(nonatomic, copy) NSString *selectedGroup;
@property(nonatomic) NSUInteger hoverGeneration;
@property(nonatomic) NSRect anchor;
@property(nonatomic) CGFloat anchorX;
@property(nonatomic) NSRect notch;
- (void)collapse;
- (void)hoverEntered;
- (void)hoverExited;
- (void)refreshPlacement:(NSNotification *)notification;
- (void)update:(NSDictionary *)data mode:(uint8_t)mode;
- (void)stop;
@end

@implementation AITMNotchWing
- (BOOL)canBecomeKeyWindow { return NO; }
- (NSRect)constrainFrameRect:(NSRect)frame toScreen:(NSScreen *)screen {
    // The controller positions each wing in the camera's auxiliary top area.
    return frame;
}
@end

@implementation AITMPanel
- (BOOL)canBecomeKeyWindow { return YES; }
- (BOOL)canBecomeMainWindow { return NO; }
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

static CGFloat FloatingTop(NSScreen *screen) {
    CGFloat top = NSMaxY(screen.visibleFrame);
    if (@available(macOS 12.0, *)) top = MIN(top, NSMaxY(screen.frame) - screen.safeAreaInsets.top);
    // Keep space for the system menu bar when it is configured to hide.
    return MIN(top, NSMaxY(screen.frame) - [NSStatusBar systemStatusBar].thickness) - ScreenMargin;
}

@implementation AITMTopBar
- (instancetype)init {
    self = [super init];
    if (!self) return nil;
    NSNotificationCenter *app = [NSNotificationCenter defaultCenter];
    [app addObserver:self selector:@selector(refreshPlacement:) name:NSApplicationDidChangeScreenParametersNotification object:nil];
    NSNotificationCenter *workspace = NSWorkspace.sharedWorkspace.notificationCenter;
    [workspace addObserver:self selector:@selector(refreshPlacement:) name:NSWorkspaceActiveSpaceDidChangeNotification object:nil];
    [workspace addObserver:self selector:@selector(refreshPlacement:) name:NSWorkspaceDidWakeNotification object:nil];
    return self;
}

- (BOOL)reduceMotion {
    return [self.data[@"reduced"] boolValue] || [NSWorkspace sharedWorkspace].accessibilityDisplayShouldReduceMotion;
}

- (void)preparePanel {
    if (self.panel) return;
    AITMPanel *panel = [[AITMPanel alloc] initWithContentRect:NSMakeRect(0, 0, 232, CapsuleHeight)
        styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
        backing:NSBackingStoreBuffered defer:NO];
    panel.controller = self;
    panel.title = @"AITM 작업 상태";
    panel.opaque = NO;
    panel.backgroundColor = NSColor.clearColor;
    panel.hasShadow = YES;
    panel.level = NSFloatingWindowLevel;
    panel.hidesOnDeactivate = NO;
    panel.becomesKeyOnlyIfNeeded = YES;
    panel.collectionBehavior = NSWindowCollectionBehaviorMoveToActiveSpace |
        NSWindowCollectionBehaviorTransient | NSWindowCollectionBehaviorFullScreenNone |
        NSWindowCollectionBehaviorIgnoresCycle;
    self.panel = panel;
}

- (AITMNotchWing *)newWingWithTitle:(NSString *)title {
    AITMNotchWing *wing = [[AITMNotchWing alloc] initWithContentRect:NSMakeRect(0, 0, 1, 1)
        styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
        backing:NSBackingStoreBuffered defer:NO];
    wing.title = title;
    wing.opaque = NO;
    wing.backgroundColor = NSColor.clearColor;
    wing.hasShadow = NO;
    wing.level = NSStatusWindowLevel;
    wing.hidesOnDeactivate = NO;
    wing.collectionBehavior = NSWindowCollectionBehaviorMoveToActiveSpace |
        NSWindowCollectionBehaviorTransient | NSWindowCollectionBehaviorFullScreenNone |
        NSWindowCollectionBehaviorIgnoresCycle;
    return wing;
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
    [button setAccessibilityLabel:@"AITM 작업 상태"];
}

- (NSView *)notchWing:(NSSize)size leading:(BOOL)leading {
    NSDictionary *lead = self.data[@"lead"];
    NSNumber *count = lead[@"count"];
    NSColor *tone = Accent(lead[@"kind"]);
    CGFloat middle = size.height / 2;
    AITMTrackedView *view = [[AITMTrackedView alloc] initWithFrame:NSMakeRect(0, 0, size.width, size.height)];
    view.controller = self;
    view.wantsLayer = YES;
    view.layer.backgroundColor = Color(0x12101b).CGColor;
    view.layer.cornerRadius = 10;
    view.layer.maskedCorners = leading ? kCALayerMinXMinYCorner | kCALayerMinXMaxYCorner
                                      : kCALayerMaxXMinYCorner | kCALayerMaxXMaxYCorner;
    view.layer.masksToBounds = YES;
    // Fade to black where the material touches the hardware camera housing.
    NSColor *nearNotch = Color(0x08080a);
    NSColor *outer = Color(0x252036);
    NSArray *colors = leading ? @[(__bridge id)outer.CGColor, (__bridge id)nearNotch.CGColor]
                             : @[(__bridge id)nearNotch.CGColor, (__bridge id)outer.CGColor];
    Gradient(view, view.bounds, colors, NO).cornerRadius = 0;
    if (leading) {
        Icon(view, lead[@"icon"], NSMakeRect(9, middle - 9, 16, 18), 12, tone);
        Text(view, lead[@"compactLabel"] ?: lead[@"label"],
             NSMakeRect(29, middle - 8, size.width - 34, 17), 11,
             NSFontWeightSemibold, Color(0xf8f5ff), NO);
    } else {
        if (count.integerValue > 0) {
            NSString *displayCount = count.integerValue > 99 ? @"99+" : count.stringValue;
            NSTextField *number = Text(view, displayCount, NSMakeRect(4, middle - 8, 24, 17), 11,
                                       NSFontWeightBold, tone, YES);
            number.alignment = NSTextAlignmentCenter;
        }
        CGFloat chevronX = count.integerValue > 0 ? 29 : (size.width - 15) / 2;
        Icon(view, self.expanded ? @"chevron.up" : @"chevron.down",
             NSMakeRect(chevronX, middle - 8, 15, 16), 9, Color(0xc6b9e0));
    }
    AITMButton *hit = Button(view, @"", view.bounds, self, @selector(toggleNotch:));
    hit.bordered = NO;
    NSString *action = self.expanded ? @"접기" : @"펼치기";
    [hit setAccessibilityLabel:count.integerValue > 0
        ? [NSString stringWithFormat:@"%@ %@ · %@", lead[@"label"], count, action]
        : [NSString stringWithFormat:@"%@ · %@", lead[@"label"], action]];
    return view;
}

- (void)renderNotchWings:(BOOL)visible {
    if (!visible) {
        [self.leftWing orderOut:nil];
        [self.rightWing orderOut:nil];
        return;
    }
    if (!self.leftWing) self.leftWing = [self newWingWithTitle:@"AITM 노치 왼쪽"];
    if (!self.rightWing) self.rightWing = [self newWingWithTitle:@"AITM 노치 오른쪽"];
    NSRect left = NSMakeRect(floor(NSMinX(self.notch)) - NotchStatusWidth, NSMinY(self.notch),
                             NotchStatusWidth, NSHeight(self.notch));
    NSRect right = NSMakeRect(ceil(NSMaxX(self.notch)), NSMinY(self.notch),
                              NotchControlWidth, NSHeight(self.notch));
    self.leftWing.contentView = [self notchWing:left.size leading:YES];
    self.rightWing.contentView = [self notchWing:right.size leading:NO];
    [self.leftWing setFrame:left display:YES];
    [self.rightWing setFrame:right display:YES];
    if (!self.leftWing.isVisible) [self.leftWing orderFrontRegardless];
    if (!self.rightWing.isVisible) [self.rightWing orderFrontRegardless];
}

- (NSView *)compactPanel:(CGFloat)width {
    NSDictionary *lead = self.data[@"lead"];
    NSColor *tone = Accent(lead[@"kind"]);
    NSColor *white = Color(0xf8f5ff);
    CGFloat count = [lead[@"count"] integerValue];
    AITMTrackedView *view = [[AITMTrackedView alloc] initWithFrame:NSMakeRect(0, 0, width, CapsuleHeight)];
    view.controller = self;
    view.wantsLayer = YES;
    view.layer.backgroundColor = Color(0x13101f).CGColor;
    view.layer.cornerRadius = CapsuleHeight / 2;
    view.layer.borderColor = Color(0x60537f).CGColor;
    view.layer.borderWidth = 1;
    view.layer.masksToBounds = YES;
    Gradient(view, view.bounds, @[(__bridge id)Color(0x392463).CGColor,
                                  (__bridge id)Color(0x13101f).CGColor], YES);
    Ribbon(view, width, 1);
    Icon(view, lead[@"icon"], NSMakeRect(12, 8, 23, 22), 14, tone);
    Text(view, lead[@"label"], NSMakeRect(41, 10, width - (count > 0 ? 105 : 72), 20), 13,
         NSFontWeightSemibold, white, NO);
    if (count > 0) {
        AITMView *badge = Surface(NSMakeRect(width - 67, 8, 35, 22), 8, [tone colorWithAlphaComponent:.15], nil);
        [view addSubview:badge];
        NSTextField *number = Text(badge, [lead[@"count"] stringValue], NSMakeRect(2, 3, 31, 17), 12,
                                   NSFontWeightBold, tone, YES);
        number.alignment = NSTextAlignmentCenter;
    }
    Icon(view, @"chevron.down", NSMakeRect(width - 26, 10, 16, 18), 9, Color(0xc6b9e0));
    AITMButton *hit = Button(view, @"", view.bounds, self, @selector(expand:));
    hit.bordered = NO;
    [hit setAccessibilityLabel:count > 0 ?
        [NSString stringWithFormat:@"%@ %@ · 펼치기", lead[@"label"], lead[@"count"]] :
        [NSString stringWithFormat:@"%@ · 펼치기", lead[@"label"]]];
    return view;
}

- (NSView *)dashboard:(CGFloat)width detached:(BOOL)detached {
    NSDictionary *lead = self.data[@"lead"];
    NSArray<NSDictionary *> *groups = self.data[@"groups"];
    NSMutableArray<NSDictionary *> *rows = [NSMutableArray arrayWithCapacity:3];
    for (NSDictionary *row in self.data[@"rows"]) {
        if (self.selectedGroup && ![row[@"kind"] isEqualToString:self.selectedGroup]) continue;
        [rows addObject:row];
        if (rows.count == 3) break;
    }
    BOOL empty = rows.count == 0;
    CGFloat height = 145 + (empty ? 52 : 45 * rows.count) + 39;
    BOOL attached = !detached && !NSIsEmptyRect(self.notch);
    CGFloat inset = attached ? 15 : 0;
    NSColor *white = Color(0xf7f3ff);
    NSColor *secondary = Color(0xc5badb);
    NSColor *tone = Accent(lead[@"kind"]);
    AITMTrackedView *tracked = [[AITMTrackedView alloc] initWithFrame:NSMakeRect(0, 0, width, height + inset)];
    if (!detached) tracked.controller = self;
    tracked.wantsLayer = YES;
    AITMView *shell = Surface(tracked.bounds, attached ? 0 : 22, Color(0x151122),
                              attached ? nil : Color(0x63537c));
    [tracked addSubview:shell];
    Gradient(shell, shell.bounds,
             @[(__bridge id)Color(0x392561).CGColor, (__bridge id)Color(0x191329).CGColor,
               (__bridge id)Color(0x151122).CGColor], YES);
    AITMView *view = shell;
    if (attached) {
        AttachToNotch(shell, NSWidth(self.notch), 25, 22);
        Ribbon(shell, width, NSHeight(shell.bounds) - 7);
        view = [[AITMView alloc] initWithFrame:NSMakeRect(0, inset, width, height)];
        [shell addSubview:view];
    } else {
        Ribbon(shell, width, 1);
    }
    AITMView *badge = Surface(NSMakeRect(17, 17, 39, 39), 13, [tone colorWithAlphaComponent:.17],
                              [tone colorWithAlphaComponent:.35]);
    [view addSubview:badge];
    Icon(badge, lead[@"icon"], badge.bounds, 17, tone);
    Text(view, @"AITM 작업 상태", NSMakeRect(66, 16, width - 176, 27), 20, NSFontWeightBold, white, NO);
    Text(view, lead[@"label"], NSMakeRect(67, 43, width - 168, 18), 11, NSFontWeightSemibold, tone, NO);
    if (!detached) {
        AITMButton *collapse = Button(view, @"", NSMakeRect(width - 42, 17, 25, 25), self, @selector(collapseButton:));
        collapse.image = Symbol(@"chevron.up", 10);
        [collapse setAccessibilityLabel:@"작업 상태 접기"];
        collapse.identifier = @"collapse";
    }
    CGFloat cellWidth = (width - 34 - 3 * 6) / 4;
    [groups enumerateObjectsUsingBlock:^(NSDictionary *group, NSUInteger index, BOOL *stop __unused) {
        NSColor *tint = Accent(group[@"kind"]);
        BOOL populated = [group[@"count"] integerValue] > 0;
        BOOL selected = [group[@"kind"] isEqualToString:self.selectedGroup];
        NSRect frame = NSMakeRect(17 + (cellWidth + 6) * index, 72, cellWidth, 58);
        AITMView *cell = Surface(frame, 10, [tint colorWithAlphaComponent:selected ? .22 : populated ? .12 : .055],
                                 [tint colorWithAlphaComponent:selected ? .92 : populated ? .32 : .14]);
        [view addSubview:cell];
        Icon(cell, group[@"icon"], NSMakeRect(7, 10, 19, 18), 12, tint);
        Text(cell, [group[@"count"] stringValue], NSMakeRect(31, 6, cellWidth - 38, 29), 21,
             NSFontWeightBold, populated ? tint : secondary, YES);
        Text(cell, group[@"label"], NSMakeRect(9, 36, cellWidth - 18, 17), 10, NSFontWeightSemibold, white, NO);
        AITMButton *hit = Button(cell, @"", cell.bounds, self, @selector(filterGroup:));
        hit.bordered = NO;
        hit.group = group[@"kind"];
        hit.identifier = [@"group:" stringByAppendingString:hit.group];
        hit.enabled = populated || selected;
        [hit setAccessibilityLabel:[NSString stringWithFormat:@"%@ %@ · %@", group[@"label"], group[@"count"],
                                    selected ? @"필터 해제" : @"상태 필터"]];
    }];

    if (empty) {
        NSString *message = self.selectedGroup ? @"이 상태의 세션 없음" : lead[@"label"];
        Text(view, message, NSMakeRect(19, 156, width - 38, 24), 13, NSFontWeightMedium, secondary, NO);
    }
    [rows enumerateObjectsUsingBlock:^(NSDictionary *row, NSUInteger index, BOOL *stop __unused) {
        CGFloat rowWidth = width - 34;
        CGFloat y = 140 + 45 * index;
        NSColor *tint = Accent(row[@"kind"]);
        AITMView *line = Surface(NSMakeRect(17, y, rowWidth, 40), 9, Color(0x21192e), Color(0x3b3052));
        [view addSubview:line];
        AITMView *rowIcon = Surface(NSMakeRect(8, 6, 28, 28), 8, [tint colorWithAlphaComponent:.14], nil);
        [line addSubview:rowIcon];
        Icon(rowIcon, row[@"icon"], rowIcon.bounds, 12, tint);
        Text(line, row[@"title"], NSMakeRect(44, 5, rowWidth - 136, 19), 12, NSFontWeightSemibold, white, NO);
        Text(line, row[@"sourceLabel"], NSMakeRect(44, 22, rowWidth - 136, 14), 10, NSFontWeightMedium, secondary, NO);
        NSTextField *status = Text(line, row[@"status"], NSMakeRect(rowWidth - 99, 11, 75, 18), 10,
                                   NSFontWeightSemibold, tint, NO);
        status.alignment = NSTextAlignmentRight;
        Icon(line, @"arrow.up.right", NSMakeRect(rowWidth - 23, 10, 17, 18), 9, secondary);
        AITMButton *hit = Button(line, @"", line.bounds, self, @selector(openSession:));
        hit.bordered = NO;
        hit.session = row;
        hit.identifier = [NSString stringWithFormat:@"session:%@:%@", row[@"source"], row[@"session"]];
        [hit setAccessibilityLabel:[NSString stringWithFormat:@"%@ · %@ · %@ · 세션 열기",
                                    row[@"title"], row[@"sourceLabel"], row[@"status"]]];
    }];

    CGFloat footer = height - 37;
    AITMButton *settings = Button(view, @"설정", NSMakeRect(16, footer, 58, 25), self, @selector(openSettings:));
    settings.identifier = @"settings";
    AITMButton *monitor = Button(view, @"모니터 열기", NSMakeRect(width - 109, footer, 93, 25), self, @selector(openMonitor:));
    monitor.identifier = @"monitor";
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

- (void)renderPanel:(BOOL)animate {
    BOOL attached = !NSIsEmptyRect(self.notch);
    BOOL hidden = NSIsEmptyRect(self.anchor) ||
        (self.mode == 1 && !self.expanded && [self.data[@"lead"][@"empty"] boolValue]);
    [self renderNotchWings:attached && !hidden];
    if (hidden || (attached && !self.expanded)) {
        [self.panel orderOut:nil];
        return;
    }
    [self preparePanel];
    CGFloat available = NSWidth(self.anchor) - 2 * ScreenMargin;
    CGFloat preferred = self.expanded ? PanelWidth : 228;
    CGFloat width = MIN(available, MAX(preferred, NSWidth(self.notch) + 32));
    CGFloat x = MAX(NSMinX(self.anchor) + ScreenMargin, MIN(self.anchorX - width / 2,
                    NSMaxX(self.anchor) - ScreenMargin - width));
    NSView *content = self.expanded ? [self dashboard:width detached:NO] : [self compactPanel:width];
    NSResponder *focused = self.panel.firstResponder;
    NSString *identifier = [focused isKindOfClass:NSView.class] ? ((NSView *)focused).identifier : nil;
    NSRect frame = NSMakeRect(x, NSMaxY(self.anchor) - NSHeight(content.frame), width, NSHeight(content.frame));
    self.panel.contentView = content;
    if (animate && self.panel.isVisible && ![self reduceMotion]) {
        [NSAnimationContext runAnimationGroup:^(NSAnimationContext *context) {
            context.duration = self.expanded ? .26 : .18;
            context.timingFunction = [CAMediaTimingFunction functionWithControlPoints:.18 :.84 :.27 :1];
            [[self.panel animator] setFrame:frame display:YES];
        } completionHandler:nil];
        CABasicAnimation *fade = [CABasicAnimation animationWithKeyPath:@"opacity"];
        fade.fromValue = @0.70;
        fade.toValue = @1;
        fade.duration = .18;
        [content.layer addAnimation:fade forKey:@"appear"];
    } else {
        [self.panel setFrame:frame display:YES];
    }
    if (!self.panel.isVisible) [self.panel orderFrontRegardless];
    if (self.panel.isKeyWindow) [self restoreFocus:identifier inView:content];
}

- (void)refreshPlacement:(NSNotification *)notification {
    self.expanded = NO;
    self.hoverExpanded = NO;
    self.selectedGroup = nil;
    self.hoverGeneration++;
    [self removeMonitors];
    [self.popover close];
    [self.panel orderOut:nil];
    [self renderNotchWings:NO];
    self.anchor = NSZeroRect;
    self.notch = NSZeroRect;
    if (self.mode == 1 && HasLegacyNotch()) {
        for (NSScreen *screen in NSScreen.screens) {
            NSRect notch = NotchGuide(screen);
            if (NSIsEmptyRect(notch)) continue;
            NSRect visible = screen.visibleFrame;
            visible.size.height = MIN(NSMaxY(visible), NSMinY(notch)) - NSMinY(visible);
            self.anchor = visible;
            self.anchorX = NSMidX(notch);
            self.notch = notch;
            break;
        }
    } else if (self.mode == 2) {
        NSScreen *screen = NSScreen.screens.firstObject;
        if (screen) {
            NSRect visible = screen.visibleFrame;
            visible.size.height = FloatingTop(screen) - NSMinY(visible);
            self.anchor = visible;
            self.anchorX = NSMidX(screen.frame);
        }
    }
    [self renderPanel:NO];
    [self updateMenuBadge];
}

- (void)updateMenuBadge {
    NSDictionary *lead = self.data[@"lead"];
    NSNumber *count = lead[@"count"];
    self.item.button.title = NSIsEmptyRect(self.anchor) && count.integerValue > 0
        ? [NSString stringWithFormat:@" %@", count] : @"";
    self.item.button.contentTintColor = Accent(lead[@"kind"]);
    self.item.button.toolTip = self.item.button.accessibilityLabel = count.integerValue > 0
        ? [NSString stringWithFormat:@"AITM · %@ %@", lead[@"label"], count]
        : [NSString stringWithFormat:@"AITM · %@", lead[@"label"]];
}

- (void)update:(NSDictionary *)data mode:(uint8_t)mode {
    BOOL placementChanged = self.mode != mode;
    self.mode = mode;
    self.data = data;
    [self prepareMenu];
    if (placementChanged) {
        [self refreshPlacement:nil];
    } else {
        [self renderPanel:NO];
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
        } else if (!event.window || (event.window != bar.panel &&
                    event.window != bar.leftWing && event.window != bar.rightWing)) {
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
    [self renderPanel:YES];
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
    self.selectedGroup = nil;
    self.hoverGeneration++;
    [self removeMonitors];
    [self.panel resignKeyWindow];
    [self renderPanel:YES];
}

- (void)collapseButton:(id)sender { [self collapse]; }

- (BOOL)pointerOverTopBar {
    NSPoint point = NSEvent.mouseLocation;
    return (self.panel.isVisible && NSPointInRect(point, self.panel.frame)) ||
           (self.leftWing.isVisible && NSPointInRect(point, self.leftWing.frame)) ||
           (self.rightWing.isVisible && NSPointInRect(point, self.rightWing.frame));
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
    NSView *dashboard = [self dashboard:PanelWidth detached:YES];
    self.popover.contentViewController.view = dashboard;
    self.popover.contentSize = dashboard.frame.size;
}

- (void)togglePopover:(id)sender {
    if (NSApp.currentEvent.type == NSEventTypeRightMouseUp) {
        NSMenu *menu = [[NSMenu alloc] init];
        NSArray<NSString *> *titles = @[@"모니터 열기", @"설정", @"AITM 종료"];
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
    self.selectedGroup = nil;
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

- (void)filterGroup:(AITMButton *)sender {
    self.selectedGroup = [self.selectedGroup isEqualToString:sender.group] ? nil : sender.group;
    if (self.popover.isShown) {
        [self replacePopoverContent];
    } else {
        [self renderPanel:YES];
    }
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
    [self renderNotchWings:NO];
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
