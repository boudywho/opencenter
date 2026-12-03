//! Hand-drawn line plot for egui.
//!
//! Written against `egui::Painter` instead of pulling in a plotting crate: the widget
//! is ~100 lines, it keeps the dependency tree at "egui and nothing else", and a
//! telemetry view does not need axes machinery.

use eframe::egui::{self, Color32, Pos2, Rect, Stroke};

use crate::plotgeom::project;

/// One drawn series.
pub struct Series<'a> {
    pub label: &'a str,
    pub colour: Color32,
    pub points: Vec<(f32, f32)>,
}

/// Draw a multi-series line plot into `rect`.
///
/// `y_min`/`y_max` are the value range; `t_min`/`t_max` the time range (seconds).
pub fn plot(
    ui: &mut egui::Ui,
    height: f32,
    series: &[Series<'_>],
    y_min: f32,
    y_max: f32,
    t_min: f32,
    t_max: f32,
    y_suffix: &str,
) {
    // Reserve the space and paint after, so text does not fight the drawing.
    let (resp, painter) = ui.allocate_painter(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let rect = resp.rect;
    let visuals = ui.visuals().clone();

    painter.rect_filled(rect, 4.0, visuals.extreme_bg_color);

    let pad_l = 46.0;
    let pad_b = 16.0;
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + pad_l, rect.top() + 6.0),
        Pos2::new(rect.right() - 6.0, rect.bottom() - pad_b),
    );

    let span_y = (y_max - y_min).max(1.0);
    let span_t = (t_max - t_min).max(1.0);

    let to_px = |t: f32, v: f32| -> Pos2 {
        let (x, y) = project(
            t,
            v.clamp(y_min, y_max),
            t_min,
            t_max,
            y_min,
            y_max,
            plot.left(),
            plot.top(),
            plot.width(),
            plot.height(),
        );
        Pos2::new(x, y)
    };

    // Horizontal grid + y labels (4 steps).
    for i in 0..=4 {
        let v = y_min + span_y * (i as f32 / 4.0);
        let y = plot.bottom() - (plot.height() * (i as f32 / 4.0));
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, visuals.weak_text_color().linear_multiply(0.25_f32)),
        );
        painter.text(
            Pos2::new(rect.left() + 2.0, y - 6.0),
            egui::Align2::LEFT_TOP,
            format!("{}{}", v.round() as i64, y_suffix),
            egui::FontId::proportional(10.0),
            visuals.weak_text_color(),
        );
    }

    // Vertical grid (time), 4 steps.
    for i in 0..=4 {
        let t = t_min + span_t * (i as f32 / 4.0);
        let x = plot.left() + plot.width() * (i as f32 / 4.0);
        painter.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1.0_f32, visuals.weak_text_color().linear_multiply(0.18_f32)),
        );
        if i == 4 {
            painter.text(
                Pos2::new(x, plot.bottom() + 2.0),
                egui::Align2::RIGHT_TOP,
                format!("{}s", t.round() as i64),
                egui::FontId::proportional(10.0),
                visuals.weak_text_color(),
            );
        }
    }

    // Series.
    for s in series {
        if s.points.len() < 2 {
            continue;
        }
        let pts: Vec<Pos2> = s
            .points
            .iter()
            .map(|(t, v)| to_px(*t, v.clamp(y_min, y_max)))
            .collect();
        painter.add(egui::Shape::line(pts.clone(), Stroke::new(1.8_f32, s.colour)));
        if let Some(last) = pts.last() {
            painter.circle_filled(*last, 2.5, s.colour);
        }
    }

    // Legend.
    let mut x = plot.left() + 4.0;
    for s in series {
        let value = s.points.last().map(|(_, v)| format!(" {v:.0}{y_suffix}"));
        painter.rect_filled(
            Rect::from_min_size(Pos2::new(x, plot.top() + 3.0), egui::vec2(8.0, 3.0)),
            1.0,
            s.colour,
        );
        let text = format!("{}{}", s.label, value.unwrap_or_default());
        let galley = painter.layout_no_wrap(
            text,
            egui::FontId::proportional(11.0),
            visuals.text_color(),
        );
        painter.galley(Pos2::new(x + 12.0, plot.top()), galley.clone(), visuals.text_color());
        x += galley.size().x + 22.0;
    }
}

/// Colour a temperature by how close it is to the vendor's default thermal target.
pub fn temp_colour(c: Option<u8>) -> Color32 {
    match c {
        None => Color32::GRAY,
        Some(v) if v < 60 => Color32::from_rgb(90, 200, 120),
        Some(v) if v < 80 => Color32::from_rgb(220, 200, 80),
        Some(v) if v < 90 => Color32::from_rgb(230, 150, 60),
        Some(_) => Color32::from_rgb(230, 90, 80),
    }
}

