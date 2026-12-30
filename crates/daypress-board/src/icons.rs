//! Vector botanical category silhouettes drawn directly with Cairo, all
//! in one quiet color: the shape tells the categories apart, and the signal
//! colors stay free to mean something.

use daypress_core::almanac::Category;
use gtk::prelude::*;

/// Draw a clean miniature botanical silhouette on a `DrawingArea` at `size` px square.
pub fn category_icon(cat: Category, size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(size);
    area.set_content_height(size);
    area.set_tooltip_text(Some(cat.label()));
    area.add_css_class("cat-icon");
    area.set_draw_func(move |area, cr, w, h| {
        let side = (w.min(h) as f64).max(1.0);
        let dx = (w as f64 - side) * 0.5;
        let dy = (h as f64 - side) * 0.5;
        cr.save().ok();
        cr.translate(dx, dy);
        cr.scale(side / 16.0, side / 16.0);

        let c = area.color();
        let (r, g, b) = (c.red() as f64, c.green() as f64, c.blue() as f64);
        cr.set_source_rgb(r, g, b);
        cr.set_line_width(1.3);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);

        match cat {
            Category::Conifer => {
                // Upper spire
                cr.move_to(8.0, 1.5);
                cr.line_to(11.6, 6.2);
                cr.line_to(9.6, 6.2);
                cr.line_to(13.2, 11.4);
                cr.line_to(2.8, 11.4);
                cr.line_to(6.4, 6.2);
                cr.line_to(4.4, 6.2);
                cr.close_path();
                cr.fill().ok();
                // Trunk
                cr.rectangle(7.1, 11.3, 1.8, 3.3);
                cr.fill().ok();
            }
            Category::Fern => {
                // Arched rachis
                cr.move_to(4.2, 14.2);
                cr.curve_to(4.6, 9.2, 7.6, 4.4, 12.2, 2.0);
                cr.stroke().ok();
                // Alternating pinnae
                for (px, py, dx1, dy1, dx2, dy2) in [
                    (5.0, 11.6, -2.5, -1.0, 2.8, -0.4),
                    (6.0, 9.0, -2.8, -1.2, 3.0, -0.5),
                    (7.4, 6.5, -2.6, -1.2, 2.8, -0.5),
                    (9.2, 4.3, -2.0, -1.0, 2.1, -0.4),
                ] {
                    cr.move_to(px, py);
                    cr.line_to(px + dx1, py + dy1);
                    cr.stroke().ok();
                    cr.move_to(px, py);
                    cr.line_to(px + dx2, py + dy2);
                    cr.stroke().ok();
                }
            }
            Category::Fungi => {
                // Pileus dome
                cr.move_to(2.2, 8.2);
                cr.curve_to(2.2, 3.2, 13.8, 3.2, 13.8, 8.2);
                cr.close_path();
                cr.fill().ok();
                // Stipe
                cr.set_source_rgba(r, g, b, 0.85);
                cr.move_to(6.6, 8.4);
                cr.line_to(9.4, 8.4);
                cr.line_to(9.8, 14.3);
                cr.curve_to(8.0, 14.8, 8.0, 14.8, 6.2, 14.3);
                cr.close_path();
                cr.fill().ok();
            }
            Category::Cactus => {
                cr.set_line_width(2.2);
                // Central stem
                cr.move_to(8.0, 14.2);
                cr.line_to(8.0, 2.6);
                cr.stroke().ok();
                // Left arm
                cr.set_line_width(1.7);
                cr.move_to(8.0, 9.5);
                cr.line_to(4.2, 9.5);
                cr.line_to(4.2, 5.4);
                cr.stroke().ok();
                // Right arm
                cr.move_to(8.0, 7.2);
                cr.line_to(11.8, 7.2);
                cr.line_to(11.8, 3.9);
                cr.stroke().ok();
            }
            Category::Berry => {
                // Sprig stem
                cr.set_line_width(1.3);
                cr.move_to(3.0, 13.0);
                cr.curve_to(6.0, 10.5, 9.5, 6.5, 12.8, 2.8);
                cr.stroke().ok();
                // Leaf blade
                cr.set_source_rgba(r, g, b, 0.72);
                cr.move_to(6.0, 10.3);
                cr.curve_to(4.0, 7.5, 5.8, 4.8, 8.6, 6.8);
                cr.close_path();
                cr.fill().ok();
                // Three berries
                cr.set_source_rgb(r, g, b);
                for (bx, by, rad) in [(11.8, 5.0, 1.7), (9.6, 9.8, 1.75), (6.5, 12.8, 1.5)] {
                    cr.arc(bx, by, rad, 0.0, std::f64::consts::TAU);
                    cr.fill().ok();
                }
            }
            Category::Leaf => {
                // Blade
                cr.move_to(3.4, 12.6);
                cr.curve_to(2.8, 6.4, 7.4, 2.4, 13.4, 2.4);
                cr.curve_to(13.4, 8.6, 9.4, 13.0, 3.4, 12.6);
                cr.close_path();
                cr.fill().ok();
                // Petiole
                cr.set_line_width(1.4);
                cr.move_to(2.0, 14.0);
                cr.line_to(4.5, 11.5);
                cr.stroke().ok();
            }
        }

        cr.restore().ok();
    });
    area
}
