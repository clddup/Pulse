// AppKit owns the controls. The toolbar forwards changes to the existing
// application actions; the Rust model remains the authority after each edit.
@interface PulseSettings : NSWindow
@property(nonatomic,strong) NSSegmentedControl *theme;
@property(nonatomic,strong) NSPopUpButton *foreground, *background;
@property(nonatomic,strong) NSSwitch *keepRunning, *access;
@property(nonatomic,strong) NSBox *aiBox;
@property(nonatomic,strong) NSView *accessRow, *details;
@property(nonatomic,strong) NSTextField *accessStatus, *lastQuery;
- (void)sync;
- (void)syncRecent;
@property(nonatomic,strong) NSTextField *note;
@property(nonatomic,strong) NSButton *promptButton, *jsonButton;
@end

static NSString *const setupHint = @"客户端配置";

static void confirmAccess(NSWindow *window, BOOL upgrading) {
    if (!window || window.attachedSheet || controller.mcp) return;
    NSAlert *alert = [NSAlert new];
    alert.messageText = upgrading ? @"继续允许 AI 客户端访问 Pulse？" : @"允许 AI 客户端只读访问 Pulse？";
    NSString *change = upgrading ? @"新版将应用身份、系统服务和启动项纳入同一个开关。确认前，AI 访问保持关闭。\n\n" : @"";
    alert.informativeText = [change stringByAppendingString:
        @"同一用户下的本机程序可查询资源占用、内存分类与堆统计、进程关系、应用签名与脱敏路径、服务和启动项。不能修改系统或读取启动参数。AI 客户端可能将结果发给模型服务。\n\n开启后会在后台采集进程，重启后仍有效。可随时在设置中关闭。"];
    [alert addButtonWithTitle:upgrading ? @"保持关闭" : @"取消"];
    [alert addButtonWithTitle:@"允许访问"];
    [alert beginSheetModalForWindow:window completionHandler:^(NSModalResponse result) {
        if (result == NSAlertSecondButtonReturn && window.visible &&
            (window == controller.window || window == controller.settings))
            controller.send(McpEnable,NULL);
    }];
}

void pulse_mcp_upgrade(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        confirmAccess(controller.window, YES);
    });
}

static BOOL copyMCPSetup(NSPasteboard *board, NSString *path, BOOL prompt) {
    NSDictionary *config = @{@"mcpServers":@{@"pulse":@{@"command":path}}};
    NSJSONWritingOptions options = NSJSONWritingWithoutEscapingSlashes;
    if (!prompt) options |= NSJSONWritingPrettyPrinted;
    NSData *json = [NSJSONSerialization dataWithJSONObject:config options:options error:NULL];
    NSString *text = [[NSString alloc] initWithData:json encoding:NSUTF8StringEncoding];
    if (!text) return NO;
    if (prompt) text = [NSString stringWithFormat:
        @"在当前客户端的用户级 MCP 配置中添加 pulse（stdio），保留其他配置，同名冲突先确认。调用 get_overview() 验证连接。\n%@", text];
    [board clearContents];
    return [board setString:text forType:NSPasteboardTypeString];
}

@implementation PulseSettings
- (NSBox *)section:(NSString *)title top:(CGFloat)top rows:(NSInteger)rows {
    NSView *host = self.contentView;
    NSTextField *heading = [NSTextField labelWithString:title];
    heading.font = [NSFont systemFontOfSize:13 weight:NSFontWeightSemibold];
    [heading sizeToFit];
    [heading setFrameOrigin:NSMakePoint(24, top-NSHeight(heading.frame))];
    [host addSubview:heading];

    CGFloat height = rows * 42 + 2;
    NSBox *box = [[NSBox alloc] initWithFrame:NSMakeRect(22, top-26-height, 416, height)];
    box.boxType = NSBoxCustom;
    box.titlePosition = NSNoTitle;
    box.cornerRadius = 10;
    box.borderWidth = 1;
    box.borderColor = NSColor.separatorColor;
    box.fillColor = [NSColor colorWithName:nil dynamicProvider:^NSColor *(NSAppearance *appearance) {
        NSString *match = [appearance bestMatchFromAppearancesWithNames:
            @[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]];
        return [NSColor colorWithWhite:1 alpha:[match isEqual:NSAppearanceNameDarkAqua] ? 0.055 : 0.55];
    }];
    box.contentViewMargins = NSZeroSize;
    [host addSubview:box];
    for (NSInteger i = 1; i < rows; i++) {
        NSBox *line = [[NSBox alloc] initWithFrame:NSMakeRect(14, i*42, 386, 1)];
        line.boxType = NSBoxSeparator;
        [box.contentView addSubview:line];
    }
    return box;
}

