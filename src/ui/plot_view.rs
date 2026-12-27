use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, Bounds, ContentMask, Hsla, PathBuilder, Pixels, SharedString, TextAlign, TextRun, Window,
    canvas, fill, point, prelude::*, px, size,
};

use crate::plot::{
    PlotScaleMode, PlotStore, PlotTimeWindow, compute_nice_y_axis, format_axis_value,
};
use crate::ui::theme::Theme;

struct TraceSnapshot {
    name: String,
    color: Hsla,
    points: Vec<(f64, f64)>,
    y_min: f64,
    y_max: f64,
}

pub struct PlotCanvasData {
    traces: Vec<TraceSnapshot>,
    bounds: Option<(f64, f64, f64, f64)>,
    scale_mode: PlotScaleMode,
    hover_t: Option<f64>,
    cursor_a_t: Option<f64>,
    cursor_b_t: Option<f64>,
    trigger_marker: Option<(f64, String)>,
    theme: Theme,
    bounds_out: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl PlotCanvasData {
    #[allow(clippy::too_many_arguments)]
    pub fn from_store(
        store: &PlotStore,
        scale_mode: PlotScaleMode,
        time_window: PlotTimeWindow,
        hover_t: Option<f64>,
        cursor_a_t: Option<f64>,
        cursor_b_t: Option<f64>,
        trigger_marker: Option<(f64, String)>,
        theme: Theme,
        bounds_out: Rc<Cell<Option<Bounds<Pixels>>>>,
    ) -> Self {
        let win_sec = time_window.seconds();
        let bounds = store.visible_bounds_in_window(win_sec);
        let eff_x_min = bounds.map(|(xmin, _, _, _)| xmin);

        let traces = store
            .channels()
            .iter()
            .filter(|ch| ch.visible && !ch.samples.is_empty())
            .filter_map(|ch| {
                let points: Vec<(f64, f64)> = match eff_x_min {
                    Some(xmin) if win_sec.is_some() => ch
                        .samples
                        .iter()
                        .copied()
                        .filter(|&(t, _)| t >= xmin)
                        .collect(),
                    _ => ch.samples.iter().copied().collect(),
                };
                if points.is_empty() {
                    return None;
                }
                let (mut y_min, mut y_max) = (f64::INFINITY, f64::NEG_INFINITY);
                for &(_, y) in &points {
                    if y < y_min {
                        y_min = y;
                    }
                    if y > y_max {
                        y_max = y;
                    }
                }
                Some(TraceSnapshot {
                    name: ch.name.clone(),
                    color: theme.plot_palette[ch.color_idx % theme.plot_palette.len()],
                    points,
                    y_min,
                    y_max,
                })
            })
            .collect();

        Self {
            traces,
            bounds,
            scale_mode,
            hover_t,
            cursor_a_t,
            cursor_b_t,
            trigger_marker,
            theme,
            bounds_out,
        }
    }
}

pub fn screen_x_to_time(
    mouse_x: f32,
    plot_bounds: Bounds<Pixels>,
    x_min: f64,
    x_max: f64,
) -> Option<f64> {
    let px_origin = f32::from(plot_bounds.origin.x);
    let px_w = f32::from(plot_bounds.size.width);
    if px_w <= 4.0 || !x_min.is_finite() || !x_max.is_finite() {
        return None;
    }
    let inner_x = px_origin + 2.0;
    let inner_w = (px_w - 4.0).max(1.0);
    if mouse_x < px_origin || mouse_x > px_origin + px_w {
        return None;
    }
    let frac = ((mouse_x - inner_x) / inner_w).clamp(0.0, 1.0) as f64;
    let span = if (x_max - x_min).abs() <= 1e-9 {
        1.0
    } else {
        x_max - x_min
    };
    Some(x_min + span * frac)
}

pub fn nearest_sample(points: &[(f64, f64)], target_t: f64) -> Option<(f64, f64)> {
    if points.is_empty() || !target_t.is_finite() {
        return None;
    }
    let idx = points.partition_point(|&(t, _)| t < target_t);
    if idx == 0 {
        return Some(points[0]);
    }
    if idx >= points.len() {
        return Some(points[points.len() - 1]);
    }
    let prev = points[idx - 1];
    let next = points[idx];
    if (target_t - prev.0).abs() <= (next.0 - target_t).abs() {
        Some(prev)
    } else {
        Some(next)
    }
}

pub fn format_delta_cursor_summary(
    t_a: f64,
    t_b: f64,
    primary_dy: Option<(&str, f64)>,
) -> String {
    let dt = (t_b - t_a).abs();
    let dt_str = if dt < 1.0 {
        format!("{:.1}ms", dt * 1000.0)
    } else {
        format!("{dt:.3}s")
    };
    let freq_str = if dt > 1e-6 {
        let hz = 1.0 / dt;
        if hz >= 1000.0 {
            format!(" ({:.2}kHz)", hz / 1000.0)
        } else {
            format!(" ({hz:.2}Hz)")
        }
    } else {
        String::new()
    };
    if let Some((name, dy)) = primary_dy {
        format!("Δt={dt_str}{freq_str}  Δ{name}={:+.4}", dy)
    } else {
        format!("Δt={dt_str}{freq_str}")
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
        data.bounds_out.set(None);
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
    data.bounds_out.set(Some(plot_bounds));

    // Plot area background
    window.paint_quad(fill(plot_bounds, t.log_bg));

    let Some((x_min_raw, x_max_raw, y_min_raw, y_max_raw)) = data.bounds else {
        paint_plot_frame(plot_bounds, t.border, window);
        return;
    };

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

    let inner_pad_y = 4.0_f32;
    let usable_h = (plot_h - inner_pad_y * 2.0).max(2.0);
    let y_scale = compute_nice_y_axis(y_min_raw, y_max_raw, 5);

    // Horizontal grid lines + Y-axis labels (depends on scale_mode)
    match data.scale_mode {
        PlotScaleMode::Shared => {
            for &tick in &y_scale.ticks {
                let norm = normalize_axis(tick, y_scale.min, y_scale.max);
                let py = (plot_y + inner_pad_y + usable_h * (1.0 - norm)).round();

                window.paint_quad(fill(
                    Bounds::new(point(px(plot_x), px(py)), size(px(plot_w), px(1.0))),
                    t.plot_grid,
                ));

                paint_y_label(
                    format_axis_value(tick),
                    f32::from(bounds.origin.x),
                    f32::from(bounds.origin.y),
                    plot_x,
                    plot_y,
                    plot_h,
                    py,
                    &mono_font,
                    label_size,
                    label_line_h,
                    t.text_muted,
                    window,
                    cx,
                );
            }
        }
        PlotScaleMode::Normalized => {
            for pct in [0, 25, 50, 75, 100] {
                let norm = pct as f32 / 100.0;
                let py = (plot_y + inner_pad_y + usable_h * (1.0 - norm)).round();

                window.paint_quad(fill(
                    Bounds::new(point(px(plot_x), px(py)), size(px(plot_w), px(1.0))),
                    t.plot_grid,
                ));

                paint_y_label(
                    format!("{pct}%"),
                    f32::from(bounds.origin.x),
                    f32::from(bounds.origin.y),
                    plot_x,
                    plot_y,
                    plot_h,
                    py,
                    &mono_font,
                    label_size,
                    label_line_h,
                    t.text_muted,
                    window,
                    cx,
                );
            }
        }
        PlotScaleMode::Stacked => {
            let n = data.traces.len().max(1);
            let lane_h = plot_h / n as f32;
            for (idx, trace) in data.traces.iter().enumerate() {
                let lane_top = plot_y + lane_h * idx as f32;
                if idx > 0 {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(plot_x), px(lane_top.round())),
                            size(px(plot_w), px(1.0)),
                        ),
                        t.border,
                    ));
                }
                let mid_y = lane_top + lane_h * 0.5;
                paint_y_label(
                    truncate_plot_label(&trace.name, 8),
                    f32::from(bounds.origin.x),
                    f32::from(bounds.origin.y),
                    plot_x,
                    plot_y,
                    plot_h,
                    mid_y,
                    &mono_font,
                    label_size,
                    label_line_h,
                    trace.color,
                    window,
                    cx,
                );
            }
        }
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

    let time_to_screen_x = |x: f64| -> f32 {
        let nx = if is_single_x {
            0.5
        } else {
            normalize_axis(x, x_min, x_max)
        };
        plot_x + 2.0 + (plot_w - 4.0).max(1.0) * nx
    };

    let trace_count = data.traces.len().max(1);
    let lane_h = plot_h / trace_count as f32;

    let value_to_screen_y = |trace_idx: usize, trace: &TraceSnapshot, y: f64| -> f32 {
        match data.scale_mode {
            PlotScaleMode::Shared => {
                let ny = normalize_axis(y, y_scale.min, y_scale.max);
                plot_y + inner_pad_y + usable_h * (1.0 - ny)
            }
            PlotScaleMode::Normalized => {
                let ny = normalize_axis(y, trace.y_min, trace.y_max);
                plot_y + inner_pad_y + usable_h * (1.0 - ny)
            }
            PlotScaleMode::Stacked => {
                let pad = 4.0_f32.min(lane_h * 0.15);
                let inner_lane_h = (lane_h - pad * 2.0).max(2.0);
                let lane_top = plot_y + lane_h * trace_idx as f32;
                let ny = normalize_axis(y, trace.y_min, trace.y_max);
                lane_top + pad + inner_lane_h * (1.0 - ny)
            }
        }
    };

    // Clip and paint each visible waveform trace + cursors + HUD
    let max_buckets = (plot_w.ceil() as usize).max(64);
    window.with_content_mask(Some(ContentMask { bounds: plot_bounds }), |window| {
        for (trace_idx, trace) in data.traces.iter().enumerate() {
            if trace.points.is_empty() {
                continue;
            }
            if trace.points.len() == 1 {
                let sx = time_to_screen_x(trace.points[0].0);
                let sy = value_to_screen_y(trace_idx, trace, trace.points[0].1);
                paint_marker_dot(sx, sy, trace.color, window);
                continue;
            }

            let sampled = decimate_min_max(&trace.points, max_buckets);
            let mut builder = PathBuilder::stroke(px(1.8));
            let mut last_screen = None;
            for (idx, &(x, y)) in sampled.iter().enumerate() {
                let sx = time_to_screen_x(x);
                let sy = value_to_screen_y(trace_idx, trace, y);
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

        // Paint Trigger fired vertical marker & badge
        if let Some((trig_t, ref trig_label)) = data.trigger_marker
            && trig_t >= x_min
            && trig_t <= x_max
        {
            let sx = time_to_screen_x(trig_t).round();
            window.paint_quad(fill(
                Bounds::new(point(px(sx), px(plot_y)), size(px(2.0), px(plot_h))),
                t.danger,
            ));
            let badge_text = format!("TRIG: {}", truncate_plot_label(trig_label, 24));
            let run = TextRun {
                len: badge_text.len(),
                font: mono_font.clone(),
                color: t.accent_text,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = window.text_system().shape_line(
                SharedString::from(badge_text),
                px(10.0),
                &[run],
                None,
            );
            let bw = f32::from(shaped.width) + 10.0;
            let bx = if sx + 4.0 + bw <= plot_x + plot_w {
                sx + 4.0
            } else {
                (sx - 4.0 - bw).max(plot_x + 2.0)
            };
            let by = plot_y + 4.0;
            window.paint_quad(fill(
                Bounds::new(point(px(bx), px(by)), size(px(bw), px(16.0))),
                t.danger,
            ));
            let _ = shaped.paint(
                point(px(bx + 5.0), px(by + 2.0)),
                px(12.0),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }

        // Paint Cursor A & Cursor B lines (move tags to bottom when delta badge occupies top-left)
        let has_delta_badge = data.cursor_a_t.is_some() && data.cursor_b_t.is_some();
        let cursor_tag_y = if has_delta_badge {
            (plot_y + plot_h - 17.0).max(plot_y + 3.0)
        } else {
            plot_y + 3.0
        };
        if let Some(ta) = data.cursor_a_t
            && ta >= x_min
            && ta <= x_max
        {
            let sx = time_to_screen_x(ta).round();
            window.paint_quad(fill(
                Bounds::new(point(px(sx), px(plot_y)), size(px(1.5), px(plot_h))),
                t.accent,
            ));
            let tag_x = if sx + 17.0 <= plot_x + plot_w {
                sx + 3.0
            } else {
                (sx - 17.0).max(plot_x + 2.0)
            };
            paint_cursor_tag("A", tag_x, cursor_tag_y, t.accent, t.accent_text, &mono_font, window, cx);
        }
        if let Some(tb) = data.cursor_b_t
            && tb >= x_min
            && tb <= x_max
        {
            let sx = time_to_screen_x(tb).round();
            window.paint_quad(fill(
                Bounds::new(point(px(sx), px(plot_y)), size(px(1.5), px(plot_h))),
                t.warning,
            ));
            let tag_x = if sx + 17.0 <= plot_x + plot_w {
                sx + 3.0
            } else {
                (sx - 17.0).max(plot_x + 2.0)
            };
            paint_cursor_tag("B", tag_x, cursor_tag_y, t.warning, t.accent_text, &mono_font, window, cx);
        }

        // Paint interactive hover crosshair & sample highlight dots + floating readout HUD
        if let Some(ht) = data.hover_t
            && ht >= x_min
            && ht <= x_max
        {
            let hx = time_to_screen_x(ht).round();
            window.paint_quad(fill(
                Bounds::new(point(px(hx), px(plot_y)), size(px(1.0), px(plot_h))),
                t.text_muted,
            ));

            let mut hud_lines: Vec<(String, Hsla)> = Vec::with_capacity(data.traces.len() + 1);
            hud_lines.push((format!("t = {ht:.2}s"), t.text_primary));
            for (trace_idx, trace) in data.traces.iter().enumerate() {
                if let Some((sx_t, sy_v)) = nearest_sample(&trace.points, ht) {
                    let sx = time_to_screen_x(sx_t);
                    let sy = value_to_screen_y(trace_idx, trace, sy_v);
                    paint_highlight_dot(sx, sy, trace.color, t.log_bg, window);
                    hud_lines.push((
                        format!("{}: {}", trace.name, format_axis_value(sy_v)),
                        trace.color,
                    ));
                }
            }
            paint_hud_box(
                &hud_lines,
                hx,
                plot_x,
                plot_y,
                plot_w,
                plot_h,
                has_delta_badge,
                &mono_font,
                t,
                window,
                cx,
            );
        }

        // Paint 2-point delta badge when both cursors A and B are active
        if let (Some(ta), Some(tb)) = (data.cursor_a_t, data.cursor_b_t) {
            let primary_dy = data.traces.first().and_then(|tr| {
                let (_, ya) = nearest_sample(&tr.points, ta)?;
                let (_, yb) = nearest_sample(&tr.points, tb)?;
                Some((tr.name.as_str(), yb - ya))
            });
            let summary = format_delta_cursor_summary(ta, tb, primary_dy);
            paint_delta_badge(&summary, plot_x + 6.0, plot_y + 6.0, &mono_font, t, window, cx);
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_y_label(
    label: String,
    bounds_x: f32,
    bounds_y: f32,
    plot_x: f32,
    plot_y: f32,
    plot_h: f32,
    py: f32,
    font: &gpui::Font,
    label_size: Pixels,
    label_line_h: Pixels,
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    let run = TextRun {
        len: label.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window
        .text_system()
        .shape_line(SharedString::from(label), label_size, &[run], None);
    let lx = (plot_x - 7.0 - f32::from(shaped.width)).max(bounds_x + 2.0);
    let ly = (py - 6.5).clamp(bounds_y, plot_y + plot_h - 10.0);
    let _ = shaped.paint(
        point(px(lx), px(ly)),
        label_line_h,
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_cursor_tag(
    tag: &str,
    x: f32,
    y: f32,
    bg: Hsla,
    fg: Hsla,
    font: &gpui::Font,
    window: &mut Window,
    cx: &mut App,
) {
    let box_bounds = Bounds::new(point(px(x), px(y)), size(px(14.0), px(14.0)));
    window.paint_quad(fill(box_bounds, bg));
    let run = TextRun {
        len: tag.len(),
        font: font.clone(),
        color: fg,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window
        .text_system()
        .shape_line(SharedString::from(tag.to_string()), px(10.0), &[run], None);
    let _ = shaped.paint(
        point(px(x + 3.5), px(y + 1.0)),
        px(12.0),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

fn truncate_plot_label(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() && max_chars > 1 {
        let mut out: String = taken.chars().take(max_chars - 1).collect();
        out.push('~');
        out
    } else {
        taken
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_hud_box(
    lines: &[(String, Hsla)],
    anchor_x: f32,
    plot_x: f32,
    plot_y: f32,
    plot_w: f32,
    plot_h: f32,
    below_delta_badge: bool,
    font: &gpui::Font,
    t: Theme,
    window: &mut Window,
    cx: &mut App,
) {
    if lines.is_empty() {
        return;
    }
    let font_size = px(10.5);
    let line_h = 14.0_f32;
    let pad = 6.0_f32;

    let mut shaped_lines = Vec::with_capacity(lines.len().min(9));
    let mut max_w = 0.0_f32;
    for (text, color) in lines.iter().take(9) {
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color: *color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window
            .text_system()
            .shape_line(SharedString::from(text.clone()), font_size, &[run], None);
        max_w = max_w.max(f32::from(shaped.width));
        shaped_lines.push(shaped);
    }

    let box_w = max_w + pad * 2.0;
    let box_h = shaped_lines.len() as f32 * line_h + pad * 2.0;
    let bx = if anchor_x + 12.0 + box_w <= plot_x + plot_w - 4.0 {
        anchor_x + 12.0
    } else {
        (anchor_x - 12.0 - box_w).max(plot_x + 4.0)
    };
    let top_offset = if below_delta_badge { 30.0 } else { 8.0 };
    let by = (plot_y + top_offset).min((plot_y + plot_h - box_h - 4.0).max(plot_y + 4.0));
    let hud_bounds = Bounds::new(point(px(bx), px(by)), size(px(box_w), px(box_h)));

    window.paint_quad(fill(hud_bounds, t.card_bg));
    paint_plot_frame(hud_bounds, t.border_subtle, window);

    for (idx, shaped) in shaped_lines.into_iter().enumerate() {
        let _ = shaped.paint(
            point(px(bx + pad), px(by + pad + idx as f32 * line_h)),
            px(line_h),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}

fn paint_delta_badge(
    summary: &str,
    x: f32,
    y: f32,
    font: &gpui::Font,
    t: Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let run = TextRun {
        len: summary.len(),
        font: font.clone(),
        color: t.text_primary,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window
        .text_system()
        .shape_line(SharedString::from(summary.to_string()), px(10.5), &[run], None);
    let box_w = f32::from(shaped.width) + 12.0;
    let box_h = 20.0_f32;
    let badge_bounds = Bounds::new(point(px(x), px(y)), size(px(box_w), px(box_h)));
    window.paint_quad(fill(badge_bounds, t.card_bg));
    paint_plot_frame(badge_bounds, t.accent, window);
    let _ = shaped.paint(
        point(px(x + 6.0), px(y + 3.5)),
        px(13.0),
        TextAlign::Left,
        None,
        window,
        cx,
    );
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

fn paint_highlight_dot(cx_px: f32, cy_px: f32, color: Hsla, inner: Hsla, window: &mut Window) {
    window.paint_quad(fill(
        Bounds::new(point(px(cx_px - 4.0), px(cy_px - 4.0)), size(px(8.0), px(8.0))),
        color,
    ));
    window.paint_quad(fill(
        Bounds::new(point(px(cx_px - 2.0), px(cy_px - 2.0)), size(px(4.0), px(4.0))),
        inner,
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

    #[test]
    fn nearest_sample_and_delta_summary_work() {
        let pts = [(0.0, 1.0), (1.0, 2.0), (2.5, 4.0)];
        assert_eq!(nearest_sample(&pts, 0.8), Some((1.0, 2.0)));
        assert_eq!(nearest_sample(&pts, -1.0), Some((0.0, 1.0)));
        assert_eq!(nearest_sample(&pts, 9.0), Some((2.5, 4.0)));
        assert_eq!(nearest_sample(&[], 1.0), None);

        let msg = format_delta_cursor_summary(1.0, 1.125, Some(("CH1", 0.5)));
        assert!(msg.contains("125.0ms"));
        assert!(msg.contains("8.00Hz"));
        assert!(msg.contains("ΔCH1=+0.5000"));
    }

    #[test]
    fn truncate_plot_label_handles_short_long_and_utf8() {
        assert_eq!(truncate_plot_label("VOLT", 8), "VOLT");
        assert_eq!(truncate_plot_label("12345678", 8), "12345678");
        assert_eq!(truncate_plot_label("LONG_CHANNEL_NAME", 8), "LONG_CH~");
        assert_eq!(truncate_plot_label("温度センサ出力チャンネル", 8), "温度センサ出力~");
    }
}
