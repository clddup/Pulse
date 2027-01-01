#import "marks.h"
#import <ImageIO/ImageIO.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

// Only the pixels leave AppKit; no executable paths are logged or cached.
static int drawIconPixels(CGImageRef image, unsigned char *output, size_t size) {
    if (!image) return 0;
    memset(output, 0, size * size * 4);
    CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef ctx = CGBitmapContextCreate(output, size, size, 8, size * 4, space,
                                          kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big);
    CGColorSpaceRelease(space);
    if (!ctx) return 0;
    CGContextSetInterpolationQuality(ctx, kCGInterpolationHigh);
    CGContextDrawImage(ctx, CGRectMake(0, 0, size, size), image);
    CGContextRelease(ctx);
    for (size_t i = 3; i < size * size * 4; i += 4)
        if (output[i]) return 1;
    return 0;
}

static int renderIcon(NSImage *icon, unsigned char *output, size_t size) {
    if (!icon) return 0;
    NSRect bounds = NSMakeRect(0, 0, size, size);
    return drawIconPixels([icon CGImageForProposedRect:&bounds context:nil hints:nil], output, size);
}

// Only read bounded regular files from the selected bundle. Do not follow
// links, search the filesystem or use NSBundle (which can retain metadata).
static NSData *iconFile(int directory, const char *file, size_t limit) {
    if (!file) return nil;
    int fd = openat(directory, file, O_RDONLY | O_CLOEXEC | O_NOFOLLOW_ANY | O_NONBLOCK);
    if (fd < 0) return nil;
    struct stat st;
    if (fstat(fd, &st) || !S_ISREG(st.st_mode) || st.st_size <= 0 || st.st_size > (off_t)limit) {
        close(fd);
        return nil;
    }
    size_t length = (size_t)st.st_size;
    NSMutableData *bytes = [NSMutableData dataWithLength:length];
    ssize_t n = read(fd, bytes.mutableBytes, length);
    close(fd);
    return n == (ssize_t)length ? bytes : nil;
}

static BOOL iconComponent(id name) {
    return [name isKindOfClass:NSString.class] && [name length] && [name length] <= 255 &&
           ![name containsString:@"/"] && ![name isEqualToString:@"."] &&
           ![name isEqualToString:@".."] &&
           [name rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].location == NSNotFound;
}

static NSData *bundleResource(int directory, NSString *executable) {
    NSData *plist = iconFile(directory, "Contents/Info.plist", 256 * 1024);
    if (!plist) return nil;
    NSDictionary *info = [NSPropertyListSerialization propertyListWithData:plist
                                         options:NSPropertyListImmutable format:NULL error:nil];
    if (![info isKindOfClass:NSDictionary.class]) return nil;
    if (executable && ![executable isEqual:info[@"CFBundleExecutable"]]) return nil;
    NSString *name = info[@"CFBundleIconFile"];
    if (!iconComponent(name)) return nil;
    if (!name.pathExtension.length) name = [name stringByAppendingString:@".icns"];
    if (![name.pathExtension.lowercaseString isEqualToString:@"icns"]) return nil;
    NSString *file = [@"Contents/Resources/" stringByAppendingString:name];
    return iconFile(directory, file.fileSystemRepresentation, 8 * 1024 * 1024);
}

static int decodeIcon(NSData *data, unsigned char *output, size_t size) {
    if (data.length < 8 || memcmp(data.bytes, "icns", 4)) return 0;
    NSDictionary *options = @{(__bridge id)kCGImageSourceTypeIdentifierHint: @"com.apple.icns",
                              (__bridge id)kCGImageSourceShouldCache: @NO};
    CGImageSourceRef src = CGImageSourceCreateWithData((__bridge CFDataRef)data,
                                                        (__bridge CFDictionaryRef)options);
    if (!src) return 0;
    NSDictionary *pick = @{(__bridge id)kCGImageSourceThumbnailMaxPixelSize: @(size),
                           (__bridge id)kCGImageSourceCreateThumbnailFromImageAlways: @YES};
    CGImageRef image = CGImageSourceCreateThumbnailAtIndex(src, 0, (__bridge CFDictionaryRef)pick);
    CFRelease(src);
    if (!image) return 0;
    int drawn = drawIconPixels(image, output, size);
    CGImageRelease(image);
    return drawn;
}