- (NSTextField *)row:(NSString *)title in:(NSView *)body control:(NSControl *)control at:(NSInteger)index {
    CGFloat y = 21 + 42 * index;
    NSTextField *label = [NSTextField labelWithString:title];
    label.font = [NSFont systemFontOfSize:13];
    [label sizeToFit];
    [label setFrameOrigin:NSMakePoint(14, round(y - NSHeight(label.frame)/2))];
    [body addSubview:label];
    [control setAccessibilityLabel:title];
    [control setFrameOrigin:NSMakePoint(400-NSWidth(control.frame),round(y-NSHeight(control.frame)/2))];
    [body addSubview:control];
    return label;
}

- (NSPopUpButton *)interval:(NSArray<NSNumber *> *)seconds background:(BOOL)background {
    NSPopUpButton *popup = [[NSPopUpButton alloc] initWithFrame:NSMakeRect(0,0,112,26) pullsDown:NO];
    for (NSNumber *n in seconds) {
        [popup addItemWithTitle:[NSString stringWithFormat:@"每 %@ 秒",n]];
        popup.lastItem.tag = background ? BackgroundRefresh+n.integerValue : (NSInteger)(1000*n.doubleValue);
    }
    popup.target = self;
    popup.action = @selector(rateChanged:);
    return popup;
}

- (instancetype)init {
    self = [super initWithContentRect:NSMakeRect(0,0,460,372)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable
        backing:NSBackingStoreBuffered defer:NO];
    if (!self) return nil;
    self.releasedWhenClosed = NO;
    self.title = @"Pulse 设置";
    self.restorable = NO;
    self.excludedFromWindowsMenu = YES;
    NSView *general = [self section:@"通用" top:354 rows:2].contentView;
    _theme = [NSSegmentedControl segmentedControlWithLabels:@[@"跟随系统",@"浅色",@"深色"]
        trackingMode:NSSegmentSwitchTrackingSelectOne target:self action:@selector(themeChanged:)];
    [_theme sizeToFit];
    [self row:@"外观" in:general control:_theme at:1];
    _keepRunning = [NSSwitch new];
    [_keepRunning sizeToFit];
    _keepRunning.target = self;
    _keepRunning.action = @selector(toggleBackground:);
    [self row:@"关闭窗口后继续运行" in:general control:_keepRunning at:0];

    NSView *sampling = [self section:@"采样频率" top:224 rows:2].contentView;
    _foreground = [self interval:@[@0.5,@1,@2,@5] background:NO];
    _background = [self interval:@[@1,@2,@5,@10,@15,@30] background:YES];
    [self row:@"窗口打开时" in:sampling control:_foreground at:1];
    [self row:@"后台运行时" in:sampling control:_background at:0];

    _aiBox = [self section:@"AI 访问" top:94 rows:1];
    _accessRow = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 414, 42)];
    [_aiBox.contentView addSubview:_accessRow];
    _access = [NSSwitch new];
    [_access sizeToFit];
    _access.target = self;
    _access.action = @selector(toggleAccess:);
    [self row:@"允许 AI 客户端访问" in:_accessRow control:_access at:0];

    NSView *ai = _details = [[NSView alloc] initWithFrame:NSMakeRect(0,0,414,126)];
    ai.hidden = YES;
    [_aiBox.contentView addSubview:ai];
    for (NSInteger i = 1; i <= 3; i++) {
        NSBox *line = [[NSBox alloc] initWithFrame:NSMakeRect(14, i*42-1, 386, 1)];
        line.boxType = NSBoxSeparator;
        [ai addSubview:line];
    }
    _accessStatus = [NSTextField labelWithString:@""];
    _lastQuery = [NSTextField labelWithString:@""];
    for (NSTextField *label in @[_accessStatus,_lastQuery]) {
        label.frame = NSMakeRect(0,0,282,18);
        label.alignment = NSTextAlignmentRight;
        label.lineBreakMode = NSLineBreakByTruncatingMiddle;
        label.textColor = NSColor.secondaryLabelColor;
    }
    [self row:@"访问状态" in:ai control:_accessStatus at:2];
    [self row:@"最近访问" in:ai control:_lastQuery at:1];
    _lastQuery.toolTip = @"客户端名称由对方提供，仅供参考。只记录本次开启后的最近一次查询。";
    _promptButton = [NSButton buttonWithTitle:@"复制指令" target:self action:@selector(copySetup:)];
    [_promptButton sizeToFit];
    _note = [self row:setupHint in:ai control:_promptButton at:0];
    _promptButton.accessibilityLabel = @"复制 MCP 配置指令";
    _promptButton.toolTip = @"粘贴到 AI 客户端的对话框，让 AI 配置并验证连接";
    _jsonButton = [NSButton buttonWithTitle:@"复制 JSON" target:self action:@selector(copySetup:)];
    _jsonButton.toolTip = @"手动配置 MCP 客户端时使用";
    [_jsonButton sizeToFit];
    [_jsonButton setFrameOrigin:NSMakePoint(NSMinX(_promptButton.frame)-8-NSWidth(_jsonButton.frame),
                                         NSMinY(_promptButton.frame))];
    [ai addSubview:_jsonButton];
    _note.frame = NSMakeRect(14,12,NSMinX(_jsonButton.frame)-22,18);
    return self;
}

