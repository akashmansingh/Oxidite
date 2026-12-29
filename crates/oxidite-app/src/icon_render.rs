//! Keeps icons sharp at any display scale: bitmap icons are resampled to the exact number of
//! device pixels they cover, and icon rectangles are aligned to the pixel grid.

use eframe::egui::{
    self, Color32, ColorImage, Context, Id, Painter, Pos2, Rect, TextureHandle, TextureId,
    TextureOptions, Vec2,
};
use std::sync::Arc;

/// Loads a square RGBA bitmap and keeps its pixels so smaller sizes can be made from them.
pub fn load(ctx: &Context, name: &str, size: usize, rgba: &[u8]) -> TextureHandle {
    let image = Arc::new(ColorImage::from_rgba_unmultiplied([size, size], rgba));
    let texture = ctx.load_texture(name, image.clone(), TextureOptions::LINEAR);
    let id = texture.id();
    ctx.data_mut(|d| d.insert_temp(Id::new(("icon-source", id)), image));
    texture
}

/// Area-averages a square image down to `size` pixels. Colors are premultiplied, so
/// transparent neighbors do not darken edges.
#[must_use]
pub fn downsample(source: &ColorImage, size: usize) -> ColorImage {
    let [width, height] = source.size;
    let (step_x, step_y) = (width as f32 / size as f32, height as f32 / size as f32);
    let mut pixels = Vec::with_capacity(size * size);
    for y in 0..size {
        let (top, bottom) = (y as f32 * step_y, (y + 1) as f32 * step_y);
        for x in 0..size {
            let (left, right) = (x as f32 * step_x, (x + 1) as f32 * step_x);
            let mut sum = [0.0_f32; 4];
            let mut area = 0.0_f32;
            for sy in top as usize..(bottom.ceil() as usize).min(height) {
                let cover_y = bottom.min(sy as f32 + 1.0) - top.max(sy as f32);
                for sx in left as usize..(right.ceil() as usize).min(width) {
                    let cover = cover_y * (right.min(sx as f32 + 1.0) - left.max(sx as f32));
                    let pixel = source.pixels[sy * width + sx].to_array();
                    for (total, channel) in sum.iter_mut().zip(pixel) {
                        *total += f32::from(channel) * cover;
                    }
                    area += cover;
                }
            }
            let [r, g, b, a] = sum.map(|v| (v / area.max(f32::EPSILON)).round() as u8);
            pixels.push(Color32::from_rgba_premultiplied(r, g, b, a));
        }
    }
    ColorImage {
        size: [size, size],
        pixels,
    }
}

/// Moves a rectangle onto the device pixel grid, with a whole number of pixels per side.
#[must_use]
pub fn snap(rect: Rect, pixels_per_point: f32) -> Rect {
    let size = (rect.size() * pixels_per_point).round() / pixels_per_point;
    let min = ((rect.min.to_vec2()) * pixels_per_point).round() / pixels_per_point;
    Rect::from_min_size(min.to_pos2(), size)
}

/// The texture to draw when `texture` covers `pixels` device pixels per side.
fn sized(ctx: &Context, texture: TextureId, pixels: usize) -> TextureId {
    let source = ctx.data(|d| d.get_temp::<Arc<ColorImage>>(Id::new(("icon-source", texture))));
    let Some(source) = source.filter(|s| pixels > 0 && pixels < s.size[0]) else {
        return texture;
    };
    let key = Id::new(("icon-sized", texture, pixels));
    if let Some(cached) = ctx.data(|d| d.get_temp::<TextureHandle>(key)) {
        return cached.id();
    }
    // Loaded outside `data_mut`: both take the context lock.
    let resized = ctx.load_texture(
        format!("icon-{texture:?}-{pixels}"),
        downsample(&source, pixels),
        TextureOptions::LINEAR,
    );
    let id = resized.id();
    ctx.data_mut(|d| d.insert_temp(key, resized));
    id
}

/// Paints a square icon texture sharply inside `rect`.
pub fn paint(painter: &Painter, rect: Rect, texture: TextureId, tint: Color32) {
    let ctx = painter.ctx();
    let ppp = ctx.pixels_per_point();
    let rect = snap(rect, ppp);
    painter.image(
        sized(ctx, texture, (rect.width() * ppp).round() as usize),
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        tint,
    );
}

/// Allocates a `side` point square and paints the icon in it.
pub fn show(ui: &mut egui::Ui, texture: TextureId, side: f32, tint: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), egui::Sense::click());
    paint(ui.painter(), rect, texture, tint);
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;

    #[test]
    fn downsampling_averages_coverage_without_darkening_edges() {
        let white = Color32::WHITE;
        let clear = Color32::TRANSPARENT;
        let source = ColorImage {
            size: [2, 2],
            pixels: vec![white, clear, white, clear],
        };
        let out = downsample(&source, 1);
        assert_eq!(out.pixels[0].to_array(), [128, 128, 128, 128]);
        let solid = ColorImage {
            size: [3, 3],
            pixels: vec![white; 9],
        };
        assert_eq!(downsample(&solid, 2).pixels, vec![white; 4]);
    }

    #[test]
    fn snapping_lands_on_device_pixels_at_fractional_scales() {
        for ppp in [1.0, 1.25, 1.5, 1.75, 2.0, 0.7] {
            let r = snap(Rect::from_min_size(pos2(10.3, 7.9), Vec2::splat(15.0)), ppp);
            for v in [r.min.x, r.min.y, r.width(), r.height()] {
                assert!(((v * ppp) - (v * ppp).round()).abs() < 1e-3, "{ppp}: {v}");
            }
        }
    }
}
