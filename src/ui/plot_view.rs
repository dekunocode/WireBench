use gpui::{
    App, Bounds, ContentMask, Hsla, PathBuilder, Pixels, SharedString, TextAlign, TextRun, Window,
    canvas, fill, point, prelude::*, px, size,
};

use crate::plot::{PlotStore, compute_nice_y_axis, format_axis_value};
use crate::ui::theme::Theme;

struct TraceSnapshot {
    color: Hsla,
    points: Vec<(f64, f64)>,
}

pub struct PlotCanvasData {
    traces: Vec<TraceSnapshot>,
    bounds: Option<(f64, f64, f64, f64)>,
    theme: Theme,
}

impl PlotCanvasData {
    pub fn from_store(store: &PlotStore, theme: Theme) -> Self {
        let traces = store
            .channels()
            .iter()
            .filter(|ch| ch.visible && !ch.samples.is_empty())
            .map(|ch| TraceSnapshot {
                color: theme.plot_palette[ch.color_idx % theme.plot_palette.len()],
                points: ch.samples.iter().copied().collect(),
            })
            .collect();

        Self {
            traces,
            bounds: store.visible_bounds(),
            theme,
        }
    }
}

pub fn render_plot_canvas(data: PlotCanvasData) -> impl IntoElement {
    canvas(
        |_bounds, _window, _cx| {},
        move |bounds, _, window, cx| {
            paint_waveform_chart(bounds, &data, window, cx);
        },
    )
    .size_full()
}

