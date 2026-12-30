#import <AppKit/AppKit.h>
#import <IOSurface/IOSurface.h>
#import <QuartzCore/QuartzCore.h>
#import "plot.h"

// Never open a file with its associated application, even for app bundles.
int pulse_finder(const char *path, int directory) {
    if (!NSThread.isMainThread) return 0;
    @autoreleasepool {
        NSString *item = [NSString stringWithUTF8String:path];
        if (!item.isAbsolutePath) return 0;
        return [NSWorkspace.sharedWorkspace selectFile:(directory ? nil : item)
                             inFileViewerRootedAtPath:(directory ? item : @"")];
    }
}

// CPUI owns the window content, including the title bar and settings.
// Only native menus, sheets, system integration and plot layers live here.
typedef void (*SendAction)(int, const char *);
enum { Find=1, ShowInfo, TogglePause, All=5, Mine, ResetLayout, ShowSettings, ShowMain,
       McpEnable, McpDisable, RecentChanged, StatusQuit, Column=30, ToggleTree=40, ToggleApps, FindCommand=45,
       RowInfo=42, RowCopyPID, RowCancel, RowStop=46, ExitYes, ExitNo, ShowList, ResourcePage=60 };
enum { ConnReveal=70, ConnStop, ConnPin, ConnEndpoints, ConnLocalIP, ConnLocalPort,
       ConnRemoteIP, ConnRemotePort, ConnPID, ConnName, ConnCopy };

static NSArray<NSString *> *resourceTitles(void) {
    return @[@"CPU", @"内存", @"能耗", @"磁盘", @"网络", @"连接"];
}

