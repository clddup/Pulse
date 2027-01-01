// Pulse macOS presenter. One immutable bitmap per retained patch. Core
// Animation may read it after the producer has reused its scratch buffer.
#import <QuartzCore/QuartzCore.h>
#import <CoreGraphics/CoreGraphics.h>

@interface PulsePatch : CALayer
@property(nonatomic, strong) NSData *pixels;
@property(nonatomic) size_t columns;
@end
@implementation PulsePatch
@end

// The parent is private to this presenter. The caller disables implicit
// animation and calls these methods synchronously on the AppKit thread.
int pulse_patch(void *raw, size_t slot, size_t x, size_t y, size_t width,
                size_t height, const uint32_t *src, size_t stride, size_t columns) {
    @autoreleasepool {
        CALayer *root = (__bridge CALayer *)raw;
        PulsePatch *piece;
        if (slot == root.sublayers.count) {
            piece = [PulsePatch layer];
            piece.opaque = YES;
            piece.magnificationFilter = kCAFilterNearest;
            piece.minificationFilter = kCAFilterNearest;
            [root addSublayer:piece];
        } else {
            piece = (PulsePatch *)root.sublayers[slot];
        }
        CGFloat s = root.contentsScale;
        CGRect frame = CGRectMake(x/s, y/s, width/s, height/s);
        if (piece.contentsScale != s) piece.contentsScale = s;
        if (!CGRectEqualToRect(piece.frame,frame)) piece.frame = frame;

        size_t bytes = columns * sizeof(uint32_t);
        NSData *old = piece.pixels;
        if (piece.columns == columns && old.length == bytes * height) {
            const uint32_t *p = old.bytes;
            size_t row = 0;
            while (row < height && !memcmp(p+row*columns, src+row*stride, bytes)) ++row;
            if (row == height) return 1;
        }
        NSMutableData *data = [[NSMutableData alloc] initWithLength:bytes*height];
        if (!data) return 0;
        uint32_t *out = data.mutableBytes;
        for (size_t row=0; row<height; ++row)
            memcpy(out+row*columns, src+row*stride, bytes);

        CGDataProviderRef provider = CGDataProviderCreateWithCFData((__bridge CFDataRef)data);
        if (!provider) return 0;
        CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        if (!space) { CGDataProviderRelease(provider); return 0; }
        CGImageRef image = CGImageCreate(columns, height, 8, 32, bytes, space,
            (CGBitmapInfo)kCGBitmapByteOrder32Little | (CGBitmapInfo)kCGImageAlphaNoneSkipFirst,
            provider, NULL, false, kCGRenderingIntentDefault);
        CGColorSpaceRelease(space);
        CGDataProviderRelease(provider);
        if (!image) return 0;
        piece.pixels = data;
        piece.columns = columns;
        piece.contents = (__bridge id)image;
        CGImageRelease(image);
        return 1;
    }
}
void pulse_trim(void *raw, size_t count) {
    CALayer *root = (__bridge CALayer *)raw;
    while (root.sublayers.count > count)
        [root.sublayers.lastObject removeFromSuperlayer];
}

#ifdef PULSE_VERIFY_LAYERS
#import <AppKit/AppKit.h>
// Test-only: composite the actual retained layers, including untouched bands.
size_t pulse_verify(void *raw, const uint32_t *ref, size_t w, size_t h) {
    @autoreleasepool {
        CALayer *root = (__bridge CALayer *)raw;
        CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        CGContextRef ctx = CGBitmapContextCreate(NULL, w, h, 8, w*4, cs,
            (CGBitmapInfo)kCGBitmapByteOrder32Little | (CGBitmapInfo)kCGImageAlphaNoneSkipFirst);
        CGColorSpaceRelease(cs);
        if (!ctx) return SIZE_MAX;
        CGFloat scale = root.contentsScale;
        CGContextTranslateCTM(ctx,0,h);
        CGContextScaleCTM(ctx,scale,-scale);
        [root renderInContext:ctx];
        uint32_t *data = CGBitmapContextGetData(ctx);
        size_t differences = 0;
        for (size_t i=0; i<w*h; ++i)
            differences += ((data[i]^ref[i])&0xFFFFFF) != 0;
        CGContextRelease(ctx);
        return differences;
    }
}
#endif
