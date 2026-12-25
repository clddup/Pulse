#import <AppKit/AppKit.h>
#import <IOSurface/IOSurface.h>
#import <QuartzCore/QuartzCore.h>
#import "plot.h"

// One native title bar on the existing CPUI window; CPUI keeps its content view,
// window delegate and event loop. Action tags are decoded by toolbar.rs.
typedef void (*SendAction)(int, const char *);
enum { Query=1, ShowInfo, TogglePause, ActivateResults, All, Mine, ResetLayout,
       Background, ShowMain, McpEnable, McpDisable,
       Appearance=20, Column=30, ToggleTree=40,
       ClearFilters, RowInfo, RowCopyPID, RowCancel, Stop, RowStop, ExitYes, ExitNo,
       ResourcePage=60, BackgroundRefresh=100 };

// Match the resource selector without shrinking the native hit targets.
static NSImage *toolbarSymbol(NSString *name, NSString *label) {
    NSImage *image = [NSImage imageWithSystemSymbolName:name accessibilityDescription:label];
    NSImageSymbolConfiguration *config = [NSImageSymbolConfiguration
        configurationWithPointSize:16 weight:NSFontWeightRegular scale:NSImageSymbolScaleMedium];
    return [image imageWithSymbolConfiguration:config] ?: image;
}

static BOOL usesGlassToolbar(void) {
    return [NSProcessInfo.processInfo isOperatingSystemAtLeastVersion:
            (NSOperatingSystemVersion){26, 0, 0}];
}

static CGFloat toolbarControlHeight(void) {
    return usesGlassToolbar() ? 36 : 28;
}

static NSArray<NSString *> *resourceTitles(void) {
    return @[@"CPU", @"内存", @"能耗", @"磁盘", @"网络"];
}

// Only the shared selection moves. The radio buttons, their hit targets and
// the surrounding glass stay fixed.
@interface PulseTabIndicator : NSView
@end
@implementation PulseTabIndicator
- (NSView *)hitTest:(NSPoint)point { return nil; }
- (void)drawRect:(NSRect)dirtyRect {
    // Follow the toolbar capsule at both ends without shrinking the hit area.
    NSRect fill = NSInsetRect(self.bounds, 4, 4);
    CGFloat radius = NSHeight(fill) / 2;
    [[NSColor.controlAccentColor colorWithAlphaComponent:0.22] setFill];
    [[NSBezierPath bezierPathWithRoundedRect:fill xRadius:radius yRadius:radius] fill];
}
- (void)moveToTab:(NSButton *)tab {
    NSPoint target = tab.frame.origin;
    if (NSEqualPoints(self.frame.origin, target)) return;
    // Retarget fast clicks from the visible position, not the previous goal.
    CALayer *visible = self.layer.presentationLayer;
    CGFloat offset = NSMinX(visible.frame) - target.x;
    [self setFrameOrigin:target];
    [self.layer removeAnimationForKey:@"tabSlide"];
    if (!visible || !self.window.visible || fabs(offset) < 0.01 ||
        NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion) return;

    CABasicAnimation *slide = [CABasicAnimation animationWithKeyPath:@"position.x"];
    slide.additive = YES;
    slide.fromValue = @(offset);
    slide.toValue = @0;
    slide.duration = 0.16;
    slide.timingFunction = [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionEaseOut];
    [self.layer addAnimation:slide forKey:@"tabSlide"];
}
@end

@interface PulseSearchField : NSSearchField
@end
@implementation PulseSearchField
// Setting the AX value outside an editing session bypasses textDidChange.
- (void)setAccessibilityValue:(id)value {
    if (![value isKindOfClass:NSString.class] || self.currentEditor) {
        [super setAccessibilityValue:value];
        return;
    }
    self.stringValue = value;
    [self sendAction:self.action to:self.target];
}
@end

@class PulseSettings;
@interface PulseToolbar : NSObject <NSToolbarDelegate, NSSearchFieldDelegate, NSMenuItemValidation, NSWindowDelegate>
@property(nonatomic,strong) PulseSettings *settings;
@property(nonatomic) BOOL pendingSettings;
@property(nonatomic,weak) NSWindow *window;
@property(nonatomic,weak) NSResponder *content;
@property(nonatomic,strong) NSSearchField *search;
@property(nonatomic,strong) id mouseMonitor;
@property(nonatomic,strong) NSToolbarItem *scope;
@property(nonatomic) NSInteger selectedPage;
@property(nonatomic,copy) NSArray<NSButton *> *tabs;
@property(nonatomic,strong) PulseTabIndicator *indicator;
@property(nonatomic,strong) NSToolbarItem *info, *pause, *layout, *stop;
@property(nonatomic,strong) NSAlert *exitSheet;
@property(nonatomic,strong) NSMenuToolbarItem *options;
@property(nonatomic,strong) NSStatusItem *status;
@property(nonatomic,strong) NSStackView *emptyState;
@property(nonatomic,strong) PulsePlotView *primaryPlot, *secondaryPlot;
@property(nonatomic,strong) NSMenu *rowMenu;
@property(nonatomic) SendAction send;
@property(nonatomic) BOOL paused, tree, mine;
@property(nonatomic) BOOL menuOnly;
@property(nonatomic) BOOL mcp;
@property(nonatomic,copy) NSString *lastClient;
@property(nonatomic,strong) NSDate *lastQueryDate;
@property(nonatomic) int refreshMillis, backgroundSeconds, theme, columns;
@property(nonatomic) NSInteger tracking;
@end

static PulseToolbar *controller;