fn paint_waveform_chart(
    bounds: Bounds<Pixels>,
    data: &PlotCanvasData,
    window: &mut Window,
    cx: &mut App,
) {
    let t = data.theme;
    let total_w = f32::from(bounds.size.width);
    let total_h = f32::from(bounds.size.height);
    if total_w < 80.0 || total_h < 50.0 {
        return;
    }

    let left_margin = 62.0_f32;
    let right_margin = 14.0_f32;
    let top_margin = 10.0_f32;
    let bottom_margin = 20.0_f32;

    let plot_x = f32::from(bounds.origin.x) + left_margin;
    let plot_y = f32::from(bounds.origin.y) + top_margin;
    let plot_w = (total_w - left_margin - right_margin).max(10.0);
    let plot_h = (total_h - top_margin - bottom_margin).max(10.0);

    let plot_bounds = Bounds::new(point(px(plot_x), px(plot_y)), size(px(plot_w), px(plot_h)));

    // Plot area background
    window.paint_quad(fill(plot_bounds, t.log_bg));

    let Some((x_min_raw, x_max_raw, y_min_raw, y_max_raw)) = data.bounds else {
        paint_plot_frame(plot_bounds, t.border, window);
        return;
    };

    let y_scale = compute_nice_y_axis(y_min_raw, y_max_raw, 5);

    let x_span_raw = x_max_raw - x_min_raw;
    let is_single_x = x_span_raw <= 1e-9;
    let (x_min, x_max) = if is_single_x {
        (x_min_raw, x_min_raw + 1.0)
    } else {
        (x_min_raw, x_max_raw)
    };
    let x_span = x_max - x_min;

    let mut mono_font = window.text_style().font();
    mono_font.family = "Consolas".into();
    let label_size = px(10.5);
    let label_line_h = px(13.0);

    // Horizontal grid lines + Y-axis labels
    let inner_pad_y = 4.0_f32;
    let usable_h = (plot_h - inner_pad_y * 2.0).max(2.0);
    for &tick in &y_scale.ticks {
        let norm = normalize_axis(tick, y_scale.min, y_scale.max);
        let py = (plot_y + inner_pad_y + usable_h * (1.0 - norm)).round();

        window.paint_quad(fill(
            Bounds::new(point(px(plot_x), px(py)), size(px(plot_w), px(1.0))),
            t.plot_grid,
        ));

        let label = format_axis_value(tick);
        let run = TextRun {
            len: label.len(),
            font: mono_font.clone(),
            color: t.text_muted,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window
            .text_system()
            .shape_line(SharedString::from(label), label_size, &[run], None);
        let lx = (plot_x - 7.0 - f32::from(shaped.width)).max(f32::from(bounds.origin.x) + 2.0);
        let ly = (py - 6.5).clamp(f32::from(bounds.origin.y), plot_y + plot_h - 10.0);
        let _ = shaped.paint(
            point(px(lx), px(ly)),
            label_line_h,
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }

    // Vertical grid lines + X-axis time labels
    let x_divisions = 4_usize;
    for i in 0..=x_divisions {
        let frac = i as f32 / x_divisions as f32;
        let vx = (plot_x + plot_w * frac).round();
        if i > 0 && i < x_divisions {
            window.paint_quad(fill(
                Bounds::new(point(px(vx), px(plot_y)), size(px(1.0), px(plot_h))),
                t.plot_grid,
            ));
        }

        let t_val = if x_span.is_finite() {
            x_min + x_span * frac as f64
        } else {
            x_min * (1.0 - frac as f64) + x_max * frac as f64
        };
        let label = format!("{t_val:.1}s");
        let run = TextRun {
            len: label.len(),
            font: mono_font.clone(),
            color: t.text_muted,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window
            .text_system()
            .shape_line(SharedString::from(label), label_size, &[run], None);
        let w = f32::from(shaped.width);
        let lx = if i == 0 {
            plot_x
        } else if i == x_divisions {
            (plot_x + plot_w - w).max(plot_x)
        } else {
            (vx - w * 0.5).clamp(plot_x, (plot_x + plot_w - w).max(plot_x))
        };
        let _ = shaped.paint(
            point(px(lx), px(plot_y + plot_h + 4.0)),
            label_line_h,
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }

    // Plot border frame
    paint_plot_frame(plot_bounds, t.border, window);

    // Clip and paint each visible waveform trace
    let max_buckets = (plot_w.ceil() as usize).max(64);
    window.with_content_mask(Some(ContentMask { bounds: plot_bounds }), |window| {
        for trace in &data.traces {
            if trace.points.is_empty() {
                continue;
            }
            let to_screen = |x: f64, y: f64| -> (f32, f32) {
                let nx = if is_single_x {
                    0.5
                } else {
                    normalize_axis(x, x_min, x_max)
                };
                let ny = normalize_axis(y, y_scale.min, y_scale.max);
                let sx = plot_x + 2.0 + (plot_w - 4.0).max(1.0) * nx;
                let sy = plot_y + inner_pad_y + usable_h * (1.0 - ny);
                (sx, sy)
            };

            if trace.points.len() == 1 {
                let (sx, sy) = to_screen(trace.points[0].0, trace.points[0].1);
                paint_marker_dot(sx, sy, trace.color, window);
                continue;
            }

            let sampled = decimate_min_max(&trace.points, max_buckets);
            let mut builder = PathBuilder::stroke(px(1.8));
            let mut last_screen = None;
            for (idx, &(x, y)) in sampled.iter().enumerate() {
                let (sx, sy) = to_screen(x, y);
                let pt = point(px(sx), px(sy));
                if idx == 0 {
                    builder.move_to(pt);
                } else {
                    builder.line_to(pt);
                }
                last_screen = Some((sx, sy));
            }
            if let Ok(path) = builder.build() {
                window.paint_path(path, trace.color);
            }
            if let Some((lx, ly)) = last_screen {
                paint_marker_dot(lx, ly, trace.color, window);
            }
        }
    });
}

fn paint_plot_frame(bounds: Bounds<Pixels>, color: Hsla, window: &mut Window) {
    let x = bounds.origin.x;
    let y = bounds.origin.y;
    let w = bounds.size.width;
    let h = bounds.size.height;
    let one = px(1.0);
    window.paint_quad(fill(Bounds::new(point(x, y), size(w, one)), color));
    window.paint_quad(fill(
        Bounds::new(point(x, y + h - one), size(w, one)),
        color,
    ));
    window.paint_quad(fill(Bounds::new(point(x, y), size(one, h)), color));
    window.paint_quad(fill(
        Bounds::new(point(x + w - one, y), size(one, h)),
        color,
    ));
}

fn paint_marker_dot(cx_px: f32, cy_px: f32, color: Hsla, window: &mut Window) {
    window.paint_quad(fill(
        Bounds::new(point(px(cx_px - 2.5), px(cy_px - 2.5)), size(px(5.0), px(5.0))),
        color,
    ));
}

fn normalize_axis(value: f64, min: f64, max: f64) -> f32 {
    if !value.is_finite() || !min.is_finite() || !max.is_finite() || max <= min {
        return 0.5;
    }
    let span = max - min;
    let ratio = if span.is_finite() && span > 0.0 {
        let delta = value - min;
        if delta.is_finite() {
            delta / span
        } else {
            (value * 0.5 - min * 0.5) / (max * 0.5 - min * 0.5)
        }
    } else {
        let half_span = max * 0.5 - min * 0.5;
        if !half_span.is_finite() || half_span <= 0.0 {
            return 0.5;
        }
        (value * 0.5 - min * 0.5) / half_span
    };
    if ratio.is_finite() {
        ratio.clamp(0.0, 1.0) as f32
    } else {
        0.5
    }
}

/// Preserves waveform peaks while capping rendered polyline vertices to ~2 per horizontal pixel.
fn decimate_min_max(points: &[(f64, f64)], max_buckets: usize) -> Vec<(f64, f64)> {
    if points.len() <= max_buckets.saturating_mul(2) {
        return points.to_vec();
    }
    let bucket_count = max_buckets.max(2);
    let mut out = Vec::with_capacity(bucket_count * 2 + 2);
    let len = points.len();
    for b in 0..bucket_count {
        let start = b * len / bucket_count;
        let end = ((b + 1) * len / bucket_count).max(start + 1).min(len);
        let slice = &points[start..end];
        let mut min_idx = 0;
        let mut max_idx = 0;
        for (i, &(_, y)) in slice.iter().enumerate() {
            if y < slice[min_idx].1 {
                min_idx = i;
            }
            if y > slice[max_idx].1 {
                max_idx = i;
            }
        }
        if min_idx == max_idx {
            out.push(slice[min_idx]);
        } else if min_idx < max_idx {
            out.push(slice[min_idx]);
            out.push(slice[max_idx]);
        } else {
            out.push(slice[max_idx]);
            out.push(slice[min_idx]);
        }
    }
    if let Some(&last) = points.last()
        && out.last() != Some(&last)
    {
        out.push(last);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimate_min_max_preserves_peaks_and_order() {
        let mut pts: Vec<(f64, f64)> = (0..1000).map(|i| (i as f64 * 0.01, 0.0)).collect();
        pts[250].1 = 99.5;
        pts[750].1 = -42.0;

        let dec = decimate_min_max(&pts, 50);
        assert!(dec.len() <= 102);
        assert!(dec.iter().any(|&(_, y)| (y - 99.5).abs() < 1e-9));
        assert!(dec.iter().any(|&(_, y)| (y + 42.0).abs() < 1e-9));
        for w in dec.windows(2) {
            assert!(w[0].0 <= w[1].0, "decimated X order must remain monotonic");
        }
        assert_eq!(dec.last(), pts.last());
    }

    #[test]
    fn normalize_axis_is_always_finite_for_extremes_and_subnormals() {
        assert_eq!(normalize_axis(0.0, -1e308, 1e308), 0.5);
        assert_eq!(normalize_axis(-1e308, -1e308, 1e308), 0.0);
        assert_eq!(normalize_axis(1e308, -1e308, 1e308), 1.0);
        assert!((normalize_axis(1.5e-15, 1e-15, 2e-15) - 0.5).abs() < 1e-6);
        assert!((normalize_axis(5e-324, 0.0, 1e-323) - 0.5).abs() < 0.1);
        assert_eq!(normalize_axis(f64::NAN, 0.0, 1.0), 0.5);
        assert_eq!(normalize_axis(1.0, 1.0, 1.0), 0.5);
    }
}
