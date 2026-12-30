// Small monochrome controls shared by AppKit and the CPUI bitmap masks.
// Draw at the final backing scale. Loading the system symbol catalogue for
// these always-visible marks keeps parsed vector renditions after close.
#import <AppKit/AppKit.h>

typedef enum {
    MarkWave, MarkWindow, MarkSettings, MarkPower, MarkCPU, MarkMemory,
    MarkChevron, MarkSearch, MarkPlay, MarkPause, MarkStop, MarkInfo, MarkCopy
} PulseMark;

static inline void markLine(CGContextRef c, CGFloat x, CGFloat y, CGFloat u, CGFloat v) {
    CGContextMoveToPoint(c, x, y);
    CGContextAddLineToPoint(c, u, v);
}

static inline void markBox(CGContextRef c, CGRect rect, CGFloat radius) {
    CGPathRef path = CGPathCreateWithRoundedRect(rect, radius, radius, NULL);
    CGContextAddPath(c, path);
    CGPathRelease(path);
}

// 20-unit square, origin at the lower left. Ink is tinted by the caller.
static inline void drawTintedMark(PulseMark mark, CGContextRef c, CGRect rect, NSColor *color) {
    CGContextSaveGState(c);
    CGContextTranslateCTM(c, rect.origin.x, rect.origin.y);
    CGContextScaleCTM(c, rect.size.width / 20., rect.size.height / 20.);
    CGContextSetLineWidth(c, 1.65);
    CGContextSetLineCap(c, kCGLineCapRound);
    CGContextSetLineJoin(c, kCGLineJoinRound);
    if (color) {
        CGContextSetStrokeColorWithColor(c, color.CGColor);
        CGContextSetFillColorWithColor(c, color.CGColor);
    } else {
        CGContextSetGrayStrokeColor(c, 0, 1);
        CGContextSetGrayFillColor(c, 0, 1);
    }
    CGContextBeginPath(c);
    switch (mark) {
        case MarkWave:
            CGContextSetLineWidth(c, 1.95);
            CGContextAddLines(c, (CGPoint[]){{1,10},{5.5,10},{8,17.5},{12.2,2.5},{15,10},{19,10}}, 6);
            break;
        case MarkWindow:
            markBox(c, CGRectMake(1.5,3,17,14), 2.5);
            markLine(c, 2,12,18,12);
            CGContextStrokePath(c);
            for (int x=5; x<=11; x+=3) CGContextFillEllipseInRect(c, CGRectMake(x-.8,13.7,1.6,1.6));
            break;
        case MarkSettings:
            CGContextStrokeEllipseInRect(c, CGRectMake(3.6,3.6,12.8,12.8));
            CGContextStrokeEllipseInRect(c, CGRectMake(7.3,7.3,5.4,5.4));
            CGContextTranslateCTM(c, 10, 10);
            CGContextSetLineWidth(c, 2.6);
            for (int i=0; i<8; ++i) {
                markLine(c, 0,6.5,0,7.9);
                CGContextRotateCTM(c, M_PI_4);
            }
            break;
        case MarkPower:
            CGContextSetLineWidth(c, 2);
            CGContextAddArc(c,10,9.2,7.3,2.15,2*M_PI+.99,0);
            markLine(c, 10,18,10,10);
            break;
        case MarkCPU:
            markBox(c, CGRectMake(4,4,12,12), 2);
            markBox(c, CGRectMake(7,7,6,6), 1);
            for (int i=7; i<=13; i+=3) {
                markLine(c,i,1.5,i,4); markLine(c,i,16,i,18.5);
                markLine(c,1.5,i,4,i); markLine(c,16,i,18.5,i);
            }
            break;
        case MarkMemory:
            for (int i=4; i<=14; i+=5) CGContextFillRect(c, CGRectMake(i,9,2.5,3.5));
            markBox(c, CGRectMake(1,5,18,10), 1.4);
            for (int i=4; i<=16; i+=3) markLine(c,i,5,i,6.6);
            break;
        case MarkChevron:
            CGContextSetLineWidth(c, 2.4);
            CGContextAddLines(c, (CGPoint[]){{2.8,13.5},{10,6.5},{17.2,13.5}}, 3);
            break;
        case MarkSearch:
            CGContextSetLineWidth(c, 2.2);
            CGContextStrokeEllipseInRect(c, CGRectMake(2.1,6.1,11.8,11.8));
            markLine(c, 12.5,7.5,18,2);
            break;
        case MarkStop:
            CGContextAddLines(c, (CGPoint[]){{6.5,2},{13.5,2},{18,6.5},{18,13.5},
                                              {13.5,18},{6.5,18},{2,13.5},{2,6.5}}, 8);
            CGContextClosePath(c);
            markLine(c, 7.2,7.2,12.8,12.8); markLine(c, 7.2,12.8,12.8,7.2);
            break;
        case MarkCopy:
            markBox(c, CGRectMake(6,1.6,11,12.5), 2);
            CGContextMoveToPoint(c, 3,6);
            CGContextAddArcToPoint(c, 2.5,6,2.5,8, .5);
            CGContextAddArcToPoint(c, 2.5,18,5,18, 2);
            CGContextAddArcToPoint(c, 13,18,13,16, 2);
            break;
        case MarkInfo:
        case MarkPause:
        case MarkPlay:
            CGContextStrokeEllipseInRect(c, CGRectMake(1.6,1.6,16.8,16.8));
            if (mark == MarkInfo) {
                CGContextFillEllipseInRect(c, CGRectMake(8.6,12.5,2.4,2.4));
                CGContextAddLines(c, (CGPoint[]){{8.6,10.6},{10,10.6},{10,5.9}}, 3);
                markLine(c, 8.5,5.9,11.5,5.9);
            } else if (mark == MarkPause) {
                markBox(c, CGRectMake(6.6,6,2.4,8), .7);
                markBox(c, CGRectMake(11,6,2.4,8), .7);
                CGContextFillPath(c);
            } else {
                CGContextAddLines(c, (CGPoint[]){{7.8,5.7},{14.5,10},{7.8,14.3}}, 3);
                CGContextFillPath(c);
            }
            break;
    }
    CGContextStrokePath(c);
    CGContextRestoreGState(c);
}

static inline void drawMark(PulseMark mark, CGContextRef c, CGRect rect) {
    drawTintedMark(mark, c, rect, nil);
}

static inline NSImage *markImage(PulseMark mark, CGFloat side) {
    NSImage *image = [NSImage imageWithSize:NSMakeSize(side,side) flipped:NO drawingHandler:^BOOL(NSRect bounds) {
        drawMark(mark, NSGraphicsContext.currentContext.CGContext, bounds);
        return YES;
    }];
    image.template = YES;
    return image;
}
