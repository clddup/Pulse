// Standalone AppKit integration check. Uses only synthetic readings.
#import "../src/toolbar.m"
#include <assert.h>

static int lastAction;
static void record(int tag, const char *text) { lastAction = tag; }

// Draw at 1x and 2x, without an on-screen window. Check both the
// outline and interior of the small marks, not just a non-nil NSImage.
static void testMenuMarks(void) {
    for (int scale = 1; scale <= 2; ++scale) {
        size_t side = 16 * scale;
        unsigned char alpha[32 * 32];
        CGContextRef c = CGBitmapContextCreate(alpha, side, side, 8, side, NULL, (CGBitmapInfo)kCGImageAlphaOnly);
        assert(c);
        for (PulseMark mark = MarkWave; mark <= MarkMemory; ++mark) {
            assert(markImage(mark, 16).isTemplate);
            CGRect box = CGRectMake(0, 0, side, side);
            CGContextClearRect(c, box);
            drawMark(mark, c, box);
            int ink = 0, left = 0, right = 0;
            for (size_t i = 0; i < side * side; ++i) {
                if (alpha[i] <= 64) continue;
                ink++;
                left += i % side < side / 4;
                right += i % side >= side * 3 / 4;
            }
            assert(ink > side * side / 10 && ink < side * side * 3 / 4);
            assert(left && right);
        }
        CGContextRelease(c);
    }
}

// A stored value alone does not prove the header still paints after reopening.
static NSData *drawHeader(PulseStatusView *view) {
    NSBitmapImageRep *bitmap = [view bitmapImageRepForCachingDisplayInRect:view.bounds];
    assert(bitmap && view.tracking);
    [view cacheDisplayInRect:view.bounds toBitmapImageRep:bitmap];
    return [NSData dataWithBytes:bitmap.bitmapData length:bitmap.bytesPerRow * bitmap.pixelsHigh];
}

int main(int argc, char **argv) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        testMenuMarks();
        [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
        [NSApp finishLaunching];
        controller = [PulseToolbar new];
        controller.send = record;
        pulse_menu_only(1);
        assert(NSApp.activationPolicy == NSApplicationActivationPolicyRegular);
        assert(pulse_status_enable(1));
        NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,300,200)
            styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        controller.window = window;
        pulse_menu_only(1);
        assert(NSApp.activationPolicy == NSApplicationActivationPolicyRegular);
        controller.window = nil;
        pulse_menu_only(1);
        assert(NSApp.activationPolicy == NSApplicationActivationPolicyAccessory);
        NSMenu *menu = controller.status.menu;
        NSMenuItem *header = [menu itemAtIndex:0];
        PulseStatusView *view = (PulseStatusView *)header.view;
        assert(!header.enabled && !header.action && view && menu.delegate == view);
        assert(!view.subviews.count && !view.tracking);
        assert(menu.itemArray.lastObject.action == @selector(terminate:));
        NSMenuItem *mcp = [menu itemWithTag:McpDisable];
        assert(mcp && mcp.hidden);
        pulse_mcp_state(1, 0);
        assert(!mcp.hidden);
        [menu performActionForItemAtIndex:[menu indexOfItem:mcp]];
        assert(lastAction == McpDisable);
        pulse_mcp_state(0, 0);
        assert(mcp.hidden);
        assert(![menu itemWithTitle:@"后台采样频率"]);
        NSMenuItem *settings = [menu itemWithTitle:@"设置…"];
        assert(settings);
        [menu performActionForItemAtIndex:[menu indexOfItem:settings]];
        assert(lastAction == ShowSettings);
        pulse_menu_only(1);
        pulse_status_update("已暂停","—","—",NAN,NAN);
        assert(isnan(view.load) && isnan(view.used));
        assert(!view.subviews.count && [controller.status.button.toolTip containsString:@"已暂停"]);
        [menu.delegate menuNeedsUpdate:menu];
        assert([menu itemWithTag:ShowMain].image && settings.image && menu.itemArray.lastObject.image);
        [menu.delegate menuWillOpen:menu];
        [menu.delegate menuWillOpen:menu];
        assert(view.tracking && !view.subviews.count);
        assert([view.stateText isEqual:@"已暂停"]);
        NSData *paused = drawHeader(view);
        pulse_status_update("更新于  14:10:58","14.9%","11.07 GiB",0.149,11.07/16);
        assert([view.cpuText isEqual:@"14.9%"]);
        assert([view.memoryText isEqual:@"11.07 GiB"]);
        assert([header.accessibilityLabel containsString:@"11.07 GiB"]);
        assert([view.accessibilityValue isEqual:header.accessibilityLabel]);
        NSData *live = drawHeader(view);
        assert(![paused isEqual:live]);
        [menu.delegate menuDidClose:menu];
        assert(!view.subviews.count && !view.tracking && !view.cpuColor && !view.memoryColor);
        pulse_status_update("更新于  14:11:00","23.1%","11.42 GiB",0.231,11.42/16);
        assert(!view.subviews.count && [header.accessibilityLabel containsString:@"23.1%"]);
        [menu.delegate menuWillOpen:menu];
        assert([view.cpuText isEqual:@"23.1%"]);
        assert([view.memoryText isEqual:@"11.42 GiB"]);
        assert(![drawHeader(view) isEqual:live]);
        [menu.delegate menuDidClose:menu];
        if (argc > 1) {
            menu.appearance = [NSAppearance appearanceNamed:argc > 2 ? NSAppearanceNameDarkAqua : NSAppearanceNameAqua];
            NSTimer *timer = [NSTimer timerWithTimeInterval:0.45 repeats:NO block:^(NSTimer *timer) {
                NSWindow *window = view.window;
                assert(window && [view.cpuText isEqual:@"23.1%"]);
                NSLog(@"menu window %@: %@, header %@",window, NSStringFromRect(window.frame),NSStringFromRect(view.frame));
                if (window && window.windowNumber > 0 && NSWidth(window.frame) < 500) {
                    NSTask *shot = [NSTask new];
                    shot.executableURL = [NSURL fileURLWithPath:@"/usr/sbin/screencapture"];
                    shot.arguments = @[@"-x", [NSString stringWithFormat:@"-l%ld",(long)window.windowNumber],
                                       [NSString stringWithUTF8String:argv[1]]];
                    if ([shot launchAndReturnError:nil]) [shot waitUntilExit];
                }
                [menu cancelTracking];
            }];
            [NSRunLoop.mainRunLoop addTimer:timer forMode:NSRunLoopCommonModes];
            [menu popUpMenuPositioningItem:nil atLocation:NSMakePoint(300,600) inView:nil];
            assert(!view.subviews.count);
        }
        [menu performActionForItemAtIndex:2];
        assert(lastAction == ShowMain);
        assert(NSApp.activationPolicy == NSApplicationActivationPolicyRegular);
        pulse_status_enable(0);
        assert(!controller.status);
        puts("status: OK");
    }
}