// Changing the sampling mode alone doesn't remove the running Dock tile.
// Never hide the last way back to the app, and don't change a windowed app
// just because the user enabled "keep running after close".
void pulse_menu_only(int enabled) {
    if (!NSThread.isMainThread || !controller) return;
    if (enabled) {
        if (controller.window || !controller.status.visible || !controller.status.menu ||
            NSApp.activationPolicy != NSApplicationActivationPolicyRegular) return;
        controller.menuOnly = [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
    } else if (controller.menuOnly) {
        if ([NSApp setActivationPolicy:NSApplicationActivationPolicyRegular])
            controller.menuOnly = NO;
    }
}

#import "settings.h"

@implementation PulseToolbar
- (void)menuOpened:(NSNotification *)note { self.tracking++; }
- (void)menuClosed:(NSNotification *)note { self.tracking = MAX(0,self.tracking-1); }
- (void)find:(id)sender {
    [self.window makeKeyAndOrderFront:nil];
    [self.search selectText:nil];
}

- (void)focusContent {
    if (![self.window makeFirstResponder:self.content ?: self.window.contentView])
        [self.window makeFirstResponder:nil];
}

// On glass toolbars the enclosing item scales before NSButton receives
// mouseDown. Track only this group's clicks before window dispatch. Keep the
// normal AppKit action path for keyboard, accessibility and menu commands.
- (NSButton *)tabAtEvent:(NSEvent *)event {
    if (!self.window || event.window != self.window || self.window.attachedSheet ||
        NSApp.modalWindow || !self.scope.visible)
        return nil;
    for (NSButton *tab in self.tabs) {
        if (tab.window == event.window && tab.enabled && !tab.hiddenOrHasHiddenAncestor &&
            NSPointInRect([tab convertPoint:event.locationInWindow fromView:nil], tab.bounds))
            return tab;
    }
    return nil;
}

- (void)watchToolbarClicks {
    if (self.mouseMonitor) [NSEvent removeMonitor:self.mouseMonitor];
    __weak PulseToolbar *owner = self;
    BOOL glassToolbar = usesGlassToolbar();
    __block NSButton *pressed = nil;
    self.mouseMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:
        NSEventMaskLeftMouseDown | NSEventMaskLeftMouseDragged | NSEventMaskLeftMouseUp |
        NSEventMaskRightMouseDown | NSEventMaskOtherMouseDown
        handler:^NSEvent *(NSEvent *event) {
            PulseToolbar *bar = owner;
            if (event.type == NSEventTypeLeftMouseDragged) return pressed ? nil : event;
            if (event.type == NSEventTypeLeftMouseUp) {
                if (!pressed) return event;
                NSButton *tab = pressed;
                pressed = nil;
                if ([bar tabAtEvent:event] == tab)
                    [tab sendAction:tab.action to:tab.target];
                return nil;
            }
            NSSearchField *field = bar.search;
            if (event.window == bar.window && field.currentEditor) {
                NSPoint point = [field convertPoint:event.locationInWindow fromView:nil];
                if (!NSPointInRect(point, field.bounds)) [bar focusContent];
            }
            if (glassToolbar && event.type == NSEventTypeLeftMouseDown) {
                pressed = (event.modifierFlags & NSEventModifierFlagControl) ? nil : [bar tabAtEvent:event];
                if (pressed) {
                    if (!bar.window.keyWindow) [bar.window makeKeyAndOrderFront:nil];
                    return nil;
                }
            }
            return event;
        }];
}

- (void)command:(id)sender {
    NSInteger tag = [sender tag];
    if (tag >= ResourcePage && tag < ResourcePage + 5) [self selectPage:tag - ResourcePage];
    if (tag == ShowMain) {
        pulse_menu_only(0);
        [NSApp unhide:nil];
        [NSApp activate];
    }
    if (tag == ShowInfo || tag == ToggleTree || tag == ClearFilters || tag == Stop) [self focusContent];
    self.send((int)tag, NULL);
}

- (void)selectPage:(NSInteger)page {
    self.selectedPage = page;
    for (NSButton *tab in self.tabs) {
        BOOL selected = tab.tag == ResourcePage + page;
        if (selected) [self.indicator moveToTab:tab];
        tab.contentTintColor = selected ? NSColor.labelColor : [NSColor.labelColor colorWithAlphaComponent:0.72];
        if (tab.state != selected) {
            tab.state = selected;
            tab.needsDisplay = YES;
        }
    }
}

- (void)queryChanged:(id)sender {
    NSTextView *editor = (NSTextView *)self.search.currentEditor;
    if (!editor.hasMarkedText)
        self.send(Query, self.search.stringValue.UTF8String);
}
- (void)controlTextDidChange:(NSNotification *)note { [self queryChanged:nil]; }
- (BOOL)control:(NSControl *)control textView:(NSTextView *)editor doCommandBySelector:(SEL)action {
    if (editor.hasMarkedText) return NO;
    if (action == @selector(moveDown:) || action == @selector(insertNewline:)) {
        [self queryChanged:nil];
        [self focusContent];
        self.send(ActivateResults,NULL);
        return YES;
    }
    if (action == @selector(cancelOperation:)) {
        self.search.stringValue = @"";
        [self queryChanged:nil];
        [self focusContent];
        return YES;
    }
    return NO;
}

