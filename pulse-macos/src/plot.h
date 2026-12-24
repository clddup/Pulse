// Transparent, non-interactive view over one CPUI chart. Only the series
// and its cursor move; AppKit never needs to invalidate the table or grid.
typedef struct { float x, y; int join; } PulsePlotPoint;
typedef struct {
    uint64_t generation;
    int series;
    float bounds[4], rgb[3], peak, elapsed, horizon, speed;
    int cursor;
} PulsePlotData;

@interface PulsePlotView : NSView
@property(nonatomic,strong) CALayer *strip;
@property(nonatomic,strong) CAShapeLayer *stroke, *area, *marker;
@property(nonatomic,strong) CAGradientLayer *gradient;
@property(nonatomic) PulsePlotData previous;
@end

@implementation PulsePlotView
- (NSView *)hitTest:(NSPoint)point { return nil; }
- (BOOL)isFlipped { return YES; }
- (instancetype)initWithFrame:(NSRect)frame {
    if (!(self = [super initWithFrame:frame])) return nil;
    self.wantsLayer = YES;
    self.layer.masksToBounds = YES;
    self.accessibilityElement = NO;
    _strip = [CALayer layer];
    _gradient = [CAGradientLayer layer];
    _area = [CAShapeLayer layer];
    _gradient.mask = _area;
    _stroke = [CAShapeLayer layer];
    _stroke.fillColor = nil;
    _stroke.lineWidth = 1.4;
    _stroke.lineJoin = kCALineJoinRound;
    _stroke.lineCap = kCALineCapRound;
    _marker = [CAShapeLayer layer];
    [_strip addSublayer:_gradient];
    [_strip addSublayer:_stroke];
    [_strip addSublayer:_marker];
    [self.layer addSublayer:_strip];
    return self;
}

// Build both paths with identical topology across the short transition.
// A missing value or interrupted sample always starts a separate subpath.
- (void)paths:(const PulsePlotPoint *)points count:(size_t)n data:(const PulsePlotData *)d
    initial:(BOOL)initial {
    CGFloat h = NSHeight(self.bounds), w = NSWidth(self.bounds);
    CGMutablePathRef line = CGPathCreateMutable(), fill = CGPathCreateMutable();
    for (size_t i = 0; i < n; ++i) {
        PulsePlotPoint pt = points[i];
        BOOL latest = i+1 == n && fabs(pt.x - (w-1)) < 0.1;
        // Between measurements keep the right edge level. Morph only this
        // final segment when its sample arrives, not the historical peaks.
        CGFloat value = initial && latest && i && pt.join ? points[i-1].y : pt.y;
        CGFloat scale = initial ? d->peak / _previous.peak : 1;
        CGFloat y = h-1 - (h-1-value) * scale;
        if (!i || !pt.join) {
            CGPathMoveToPoint(line, NULL, pt.x, y);
            CGPathMoveToPoint(fill, NULL, pt.x, h);
        }
        CGPathAddLineToPoint(line, NULL, pt.x, y);
        CGPathAddLineToPoint(fill, NULL, pt.x, y);
        if (i+1 == n || !points[i+1].join) {
            CGFloat end = latest ? w + d->speed * MAX(d->elapsed, d->horizon) : pt.x;
            CGPathAddLineToPoint(line, NULL, end, y);
            CGPathAddLineToPoint(fill, NULL, end, y);
            CGPathAddLineToPoint(fill, NULL, end, h);
            CGPathCloseSubpath(fill);
        }
    }
    CAShapeLayer *layers[] = {_stroke, _area};
    CGPathRef paths[] = {line, fill};
    for (int i = 0; i < 2; ++i) {
        if (initial) {
            CABasicAnimation *a = [CABasicAnimation animationWithKeyPath:@"path"];
            a.fromValue = (__bridge id)paths[i];
            a.toValue = (__bridge id)layers[i].path;
            a.duration = 0.16;
            a.timingFunction = [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionEaseOut];
            [layers[i] addAnimation:a forKey:@"sample"];
        } else {
            [layers[i] removeAnimationForKey:@"sample"];
            layers[i].path = paths[i];
        }
        CGPathRelease(paths[i]);
    }
}

- (BOOL)sameSeries:(const PulsePlotData *)d {
    return _previous.peak > 0 && _previous.series == d->series &&
        !memcmp(_previous.rgb, d->rgb, sizeof(d->rgb)) && _previous.speed == d->speed;
}

// Core Animation advances elapsed time itself. Table-only repaints should
// neither commit a transaction nor restart the running animation.
- (BOOL)matchesData:(const PulsePlotData *)d {
    return [self sameSeries:d] && _previous.generation == d->generation &&
        _previous.horizon == d->horizon && _previous.cursor == d->cursor &&
        _stroke.contentsScale == self.window.backingScaleFactor;
}

- (void)update:(const PulsePlotData *)d points:(const PulsePlotPoint *)points count:(size_t)n {
    BOOL same = [self sameSeries:d];
    BOOL changed = !same || _previous.generation != d->generation || _previous.horizon != d->horizon;
    CGFloat resolution = self.window.backingScaleFactor;
    if (_stroke.contentsScale != resolution)
        _stroke.contentsScale = _area.contentsScale = _marker.contentsScale = resolution;
    if (!changed && _previous.cursor == d->cursor) return;

    NSColor *color = [NSColor colorWithSRGBRed:d->rgb[0] green:d->rgb[1] blue:d->rgb[2] alpha:1];
    CGFloat h = NSHeight(self.bounds);
    if (changed) {
        CGFloat span = MAX(d->elapsed, d->horizon);
        _strip.frame = CGRectMake(0, 0, NSWidth(self.bounds) + span * d->speed, h);
        _gradient.frame = _stroke.frame = _marker.frame = _area.frame = _strip.bounds;
        _gradient.colors = @[(id)[color colorWithAlphaComponent:0.33].CGColor,
                             (id)[color colorWithAlphaComponent:0.14].CGColor];
        _stroke.strokeColor = _marker.fillColor = color.CGColor;
        [self paths:points count:n data:d initial:NO];
        if (same && _previous.generation && _previous.generation+1 == d->generation && n)
            [self paths:points count:n data:d initial:YES];

        // The model ends at the stale-data deadline. Presentation starts at
        // the actual sample age, even after a menu delayed delivery.
        [_strip removeAnimationForKey:@"scroll"];
        CGFloat origin = _strip.position.x;
        _strip.position = CGPointMake(origin - span * d->speed, _strip.position.y);
        if (span > d->elapsed && n) {
            CABasicAnimation *a = [CABasicAnimation animationWithKeyPath:@"position.x"];
            a.fromValue = @(origin - d->elapsed * d->speed);
            a.toValue = @(_strip.position.x);
            a.duration = span - d->elapsed;
            a.timingFunction = [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionLinear];
            [_strip addAnimation:a forKey:@"scroll"];
        }
    }
    _marker.path = nil;
    if (d->cursor >= 0 && (size_t)d->cursor < n) {
        PulsePlotPoint p = points[d->cursor];
        CGMutablePathRef path = CGPathCreateMutable();
        CGPathAddRect(path, NULL, CGRectMake(p.x-0.4, 0, 0.8, h));
        CGPathAddEllipseInRect(path, NULL, CGRectMake(p.x-2.5, p.y-2.5, 5, 5));
        _marker.path = path;
        CGPathRelease(path);
    }
    _previous = *d;
}
@end
