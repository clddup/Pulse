// Standalone AppKit check. Uses only a private test window and in-process events.
// clang -fobjc-arc -framework AppKit -framework CoreGraphics -framework CoreText -framework QuartzCore -framework IOSurface pulse-macos/tests/search.m -o target/check-search
#import "../src/toolbar.m"
#import <QuartzCore/QuartzCore.h>
#include <assert.h>

static void drainQueryEvents(void) {
    __block BOOL drained = NO;
    dispatch_async(dispatch_get_main_queue(), ^{ drained = YES; });
    NSDate *limit = [NSDate dateWithTimeIntervalSinceNow:2];
    while (!drained && limit.timeIntervalSinceNow > 0)
        [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.01]];
    assert(drained);
}

static int toggles;
static int lastTag;
static void record(int tag, const char *text) {
    lastTag = tag;
    if (tag == ToggleTree) toggles++;
}

// Sample the presentation layers between two half-second ticks. No CPUI
// repaint or additional sampler callback should be needed for movement.
static void checkPlots(NSWindow *window) {
    CGFloat width = NSWidth(window.contentView.bounds);
    PulsePlotData d = {.series=4, .generation=1, .bounds={0,0,0.4,0.1},
        .rgb={0,0.5,1}, .peak=1, .horizon=1, .speed=(width*0.4-2)/60, .cursor=-1};
    PulsePlotPoint points[] = {{15,12,0}, {60,32,1}, {width*0.4-1,24,1}};
    int active = pulse_plot(&d, points, 3);
    if (NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion) {
        assert(!active && !controller.primaryPlot);
        return;
    }
    assert(active);
    d.series = 5;
    d.bounds[0] = 0.5;
    assert(pulse_plot(&d, points, 3));
    PulsePlotView *a = controller.primaryPlot, *b = controller.secondaryPlot;
    assert(a && b && ![a hitTest:NSMakePoint(18,18)]);
    d.elapsed = 0.03;
    assert([b matchesData:&d]);
    assert(pulse_plot(&d, points, 3));
    d.cursor = 1;
    assert(![b matchesData:&d]);
    assert(pulse_plot(&d, points, 3) && b.marker.path);
    d.cursor = -1;
    assert(pulse_plot(&d, points, 3) && !b.marker.path);
    [CATransaction flush];
    int advances = 0;
    CGFloat last = 0;
    for (int i=0; i<20; i++) {
        [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.016]];
        CALayer *left = a.strip.presentationLayer, *right = b.strip.presentationLayer;
        assert(left && right);
        CGFloat x = NSMinX(left.frame);
        assert(fabs(x - NSMinX(right.frame)) < 0.1 && x <= last+0.01);
        if (x < last-0.01) advances++;
        last = x;
    }
    fprintf(stderr, "plots: %d/20 advances, %.3f pt, %.3f pt/s\n", advances, -last, d.speed);
    assert(advances > 10 && -last > d.speed*0.2 && -last < d.speed*0.6);
    d.generation++;
    assert(![b matchesData:&d]);
    d.peak = 2;
    d.cursor = 1;
    assert(pulse_plot(&d, points, 3));
    assert(b.marker.path && [b.stroke animationForKey:@"sample"] && [b.area animationForKey:@"sample"]);
    d.generation = 0;
    d.horizon = 0;
    d.elapsed = 0.25;
    assert(pulse_plot(&d, points, 3));
    assert(![b.strip animationForKey:@"scroll"] && fabs(NSMinX(b.strip.frame)+0.25*d.speed)<0.01);
    d.series = 0;
    assert(pulse_plot(&d, points, 3));
    assert(!controller.secondaryPlot && !b.superview);
    clearPlots();
    assert(!a.superview);
}