- (void)add:(NSString *)name tag:(NSInteger)tag to:(NSMenu *)menu key:(NSString *)key {
    NSMenuItem *item = [menu addItemWithTitle:name action:@selector(command:) keyEquivalent:key];
    item.target = self;
    item.tag = tag;
}
- (NSMenu *)processMenu:(BOOL)canStop {
    NSMenu *menu = [[NSMenu alloc] initWithTitle:@"进程"];
    menu.autoenablesItems = NO;
    [self add:@"进程信息" tag:RowInfo to:menu key:@"i"];
    [self add:@"复制 PID" tag:RowCopyPID to:menu key:@""];
    [menu itemWithTag:RowInfo].image = [NSImage imageWithSystemSymbolName:@"info.circle" accessibilityDescription:nil];
    [menu itemWithTag:RowCopyPID].image = [NSImage imageWithSystemSymbolName:@"doc.on.doc" accessibilityDescription:nil];
    [menu addItem:NSMenuItem.separatorItem];
    [self add:@"退出进程…" tag:RowStop to:menu key:@""];
    [menu itemWithTag:RowStop].image = [NSImage imageWithSystemSymbolName:@"xmark.octagon" accessibilityDescription:nil];
    [menu itemWithTag:RowStop].enabled = canStop;
    return menu;
}
- (NSStackView *)makeEmptyState {
    NSImageView *symbol = [NSImageView imageViewWithImage:
        [NSImage imageWithSystemSymbolName:@"magnifyingglass" accessibilityDescription:nil]];
    symbol.symbolConfiguration = [NSImageSymbolConfiguration configurationWithPointSize:30 weight:NSFontWeightRegular];
    symbol.contentTintColor = NSColor.tertiaryLabelColor;
    NSTextField *title = [NSTextField labelWithString:@"没有匹配的进程"];
    title.font = [NSFont systemFontOfSize:14 weight:NSFontWeightMedium];
    title.textColor = NSColor.secondaryLabelColor;
    NSButton *button = [NSButton buttonWithTitle:@"清除筛选" target:self action:@selector(command:)];
    button.tag = ClearFilters;
    button.bezelStyle = NSBezelStylePush;
    NSStackView *stack = [NSStackView stackViewWithViews:@[symbol, title, button]];
    stack.orientation = NSUserInterfaceLayoutOrientationVertical;
    stack.alignment = NSLayoutAttributeCenterX;
    stack.spacing = 10;
    stack.wantsLayer = YES;
    return stack;
}
- (NSMenu *)viewMenu:(BOOL)main {
    NSMenu *menu = [[NSMenu alloc] initWithTitle:@"显示"];
    if (main) {
        [self add:@"显示 Pulse 主窗口" tag:ShowMain to:menu key:@"0"];
        [menu addItemWithTitle:@"查找进程…" action:@selector(find:) keyEquivalent:@"f"].target = self;
        [self add:@"进程信息" tag:ShowInfo to:menu key:@"i"];
        [self add:@"暂停刷新" tag:TogglePause to:menu key:@""];
        [menu addItem:NSMenuItem.separatorItem];
    }
    [self add:@"全部进程" tag:All to:menu key:main ? @"1" : @""];
    [self add:@"我的进程" tag:Mine to:menu key:main ? @"2" : @""];
    [self add:@"进程树" tag:ToggleTree to:menu key:main ? @"3" : @""];
    if (main) {
        [menu addItem:NSMenuItem.separatorItem];
        NSArray *tabs = resourceTitles();
        for (NSUInteger i=0;i<tabs.count;++i)
            [self add:tabs[i] tag:ResourcePage+i to:menu key:@(4+i).stringValue];
    }
    [menu addItem:NSMenuItem.separatorItem];
    NSMenu *cols = [[NSMenu alloc] initWithTitle:@"显示列"];
    [menu addItemWithTitle:cols.title action:nil keyEquivalent:@""].submenu = cols;
    NSArray *names = @[@"名称",@"CPU %",@"内存",@"线程",@"PID",@"用户",@"PPID",@"实际内存",@"CPU 时间",@"启动时间"];
    for (NSUInteger i=0; i<names.count; ++i)
        [self add:names[i] tag:Column+i to:cols key:@""];
    [cols addItem:NSMenuItem.separatorItem];
    [self add:@"恢复默认布局" tag:ResetLayout to:cols key:@""];
    return menu;
}
- (BOOL)validateMenuItem:(NSMenuItem *)item {
    NSInteger n = item.tag;
    if (item.action == @selector(showSettings:)) return YES;
    if (n==ShowMain) return YES;
    if (!self.window) return NO;
    if (n==ToggleTree) {
        item.state = self.tree;
        return YES;
    }
    if (n==ShowInfo) return self.info.enabled;
    if (n==TogglePause) item.title = self.paused ? @"继续刷新" : @"暂停刷新";
    if (n>=ResourcePage && n<ResourcePage+5) {
        item.state = self.tabs[n-ResourcePage].state;
        return YES;
    }
    if (n==All || n==Mine) item.state = (n-All == self.mine);
    if (n>=Column) item.state = !!(self.columns & (1 << (n-Column)));
    return n!=Column;
}
- (void)installMenus {
    NSMenu *bar = NSApp.mainMenu;
    NSMenu *app = bar.itemArray.firstObject.submenu;
    if (app && [app indexOfItemWithTarget:self andAction:@selector(showSettings:)] < 0) {
        NSInteger index = MIN(2,app.numberOfItems);
        NSMenuItem *settings = [app insertItemWithTitle:@"设置…" action:@selector(showSettings:)
            keyEquivalent:@"," atIndex:index];
        settings.target = self;
        [app insertItem:NSMenuItem.separatorItem atIndex:index+1];
    }
    if (![bar itemWithTitle:@"编辑"]) {
        NSMenu *edit = [[NSMenu alloc] initWithTitle:@"编辑"];
        [edit addItemWithTitle:@"撤销" action:@selector(undo:) keyEquivalent:@"z"];
        [edit addItemWithTitle:@"重做" action:@selector(redo:) keyEquivalent:@"Z"];
        [edit addItem:NSMenuItem.separatorItem];
        [edit addItemWithTitle:@"剪切" action:@selector(cut:) keyEquivalent:@"x"];
        [edit addItemWithTitle:@"复制" action:@selector(copy:) keyEquivalent:@"c"];
        [edit addItemWithTitle:@"粘贴" action:@selector(paste:) keyEquivalent:@"v"];
        [edit addItemWithTitle:@"全选" action:@selector(selectAll:) keyEquivalent:@"a"];
        [bar addItemWithTitle:edit.title action:nil keyEquivalent:@""].submenu = edit;
    }
    NSMenuItem *view = [bar itemWithTitle:@"显示"] ?: [bar addItemWithTitle:@"显示" action:nil keyEquivalent:@""];
    view.submenu = [self viewMenu:YES];
    if (![bar itemWithTitle:@"窗口"]) {
        NSMenu *window = [[NSMenu alloc] initWithTitle:@"窗口"];
        [window addItemWithTitle:@"最小化" action:@selector(performMiniaturize:) keyEquivalent:@"m"];
        [window addItemWithTitle:@"缩放" action:@selector(performZoom:) keyEquivalent:@""];
        [window addItemWithTitle:@"关闭窗口" action:@selector(performClose:) keyEquivalent:@"w"];
        [bar addItemWithTitle:window.title action:nil keyEquivalent:@""].submenu = window;
    }
}
- (NSArray *)toolbarDefaultItemIdentifiers:(NSToolbar *)toolbar {
    NSString *space = NSToolbarSpaceItemIdentifier;
    return @[@"options", space, @"layout", @"pause",
             NSToolbarFlexibleSpaceItemIdentifier, @"scope", NSToolbarFlexibleSpaceItemIdentifier,
             @"stop", @"info", space, @"search", space];
}
- (NSArray *)toolbarAllowedItemIdentifiers:(NSToolbar *)toolbar {
    return [self toolbarDefaultItemIdentifiers:toolbar];
}
- (NSToolbarItem *)toolbar:(NSToolbar *)bar itemForItemIdentifier:(NSString *)key willBeInsertedIntoToolbar:(BOOL)flag {
    if ([key isEqual:@"search"]) {
        NSToolbarItem *item = [[NSToolbarItem alloc] initWithItemIdentifier:key];
        item.label = @"查找进程";
        item.autovalidates = NO;
        // AppKit's shared toolbar glass stays 36 pt tall even for shorter
        // controls. Use a field-sized bezel instead, keeping the native editor.
        Class glassClass = NSClassFromString(@"NSGlassEffectView");
        NSRect frame = NSMakeRect(0, 0, 160, glassClass ? 30 : 28);
        NSSearchField *field = [[PulseSearchField alloc] initWithFrame:frame];
        field.autoresizingMask = NSViewWidthSizable;
        field.controlSize = NSControlSizeRegular;
        field.font = [NSFont systemFontOfSize:13];
        field.focusRingType = NSFocusRingTypeNone;
        field.accessibilityLabel = @"查找进程";
        field.placeholderString = @"进程名称或 PID";
        field.delegate = self;
        field.target = self;
        field.action = @selector(queryChanged:);
        field.sendsSearchStringImmediately = YES;
        // Preserve the horizontal margins of the previous shared bezel.
        CGFloat inset = glassClass ? 4 : 0;
        frame.size.width += 2 * inset;
        NSView *host = [[NSView alloc] initWithFrame:frame];
        if (glassClass) {
            item.bordered = NO;
            id glass = [[glassClass alloc] initWithFrame:NSInsetRect(host.bounds, inset, 0)];
            [glass setCornerRadius:NSHeight(frame) / 2];
            [glass setContentView:field];
            [host addSubview:glass];
        } else {
            [host addSubview:field];
        }
        [host.widthAnchor constraintEqualToConstant:NSWidth(frame)].active = YES;
        [host.heightAnchor constraintEqualToConstant:NSHeight(frame)].active = YES;
        self.search = field;
        item.view = host;
        return item;
    }
    if ([key isEqual:@"scope"]) {
        NSArray *titles = resourceTitles();
        const CGFloat width = 56, height = toolbarControlHeight();
        NSView *host = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, width * titles.count, height)];
        [host.widthAnchor constraintEqualToConstant:NSWidth(host.frame)].active = YES;
        [host.heightAnchor constraintEqualToConstant:height].active = YES;
        self.indicator = [[PulseTabIndicator alloc] initWithFrame:NSMakeRect(0, 0, width, height)];
        self.indicator.wantsLayer = YES;
        [host addSubview:self.indicator];
        NSMutableArray *tabs = [NSMutableArray array];
        for (NSUInteger i = 0; i < titles.count; i++) {
            NSButton *tab = [[NSButton alloc] initWithFrame:NSMakeRect(i * width, 0, width, height)];
            [tab setButtonType:NSButtonTypeRadio];
            tab.title = titles[i];
            tab.tag = ResourcePage + i;
            tab.target = self;
            tab.action = @selector(command:);
            tab.bordered = NO;
            tab.imagePosition = NSNoImage;
            tab.alignment = NSTextAlignmentCenter;
            tab.font = [NSFont systemFontOfSize:13 weight:NSFontWeightMedium];
            NSButtonCell *cell = tab.cell;
            cell.highlightsBy = NSNoCellMask;
            cell.showsStateBy = NSNoCellMask;
            [host addSubview:tab];
            [tabs addObject:tab];
        }
        self.tabs = tabs;
        // Rebuild the highlight before the host joins the window, without a slide from CPU.
        [self selectPage:self.selectedPage];
        self.scope = [[NSToolbarItem alloc] initWithItemIdentifier:key];
        self.scope.view = host;
        self.scope.label = @"资源";
        self.scope.visibilityPriority = NSToolbarItemVisibilityPriorityHigh;
        self.scope.autovalidates = NO;
        return self.scope;
    }
    if ([key isEqual:@"layout"]) {
        self.layout = [[NSToolbarItem alloc] initWithItemIdentifier:key];
        self.layout.autovalidates = NO;
        self.layout.target = self;
        self.layout.tag = ToggleTree;
        self.layout.action = @selector(command:);
        [self updateLayoutButton];
        return self.layout;
    }
    if ([key isEqual:@"options"]) {
        self.options = [[NSMenuToolbarItem alloc] initWithItemIdentifier:key];
        self.options.label = @"显示选项";
        self.options.toolTip = @"进程范围、进程树与显示列";
        self.options.title = self.mine ? @"我的进程" : @"所有进程";
        self.options.showsIndicator = YES;
        self.options.menu = [self viewMenu:NO];
        self.options.autovalidates = NO;
        return self.options;
    }
    if ([key isEqual:@"stop"]) {
        NSToolbarItem *item = [[NSToolbarItem alloc] initWithItemIdentifier:key];
        item.label = @"退出进程…";
        item.toolTip = @"退出选中的进程…";
        item.image = toolbarSymbol(@"xmark.octagon", item.label);
        item.autovalidates = NO;
        item.enabled = NO;
        item.target = self;
        item.action = @selector(command:);
        item.tag = Stop;
        self.stop = item;
        return item;
    }
    BOOL info = [key isEqual:@"info"];
    NSToolbarItem *item = [[NSToolbarItem alloc] initWithItemIdentifier:key];
    item.autovalidates = NO;
    item.label = info ? @"进程信息" : @"暂停刷新";
    item.toolTip = info ? @"进程信息 (⌘I)" : item.label;
    item.image = toolbarSymbol(info ? @"info.circle" : @"pause.fill", item.label);
    item.target = self;
    item.tag = info ? ShowInfo : TogglePause;
    item.action = @selector(command:);
    if (info) self.info = item; else self.pause = item;
    return item;
}
// CPUI 0.4 presents its last frame as an IOSurface on a direct sublayer.
// Once a window actually closes, drop that reference before AppKit detaches
// the view. Hiding/minimizing a live window must keep its displayed frame.
- (void)discardClosedWindowFrame:(NSNotification *)notification {
    NSWindow *w = notification.object;
    if (![w.title isEqual:@"Pulse"] && ![w.title isEqual:@"进程信息"]) return;
    for (CALayer *layer in w.contentView.layer.sublayers) {
        if (![layer.contentsGravity isEqual:kCAGravityTopLeft] ||
            ![layer.contents isKindOfClass:IOSurface.class]) continue;
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        layer.contents = nil;
        [CATransaction commit];
    }
}
- (void)updateLayoutButton {
    NSString *label = self.tree ? @"切换到进程列表" : @"切换到进程树";
    self.layout.label = label;
    self.layout.toolTip = [label stringByAppendingString:@" (⌘3)"];
    self.layout.image = toolbarSymbol(self.tree ? @"list.bullet" : @"list.bullet.indent", label);
}
@end

