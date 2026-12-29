#import <AppKit/AppKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>

// Only the pixels leave AppKit; no executable paths are logged or cached.
static int renderIcon(NSImage *icon, unsigned char *output, size_t size) {
    if (!icon) return 0;
    NSRect bounds = NSMakeRect(0, 0, size, size);
    CGImageRef image = [icon CGImageForProposedRect:&bounds context:nil hints:nil];
    if (!image) return 0;
    CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef ctx = CGBitmapContextCreate(output, size, size, 8, size * 4, space,
                                          kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big);
    CGColorSpaceRelease(space);
    if (!ctx) return 0;
    CGContextSetInterpolationQuality(ctx, kCGInterpolationHigh);
    CGContextDrawImage(ctx, CGRectMake(0, 0, size, size), image);
    CGContextRelease(ctx);
    return 1;
}

// Rasterize a template once, without creating or retaining a native control.
// System symbols aren't square (in particular pause and the list variants).
int pulse_symbol_icon(const char *name, unsigned char *output, size_t size) {
    if (!NSThread.isMainThread) return 0;
    @autoreleasepool {
        NSString *identifier = [NSString stringWithUTF8String:name];
        if (!identifier) return 0;
        NSImage *symbol = [NSImage imageWithSystemSymbolName:identifier accessibilityDescription:nil];
        if (!symbol) return 0;
        NSImageSymbolConfiguration *config =
            [NSImageSymbolConfiguration configurationWithPointSize:16 weight:NSFontWeightMedium];
        symbol = [symbol imageWithSymbolConfiguration:config];
        NSSize s = symbol.size;
        if (s.width <= 0 || s.height <= 0) return 0;
        CGFloat scale = size / MAX(s.width, s.height);
        NSRect rect = NSMakeRect((size - s.width * scale) / 2, (size - s.height * scale) / 2,
                                 s.width * scale, s.height * scale);
        NSImage *square = [NSImage imageWithSize:NSMakeSize(size, size) flipped:NO
                                 drawingHandler:^BOOL(__unused NSRect bounds) {
            [symbol drawInRect:rect];
            return YES;
        }];
        return renderIcon(square, output, size);
    }
}

// Keep the placeholder separate from the per-process cache: an unregistered
// process can acquire a real application icon on a subsequent sample.
int pulse_placeholder_icon(unsigned char *output, size_t size) {
    if (!NSThread.isMainThread) return 0;
    @autoreleasepool {
        NSImage *generic = [NSWorkspace.sharedWorkspace iconForContentType:UTTypeApplicationBundle];
        return renderIcon(generic, output, size);
    }
}

// A helper or command line tool can have its own Launch Services registration,
// regardless of its activation policy. Never substitute the enclosing app.
int pulse_application_icon(pid_t pid, unsigned char *output, size_t size) {
    if (!NSThread.isMainThread || pid <= 0) return 0;
    @autoreleasepool {
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        if (!app || app.terminated || app.processIdentifier != pid) return 0;
        return renderIcon(app.icon, output, size);
    }
}

// App groups refer to an exact bundle, even if only an independent helper runs.
int pulse_bundle_icon(const char *root, unsigned char *output, size_t size) {
    if (!NSThread.isMainThread || !root) return 0;
    @autoreleasepool {
        NSString *path = [NSString stringWithUTF8String:root];
        if (![path isAbsolutePath] || ![path.pathExtension isEqualToString:@"app"]) return 0;
        return renderIcon([NSWorkspace.sharedWorkspace iconForFile:path], output, size);
    }
}

// Synthetic previews supply explicit bundle identifiers, never a fabricated PID.
int pulse_installed_icon(const char *identifier, unsigned char *output, size_t size) {
    if (!NSThread.isMainThread) return 0;
    @autoreleasepool {
        NSWorkspace *workspace = NSWorkspace.sharedWorkspace;
        NSString *name = [NSString stringWithUTF8String:identifier];
        NSURL *url = [workspace URLForApplicationWithBundleIdentifier:name];
        if (!url.isFileURL) return 0;
        return renderIcon([workspace iconForFile:url.path], output, size);
    }
}
