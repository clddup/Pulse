// clang -fobjc-arc -framework AppKit -framework CoreGraphics -framework UniformTypeIdentifiers pulse-macos/tests/icons.m -o target/check-icons
#import "../src/icon.m"
#include <assert.h>

int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        unsigned char blank[96 * 96 * 4] = {0};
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
            unsigned char expected[96 * 96 * 4] = {0};
            assert(pulse_application_icon(finder.processIdentifier, live, 96));
            assert(renderIcon(finder.icon, expected, 96));
            assert(memcmp(live, expected, sizeof(live)) == 0);
            assert(live[(48 * 96 + 48) * 4 + 3] != 0);
            puts("Finder live icon OK");
        }
        puts("Generic placeholder distinct from installed icons; CLI has no native icon");
    }
}