int pulse_toolbar_install(SendAction send, float width, float height) {
    if (!NSThread.isMainThread) return 0;
    NSWindow *window = nil;
    for (NSWindow *candidate in NSApp.windows)
        if ([candidate.title isEqual:@"Pulse"] && candidate.canBecomeMainWindow) { window=candidate; break; }
    if (!window) return 0;
    if (controller.window == window && window.toolbar) return 1;
    if (!controller) {
        controller = [PulseToolbar new];
        NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
        [center addObserver:controller selector:@selector(discardClosedWindowFrame:)
                       name:NSWindowWillCloseNotification object:nil];
        [center addObserver:controller selector:@selector(menuOpened:) name:NSMenuDidBeginTrackingNotification object:nil];
        [center addObserver:controller selector:@selector(menuClosed:) name:NSMenuDidEndTrackingNotification object:nil];
    }
    controller.theme = -1;
    controller.paused = NO;
    controller.window = window;
    controller.content = window.firstResponder;
    controller.send = send;
    NSToolbar *toolbar = [[NSToolbar alloc] initWithIdentifier:@"PulseToolbar"];
    toolbar.delegate = controller;
    toolbar.displayMode = NSToolbarDisplayModeIconOnly;
    toolbar.centeredItemIdentifiers = [NSSet setWithObject:@"scope"];
    window.toolbarStyle = NSWindowToolbarStyleUnified;
    window.titleVisibility = NSWindowTitleHidden;
    window.toolbar = toolbar;
    [controller watchToolbarClicks];
    // Preferences measure the full frame, not the content area below the toolbar.
    window.minSize = NSMakeSize(860,560);
    NSRect screen = (window.screen ?: NSScreen.mainScreen).visibleFrame;
    NSRect frame = window.frame;
    frame.size = NSMakeSize(MAX(860,MIN(width,screen.size.width)),
                            MAX(560,MIN(height,screen.size.height)));
    frame.origin = NSMakePoint(round(NSMidX(screen)-frame.size.width/2),
                               round(NSMidY(screen)-frame.size.height/2));
    [window setFrame:frame display:YES];
    [controller installMenus];
    return 1;
}

