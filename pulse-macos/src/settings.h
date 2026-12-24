// AppKit owns the controls. The toolbar forwards changes to the existing
// application actions; the Rust model remains the authority after each edit.
@interface PulseSettings : NSWindow
@property(nonatomic,strong) NSSegmentedControl *theme;
@property(nonatomic,strong) NSPopUpButton *foreground, *background;
@property(nonatomic,strong) NSSwitch *keepRunning, *access;
@property(nonatomic,strong) NSTextField *note;
@property(nonatomic,strong) NSButton *promptButton, *jsonButton;
@end

static NSString *const setupHint = @"将提示词发给 AI，让它帮你配置";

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
- (NSView *)section:(NSString *)title top:(CGFloat)top {
    NSTextField *heading = [NSTextField labelWithString:title];
    heading.font = [NSFont systemFontOfSize:13 weight:NSFontWeightSemibold];
    [heading sizeToFit];
    [heading setFrameOrigin:NSMakePoint(24, top-NSHeight(heading.frame))];
    [self.contentView addSubview:heading];

    NSBox *box = [[NSBox alloc] initWithFrame:NSMakeRect(22, top-112, 416, 86)];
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
    [self.contentView addSubview:box];
    NSView *body = box.contentView;
    NSBox *line = [[NSBox alloc] initWithFrame:NSMakeRect(14, 42, 386, 1)];
    line.boxType = NSBoxSeparator;
    [body addSubview:line];
    return body;
}

- (NSTextField *)row:(NSString *)title in:(NSView *)body control:(NSControl *)control bottom:(BOOL)bottom {
    CGFloat y = bottom ? 21 : 63;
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
    self = [super initWithContentRect:NSMakeRect(0,0,460,414)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable
        backing:NSBackingStoreBuffered defer:NO];
    if (!self) return nil;
    self.releasedWhenClosed = NO;
    self.title = @"Pulse 设置";
    self.restorable = NO;
    self.excludedFromWindowsMenu = YES;
    NSView *general = [self section:@"通用" top:396];
    _theme = [NSSegmentedControl segmentedControlWithLabels:@[@"跟随系统",@"浅色",@"深色"]
        trackingMode:NSSegmentSwitchTrackingSelectOne target:self action:@selector(themeChanged:)];
    [_theme sizeToFit];
    [self row:@"外观" in:general control:_theme bottom:NO];
    _keepRunning = [NSSwitch new];
    [_keepRunning sizeToFit];
    _keepRunning.target = self;
    _keepRunning.action = @selector(toggleBackground:);
    [self row:@"关闭窗口后继续运行" in:general control:_keepRunning bottom:YES];

    NSView *sampling = [self section:@"采样频率" top:266];
    _foreground = [self interval:@[@0.5,@1,@2,@5] background:NO];
    _background = [self interval:@[@1,@2,@5,@10,@15,@30] background:YES];
    [self row:@"窗口打开时" in:sampling control:_foreground bottom:NO];
    [self row:@"后台运行时" in:sampling control:_background bottom:YES];

    NSView *ai = [self section:@"AI 访问" top:136];
    _access = [NSSwitch new];
    [_access sizeToFit];
    _access.target = self;
    _access.action = @selector(toggleAccess:);
    [self row:@"允许 MCP 只读访问" in:ai control:_access bottom:NO];
    _promptButton = [NSButton buttonWithTitle:@"复制提示词" target:self action:@selector(copySetup:)];
    [_promptButton sizeToFit];
    _note = [self row:setupHint in:ai control:_promptButton bottom:YES];
    _promptButton.accessibilityLabel = @"复制 MCP 配置提示词";
    _promptButton.toolTip = @"粘贴到 AI 客户端的对话框，让 AI 配置并验证连接";
    _jsonButton = [NSButton buttonWithTitle:@"复制 JSON" target:self action:@selector(copySetup:)];
    _jsonButton.toolTip = @"手动配置 MCP 客户端时使用";
    [_jsonButton sizeToFit];
    [_jsonButton setFrameOrigin:NSMakePoint(NSMinX(_promptButton.frame)-8-NSWidth(_jsonButton.frame),
                                         NSMinY(_promptButton.frame))];
    [ai addSubview:_jsonButton];
    _note.textColor = NSColor.secondaryLabelColor;
    _note.font = [NSFont systemFontOfSize:12];
    _note.frame = NSMakeRect(14,12,NSMinX(_jsonButton.frame)-22,18);
    return self;
}

- (void)sync {
    self.appearance = controller.window.appearance;
    self.theme.selectedSegment = MAX(0,controller.theme);
    self.keepRunning.state = controller.status != nil;
    self.access.state = controller.mcp;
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
    if (self.attachedSheet) return;
    NSAlert *alert = [NSAlert new];
    alert.messageText = @"允许本机应用只读访问 Pulse？";
    alert.informativeText = @"同一用户下的程序可读取整机负载、你的进程名称、资源用量和父子关系，不包含启动参数。AI 客户端可能把结果发送给模型服务。\n\n授权在重启后仍有效，直到你关闭此开关。后台运行时也会采集进程。";
    [alert addButtonWithTitle:@"取消"];
    [alert addButtonWithTitle:@"允许访问"];
    [alert beginSheetModalForWindow:self completionHandler:^(NSModalResponse result) {
        if (result == NSAlertSecondButtonReturn && self.visible && controller.settings == self)
            controller.send(McpEnable,NULL);
    }];
}
- (void)copySetup:(NSButton *)button {
    [NSObject cancelPreviousPerformRequestsWithTarget:self selector:@selector(resetNote) object:nil];
    [self performSelector:@selector(resetNote) withObject:nil afterDelay:3];
    NSString *path = [NSBundle.mainBundle.executablePath.stringByDeletingLastPathComponent
        stringByAppendingPathComponent:@"pulse-mcp"];
    if (![NSFileManager.defaultManager isExecutableFileAtPath:path]) {
        self.note.stringValue = @"未找到 pulse-mcp，请安装完整应用";
        return;
    }
    BOOL prompt = button == self.promptButton;
    if (!copyMCPSetup(NSPasteboard.generalPasteboard, path, prompt)) {
        self.note.stringValue = @"复制失败，请重试";
        return;
    }
    self.note.stringValue = prompt ? @"已复制，请粘贴到 AI 对话框" : @"已复制 MCP 配置 JSON";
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
        NSRect parent = self.window.frame, frame = self.settings.frame;
        frame.origin = NSMakePoint(round(NSMidX(parent)-NSWidth(frame)/2),
                                   round(NSMidY(parent)-NSHeight(frame)/2));
        [self.settings setFrame:[self.settings constrainFrameRect:frame toScreen:self.window.screen] display:NO];
    }
    [self.settings sync];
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