@interface PulseToolbar : NSObject <NSMenuItemValidation>
@property(nonatomic,weak) NSWindow *window;
@property(nonatomic) NSInteger selectedPage;
@property(nonatomic,strong) NSAlert *exitSheet;
@property(nonatomic,strong) NSMenu *options;
@property(nonatomic,strong) NSStatusItem *status;
@property(nonatomic,strong) PulsePlotView *primaryPlot, *secondaryPlot;
@property(nonatomic,strong) NSMenu *rowMenu;
@property(nonatomic) SendAction send;
@property(nonatomic) BOOL paused, tree, apps, mine, selected;
@property(nonatomic) BOOL menuOnly;
@property(nonatomic) BOOL mcp;
@property(nonatomic,copy) NSString *lastClient, *recentLabel;
@property(nonatomic,strong) NSDate *lastQueryDate;
@property(nonatomic) int theme, columns;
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
    self.send(Find, NULL);
}
- (void)showSettings:(id)sender {
    pulse_menu_only(0);
    [NSApp unhide:nil];
    [NSApp activate];
    self.send(ShowSettings, NULL);
}
- (void)command:(id)sender {
    NSInteger tag = [sender tag];
    // Clicking the checked choice is idempotent. Command-3/9 still toggle.
    if ((tag == ToggleTree && self.tree) || (tag == ToggleApps && self.apps)) {
        NSEvent *event = NSApp.currentEvent;
        BOOL shortcut = event.type == NSEventTypeKeyDown && (event.modifierFlags & NSEventModifierFlagCommand);
        if (!shortcut && ([sender menu] == self.options || event.type == NSEventTypeLeftMouseUp ||
                          event.type == NSEventTypeLeftMouseDown)) return;
    }
    if (tag == ShowMain) {
        pulse_menu_only(0);
        [NSApp unhide:nil];
        [NSApp activate];
    }
    self.send((int)tag, NULL);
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
- (NSMenu *)connectionMenu:(int)pid live:(BOOL)live canStop:(BOOL)stop
                     peer:(BOOL)peer pinned:(BOOL)pinned {
    NSMenu *menu = [[NSMenu alloc] initWithTitle:@"连接"];
    menu.autoenablesItems = NO;
    [self add:@"转到进程" tag:ConnReveal to:menu key:@""];
    [menu itemWithTag:ConnReveal].enabled = live;
    [menu itemWithTag:ConnReveal].image = [NSImage imageWithSystemSymbolName:@"arrow.right" accessibilityDescription:nil];
    [self add:pinned ? @"取消置顶" : @"置顶" tag:ConnPin to:menu key:@""];
    [menu itemWithTag:ConnPin].image = [NSImage imageWithSystemSymbolName:pinned ? @"pin.slash" : @"pin" accessibilityDescription:nil];

    NSMenu *copy = [[NSMenu alloc] initWithTitle:@"复制"];
    copy.autoenablesItems = NO;
    [self add:@"地址和端口" tag:ConnEndpoints to:copy key:@""];
    [copy addItem:NSMenuItem.separatorItem];
    [self add:@"本地地址" tag:ConnLocalIP to:copy key:@""];
    [self add:@"本地端口" tag:ConnLocalPort to:copy key:@""];
    [self add:@"远程地址" tag:ConnRemoteIP to:copy key:@""];
    [self add:@"远程端口" tag:ConnRemotePort to:copy key:@""];
    [copy itemWithTag:ConnRemoteIP].enabled = peer;
    [copy itemWithTag:ConnRemotePort].enabled = peer;
    [copy addItem:NSMenuItem.separatorItem];
    [self add:@"进程名称" tag:ConnName to:copy key:@""];
    [self add:@"PID" tag:ConnPID to:copy key:@""];
    NSMenuItem *parent = [menu addItemWithTitle:copy.title action:nil keyEquivalent:@""];
    parent.tag = ConnCopy;
    parent.image = [NSImage imageWithSystemSymbolName:@"doc.on.doc" accessibilityDescription:nil];
    parent.submenu = copy;

    [menu addItem:NSMenuItem.separatorItem];
    [self add:[NSString stringWithFormat:@"退出进程（PID %d）…", pid] tag:ConnStop to:menu key:@""];
    [menu itemWithTag:ConnStop].image = [NSImage imageWithSystemSymbolName:@"xmark.octagon" accessibilityDescription:nil];
    [menu itemWithTag:ConnStop].enabled = live && stop;
    return menu;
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
    [menu addItem:[NSMenuItem sectionHeaderWithTitle:@"进程范围"]];
    [self add:@"所有进程" tag:All to:menu key:@"1"];
    [self add:@"我的进程" tag:Mine to:menu key:@"2"];
    [menu addItem:NSMenuItem.separatorItem];
    [menu addItem:[NSMenuItem sectionHeaderWithTitle:@"显示方式"]];
    [self add:@"进程列表" tag:ShowList to:menu key:@""];
    [self add:@"进程树" tag:ToggleTree to:menu key:@"3"];
    [self add:@"按应用分组" tag:ToggleApps to:menu key:@"9"];
    if (!main) return menu;

    [menu addItem:NSMenuItem.separatorItem];
    NSArray *tabs = resourceTitles();
    for (NSUInteger i=0;i<tabs.count;++i)
        [self add:tabs[i] tag:ResourcePage+i to:menu key:i<5 ? @(4+i).stringValue : @""];
    [menu addItem:NSMenuItem.separatorItem];
    [self add:@"搜索启动命令…" tag:FindCommand to:menu key:@""];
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
    if (self.selectedPage == 5 && (n==FindCommand || n==ResetLayout || (n>=Column && n<Column+10))) return NO;
    if (n==ShowList || n==ToggleTree || n==ToggleApps) {
        item.state = n==ShowList ? !self.tree && !self.apps : (n==ToggleTree ? self.tree : self.apps);
        return YES;
    }
    if (n==ShowInfo) return self.selected;
    if (n==TogglePause) item.title = self.paused ? @"继续刷新" : @"暂停刷新";
    if (n>=ResourcePage && n<ResourcePage+6) {
        item.state = self.selectedPage == n-ResourcePage;
        return YES;
    }
    if (n==All || n==Mine) item.state = (n-All == self.mine);
    if (n>=Column && n<Column+10) item.state = !!(self.columns & (1 << (n-Column)));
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
// CPUI 0.4 presents its last frame as an IOSurface on a direct sublayer.
// Once a window actually closes, drop that reference before AppKit detaches
// the view. Hiding/minimizing a live window must keep its displayed frame.
- (void)discardClosedWindowFrame:(NSNotification *)notification {
    NSWindow *w = notification.object;
    if (![w.title isEqual:@"Pulse 设置"] && ![w.title isEqual:@"Pulse"] && ![w.title isEqual:@"进程信息"]) return;
    for (CALayer *layer in w.contentView.layer.sublayers) {
        if (![layer.contentsGravity isEqual:kCAGravityTopLeft] ||
            ![layer.contents isKindOfClass:IOSurface.class]) continue;
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        layer.contents = nil;
        [CATransaction commit];
    }
}
@end

int pulse_toolbar_install(SendAction send, float width, float height) {
    if (!NSThread.isMainThread) return 0;
    NSWindow *window = nil;
    for (NSWindow *candidate in NSApp.windows)
        if ([candidate.title isEqual:@"Pulse"] && candidate.canBecomeMainWindow) { window=candidate; break; }
    if (!window) return 0;
    if (controller.window == window) return 1;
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
    controller.send = send;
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
    controller.options = [controller viewMenu:NO];
    return 1;
}

// A single passive header, not a pair of disabled commands. AppKit supplies
// the menu material, keyboard navigation and highlighting of actual commands.
@interface PulseStatusView : NSView <NSMenuDelegate>
@property(nonatomic,strong) NSTextField *state, *cpu, *memory;
@property(nonatomic,copy) NSString *stateText, *cpuText, *memoryText;
@property(nonatomic,strong) NSColor *cpuColor, *memoryColor;
@property(nonatomic) double load, used;
- (void)refresh;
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
    _stateText = @"采样中";
    _cpuText = _memoryText = @"—";
    _load = _used = NAN;
    return self;
}

// Keep the menu, its commands and fixed header size available to AppKit.
// The controls themselves are only needed during menu tracking.
- (void)menuNeedsUpdate:(NSMenu *)menu {
    NSMenuItem *show = [menu itemWithTag:ShowMain];
    if (show.image) return;
    show.image = [NSImage imageWithSystemSymbolName:@"macwindow" accessibilityDescription:nil];
    [menu itemWithTag:ShowSettings].image = [NSImage imageWithSystemSymbolName:@"gearshape" accessibilityDescription:nil];
    [menu itemWithTag:StatusQuit].image = [NSImage imageWithSystemSymbolName:@"power" accessibilityDescription:nil];
}

- (void)menuWillOpen:(NSMenu *)menu {
    if (_state) return;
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
    [self refresh];
}

- (void)refresh {
    if (!_state) return;
    _state.stringValue = _stateText;
    _cpu.stringValue = _cpuText;
    _memory.stringValue = _memoryText;
    self.needsDisplay = YES;
}

- (void)menuDidClose:(NSMenu *)menu {
    self.subviews = @[];
    _state = _cpu = _memory = nil;
    _cpuColor = _memoryColor = nil;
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
    if (!_state) return;
    [self ringAt:16 fraction:self.load color:self.cpuColor];
    [self ringAt:138 fraction:self.used color:self.memoryColor];
}
@end

static NSMenu *statusMenu(void) {
    NSMenu *menu = [[NSMenu alloc] initWithTitle:@"Pulse"];
    menu.autoenablesItems = NO;
    NSMenuItem *header = [menu addItemWithTitle:@"Pulse" action:nil keyEquivalent:@""];
    header.enabled = NO;
    PulseStatusView *view = [PulseStatusView new];
    header.view = view;
    [menu addItem:NSMenuItem.separatorItem];
    [controller add:@"显示主窗口" tag:ShowMain to:menu key:@"0"];
    NSMenuItem *settings = [menu addItemWithTitle:@"设置…" action:@selector(showSettings:) keyEquivalent:@","];
    settings.target = controller;
    settings.tag = ShowSettings;
    [controller add:@"关闭 AI 访问（MCP）" tag:McpDisable to:menu key:@""];
    [menu itemWithTag:McpDisable].hidden = !controller.mcp;
    NSMenuItem *quit = [menu addItemWithTitle:@"退出 Pulse" action:@selector(terminate:) keyEquivalent:@"q"];
    quit.target = NSApp;
    quit.tag = StatusQuit;
#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 270000
    NSMenuItem *show = [menu itemWithTag:ShowMain];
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
    menu.delegate = view;
    return menu;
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
            controller.recentLabel = nil;
            if (controller.window && settingsWindow()) controller.send(RecentChanged, NULL);
        });
    }
}