// A single passive header, not a pair of disabled commands. AppKit supplies
// the menu material, keyboard navigation and highlighting of actual commands.
@interface PulseStatusView : NSView
@property(nonatomic,strong) NSTextField *state, *cpu, *memory;
@property(nonatomic,strong) NSColor *cpuColor, *memoryColor;
@property(nonatomic) double load, used;
@end

// Match the two series in pulse/src/style.rs, including in a menu whose
// effective appearance differs from the main window.
static NSColor *seriesColor(unsigned light, unsigned dark) {
    return [NSColor colorWithName:nil dynamicProvider:^NSColor *(NSAppearance *appearance) {
        NSString *match = [appearance bestMatchFromAppearancesWithNames:
            @[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]];
        unsigned rgb = [match isEqual:NSAppearanceNameDarkAqua] ? dark : light;
        return [NSColor colorWithSRGBRed:(rgb >> 16)/255.0 green:((rgb >> 8)&255)/255.0
                                    blue:(rgb & 255)/255.0 alpha:1];
    }];
}

@implementation PulseStatusView
- (NSTextField *)label:(NSString *)text frame:(NSRect)frame font:(NSFont *)font opacity:(CGFloat)alpha {
    NSTextField *label = [NSTextField labelWithString:text];
    label.frame = frame;
    label.font = font;
    label.textColor = NSColor.labelColor;
    label.alphaValue = alpha;
    label.lineBreakMode = NSLineBreakByTruncatingTail;
    [self addSubview:label];
    return label;
}