// A process must be the declared main executable of its own registered
// bundle. Only explicit group/preview requests may omit this check.
static int directIcon(NSString *root, NSString *executablePath, unsigned char *output, size_t size) {
    if (![root.pathExtension isEqualToString:@"app"] ||
        !([root hasPrefix:@"/Applications/"] || [root hasPrefix:@"/System/Applications/"] ||
          [root hasPrefix:@"/System/Library/CoreServices/"]) ||
        [root.pathComponents containsObject:@".."]) return 0;
    if (executablePath &&
        ![executablePath.stringByDeletingLastPathComponent
            isEqualToString:[root stringByAppendingPathComponent:@"Contents/MacOS"]]) return 0;
    const char *path = root.fileSystemRepresentation;
    if (!path) return 0;
    int directory = open(path, O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW_ANY);
    if (directory < 0) return 0;
    NSData *data = bundleResource(directory, executablePath.lastPathComponent);
    close(directory);
    return decodeIcon(data, output, size);
}

static BOOL toolbarMark(const char *name, PulseMark *out) {
    static const struct {const char *name; PulseMark mark;} controls[] = {
        {"chevron.down", MarkChevron}, {"magnifyingglass", MarkSearch},
        {"pause.circle", MarkPause}, {"play.circle", MarkPlay},
        {"info.circle", MarkInfo}, {"xmark.octagon", MarkStop},
        {"doc.on.doc", MarkCopy}, {"waveform.path.ecg", MarkWave},
    };
    for (size_t i = 0; i < sizeof(controls)/sizeof(controls[0]); ++i) {
        if (!strcmp(name, controls[i].name)) {
            *out = controls[i].mark;
            return YES;
        }
    }
    return NO;
}

// Rasterize a template once, without creating or retaining a native control.
// Less common symbols such as the listener filter still come from AppKit.
int pulse_symbol_icon(const char *name, unsigned char *output, size_t size) {
    if (!NSThread.isMainThread || !name || !output || !size) return 0;
    @autoreleasepool {
        PulseMark mark;
        if (toolbarMark(name, &mark)) {
            CGColorSpaceRef rgb = CGColorSpaceCreateDeviceRGB();
            CGContextRef context = CGBitmapContextCreate(output, size, size, 8, size * 4, rgb,
                                             kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big);
            CGColorSpaceRelease(rgb);
            if (!context) return 0;
            drawMark(mark, context, CGRectMake(0, 0, size, size));
            CGContextRelease(context);
            return 1;
        }
        NSString *identifier = [NSString stringWithUTF8String:name];
        if (!identifier) return 0;
        NSImage *symbol = [NSImage imageWithSystemSymbolName:identifier accessibilityDescription:nil];
        if (!symbol) return 0;
        // Compact optical size keeps the fine list strokes visible at 1x.
        NSImageSymbolConfiguration *config =
            [NSImageSymbolConfiguration configurationWithPointSize:16 weight:NSFontWeightSemibold];
        config = [config configurationByApplyingConfiguration:
            [NSImageSymbolConfiguration configurationWithScale:NSImageSymbolScaleSmall]];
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
        NSURL *bundle = app.bundleURL;
        if (bundle.isFileURL) {
            NSURL *exe = app.executableURL;
            if (exe.isFileURL && exe.path.length &&
                directIcon(bundle.path, exe.path, output, size)) return 1;
        }
        return renderIcon(app.icon, output, size);
    }
}

// App groups refer to an exact bundle, even if only an independent helper runs.
int pulse_bundle_icon(const char *root, unsigned char *output, size_t size) {
    if (!NSThread.isMainThread || !root) return 0;
    @autoreleasepool {
        NSString *path = [NSString stringWithUTF8String:root];
        if (![path isAbsolutePath] || ![path.pathExtension isEqualToString:@"app"]) return 0;
        if (directIcon(path, nil, output, size)) return 1;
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
        return pulse_bundle_icon(url.path.fileSystemRepresentation, output, size);
    }
}
