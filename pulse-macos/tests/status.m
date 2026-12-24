// Standalone AppKit integration check. Uses only synthetic readings.
#import "../src/toolbar.m"
#include <assert.h>

static int lastAction;
static void record(int tag, const char *text) { lastAction = tag; }

int main(int argc, char **argv) {
    @autoreleasepool {
        [NSApplication sharedApplication];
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
        assert(!header.enabled && !header.action && view);
        assert(menu.itemArray.lastObject.action == @selector(terminate:));
        NSMenu *rates = [menu itemWithTitle:@"后台采样频率"].submenu;
        assert(!controller.window && rates.numberOfItems == 6);
        pulse_background_interval(5);
        [rates update];
        assert([rates itemWithTag:BackgroundRefresh+5].state == NSControlStateValueOn);
        for (NSNumber *n in @[@1,@2,@5,@10,@15,@30]) {
            NSInteger tag = BackgroundRefresh + n.integerValue;
            assert([rates itemWithTag:tag].enabled);
            [rates performActionForItemAtIndex:[rates indexOfItemWithTag:tag]];
            assert(lastAction == tag);
            pulse_background_interval(n.intValue);
            [rates update];
            for (NSMenuItem *item in rates.itemArray)
                assert(item.state == (item.tag == tag));
        }
        pulse_status_update("已暂停","—","—",NAN,NAN);
        assert(isnan(view.load) && isnan(view.used));
        assert([view.state.stringValue isEqual:@"已暂停"]);
        pulse_status_update("更新于  14:10:58","14.9%","11.07 GiB",0.149,11.07/16);
        assert([view.cpu.stringValue isEqual:@"14.9%"]);
        assert([view.memory.stringValue isEqual:@"11.07 GiB"]);
        assert([header.accessibilityLabel containsString:@"11.07 GiB"]);
        if (argc > 1) {
            menu.appearance = [NSAppearance appearanceNamed:argc > 2 ? NSAppearanceNameDarkAqua : NSAppearanceNameAqua];
            NSTimer *timer = [NSTimer timerWithTimeInterval:0.45 repeats:NO block:^(NSTimer *timer) {
                NSWindow *window = view.window;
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
        }
        [menu performActionForItemAtIndex:2];
        assert(lastAction == ShowMain);
        assert(NSApp.activationPolicy == NSApplicationActivationPolicyRegular);
        pulse_status_enable(0);
        assert(!controller.status);
        puts("status: OK");
    }
}