- (NSTextField *)metric:(NSString *)title symbol:(NSString *)symbol color:(NSColor *)color
                    at:(CGFloat)x width:(CGFloat)width {
    NSImage *image = [NSImage imageWithSystemSymbolName:symbol accessibilityDescription:nil];
    NSImageView *icon = [NSImageView imageViewWithImage:image];
    icon.symbolConfiguration = [NSImageSymbolConfiguration configurationWithPointSize:14 weight:NSFontWeightMedium];
    icon.contentTintColor = color;
    icon.frame = NSMakeRect(x + 7, 21, 22, 22);
    [self addSubview:icon];
    [self label:title frame:NSMakeRect(x + 44, 34, width, 15)
           font:[NSFont systemFontOfSize:11 weight:NSFontWeightMedium]
        opacity:0.72];
    return [self label:@"—" frame:NSMakeRect(x + 44, 12, width, 21)
                  font:[NSFont monospacedDigitSystemFontOfSize:16 weight:NSFontWeightSemibold]
               opacity:1];
}

- (instancetype)init {
    self = [super initWithFrame:NSMakeRect(0, 0, 288, 88)];
    if (!self) return nil;
    [self label:@"Pulse" frame:NSMakeRect(16, 60, 84, 19)
           font:[NSFont systemFontOfSize:14 weight:NSFontWeightSemibold] opacity:1];
    _state = [self label:@"采样中" frame:NSMakeRect(100, 61, 172, 16)
                    font:[NSFont monospacedDigitSystemFontOfSize:11 weight:NSFontWeightRegular]
                 opacity:0.67];
    _state.alignment = NSTextAlignmentRight;
    _cpuColor = seriesColor(0x1275e7, 0x58afff);
    _memoryColor = seriesColor(0x8351e3, 0xb395ff);
    _cpu = [self metric:@"CPU" symbol:@"cpu" color:_cpuColor at:16 width:76];
    _memory = [self metric:@"已用内存" symbol:@"memorychip" color:_memoryColor at:138 width:98];
    _load = _used = NAN;
    return self;
}

- (void)ringAt:(CGFloat)x fraction:(double)fraction color:(NSColor *)color {
    NSRect bounds = NSMakeRect(x + 1.5, 15.5, 33, 33);
    NSBezierPath *track = [NSBezierPath bezierPathWithOvalInRect:bounds];
    track.lineWidth = 3;
    [[NSColor.labelColor colorWithAlphaComponent:0.10] setStroke];
    [track stroke];
    if (!isfinite(fraction) || fraction <= 0) return;
    NSBezierPath *arc = [NSBezierPath bezierPath];
    [arc appendBezierPathWithArcWithCenter:NSMakePoint(NSMidX(bounds), NSMidY(bounds))
                                    radius:16.5 startAngle:90 endAngle:90 - 360 * MIN(1, fraction)
                                 clockwise:YES];
    arc.lineWidth = 3;
    arc.lineCapStyle = NSLineCapStyleRound;
    [color setStroke];
    [arc stroke];
}
- (void)drawRect:(NSRect)rect {
    [self ringAt:16 fraction:self.load color:self.cpuColor];
    [self ringAt:138 fraction:self.used color:self.memoryColor];
}
@end

static NSMenu *statusMenu(void) {
    NSMenu *menu = [[NSMenu alloc] initWithTitle:@"Pulse"];
    menu.autoenablesItems = NO;
    NSMenuItem *header = [menu addItemWithTitle:@"Pulse" action:nil keyEquivalent:@""];
    header.enabled = NO;
    header.view = [PulseStatusView new];
    [menu addItem:NSMenuItem.separatorItem];
    [controller add:@"显示主窗口" tag:ShowMain to:menu key:@"0"];
    NSMenuItem *show = [menu itemWithTag:ShowMain];
    show.image = [NSImage imageWithSystemSymbolName:@"macwindow" accessibilityDescription:nil];
    NSMenuItem *settings = [menu addItemWithTitle:@"设置…" action:@selector(showSettings:) keyEquivalent:@","];
    settings.target = controller;
    settings.image = [NSImage imageWithSystemSymbolName:@"gearshape" accessibilityDescription:nil];
    [controller add:@"关闭 AI 访问（MCP）" tag:McpDisable to:menu key:@""];
    [menu itemWithTag:McpDisable].hidden = !controller.mcp;
    NSMenuItem *quit = [menu addItemWithTitle:@"退出 Pulse" action:@selector(terminate:) keyEquivalent:@"q"];
    quit.target = NSApp;
    quit.image = [NSImage imageWithSystemSymbolName:@"power" accessibilityDescription:nil];
#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 270000
    // Rust links without clang's availability runtime; check the actual setter.
    if ([show respondsToSelector:@selector(setPreferredImageVisibility:)]) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wunguarded-availability-new"
        show.preferredImageVisibility = NSMenuItemImageVisibilityVisible;
        settings.preferredImageVisibility = NSMenuItemImageVisibilityVisible;
        quit.preferredImageVisibility = NSMenuItemImageVisibilityVisible;
#pragma clang diagnostic pop
    }
#endif
    return menu;
}

void pulse_background_interval(int seconds) {
    if (!NSThread.isMainThread) return;
    controller.backgroundSeconds = seconds;
    [controller.settings sync];
}

// Query events originate off the main thread. A queued event from a previous
// grant must not repopulate the label after disabling and re-enabling access.
static _Atomic unsigned long accessGeneration;
void pulse_mcp_visit(const char *name) {
    @autoreleasepool {
        unsigned long generation = accessGeneration;
        NSString *client = [NSString stringWithUTF8String:name];
        NSDate *date = [NSDate date];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (!controller.mcp || generation != accessGeneration) return;
            controller.lastClient = client.length ? client : @"未知客户端";
            controller.lastQueryDate = date;
            [controller.settings syncRecent];
        });
    }
}

