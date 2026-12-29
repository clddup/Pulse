// Keep consent and pasteboard operations outside the CPUI presentation layer.
static NSWindow *settingsWindow(void) {
    for (NSWindow *w in NSApp.windows)
        if (w.visible && [w.title isEqual:@"Pulse 设置"]) return w;
    return nil;
}

static void confirmAccess(NSWindow *window, BOOL upgrading) {
    if (!window || window.attachedSheet || controller.mcp) return;
    NSAlert *alert = [NSAlert new];
    alert.messageText = upgrading ? @"继续允许 AI 客户端访问 Pulse？" : @"允许 AI 客户端只读访问 Pulse？";
    NSString *change = upgrading ? @"新版增加了账户名和资源曲线查询。确认前，AI 访问保持关闭。\n\n" : @"";
    alert.informativeText = [change stringByAppendingString:
        @"同一用户下的本机程序可查询当前账户名、资源占用、最近 60 秒汇总曲线、内存分类与堆统计、进程关系、应用签名与脱敏路径、服务和启动项。查询当前用户的连接与端口时，默认返回完整的本地和远程 IP。不读取通信内容或启动参数，不能修改系统。AI 客户端可能将结果发给模型服务。\n\n开启后会在后台采集进程，重启后仍有效。可随时在设置中关闭。"];
    [alert addButtonWithTitle:upgrading ? @"保持关闭" : @"取消"];
    [alert addButtonWithTitle:@"允许访问"];
    [alert beginSheetModalForWindow:window completionHandler:^(NSModalResponse result) {
        if (result == NSAlertSecondButtonReturn && window.visible &&
            window == (upgrading ? controller.window : settingsWindow()))
            controller.send(McpEnable,NULL);
    }];
}

void pulse_mcp_confirm(int upgrading) {
    NSWindow *window = upgrading ? controller.window : settingsWindow();
    dispatch_async(dispatch_get_main_queue(), ^{
        if (window && window == (upgrading ? controller.window : settingsWindow()))
            confirmAccess(window, upgrading);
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

int pulse_copy_setup(int prompt) {
    if (!controller.mcp) return 0;
    NSString *path = [NSBundle.mainBundle.executablePath.stringByDeletingLastPathComponent
        stringByAppendingPathComponent:@"pulse-mcp"];
    if (![NSFileManager.defaultManager isExecutableFileAtPath:path]) return -1;
    return copyMCPSetup(NSPasteboard.generalPasteboard, path, prompt);
}

// Format only on demand. CPUI repaints the settings window on sampler wakes too.
const char *pulse_recent_query(void) {
    if (!controller.mcp || !controller.lastQueryDate) return NULL;
    if (!controller.recentLabel) {
        NSString *time = [NSDateFormatter localizedStringFromDate:controller.lastQueryDate
            dateStyle:NSDateFormatterShortStyle timeStyle:NSDateFormatterMediumStyle];
        controller.recentLabel = [NSString stringWithFormat:@"%@ · %@",controller.lastClient,time];
    }
    return controller.recentLabel.UTF8String;
}

static void settingsError(NSString *title, NSString *message) {
    NSWindow *window = settingsWindow() ?: controller.window;
    if (!window || window.attachedSheet) return;
    NSAlert *alert = [NSAlert new];
    alert.messageText = title;
    alert.informativeText = message;
    [alert beginSheetModalForWindow:window completionHandler:nil];
}

void pulse_settings_save_failed(void) {
    settingsError(@"无法保存设置", @"请检查 Pulse 偏好文件的写入权限。重新启动后可能会恢复之前的设置。");
}