- (void)syncAccess {
    self.access.state = controller.mcp;
    if (self.details.hidden == controller.mcp) {
        CGFloat delta = controller.mcp ? 126 : -126;
        NSRect frame = self.frame;
        frame.origin.y -= delta;
        frame.size.height += delta;
        for (NSView *v in self.contentView.subviews)
            if (v != self.aiBox) v.frame = NSOffsetRect(v.frame, 0, delta);
        NSRect box = self.aiBox.frame;
        box.size.height += delta;
        self.aiBox.frame = box;
        [self.accessRow setFrameOrigin:NSMakePoint(0,controller.mcp ? 126 : 0)];
        self.details.hidden = !controller.mcp;
        [self setFrame:[self constrainFrameRect:frame toScreen:self.screen] display:YES];
    }
    self.accessStatus.stringValue = controller.paused ? @"已暂停采样" : @"正常";
    [self syncRecent];
}

- (void)syncRecent {
    if (!controller.lastQueryDate) {
        self.lastQuery.stringValue = @"尚无查询";
        return;
    }
    NSString *time = [NSDateFormatter localizedStringFromDate:controller.lastQueryDate
        dateStyle:NSDateFormatterShortStyle timeStyle:NSDateFormatterMediumStyle];
    self.lastQuery.stringValue = [NSString stringWithFormat:@"%@ · %@",controller.lastClient,time];
}

- (void)sync {
    self.appearance = controller.window.appearance;
    self.theme.selectedSegment = MAX(0,controller.theme);
    self.keepRunning.state = controller.status != nil;
    [self syncAccess];
    [self.foreground selectItemWithTag:controller.refreshMillis];
    [self.background selectItemWithTag:BackgroundRefresh+controller.backgroundSeconds];
}

- (void)themeChanged:(NSSegmentedControl *)sender {
    controller.send(Appearance+(int)sender.selectedSegment,NULL);
}
- (void)rateChanged:(NSPopUpButton *)sender {
    controller.send((int)sender.selectedTag,NULL);
}
- (void)toggleBackground:(NSSwitch *)sender {
    controller.send(Background,NULL);
}
- (void)toggleAccess:(NSSwitch *)sender {
    if (controller.mcp) {
        controller.send(McpDisable,NULL);
        return;
    }
    sender.state = NSControlStateValueOff;
    confirmAccess(self, NO);
}
- (void)copySetup:(NSButton *)button {
    [NSObject cancelPreviousPerformRequestsWithTarget:self selector:@selector(resetNote) object:nil];
    [self performSelector:@selector(resetNote) withObject:nil afterDelay:3];
    NSString *path = [NSBundle.mainBundle.executablePath.stringByDeletingLastPathComponent
        stringByAppendingPathComponent:@"pulse-mcp"];
    if (![NSFileManager.defaultManager isExecutableFileAtPath:path]) {
        self.note.stringValue = @"未找到 pulse-mcp";
        return;
    }
    BOOL prompt = button == self.promptButton;
    if (!copyMCPSetup(NSPasteboard.generalPasteboard, path, prompt)) {
        self.note.stringValue = @"复制失败，请重试";
        return;
    }
    self.note.stringValue = prompt ? @"指令已复制" : @"JSON 已复制";
}
- (void)resetNote { self.note.stringValue = setupHint; }
- (void)cancelOperation:(id)sender { [self performClose:sender]; }
@end

@implementation PulseToolbar (Settings)
- (void)showSettings:(id)sender {
    if (!self.window) {
        self.pendingSettings = YES;
        pulse_menu_only(0);
        [NSApp activate];
        self.send(ShowMain,NULL);
        return;
    }
    self.pendingSettings = NO;
    if (!self.settings) {
        self.settings = [PulseSettings new];
        self.settings.delegate = self;
        [self.settings sync];
        NSRect parent = self.window.frame, frame = self.settings.frame;
        frame.origin = NSMakePoint(round(NSMidX(parent)-NSWidth(frame)/2),
                                   round(NSMidY(parent)-NSHeight(frame)/2));
        [self.settings setFrame:[self.settings constrainFrameRect:frame toScreen:self.window.screen] display:NO];
    } else {
        [self.settings sync];
    }
    [NSApp activate];
    [self.settings makeKeyAndOrderFront:nil];
}
- (void)windowWillClose:(NSNotification *)notification {
    if (notification.object == self.settings) self.settings = nil;
}
@end

static void settingsError(NSString *title, NSString *message) {
    NSWindow *window = controller.settings ?: controller.window;
    if (!window || window.attachedSheet) return;
    NSAlert *alert = [NSAlert new];
    alert.messageText = title;
    alert.informativeText = message;
    [alert beginSheetModalForWindow:window completionHandler:nil];
}

void pulse_settings_save_failed(void) {
    settingsError(@"无法保存设置", @"请检查 Pulse 偏好文件的写入权限。重新启动后可能会恢复之前的设置。");
}