void pulse_mcp_state(int enabled, int failed) {
    if (!NSThread.isMainThread || !controller) return;
    if (!enabled) {
        accessGeneration++;
        controller.lastQueryDate = nil;
        controller.lastClient = nil;
    }
    controller.mcp = enabled != 0;
    [controller.status.menu itemWithTag:McpDisable].hidden = !enabled;
    [controller.settings sync];
    if (failed) settingsError(@"未能开启 AI 访问", @"请检查是否已有另一个 Pulse 实例开启了 AI 访问，或本机通信目录不可用。");
}

// The status item and its menu outlive the main window, not the app.
int pulse_status_enable(int enabled) {
    if (!NSThread.isMainThread || !controller) return 0;
    NSStatusBar *bar = NSStatusBar.systemStatusBar;
    if (!enabled) {
        pulse_menu_only(0);
        if (controller.status) [bar removeStatusItem:controller.status];
        controller.status = nil;
        [controller.settings sync];
        return 0;
    }
    if (controller.status) return controller.status.visible;
    NSStatusItem *item = [bar statusItemWithLength:NSVariableStatusItemLength];
    if (!item.button || !item.visible) {
        if (item) [bar removeStatusItem:item];
        [controller.settings sync];
        settingsError(@"无法在后台运行", @"未能添加菜单栏图标，请检查菜单栏设置。");
        return 0;
    }
    NSImage *icon = [NSImage imageWithSystemSymbolName:@"waveform.path.ecg" accessibilityDescription:@"Pulse"];
    if (icon) item.button.image = icon;
    else item.button.title = @"Pulse";
    item.button.accessibilityLabel = @"Pulse";
    item.button.toolTip = @"Pulse";
    item.menu = statusMenu();
    controller.status = item;
    [controller.settings sync];
    return 1;
}

void pulse_status_update(const char *state, const char *cpu, const char *memory, double load, double used) {
    NSStatusItem *item = controller.status;
    if (!item) return;
    NSMenuItem *header = [item.menu itemAtIndex:0];
    PulseStatusView *view = (PulseStatusView *)header.view;
    view.state.stringValue = [NSString stringWithUTF8String:state];
    view.cpu.stringValue = [NSString stringWithUTF8String:cpu];
    view.memory.stringValue = [NSString stringWithUTF8String:memory];
    view.load = load;
    view.used = used;
    view.needsDisplay = YES;
    // A changing menu title can force AppKit to resize even a custom view.
    NSString *summary = [NSString stringWithFormat:@"Pulse · %@  CPU %@  已用内存 %@",
                         view.state.stringValue, view.cpu.stringValue, view.memory.stringValue];
    header.accessibilityLabel = summary;
    item.button.toolTip = summary;
}

// CPUI supplies content-relative coordinates, independent of window zoom,
// backing scale, title bar and the screen the window happens to be on.
static NSPoint contentPoint(NSView *view, CGFloat x, CGFloat y) {
    NSRect bounds = view.bounds;
    return NSMakePoint(NSMinX(bounds) + x * NSWidth(bounds),
                       NSMinY(bounds) + (view.flipped ? y : 1-y) * NSHeight(bounds));
}

static void clearPlots(void) {
    [controller.primaryPlot removeFromSuperview];
    [controller.secondaryPlot removeFromSuperview];
    controller.primaryPlot = controller.secondaryPlot = nil;
}

int pulse_plot(const PulsePlotData *d, const PulsePlotPoint *points, size_t count) {
    NSView *view = controller.window.contentView;
    if (!view || NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion) {
        clearPlots();
        return 0;
    }
    BOOL secondary = d->series == 3 || d->series == 5;
    if (d->series < 2 || d->series == 6) {
        [controller.secondaryPlot removeFromSuperview];
        controller.secondaryPlot = nil;
    }
    PulsePlotView *plot = secondary ? controller.secondaryPlot : controller.primaryPlot;
    NSPoint top = contentPoint(view, d->bounds[0], d->bounds[1]);
    NSSize size = NSMakeSize(NSWidth(view.bounds)*d->bounds[2], NSHeight(view.bounds)*d->bounds[3]);
    NSRect frame = NSMakeRect(top.x, view.flipped ? top.y : top.y-size.height, size.width, size.height);
    if (plot && NSEqualRects(plot.frame, frame) && [plot matchesData:d]) return 1;
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    if (!plot) {
        plot = [[PulsePlotView alloc] initWithFrame:frame];
        [view addSubview:plot];
        if (secondary) controller.secondaryPlot = plot;
        else controller.primaryPlot = plot;
    }
    if (!NSEqualRects(plot.frame, frame)) plot.frame = frame;
    [plot update:d points:points count:count];
    [CATransaction commit];
    return 1;
}

void pulse_empty_state(int visible, float centerY) {
    NSView *view = controller.window.contentView;
    if (!visible || !view) {
        if (!controller.emptyState) return;
        [controller.emptyState removeFromSuperview];
        controller.emptyState = nil;
        return;
    }
    if (!controller.emptyState) {
        controller.emptyState = [controller makeEmptyState];
        // The renderer supplies a virtual accessibility tree for its view.
        // Keep the native controls alongside it, outside that virtual tree.
        if (view.superview)
            [view.superview addSubview:controller.emptyState positioned:NSWindowAbove relativeTo:view];
        else
            [view addSubview:controller.emptyState];
    }
    NSStackView *stack = controller.emptyState;
    NSPoint center = [view convertPoint:contentPoint(view, 0.5, centerY) toView:stack.superview];
    NSSize size = stack.fittingSize;
    NSRect frame = NSMakeRect(round(center.x - size.width/2), round(center.y - size.height/2),
                              size.width, size.height);
    if (!NSEqualRects(stack.frame, frame)) stack.frame = frame;
}

