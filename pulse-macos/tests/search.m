// Standalone AppKit check. Uses only a private test window and in-process events.
// clang -fobjc-arc -framework AppKit -framework QuartzCore -framework IOSurface pulse-macos/tests/search.m -o target/check-search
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

static NSString *query;
static int toggles;
static int lastTag;
static void record(int tag, const char *text) {
    lastTag = tag;
    if (tag == Query) query = [NSString stringWithUTF8String:text];
    if (tag == ToggleTree) toggles++;
}

@interface TestContent : NSView
@property NSInteger clicks;
@end
@implementation TestContent
- (BOOL)acceptsFirstResponder { return YES; }
- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }
- (void)mouseDown:(NSEvent *)event { self.clicks++; }
@end

static NSEvent *mouse(NSWindow *window, NSPoint point, NSEventType type) {
    return [NSEvent mouseEventWithType:type location:point modifierFlags:0
        timestamp:NSProcessInfo.processInfo.systemUptime windowNumber:window.windowNumber
        context:nil eventNumber:1 clickCount:1 pressure:1];
}

static NSData *tabPixels(void) {
    NSView *view = controller.scope.view;
    NSBitmapImageRep *rep = [view bitmapImageRepForCachingDisplayInRect:view.bounds];
    [view cacheDisplayInRect:view.bounds toBitmapImageRep:rep];
    return [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
}

// Inspect the painted inset, not just the unchanged button frame.
static void checkTabInset(NSButton *tab) {
    NSView *v = controller.indicator;
    assert(NSEqualRects(v.frame, tab.frame));
    NSBitmapImageRep *rep = [v bitmapImageRepForCachingDisplayInRect:v.bounds];
    [v cacheDisplayInRect:v.bounds toBitmapImageRep:rep];
    NSInteger w = rep.pixelsWide, h = rep.pixelsHigh;
    NSInteger inset = lround(4 * w / NSWidth(v.bounds));
    for (NSInteger x = 0; x < w; x++) {
        BOOL filled = [rep colorAtX:x y:h/2].alphaComponent > 0.01;
        assert(filled == (x >= inset && x < w - inset));
    }
}

// A fixed button frame doesn't exclude a transform on its toolbar container.
static void checkTabPress(NSWindow *window) {
    NSButton *tab = controller.tabs[1];
    NSPoint pt = [tab convertPoint:NSMakePoint(NSMidX(tab.bounds), NSMidY(tab.bounds)) toView:nil];
    [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.25]];
    lastTag = 0;
    // If AppKit starts its own tracking loop, let it finish rather than hang.
    [NSApp postEvent:mouse(window, pt, NSEventTypeLeftMouseUp) atStart:YES];
    [NSApp sendEvent:mouse(window, pt, NSEventTypeLeftMouseDown)];
    CGFloat peak = 0;
    int samples = 0, intermediate = 0;
    CGFloat end = NSMinX(tab.frame), last = 0;
    for (int i = 0; i < 24; i++) {
        if (i == 8) {
            NSEvent *up = [NSApp nextEventMatchingMask:NSEventMaskLeftMouseUp
                untilDate:NSDate.distantPast inMode:NSDefaultRunLoopMode dequeue:YES];
            if (up) [NSApp sendEvent:up];
        }
        [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.015]];
        if (!tab.layer.presentationLayer) continue;
        samples++;
        CALayer *indicator = controller.indicator.layer.presentationLayer;
        if (indicator) {
            CGFloat x = NSMinX(indicator.frame);
            assert(fabs(NSWidth(indicator.frame) - NSWidth(tab.frame)) < 0.01);
            assert(x >= last - 0.01 && x <= end + 0.01);
            if (x > 0.01 && x < end - 0.01) intermediate++;
            last = x;
        }
        for (CALayer *layer = tab.layer; layer; layer = layer.superlayer) {
            CALayer *p = layer.presentationLayer;
            if (!p) continue;
            peak = MAX(peak, fabs(p.transform.m11 - 1));
            peak = MAX(peak, fabs(p.transform.m22 - 1));
        }
    }
    fprintf(stderr, "tabs: %.0f pt, %d samples, peak scale delta %.6f\n",
            NSWidth(window.frame), samples, peak);
    assert(samples > 0 && peak < 0.0001);
    fprintf(stderr, "slide: %d intermediate frames, final x %.2f\n", intermediate, last);
    assert(fabs(last - end) < 0.01);
    if (!NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion)
        assert(intermediate > 0);
    assert(lastTag == ResourcePage+1 && tab.state && !controller.tabs[0].state);
    lastTag = 0;
    [NSApp sendEvent:mouse(window, pt, NSEventTypeLeftMouseDown)];
    NSPoint outside = NSMakePoint(pt.x + NSWidth(tab.frame), pt.y);
    [NSApp sendEvent:mouse(window, outside, NSEventTypeLeftMouseDragged)];
    [NSApp sendEvent:mouse(window, outside, NSEventTypeLeftMouseUp)];
    assert(!lastTag && tab.state);
    // Switch again before the far tab is reached, then echo the selection
    // as Rust does during the next toolbar sync.
    [controller selectPage:4];
    [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.06]];
    CALayer *layer = controller.indicator.layer;
    CGFloat current = NSMinX(layer.presentationLayer.frame);
    [controller selectPage:0];
    [controller selectPage:0];
    CABasicAnimation *reverse = (CABasicAnimation *)[layer animationForKey:@"tabSlide"];
    if (NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion) {
        assert(!reverse);
    } else {
        assert(current > end && current < NSMinX(controller.tabs[4].frame));
        assert(reverse && fabs([reverse.fromValue doubleValue] - current) < 1.0);
    }
    [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.23]];
    assert(fabs(NSMinX(layer.presentationLayer.frame)) < 0.01);
    // The standalone test doesn't run NSApplication's transaction drain.
    [CATransaction flush];
    assert(![layer animationForKey:@"tabSlide"]);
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
    TestContent *table = [[TestContent alloc] initWithFrame:window.contentView.bounds];
    window.contentView = table;
    [window orderBack:nil];
    [window makeFirstResponder:table];
    assert(pulse_toolbar_install(record, width, 560));
    [window layoutIfNeeded];
    assert(controller.tabs.count == 5);
    return window;
}