// Stand in for CPUI's last frame. A non-presenter layer must be left alone.
static void checkFrameRelease(NSString *title, BOOL shouldRelease) {
    NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,64,64)
        styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable backing:NSBackingStoreBuffered defer:NO];
    window.releasedWhenClosed = NO;
    window.title = title;
    window.contentView.wantsLayer = YES;
    IOSurface *surface = [[IOSurface alloc] initWithProperties:@{
        IOSurfacePropertyKeyWidth:@64, IOSurfacePropertyKeyHeight:@64, IOSurfacePropertyKeyBytesPerElement:@4
    }];
    assert(surface);
    CALayer *frame = [CALayer layer], *other = [CALayer layer];
    frame.contentsGravity = kCAGravityTopLeft;
    frame.contents = other.contents = surface;
    [window.contentView.layer addSublayer:frame];
    [window.contentView.layer addSublayer:other];
    [window orderBack:nil];
    [window orderOut:nil];
    assert(frame.contents == surface);
    [window close];
    assert(frame.contents == (shouldRelease ? nil : surface));
    assert(other.contents == surface);
}

static NSWindow *openWindow(CGFloat width) {
    NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,width,560)
        styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskResizable
        backing:NSBackingStoreBuffered defer:NO];
    window.releasedWhenClosed = NO;
    window.title = @"Pulse";
    [window orderBack:nil];
    assert(pulse_toolbar_install(record, width, 560));
    [window layoutIfNeeded];
    assert(!window.toolbar);
    return window;
}

static void checkReopen(void) {
    const char *cols[] = {"a","b","c","d","e","f","g","h","i","j"};
    NSWindow *window = openWindow(1120);
    for (int i = 0; i < 5; ++i) {
        pulse_toolbar_page(i, cols);
        pulse_toolbar_detach();
        [window close];
        // A pre-attach sync is ignored. Rust replays it after reattachment.
        pulse_toolbar_page(i, cols);
        window = openWindow(1120);
        assert(controller.window == window);
        pulse_toolbar_page(i, cols);
        NSMenu *menu = [NSApp.mainMenu itemWithTitle:@"显示"].submenu;
        for (int j = 0; j < 5; ++j) {
            NSMenuItem *item = [menu itemWithTag:ResourcePage+j];
            assert([controller validateMenuItem:item] && item.state == (i == j));
        }
    }
    pulse_toolbar_detach();
    [window close];
}