int pulse_row_menu(float x, float y, int canStop) {
    NSView *view = controller.window.contentView;
    if (!view || controller.rowMenu) return 0;
    NSMenu *menu = [controller processMenu:canStop];
    controller.rowMenu = menu;
    NSPoint point = contentPoint(view, x, y);
    // AppKit runs a nested tracking loop. Never start it inside a Rust UI
    // borrow. The menu and its callback belong to this particular window.
    dispatch_async(dispatch_get_main_queue(), ^{
        if (controller.rowMenu != menu) return;
        BOOL chosen = view.window && [menu popUpMenuPositioningItem:nil atLocation:point inView:view];
        if (controller.rowMenu != menu) return;
        controller.rowMenu = nil;
        if (!chosen) controller.send(RowCancel, NULL);
    });
    return 1;
}

static NSAlert *exitAlert(NSString *name, int pid, NSString *started) {
    NSAlert *alert = [NSAlert new];
    alert.alertStyle = NSAlertStyleWarning;
    alert.messageText = [NSString stringWithFormat:@"要退出“%@”吗？", name];
    alert.informativeText = [NSString stringWithFormat:
        @"PID %d　·　启动于 %@\n\n只请求此进程退出。未保存的更改可能会丢失。", pid, started];
    NSButton *cancel = [alert addButtonWithTitle:@"取消"];
    cancel.keyEquivalent = @"\r";
    NSButton *quit = [alert addButtonWithTitle:@"退出进程"];
    quit.keyEquivalent = @"";
    quit.hasDestructiveAction = YES;
    return alert;
}

int pulse_exit_sheet(uint64_t serial, const char *name, int pid, const char *started, int detail) {
    NSWindow *window = detail ? NSApp.keyWindow : controller.window;
    if (!window || window.attachedSheet || controller.exitSheet ||
        (detail && ![window.title isEqual:@"进程信息"])) return 0;
    NSAlert *alert = exitAlert(@(name), pid, @(started));
    controller.exitSheet = alert;
    [alert beginSheetModalForWindow:window completionHandler:^(NSModalResponse result) {
        if (controller.exitSheet != alert) return;
        controller.exitSheet = nil;
        BOOL confirmed = result == NSAlertSecondButtonReturn && window.visible;
        controller.send(confirmed ? ExitYes : ExitNo, @(serial).stringValue.UTF8String);
    }];
    return 1;
}

void pulse_toolbar_detach(void) {
    controller.pendingSettings = NO;
    PulseSettings *settings = controller.settings;
    if (settings.attachedSheet) [settings endSheet:settings.attachedSheet returnCode:NSModalResponseCancel];
    [settings close];
    clearPlots();
    if (controller.exitSheet) {
        NSWindow *sheet = controller.exitSheet.window;
        controller.exitSheet = nil;
        [sheet.sheetParent endSheet:sheet returnCode:NSModalResponseCancel];
    }
    controller.stop = nil;
    pulse_empty_state(0, 0);
    [controller.rowMenu cancelTracking];
    controller.rowMenu = nil;
    if (controller.mouseMonitor) [NSEvent removeMonitor:controller.mouseMonitor];
    controller.mouseMonitor = nil;
    controller.window = nil;
    controller.content = nil;
    controller.search = nil;
    controller.info = nil;
    controller.pause = nil;
    controller.layout = nil;
    controller.options = nil;
    controller.scope = nil;
    controller.indicator = nil;
    controller.tabs = nil;
}

int pulse_toolbar_tracking(void) { return controller.tracking > 0; }
void pulse_window_size(float *width, float *height) {
    NSWindow *w = controller.window;
    if (!w || w.zoomed || (w.styleMask & NSWindowStyleMaskFullScreen)) return;
    *width = w.frame.size.width;
    *height = w.frame.size.height;
}

void pulse_toolbar_sync(int selected, int paused, int mine, int refreshMillis, int theme, int columns, int tree, int canStop) {
    if (!NSThread.isMainThread || !controller.window) return;
    controller.info.enabled = selected;
    controller.stop.enabled = canStop && !paused;
    if (controller.mine != mine) {
        controller.mine = mine;
        controller.options.title = mine ? @"我的进程" : @"所有进程";
    }
    BOOL settingsChanged = controller.refreshMillis != refreshMillis || controller.theme != theme || controller.paused != paused;
    controller.refreshMillis = refreshMillis;
    controller.columns = columns;
    if (controller.tree != tree) {
        controller.tree = tree;
        [controller updateLayoutButton];
    }
    if (controller.paused != paused) {
        controller.paused = paused;
        NSString *label = paused ? @"继续刷新" : @"暂停刷新";
        controller.pause.label = label;
        controller.pause.toolTip = label;
        controller.pause.image = toolbarSymbol(paused ? @"play.fill" : @"pause.fill", label);
    }
    if (controller.theme != theme) {
        controller.theme = theme;
        controller.window.appearance = theme == 0 ? nil : [NSAppearance appearanceNamed:
            theme == 1 ? NSAppearanceNameAqua : NSAppearanceNameDarkAqua];
    }
    if (controller.pendingSettings) [controller showSettings:nil];
    else if (settingsChanged) [controller.settings sync];
}
void pulse_toolbar_clear(void) {
    if (NSThread.isMainThread) controller.search.stringValue = @"";
}

void pulse_toolbar_page(int page, const char *const *names) {
    if (!NSThread.isMainThread || !controller.window || page<0 || page>=5) return;
    [controller selectPage:page];
    for (NSMenu *menu in @[[NSApp.mainMenu itemWithTitle:@"显示"].submenu ?: NSMenu.new,
                           controller.options.menu ?: NSMenu.new]) {
        NSMenu *cols=[menu itemWithTitle:@"显示列"].submenu;
        for (int i=0;i<10;i++)
            [cols itemWithTag:Column+i].title = [NSString stringWithUTF8String:names[i]];
    }
}
