// clang -fobjc-arc -framework AppKit -framework ImageIO -framework CoreGraphics -framework UniformTypeIdentifiers pulse-macos/tests/icons.m -o target/check-icons
#import "../src/icon.m"
#include <assert.h>

// Compare premultiplied RGBA against AppKit, not just the existence of pixels.
// Independent rasterizations can round a few channels differently.
static void checkNative(const unsigned char *pixels, NSImage *native, size_t side) {
    unsigned char expected[96 * 96 * 4] = {0};
    assert(side == 32 || side == 96);
    assert(renderIcon(native, expected, side));
    size_t bytes = side * side * 4;
    size_t difference = 0;
    for (size_t i = 0; i < bytes; ++i)
        difference += abs(pixels[i] - expected[i]);
    assert(pixels[(side / 2 * side + side / 2) * 4 + 3] != 0);
    assert(difference < bytes);
}

static void testBundleIcons(void) {
    unsigned char blank[32 * 32 * 4] = {0};
    assert(!pulse_bundle_icon("/bin/cat", blank, 32));
    assert(!pulse_bundle_icon("relative.app", blank, 32));
    assert(!iconComponent(@"../Other.icns"));
    assert(!iconComponent(@123));
    assert(!decodeIcon([@"not icns" dataUsingEncoding:NSUTF8StringEncoding], blank, 32));
    NSString *root = @"/System/Library/CoreServices/Finder.app";
    assert(!directIcon(root, [root stringByAppendingString:@"/Contents/MacOS/Other"], blank, 32));
    assert(!directIcon(root, [root stringByAppendingString:@"/Contents/Helpers/Finder"], blank, 32));
    for (NSString *identifier in @[@"com.apple.finder", @"com.apple.Safari", @"com.apple.Photos", @"com.apple.MobileSMS", @"com.apple.iBooksX"]) {
        NSURL *url = [NSWorkspace.sharedWorkspace URLForApplicationWithBundleIdentifier:identifier];
        if (!url && [identifier isEqualToString:@"com.apple.iBooksX"]) continue;
        for (size_t side = 32; side <= 96; side += 64) {
            unsigned char group[96 * 96 * 4] = {0}, direct[sizeof(group)] = {0};
            assert(pulse_bundle_icon(url.path.UTF8String, group, side));
            if (directIcon(url.path, nil, direct, side)) {
                assert(!memcmp(direct, group, side * side * 4));
            } else {
                checkNative(group, [NSWorkspace.sharedWorkspace iconForFile:url.path], side);
            }
        }
    }
    puts("Bundle thumbnails OK");
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        NSAppearance *previous = NSApp.appearance;
        for (NSAppearanceName name in @[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]) {
            NSApp.appearance = [NSAppearance appearanceNamed:name];
            [NSApp.appearance performAsCurrentDrawingAppearance:^{
                testBundleIcons();
                NSRunningApplication *finder =
                    [NSRunningApplication runningApplicationsWithBundleIdentifier:@"com.apple.finder"].firstObject;
                if (!finder) return;
                for (size_t side = 32; side <= 96; side += 64) {
                    unsigned char live[96 * 96 * 4] = {0};
                    assert(pulse_application_icon(finder.processIdentifier, live, side));
                    unsigned char group[sizeof(live)] = {0};
                    assert(pulse_bundle_icon(finder.bundleURL.path.UTF8String, group, side));
                    assert(!memcmp(live, group, side * side * 4));
                }
            }];
        }
        NSApp.appearance = previous;
        if (argc == 2 && !strcmp(argv[1], "--bundle-icons")) return 0;
        unsigned char blank[96 * 96 * 4] = {0};
        const char *symbols[] = {"list.bullet", "list.bullet.indent",
            "doc.on.doc", "pin.fill", "play.circle", "pause.circle",
            "line.3.horizontal.decrease.circle", "line.3.horizontal.decrease.circle.fill",
            "info.circle", "xmark.octagon", "chevron.down", "magnifyingglass",
            "slider.horizontal.3", "waveform.path.ecg", "sparkles"};
        // Control and badge sizes at both 1x and 2x, not just 32 px thumbnails.
        const size_t sizes[] = {13, 15, 16, 20, 26, 30, 32, 40};
        for (size_t j = 0; j < sizeof(sizes) / sizeof(*sizes); ++j) {
            size_t side = sizes[j], count = side * side;
            for (size_t i = 0; i < sizeof(symbols) / sizeof(*symbols); ++i) {
                unsigned char mask[40 * 40 * 4] = {0};
                assert(pulse_symbol_icon(symbols[i], mask, side));
                size_t ink = 0, edges = 0;
                for (size_t p = 3; p < count * 4; p += 4) {
                    ink += mask[p] > 127;
                    edges += mask[p] > 0 && mask[p] < 255;
                }
                assert(ink > count / 35 && ink < count * 9 / 10 && edges > 0);
            }
        }
        assert(!pulse_symbol_icon("pulse.invalid.symbol", blank, 32));
        assert(!pulse_application_icon(0, blank, 96));
        unsigned char generic[sizeof(blank)] = {0};
        assert(pulse_placeholder_icon(generic, 96));
        assert(memcmp(blank, generic, sizeof(blank)) != 0);
        NSTask *tool = [NSTask new];
        tool.executableURL = [NSURL fileURLWithPath:@"/bin/cat"];
        NSPipe *pipe = [NSPipe pipe];
        tool.standardInput = pipe;
        assert([tool launchAndReturnError:NULL]);
        assert(!pulse_application_icon(tool.processIdentifier, blank, 96));
        [pipe.fileHandleForWriting closeFile];
        [tool waitUntilExit];
        assert(tool.terminationStatus == 0);

        unsigned char pixels[4][96 * 96 * 4] = {0};
        const char *ids[] = {"com.apple.finder", "com.apple.Safari", "com.apple.Photos", "com.apple.MobileSMS"};
        for (int i = 0; i < 4; ++i) {
            assert(pulse_installed_icon(ids[i], pixels[i], 96));
            assert(memcmp(generic, pixels[i], sizeof(generic)) != 0);
            assert(pixels[i][(48 * 96 + 48) * 4 + 3] != 0);
            for (int j = 0; j < i; ++j)
                assert(memcmp(pixels[i], pixels[j], sizeof(pixels[i])) != 0);
        }
        NSRunningApplication *finder =
            [NSRunningApplication runningApplicationsWithBundleIdentifier:@"com.apple.finder"].firstObject;
        if (finder) {
            unsigned char thumbnail[32 * 32 * 4] = {0};
            assert(pulse_application_icon(finder.processIdentifier, thumbnail, 32));
            assert(thumbnail[(16 * 32 + 16) * 4 + 3] != 0);
            unsigned char live[96 * 96 * 4] = {0};
            assert(pulse_application_icon(finder.processIdentifier, live, 96));
            assert(live[(48 * 96 + 48) * 4 + 3] != 0);
            puts("Finder live icon OK");
        }
        puts("Generic placeholder distinct from installed icons; CLI has no native icon");
    }
}