static void check(CGFloat width) {
    NSWindow *window = openWindow(width);
    checkPlots(window);
    [window makeKeyAndOrderFront:nil];
    NSMenu *viewMenu = [NSApp.mainMenu itemWithTitle:@"显示"].submenu;
    const char *cols[] = {"a","b","c","d","e","f","g","h","i","j"};
    NSMenu *popup = controller.options;
    assert(popup.numberOfItems == 8);
    assert([[popup itemAtIndex:0].title isEqual:@"进程范围"]);
    assert([popup itemAtIndex:3].isSeparatorItem);
    assert([[popup itemAtIndex:4].title isEqual:@"显示方式"]);
    assert(![popup itemWithTitle:@"显示列"] && ![popup itemWithTag:FindCommand]);
    assert([[popup itemWithTag:All].keyEquivalent isEqual:@"1"]);
    assert([[popup itemWithTag:Mine].keyEquivalent isEqual:@"2"]);
    assert([[popup itemWithTag:ToggleTree].keyEquivalent isEqual:@"3"]);
    assert([[popup itemWithTag:ToggleApps].keyEquivalent isEqual:@"9"]);
    for (int i=0;i<6;i++) {
        pulse_toolbar_page(i, cols);
        for (int mine=0;mine<2;mine++) for (int mode=0;mode<3;mode++) {
            pulse_toolbar_sync(0, 0, mine, 0, 63, mode==1, mode==2);
            for (NSMenu *menu in @[viewMenu,popup]) {
                int tags[] = {All, Mine, ShowList, ToggleTree, ToggleApps};
                for (int j=0;j<5;j++) {
                    NSMenuItem *choice = [menu itemWithTag:tags[j]];
                    assert(choice && [controller validateMenuItem:choice]);
                    assert(choice.state == (j==mine || j==mode+2));
                }
                assert([[menu itemWithTag:ShowList].title isEqual:(i==5 ? @"连接列表" : @"进程列表")]);
            }
        }
    }
    for (int i=0;i<5;i++) {
        NSMenuItem *item = [viewMenu itemWithTag:ResourcePage+i];
        assert([item.keyEquivalent isEqual:@(4+i).stringValue]);
        assert(item.keyEquivalentModifierMask == NSEventModifierFlagCommand);
        lastTag = 0;
        [viewMenu performActionForItemAtIndex:[viewMenu indexOfItem:item]];
        assert(lastTag == ResourcePage+i);
        pulse_toolbar_page(i, cols);
        NSMenu *columns = [viewMenu itemWithTitle:@"显示列"].submenu;
        assert([[columns itemWithTag:Column+1].title isEqual:@"b"]);
        assert(![controller validateMenuItem:[columns itemWithTag:Column]]);
    }
    NSMenuItem *connections = [viewMenu itemWithTag:ResourcePage+5];
    assert(connections && connections.keyEquivalent.length == 0);
    [viewMenu performActionForItemAtIndex:[viewMenu indexOfItem:connections]];
    assert(lastTag == ResourcePage+5);
    pulse_toolbar_page(5, cols);
    assert([controller validateMenuItem:connections] && connections.state);
    assert(!controller.primaryPlot && !controller.secondaryPlot);
    assert([viewMenu itemWithTitle:@"显示列"].hidden);
    pulse_toolbar_sync(0, 0, 0, 0, 63, 1, 0);
    for (NSMenu *menu in @[viewMenu, controller.options]) {
        NSMenuItem *process = [menu itemWithTag:ToggleTree], *app = [menu itemWithTag:ToggleApps];
        assert([process.title isEqual:@"按进程分组"] && !process.hidden && !app.hidden);
        assert([controller validateMenuItem:process] && process.state);
        assert([controller validateMenuItem:app] && !app.state);
    }
    assert([viewMenu itemWithTag:FindCommand].hidden);
    pulse_toolbar_page(0, cols);
    assert([[controller.options itemWithTag:ToggleTree].title isEqual:@"进程树"]);
    assert(![viewMenu itemWithTitle:@"显示列"].hidden);
    NSMenuItem *tree = [viewMenu itemWithTag:ToggleTree];
    NSMenuItem *option = [controller.options itemWithTag:ToggleTree];
    assert([tree.keyEquivalent isEqual:@"3"] && option);
    pulse_toolbar_sync(0, 0, 0, 0, 63, 0, 0);
    assert([controller validateMenuItem:tree] && !tree.state);
    assert(![controller validateMenuItem:[viewMenu itemWithTag:ShowInfo]]);
    int previous = toggles;
    [controller.options performActionForItemAtIndex:[controller.options indexOfItem:option]];
    assert(toggles == previous+1);
    pulse_toolbar_sync(1, 1, 1, 0, 63, 1, 0);
    assert([controller validateMenuItem:[viewMenu itemWithTag:ShowInfo]]);
    assert([controller validateMenuItem:tree] && tree.state);
    NSMenuItem *apps = [viewMenu itemWithTag:ToggleApps];
    assert([apps.keyEquivalent isEqual:@"9"]);
    pulse_toolbar_sync(0, 0, 1, 0, 63, 0, 1);
    assert([controller validateMenuItem:apps] && apps.state);
    assert([controller validateMenuItem:tree] && !tree.state);
    lastTag = 0;
    [popup performActionForItemAtIndex:[popup indexOfItemWithTag:ToggleApps]];
    assert(lastTag == 0);
    [popup performActionForItemAtIndex:[popup indexOfItemWithTag:ShowList]];
    assert(lastTag == ShowList);
    [viewMenu performActionForItemAtIndex:[viewMenu indexOfItemWithTag:FindCommand]];
    assert(lastTag == FindCommand);
    NSMenuItem *mine = [controller.options itemWithTag:Mine];
    assert([controller validateMenuItem:mine] && mine.state);
    NSMenuItem *find = [viewMenu itemWithTitle:@"查找进程…"];
    assert([find.keyEquivalent isEqual:@"f"]);
    [viewMenu performActionForItemAtIndex:[viewMenu indexOfItem:find]];
    assert(lastTag == Find);
    NSMenu *application = NSApp.mainMenu.itemArray.firstObject.submenu;
    NSMenuItem *settings = [application itemWithTitle:@"设置…"];
    assert([settings.keyEquivalent isEqual:@","]);
    assert(([application.itemArray filteredArrayUsingPredicate:[NSPredicate predicateWithFormat:
        @"title == %@",@"设置…"]].count == 1));
    NSEvent *shortcut = [NSEvent keyEventWithType:NSEventTypeKeyDown location:NSZeroPoint
        modifierFlags:NSEventModifierFlagCommand timestamp:NSProcessInfo.processInfo.systemUptime
        windowNumber:window.windowNumber context:nil characters:@"," charactersIgnoringModifiers:@","
        isARepeat:NO keyCode:43];
    assert([NSApp.mainMenu performKeyEquivalent:shortcut]);
    assert(lastTag == ShowSettings);
    for (NSString *key in @[@"1", @"2", @"3", @"9"]) {
        BOOL treeMode = [key isEqual:@"3"], appsMode = [key isEqual:@"9"];
        pulse_toolbar_sync(0, 0, 0, 0, 63, treeMode, appsMode);
        lastTag = 0;
        NSEvent *event = [NSEvent keyEventWithType:NSEventTypeKeyDown location:NSZeroPoint
            modifierFlags:NSEventModifierFlagCommand timestamp:NSProcessInfo.processInfo.systemUptime
            windowNumber:window.windowNumber context:nil characters:key charactersIgnoringModifiers:key
            isARepeat:NO keyCode:([key isEqual:@"9"] ? 25 : 17+key.intValue)];
        assert([NSApp.mainMenu performKeyEquivalent:event]);
        assert(lastTag == (treeMode ? ToggleTree : appsMode ? ToggleApps : key.intValue==1 ? All : Mine));
    }
    NSMenu *headerMenu = [[viewMenu itemWithTitle:@"显示列"].submenu copy];
    [headerMenu performActionForItemAtIndex:[headerMenu indexOfItemWithTag:Column+1]];
    assert(lastTag == Column+1);
    NSPasteboard *board = [NSPasteboard pasteboardWithUniqueName];
    NSString *path = @"/Applications/我的 Apps/Pulse \"test\".app/Contents/MacOS/pulse-mcp";
    assert(copyMCPSetup(board, path, NO));
    NSString *json = [board stringForType:NSPasteboardTypeString];
    NSDictionary *config = [NSJSONSerialization JSONObjectWithData:[json dataUsingEncoding:NSUTF8StringEncoding]
        options:0 error:NULL];
    assert([config[@"mcpServers"][@"pulse"][@"command"] isEqual:path]);
    assert(copyMCPSetup(board, path, YES));
    NSString *prompt = [board stringForType:NSPasteboardTypeString];
    NSArray<NSString *> *lines = [prompt componentsSeparatedByString:@"\n"];
    assert(lines.count == 2 && [lines[0] containsString:@"stdio"]);
    assert([lines[0] containsString:@"保留其他配置"] && [lines[0] containsString:@"get_overview()"]);
    assert(![lines[0] containsString:@"AI 访问"] && ![lines[0] containsString:@"保持运行"]);
    NSDictionary *embedded = [NSJSONSerialization JSONObjectWithData:[lines[1] dataUsingEncoding:NSUTF8StringEncoding]
        options:0 error:NULL];
    assert([embedded isEqual:config]);
    [board releaseGlobally];
    assert(!pulse_copy_setup(1));
    pulse_mcp_state(1,0);
    assert(!pulse_recent_query());
    pulse_mcp_visit("Test Client");
    drainQueryEvents();
    assert([@(pulse_recent_query()) hasPrefix:@"Test Client · "]);
    pulse_mcp_visit("old session");
    pulse_mcp_state(0,0);
    pulse_mcp_state(1,0);
    drainQueryEvents();
    assert(!pulse_recent_query());
    pulse_mcp_visit("");
    drainQueryEvents();
    assert([@(pulse_recent_query()) hasPrefix:@"未知客户端 · "]);
    pulse_mcp_state(0,0);
    assert(!pulse_recent_query());
    NSMenu *menu = [controller processMenu:YES];
    assert(menu.numberOfItems == 4 && !menu.autoenablesItems);
    assert(![[controller processMenu:NO] itemWithTag:RowStop].enabled);
    [menu performActionForItemAtIndex:3];
    assert(lastTag == RowStop);
    NSAlert *alert = exitAlert(@"demo", 99999, @"00:00");
    assert([alert.buttons.firstObject.title isEqual:@"取消"]);
    assert([alert.buttons.firstObject.keyEquivalent isEqual:@"\r"]);
    assert(alert.buttons.lastObject.hasDestructiveAction);
    assert([alert.informativeText containsString:@"99999"]);
    assert([menu itemWithTag:RowInfo].image && [menu itemWithTag:RowCopyPID].image);
    [menu performActionForItemAtIndex:0];
    assert(lastTag == RowInfo);
    [menu performActionForItemAtIndex:1];
    assert(lastTag == RowCopyPID);
    NSMenu *socket = [controller connectionMenu:8080 live:YES canStop:NO peer:NO pinned:NO];
    assert(!socket.autoenablesItems && [socket itemWithTag:ConnReveal].enabled);
    assert(![socket itemWithTag:ConnStop].enabled);
    assert([[socket itemWithTag:ConnStop].title containsString:@"8080"]);
    NSMenu *copy = [socket itemWithTag:ConnCopy].submenu;
    assert(!copy.autoenablesItems && ![copy itemWithTag:ConnRemoteIP].enabled);
    assert(![copy itemWithTag:ConnRemotePort].enabled);
    [copy performActionForItemAtIndex:[copy indexOfItemWithTag:ConnLocalPort]];
    assert(lastTag == ConnLocalPort);
    socket = [controller connectionMenu:8080 live:YES canStop:YES peer:YES pinned:YES];
    assert([socket itemWithTag:ConnStop].enabled);
    assert([[socket itemWithTag:ConnPin].title isEqual:@"取消置顶"]);
    assert([[[socket itemWithTag:ConnCopy] submenu] itemWithTag:ConnRemoteIP].enabled);
    socket = [controller connectionMenu:8080 live:NO canStop:YES peer:YES pinned:NO];
    assert(![socket itemWithTag:ConnReveal].enabled && ![socket itemWithTag:ConnStop].enabled);
    // A queued menu must not survive closing its window.
    assert(pulse_connection_menu(0.4,0.3,8080,1,0,0,0) && !pulse_row_menu(0.4,0.3,0));
    pulse_toolbar_detach();
    assert(!controller.rowMenu);
    [window close];
}

int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [NSApp finishLaunching];
        // The CPUI window normally installs the application menu first.
        NSApp.mainMenu = [[NSMenu alloc] initWithTitle:@"Main"];
        [NSApp.mainMenu addItemWithTitle:@"Pulse" action:nil keyEquivalent:@""].submenu =
            [[NSMenu alloc] initWithTitle:@"Pulse"];
        check(860);
        check(1120);
        checkReopen();
        checkFrameRelease(@"Pulse", YES);
        checkFrameRelease(@"进程信息", YES);
        checkFrameRelease(@"Pulse 设置", YES);
        checkFrameRelease(@"其他窗口", NO);
        puts("search: OK");
    }
}
