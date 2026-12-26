// Exercise the AppKit placement code without creating any windows or changing
// the user's monitor layout, pointer, permissions or focused application.
#import "../apps/desktop/src/macos/top_bar.m"
#include <assert.h>

@interface FixtureScreen : NSObject
@property NSRect frame;
@property NSRect visibleFrame;
@property NSEdgeInsets safeAreaInsets;
@property CGFloat backingScaleFactor;
@property NSDictionary *deviceDescription;
@end
@implementation FixtureScreen
@end

static NSScreen *Display(NSNumber *identifier, NSRect frame, CGFloat scale) {
    FixtureScreen *screen = [FixtureScreen new];
    screen.frame = screen.visibleFrame = frame;
    screen.backingScaleFactor = scale;
    screen.deviceDescription = @{ @"NSScreenNumber": identifier };
    return (NSScreen *)screen;
}

static CGRect front;
static int reads;
static NSRect ReadFrame(CGFloat top) {
    reads++;
    return AppKitFrame(front, top);
}

static NSDictionary *Window(int pid, int layer, double alpha, CGRect bounds) {
    return @{
        (__bridge NSString *)kCGWindowOwnerPID: @(pid),
        (__bridge NSString *)kCGWindowLayer: @(layer),
        (__bridge NSString *)kCGWindowAlpha: @(alpha),
        (__bridge NSString *)kCGWindowBounds: CFBridgingRelease(CGRectCreateDictionaryRepresentation(bounds)),
    };
}

static void CheckGrid(NSScreen *screen) {
    FixtureScreen *fixture = (FixtureScreen *)screen;
    fixture.visibleFrame = NSMakeRect(-1840, -120, 1840, 996); // left and bottom Dock space
    fixture.safeAreaInsets = NSEdgeInsetsMake(36, 0, 0, 0);
    NSRect area = CapsuleArea(screen, 24);
    CGFloat center = NSMidX(screen.frame);
    assert(NSEqualRects(area, NSMakeRect(-1832, -112, 1824, 968)));
    NSSize compact = NSMakeSize(180, 38);
    NSRect original = NSMakeRect(-1050, 818, 180, 38);
    assert(NSEqualRects(CapsuleFrame(area, center, compact, nil), original));
    assert(NSEqualRects(CapsuleFrame(area, center, compact, @(-1)), original));
    assert(NSEqualRects(CapsuleFrame(area, center, compact, @9), original));
    CGFloat xs[] = {-1832, -1050, -188}, ys[] = {818, 353, -112};
    for (int index = 0; index < 9; index++) {
        NSRect frame = CapsuleFrame(area, center, compact, @(index));
        assert(NSEqualRects(frame, NSMakeRect(xs[index % 3], ys[index / 3], 180, 38)));
        NSRect expanded = CapsuleFrame(area, center, NSMakeSize(512, 382), @(index));
        assert(NSContainsRect(area, expanded));
        assert(NSContainsRect(expanded, frame));
        assert(NSEqualRects(CapsuleFrame(area, center, NSMakeSize(2200, 1200), @(index)), area));
    }
    // Auto-hidden menu, right Dock and a panel wider than the remaining room.
    fixture.safeAreaInsets = NSEdgeInsetsMake(0, 0, 0, 0);
    fixture.visibleFrame = NSMakeRect(-1920, -180, 1320, 1080);
    area = CapsuleArea(screen, 24);
    assert(NSEqualRects(area, NSMakeRect(-1912, -172, 1304, 1040)));
    NSRect bounded = CapsuleFrame(area, center, NSMakeSize(1220, 80), @1);
    assert(NSMaxX(bounded) == NSMaxX(area) && NSMaxY(bounded) == NSMaxY(area));
}

int main(void) {
    @autoreleasepool {
        NSScreen *primary = Display(@1, NSMakeRect(0, 0, 1440, 900), 2);
        NSScreen *left = Display(@2, NSMakeRect(-1920, -180, 1920, 1080), 1);
        NSScreen *above = Display(@3, NSMakeRect(0, 900, 1680, 1050), 1);
        NSArray *screens = @[primary, left, above];
        CheckGrid(left);
        NSPoint pointer = NSMakePoint(400, 300);
        CGRect other = CGRectMake(200, 100, 800, 600);
        CGRect focused = CGRectMake(-1400, 80, 900, 700);
        NSArray *windows = @[Window(99, 0, 1, other), Window(42, 3, 1, other),
                             Window(42, 0, 0, other), Window(42, 0, 1, CGRectZero),
                             Window(42, 0, 1, focused), Window(42, 0, 1, other)];
        front = FrontWindowBounds(windows, 42);
        assert(CGRectEqualToRect(front, focused));
        assert(CGRectIsEmpty(FrontWindowBounds(windows, 88)));
        assert(CapsuleScreen(screens, nil, pointer, ReadFrame) == left);

        // Moving focus does not move a visible capsule, even on a display
        // refresh. A new show samples focus again, before considering the mouse.
        front = CGRectMake(50, -850, 800, 500);
        assert(NSEqualRects(AppKitFrame(front, 900), NSMakeRect(50, 1250, 800, 500)));
        NSScreen *pinned = CapsuleScreen(@[primary, above, left], @2, pointer, ReadFrame);
        assert(pinned == left);
        // Position updates use the current display, even after focus moved above.
        NSRect area = CapsuleArea(pinned, 24);
        NSSize size = NSMakeSize(180, 38);
        NSRect moved = CapsuleFrame(area, NSMidX(pinned.frame), size, @8);
        assert(NSMaxX(moved) == NSMaxX(area) && NSMinY(moved) == NSMinY(area));
        assert(reads == 1);
        assert(CapsuleScreen(screens, nil, pointer, ReadFrame) == above);
        assert(reads == 2);
        NSScreen *replacement = CapsuleScreen(@[primary, above], @2, pointer, ReadFrame);
        assert(replacement == above);
        area = CapsuleArea(replacement, 24);
        NSRect restored = CapsuleFrame(area, NSMidX(replacement.frame), size, @8);
        assert(NSContainsRect(above.frame, restored));
        assert(NSMaxX(restored) == NSMaxX(area) && NSMinY(restored) == NSMinY(area));

        // Choose the larger intersection in points, even across different scales.
        front = CGRectMake(-500, 120, 800, 600);
        assert(CapsuleScreen(screens, nil, pointer, ReadFrame) == left);
        front = CGRectMake(-100, 120, 800, 600);
        assert(CapsuleScreen(screens, nil, NSMakePoint(-50, 30), ReadFrame) == primary);
        front = CGRectZero;
        assert(CapsuleScreen(screens, nil, NSMakePoint(-200, -50), ReadFrame) == left);
        front = CGRectMake(-9000, -9000, 500, 500);
        assert(CapsuleScreen(screens, nil, NSMakePoint(9999, 0), ReadFrame) == primary);
        int before = reads;
        assert(CapsuleScreen(@[primary], @3, pointer, ReadFrame) == primary);
        assert(CapsuleScreen(@[], nil, pointer, ReadFrame) == nil);
        assert(reads == before);
        puts("Passed macOS capsule placement");
    }
}