void pulse_mcp_state(int enabled, int failed) {
    if (!NSThread.isMainThread || !controller) return;
    if (!enabled) {
        accessGeneration++;
        controller.lastQueryDate = nil;
        controller.lastClient = nil;
        controller.recentLabel = nil;
    }
    controller.mcp = enabled != 0;
    [controller.status.menu itemWithTag:McpDisable].hidden = !enabled;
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
        return 0;
    }
    if (controller.status) return controller.status.visible;
    NSStatusItem *item = [bar statusItemWithLength:NSVariableStatusItemLength];
    if (!item.button || !item.visible) {
        if (item) [bar removeStatusItem:item];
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
    return 1;
}

void pulse_status_update(const char *state, const char *cpu, const char *memory, double load, double used) {
    NSStatusItem *item = controller.status;
    if (!item) return;
    NSMenuItem *header = [item.menu itemAtIndex:0];
    PulseStatusView *view = (PulseStatusView *)header.view;
    view.stateText = [NSString stringWithUTF8String:state];
    view.cpuText = [NSString stringWithUTF8String:cpu];
    view.memoryText = [NSString stringWithUTF8String:memory];
    view.load = load;
    view.used = used;
    [view refresh];
    // A changing menu title can force AppKit to resize even a custom view.
    NSString *summary = [NSString stringWithFormat:@"Pulse · %@  CPU %@  已用内存 %@",
                         view.stateText, view.cpuText, view.memoryText];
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

// Avoid entering the AppKit menu tracking loop inside CPUI's frame borrow.
void pulse_options_menu(float x, float y, int columns) {
    NSView *view = controller.window.contentView;
    NSMenu *options = controller.options;
    NSMenu *menu = options;
    if (columns) {
        if (controller.selectedPage == 5) return;
        NSMenu *display = [NSApp.mainMenu itemWithTitle:@"显示"].submenu;
        menu = [[display itemWithTitle:@"显示列"].submenu copy];
    }
    if (!view || !menu) return;
    NSPoint point = contentPoint(view, x, y);
    dispatch_async(dispatch_get_main_queue(), ^{
        if (controller.options == options && view.window)
            [menu popUpMenuPositioningItem:nil atLocation:point inView:view];
    });
}

static int showRowMenu(float x, float y, NSMenu *menu) {
    NSView *view = controller.window.contentView;
    if (!view || controller.rowMenu) return 0;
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

int pulse_row_menu(float x, float y, int canStop) {
    return showRowMenu(x, y, [controller processMenu:canStop]);
}

int pulse_connection_menu(float x, float y, int pid, int live, int stop, int peer, int pinned) {
    return showRowMenu(x, y, [controller connectionMenu:pid live:live canStop:stop peer:peer pinned:pinned]);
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
    clearPlots();
    if (controller.exitSheet) {
        NSWindow *sheet = controller.exitSheet.window;
        controller.exitSheet = nil;
        [sheet.sheetParent endSheet:sheet returnCode:NSModalResponseCancel];
    }
    [controller.rowMenu cancelTracking];
    controller.rowMenu = nil;
    [controller.options cancelTracking];
    controller.options = nil;
    controller.window = nil;
}

int pulse_toolbar_tracking(void) { return controller.tracking > 0; }
void pulse_window_size(float *width, float *height) {
    NSWindow *w = controller.window;
    if (!w || w.zoomed || (w.styleMask & NSWindowStyleMaskFullScreen)) return;
    *width = w.frame.size.width;
    *height = w.frame.size.height;
}

void pulse_toolbar_sync(int selected, int paused, int mine, int theme, int columns, int tree, int apps) {
    if (!NSThread.isMainThread || !controller.window) return;
    controller.selected = selected;
    controller.mine = mine;
    controller.columns = columns;
    controller.tree = tree;
    controller.apps = apps;
    controller.paused = paused;
    if (controller.theme != theme) {
        controller.theme = theme;
        controller.window.appearance = theme == 0 ? nil : [NSAppearance appearanceNamed:
            theme == 1 ? NSAppearanceNameAqua : NSAppearanceNameDarkAqua];
    }
}

void pulse_toolbar_page(int page, const char *const *names) {
    if (!NSThread.isMainThread || !controller.window || page<0 || page>=6) return;
    if (page == 5) clearPlots();
    controller.selectedPage = page;
    for (NSMenu *menu in @[[NSApp.mainMenu itemWithTitle:@"显示"].submenu ?: NSMenu.new,
                           controller.options ?: NSMenu.new]) {
        NSInteger find = [menu indexOfItemWithTarget:controller andAction:@selector(find:)];
        if (find >= 0) [menu itemAtIndex:find].title = page == 5 ? @"查找连接…" : @"查找进程…";
        [menu itemWithTag:ToggleTree].title = page == 5 ? @"按进程分组" : @"进程树";
        [menu itemWithTag:ShowList].title = page == 5 ? @"连接列表" : @"进程列表";
        if (menu == controller.options) continue;
        [menu itemWithTag:FindCommand].hidden = page == 5;
        [menu itemWithTitle:@"显示列"].hidden = page == 5;
        NSMenu *cols=[menu itemWithTitle:@"显示列"].submenu;
        for (int i=0;i<10;i++)
            [cols itemWithTag:Column+i].title = [NSString stringWithUTF8String:names[i]];
    }
}
