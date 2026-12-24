//! Render the toolbar mark at each native icon scale.
use cpui::{
    App, Color, ColorStop, Context, GradientShape, LineCap, LineJoin, Offscreen, Path, Rect,
    Sizing, StrokeStyle, Theme, Ui,
};
struct Mark;
impl App for Mark {
    fn ui(&mut self, ui: &mut Ui) {
        ui.canvas(Sizing::FILL, Sizing::FILL).paint(|p| {
            let s = p.size().0 / 32.;
            p.fill_gradient(
                Rect::new(3. * s, 3. * s, 26. * s, 26. * s),
                6. * s,
                GradientShape::Linear(155.),
                &[
                    ColorStop::new(Color::hex(0x64d8ff), 0.),
                    ColorStop::new(Color::hex(0x147eff), 0.48),
                    ColorStop::new(Color::hex(0x5931df), 1.),
                ],
            );
            let mut wave = Path::new();
            wave.move_to(6. * s, 17. * s)
                .line_to(10. * s, 17. * s)
                .line_to(13. * s, 9. * s)
                .line_to(18. * s, 23. * s)
                .line_to(21. * s, 14. * s)
                .line_to(26. * s, 14. * s);
            for (width, opacity) in [(4.0, 0.10), (2.2, 1.)] {
                p.stroke_path(
                    &wave,
                    StrokeStyle::new(width * s)
                        .join(LineJoin::Round)
                        .cap(LineCap::Round),
                    Color::hex(0xffffff).alpha(opacity),
                );
            }
        });
    }
}
fn main() {
    let dir = std::env::args().nth(1).unwrap();
    for n in [16, 32, 128, 256, 512] {
        for scale in [1, 2] {
            let w = (n * scale) as f32;
            let mut frame = Offscreen::new_transparent(w, w, 1.).unwrap();
            Context::new(Theme::light()).frame(&mut frame, &mut Mark);
            let image = frame.snapshot();
            let pixels: Vec<_> = image
                .pixels
                .iter()
                .flat_map(|v| {
                    let a = v >> 24;
                    let channel = |x: u32| (((x & 255) * 255) / a.max(1)).min(255) as u8;
                    [channel(v >> 16), channel(v >> 8), channel(*v), a as u8]
                })
                .collect();
            let png = cpui_render::png::encode(image.width, image.height, &pixels);
            let suffix = if scale == 1 { "" } else { "@2x" };
            std::fs::write(format!("{dir}/icon_{n}x{n}{suffix}.png"), png).unwrap();
        }
    }
}