static void checkReopen(void) {
    const char *cols[] = {"a","b","c","d","e","f","g","h","i","j"};
    NSWindow *window = openWindow(1120);
    for (int i = 0; i < 5; ++i) {
        pulse_toolbar_page(i, cols);
        pulse_toolbar_detach();
        [window close];
        // CPUI may deliver a frame before the new window has a toolbar.
        pulse_toolbar_page(i, cols);
        window = openWindow(1120);
        assert(controller.window == window);
        assert(NSEqualRects(controller.indicator.frame, controller.tabs[i].frame));
        assert(![controller.indicator.layer animationForKey:@"tabSlide"]);
        NSMenu *menu = [NSApp.mainMenu itemWithTitle:@"显示"].submenu;
        for (int j = 0; j < 5; ++j) {
            assert(controller.tabs[j].state == (i == j));
            NSMenuItem *item = [menu itemWithTag:ResourcePage+j];
            assert([controller validateMenuItem:item] && item.state == (i == j));
        }
    }
    pulse_toolbar_detach();
    [window close];
}

static void check(CGFloat width) {
    NSWindow *window = openWindow(width);
    TestContent *table = (TestContent *)window.contentView;
    checkPlots(window);
    if (@available(macOS 26.0, *)) checkTabPress(window);
    NSRect bounds = controller.scope.view.frame;
    NSRect frames[5];
    NSMenu *viewMenu = [NSApp.mainMenu itemWithTitle:@"显示"].submenu;
    for (int i=0;i<5;i++) frames[i] = controller.tabs[i].frame;
    for (int i=0;i<5;i++) {
        NSButton *tab = controller.tabs[i];
        NSData *before = tabPixels();
        [tab highlight:YES];
        assert([before isEqual:tabPixels()]);
        [tab highlight:NO];
        [tab performClick:nil];
        assert(lastTag == ResourcePage+i);
        [window layoutIfNeeded];
        if (i == 0 || i == 4) checkTabInset(tab);
        if (i>0) assert(![before isEqual:tabPixels()]);
        assert(NSEqualRects(controller.scope.view.frame, bounds));
        for (int j=0;j<5;j++) {
            assert(controller.tabs[j].state == (i==j));
            assert(NSEqualRects(controller.tabs[j].frame, frames[j]));
            NSMenuItem *item = [viewMenu itemWithTag:ResourcePage+j];
            assert([controller validateMenuItem:item] && item.state == (i==j));
        }
    }
    const char *cols[] = {"a","b","c","d","e","f","g","h","i","j"};
    for (int i=4;i>=0;i--) {
        NSMenuItem *item = [viewMenu itemWithTag:ResourcePage+i];
        assert([item.keyEquivalent isEqual:@(4+i).stringValue]);
        assert(item.keyEquivalentModifierMask == NSEventModifierFlagCommand);
        lastTag = 0;
        [viewMenu performActionForItemAtIndex:[viewMenu indexOfItem:item]];
        assert(lastTag == ResourcePage+i);
        pulse_toolbar_page(i, cols);
        for (int j=0;j<5;j++) assert(controller.tabs[j].state == (i==j));
    }
    NSMenuItem *tree = [[[NSApp.mainMenu itemWithTitle:@"显示"] submenu] itemWithTag:ToggleTree];
    NSMenuItem *option = [controller.options.menu itemWithTag:ToggleTree];
    assert(controller.layout.image && [tree.keyEquivalent isEqual:@"3"] && option);
    assert([controller validateMenuItem:tree] && tree.state == NSControlStateValueOff);
    int previous = toggles;
    [NSApp sendAction:controller.layout.action to:controller.layout.target from:controller.layout];
    assert(toggles == previous + 1);
    assert([controller.options.title isEqual:@"所有进程"]);
    pulse_toolbar_sync(0, 0, 1, 1000, 0, 63, 1, 0);
    assert([controller.options.title isEqual:@"我的进程"] && controller.options.showsIndicator);
    pulse_toolbar_sync(0, 0, 0, 1000, 0, 63, 1, 0);
    assert([controller.options.title isEqual:@"所有进程"]);
    pulse_background_interval(15);
    for (NSMenu *menu in @[tree.menu,controller.options.menu]) {
        assert(![menu itemWithTag:McpEnable] && ![menu itemWithTag:Background]);
        assert(![menu itemWithTag:500] && ![menu itemWithTitle:@"外观"]);
        assert([menu itemWithTitle:@"显示列"].submenu);
    }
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
    PulseSettings *panel = controller.settings;
    assert(panel && panel.visible && panel.theme.selectedSegment == 0);
    assert(panel.promptButton.action == @selector(copySetup:) && panel.jsonButton.action == @selector(copySetup:));
    assert(NSMaxX(panel.note.frame) < NSMinX(panel.jsonButton.frame));
    assert(NSMaxX(panel.jsonButton.frame) < NSMinX(panel.promptButton.frame));
    assert(panel.note.intrinsicContentSize.width <= NSWidth(panel.note.frame));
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
    [controller showSettings:nil];
    assert(controller.settings == panel);
    assert(panel.foreground.selectedTag == 1000 && panel.background.selectedTag == BackgroundRefresh+15);
    assert(!panel.keepRunning.state && !panel.access.state);
    [panel.foreground selectItemWithTag:500];
    [panel.foreground sendAction:panel.foreground.action to:panel.foreground.target];
    assert(lastTag == 500);
    pulse_toolbar_sync(0, 0, 0, 500, 2, 63, 1, 0);
    assert(panel.theme.selectedSegment == 2 && panel.foreground.selectedTag == 500);
    for (NSNumber *n in @[@1,@2,@5,@10,@15,@30]) {
        [panel.background selectItemWithTag:BackgroundRefresh+n.intValue];
        [panel.background sendAction:panel.background.action to:panel.background.target];
        assert(lastTag == BackgroundRefresh+n.intValue);
        pulse_background_interval(n.intValue);
        assert(panel.background.selectedTag == lastTag);
    }
    [panel.keepRunning sendAction:panel.keepRunning.action to:panel.keepRunning.target];
    assert(lastTag == Background);
    panel.theme.selectedSegment = 1;
    [panel.theme sendAction:panel.theme.action to:panel.theme.target];
    assert(lastTag == Appearance+1);
    CGFloat collapsed = NSHeight(panel.frame);
    assert(panel.details.hidden && panel.jsonButton.hiddenOrHasHiddenAncestor);
    pulse_mcp_state(1,0);
    assert(panel.access.state && !panel.details.hidden);
    assert(NSHeight(panel.frame) == collapsed + 126);
    assert(NSMinY(panel.accessRow.frame) == NSMaxY(panel.details.frame));
    assert([panel.accessStatus.stringValue isEqual:@"正常"]);
    assert([panel.lastQuery.stringValue isEqual:@"尚无查询"]);
    pulse_mcp_visit("Test Client");
    drainQueryEvents();
    assert([panel.lastQuery.stringValue hasPrefix:@"Test Client · "]);
    pulse_toolbar_sync(0,1,0,500,2,63,1,0);
    assert([panel.accessStatus.stringValue isEqual:@"已暂停采样"]);
    pulse_toolbar_sync(0,0,0,500,2,63,1,0);
    [panel.access sendAction:panel.access.action to:panel.access.target];
    assert(lastTag == McpDisable);
    pulse_mcp_visit("old session");
    pulse_mcp_state(0,0);
    assert(panel.details.hidden && NSHeight(panel.frame) == collapsed);
    pulse_mcp_state(1,0);
    drainQueryEvents();
    assert([panel.lastQuery.stringValue isEqual:@"尚无查询"]);
    pulse_mcp_visit("");
    drainQueryEvents();
    assert([panel.lastQuery.stringValue hasPrefix:@"未知客户端 · "]);
    pulse_mcp_state(0,0);
    assert(NSHeight(panel.frame) == collapsed && NSMinY(panel.accessRow.frame) == 0);
    [panel close];
    assert(!controller.settings);
    [window makeKeyAndOrderFront:nil];
    assert(controller.stop && !controller.stop.enabled);
    assert(controller.layout.image && [controller.layout.label containsString:@"列表"]);
    assert([controller validateMenuItem:option] && option.state == NSControlStateValueOn);
    [NSApp sendAction:tree.action to:tree.target from:tree];
    assert(toggles == previous + 2);
    pulse_toolbar_sync(1, 0, 0, 1000, 0, 63, 0, 1);
    assert(controller.stop.enabled);
    [NSApp sendAction:controller.stop.action to:controller.stop.target from:controller.stop];
    assert(lastTag == Stop);
    pulse_toolbar_sync(1, 1, 0, 1000, 0, 63, 0, 1);
    assert(!controller.stop.enabled);
    NSSearchField *field = controller.search;
    // All controls must fit at minimum width and remain centered vertically.
    assert(window.toolbarStyle == NSWindowToolbarStyleUnified);
    assert(field.font.pointSize == 13 && controller.tabs.firstObject.font.pointSize == 13);
    for (NSNumber *size in @[@1280, @1120, @860, @(width)]) {
        NSRect frame = window.frame;
        frame.size.width = size.doubleValue;
        [window setFrame:frame display:YES];
        [window layoutIfNeeded];
        assert(field.window == window);
        assert([window.toolbar.visibleItems containsObject:controller.scope]);
        NSView *group = controller.scope.view;
        NSRect tabs = [group convertRect:group.bounds toView:nil];
        NSRect search = [field convertRect:field.bounds toView:nil];
        NSArray *items = [window.toolbar.visibleItems valueForKey:@"itemIdentifier"];
        assert(NSWidth(search) == 160);
        assert(NSHeight(search) == (usesGlassToolbar() ? 30 : 28));
        if (usesGlassToolbar()) {
            CGFloat trailing = NSWidth(window.frame) - NSMaxX(search);
            assert(fabs(trailing - 20) <= 1);
            NSUInteger index = [items indexOfObject:@"search"];
            assert(index != NSNotFound && !window.toolbar.visibleItems[index].bordered);
        }
        assert(fabs(NSMidY(tabs)-NSMidY(search)) <= 0.5);
        assert(fabs(NSMidX(tabs) - NSWidth(window.frame)/2) < 1);
        assert(NSMaxX(tabs) < NSMinX(search));
        NSArray *controls = [items filteredArrayUsingPredicate:[NSPredicate predicateWithFormat:
            @"SELF != %@ AND SELF != %@", NSToolbarSpaceItemIdentifier, NSToolbarFlexibleSpaceItemIdentifier]];
        assert(([controls isEqual:@[@"options", @"layout", @"pause", @"scope", @"stop", @"info", @"search"]]));
        assert(![items containsObject:@"settings"]);
        for (int j=0;j<5;j++) assert(NSEqualRects(controller.tabs[j].frame, frames[j]));
    }
    assert(field.window == window && field.focusRingType == NSFocusRingTypeNone);
    // The unified search field's editing rect extends below the visible line.
    CGFloat lineHeight = [[NSLayoutManager new] defaultLineHeightForFont:field.font];
    CGFloat textY = NSMinY(field.searchTextBounds) + lineHeight / 2;
    CGFloat iconY = NSMidY(field.searchButtonBounds);
    assert(fabs(textY - NSMidY(field.bounds)) <= 0.5);
    assert(fabs(iconY - textY) <= 0.5);
    [field selectText:nil];
    assert(field.currentEditor);
    [field.currentEditor insertText:@"3002"];
    [window layoutIfNeeded];
    NSRect editor = [field.currentEditor convertRect:field.currentEditor.bounds toView:field];
    assert(fabs(NSMinY(editor) + lineHeight / 2 - textY) <= 0.5);
    assert(NSMidY(field.searchButtonBounds) == iconY);
    assert(!NSIsEmptyRect(field.cancelButtonBounds));
    assert(fabs(NSMidY(field.cancelButtonBounds) - iconY) <= 0.5);
    assert([query isEqual:@"3002"]);
    NSPoint point = [table convertPoint:NSMakePoint(50,100) toView:nil];
    [NSApp sendEvent:mouse(window, point, NSEventTypeLeftMouseDown)];
    [NSApp sendEvent:mouse(window, point, NSEventTypeLeftMouseUp)];
    assert(!field.currentEditor && window.firstResponder == table);
    assert(NSMinY(field.searchTextBounds) + lineHeight / 2 == textY);
    assert(table.clicks == 1);
    assert([field.stringValue isEqual:@"3002"] && [query isEqual:@"3002"]);
    field.accessibilityValue = @"3003";
    assert([field.stringValue isEqual:@"3003"] && [query isEqual:@"3003"]);
    [field selectText:nil];
    NSPoint blank = NSMakePoint(NSMidX(window.contentLayoutRect), NSHeight(window.frame) - 3);
    // Queue mouse-up first because native title-bar dragging may track it.
    [NSApp postEvent:mouse(window, blank, NSEventTypeLeftMouseUp) atStart:YES];
    [NSApp sendEvent:mouse(window, blank, NSEventTypeLeftMouseDown)];
    assert(!field.currentEditor && [query isEqual:@"3003"]);
    [field selectText:nil];
    assert(field.currentEditor);
    [field.currentEditor doCommandBySelector:@selector(cancelOperation:)];
    assert(!field.currentEditor && [query isEqual:@""]);
    pulse_empty_state(1, 0.35);
    [window layoutIfNeeded];
    NSStackView *empty = controller.emptyState;
    NSButton *button = empty.arrangedSubviews.lastObject;
    assert([button isKindOfClass:NSButton.class] && button.window == window);
    assert([button.title isEqual:@"清除筛选"]);
    assert(fabs(NSMidX([empty convertRect:empty.bounds toView:table]) - NSMidX(table.bounds)) <= 1);
    [button performClick:nil];
    assert(lastTag == ClearFilters);
    pulse_empty_state(0, 0);
    assert(!button.window && !controller.emptyState);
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
    // A queued menu must not survive closing its window.
    assert(pulse_row_menu(0.4,0.3,0) && !pulse_row_menu(0.4,0.3,0));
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
        checkFrameRelease(@"Pulse 设置", NO);
        puts("search: OK");
    }
}
