// Exercise the AppKit placement code without creating any windows or changing
// the user's monitor layout, pointer, permissions or focused application.
#import "../apps/desktop/src/macos/top_bar.m"
#include <assert.h>

@interface FixtureScreen : NSObject
@property NSRect frame;
@property CGFloat backingScaleFactor;
@property NSDictionary *deviceDescription;
@end
@implementation FixtureScreen
@end

static NSScreen *Display(NSNumber *identifier, NSRect frame, CGFloat scale) {
    FixtureScreen *screen = [FixtureScreen new];
    screen.frame = frame;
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

int main(void) {
    @autoreleasepool {
        NSScreen *primary = Display(@1, NSMakeRect(0, 0, 1440, 900), 2);
        NSScreen *left = Display(@2, NSMakeRect(-1920, -180, 1920, 1080), 1);
        NSScreen *above = Display(@3, NSMakeRect(0, 900, 1680, 1050), 1);
        NSArray *screens = @[primary, left, above];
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
        assert(CapsuleScreen(@[primary, above, left], @2, pointer, ReadFrame) == left);
        assert(reads == 1);
        assert(CapsuleScreen(screens, nil, pointer, ReadFrame) == above);
        assert(reads == 2);
        assert(CapsuleScreen(@[primary, above], @2, pointer, ReadFrame) == above);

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
