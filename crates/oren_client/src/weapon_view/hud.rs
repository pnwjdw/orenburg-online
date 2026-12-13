//! Dear ImGui weapon HUD: crosshair that opens with spread, hit marker,
//! ammunition and reload progress, scope overlay.
use super::{MARKER_LIFETIME, WeaponFeed};
use dear_imgui_rs::{Condition, Ui, WindowFlags};
use std::time::{Duration, Instant};

/// How long the real impact point of the own last shot stays marked.
pub(crate) const IMPACT_MARK: Duration = Duration::from_millis(400);

/// Segments of the scope mask ring.
const MASK_SEGMENTS: usize = 96;

/// Assumed vertical field of view for converting degrees to pixels.
const VIEW_DEGREES: f32 = 70.0;

/// Russian label of a catalog weapon.
pub(crate) fn label(id: &str) -> &'static str {
    match id {
        "fists" => "Кулаки",
        "pistol" => "Пистолет",
        "heavy_pistol" => "Тяжёлый пистолет",
        "compact" => "Пистолет-пулемёт",
        "shotgun" => "Дробовик",
        "rifle" => "Автомат",
        "scoped" => "Снайперская винтовка",
        _ => "Оружие",
    }
}

/// Crosshair gap in pixels for a spread in degrees on a screen of `height`.
pub(crate) fn gap_pixels(spread_degrees: f32, height: f32) -> f32 {
    6.0 + spread_degrees.clamp(0.0, 20.0) * height / VIEW_DEGREES
}

/// Draw the HUD. `aiming` is the held aim button of the local player.
pub(crate) fn draw(ui: &Ui, feed: &WeaponFeed, aiming: bool, now: Instant) {
    let Some(state) = feed.state.as_ref() else {
        return;
    };
    let [width, height] = ui.io().display_size();
    if !(width > 0.0 && height > 0.0) {
        return;
    }
    let centre = [width * 0.5, height * 0.5];
    let draw = ui.get_foreground_draw_list();
    let white = [1.0, 1.0, 1.0, 0.9];
    let shadow = [0.0, 0.0, 0.0, 0.55];
    let scoped = state.weapon == "scoped" && aiming;
    if scoped {
        let radius = height * 0.42;
        // Dark mask around the lens: a ring of quads from the lens edge to far
        // outside the screen (a very thick circle stroke covers the lens too).
        let far = width.hypot(height);
        let black = [0.0, 0.0, 0.0, 1.0];
        let point = |angle: f32, r: f32| [centre[0] + angle.cos() * r, centre[1] + angle.sin() * r];
        for segment in 0..MASK_SEGMENTS {
            let a = segment as f32 / MASK_SEGMENTS as f32 * std::f32::consts::TAU;
            // Half a segment of overlap hides anti-aliased seams between quads.
            let b = (segment as f32 + 1.5) / MASK_SEGMENTS as f32 * std::f32::consts::TAU;
            let (inner_a, inner_b) = (point(a, radius), point(b, radius));
            let (outer_a, outer_b) = (point(a, far), point(b, far));
            // One convex quad: no inner diagonal with its own anti-aliased edge.
            draw.add_quad_filled(inner_a, outer_a, outer_b, inner_b, black);
        }
        draw.add_line(
            [centre[0] - radius, centre[1]],
            [centre[0] + radius, centre[1]],
            [0.0, 0.0, 0.0, 0.9],
        )
        .thickness(1.5)
        .build();
        draw.add_line(
            [centre[0], centre[1] - radius],
            [centre[0], centre[1] + radius],
            [0.0, 0.0, 0.0, 0.9],
        )
        .thickness(1.5)
        .build();
    } else if feed.armed() {
        let base = if aiming { 0.3 } else { 1.4 };
        let gap = gap_pixels(base + feed.bloom_now(now), height);
        let arm = 8.0;
        for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
            let from = [centre[0] + dx * gap, centre[1] + dy * gap];
            let to = [centre[0] + dx * (gap + arm), centre[1] + dy * (gap + arm)];
            draw.add_line(from, to, shadow).thickness(3.5).build();
            draw.add_line(from, to, white).thickness(1.6).build();
        }
    } else {
        draw.add_circle(centre, 2.0, white).filled(true).build();
    }

    // The real point of the last shot (e.g. a semislide along the body), when
    // it is away from the crosshair.
    if let Some([x, y]) = feed.impact_screen
        && ((x - centre[0]).abs() > 12.0 || (y - centre[1]).abs() > 12.0)
    {
        let alpha = feed.last_impact.map_or(0.0, |(_, at)| {
            1.0 - now.saturating_duration_since(at).as_secs_f32() / IMPACT_MARK.as_secs_f32()
        });
        if alpha > 0.0 {
            draw.add_circle([x, y], 5.0, [1.0, 0.82, 0.35, alpha])
                .thickness(2.0)
                .build();
            draw.add_circle([x, y], 1.5, [1.0, 0.82, 0.35, alpha])
                .filled(true)
                .build();
        }
    }

    if let Some(marker) = feed.marker {
        let age = now.saturating_duration_since(marker.at);
        if age < MARKER_LIFETIME {
            let alpha = 1.0 - age.as_secs_f32() / MARKER_LIFETIME.as_secs_f32();
            let color = if marker.fatal {
                [0.95, 0.15, 0.1, alpha]
            } else if marker.head {
                [1.0, 0.85, 0.3, alpha]
            } else {
                [1.0, 1.0, 1.0, alpha]
            };
            let (inner, outer) = (7.0, 15.0);
            for (dx, dy) in [(1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
                draw.add_line(
                    [centre[0] + dx * inner, centre[1] + dy * inner],
                    [centre[0] + dx * outer, centre[1] + dy * outer],
                    color,
                )
                .thickness(2.2)
                .build();
            }
        }
    }

    let flags = WindowFlags::NO_DECORATION
        | WindowFlags::NO_INPUTS
        | WindowFlags::NO_SAVED_SETTINGS
        | WindowFlags::NO_FOCUS_ON_APPEARING
        | WindowFlags::NO_NAV;
    let size = [
        ui.calc_text_size("Снайперская винтовка")[0] + 24.0,
        ui.text_line_height_with_spacing() * 3.0 + 18.0,
    ];
    ui.window("Оружие")
        .position(
            [width - 24.0 - size[0], height - 24.0 - size[1]],
            Condition::Always,
        )
        .size(size, Condition::Always)
        .bg_alpha(0.45)
        .flags(flags)
        .build(|| {
            ui.text(label(&state.weapon));
            if state.weapon != "fists" {
                let empty_flash = feed.empty_click.is_some_and(|at| {
                    now.saturating_duration_since(at) < Duration::from_millis(500)
                });
                let text = format!("{} / {}", state.loaded, state.reserve);
                if state.loaded == 0 || empty_flash {
                    ui.text_colored([1.0, 0.35, 0.3, 1.0], &text);
                } else {
                    ui.text(&text);
                }
                if let Some(progress) = feed.reload_progress(now) {
                    ui.text(format!("Перезарядка {:.0}%", progress * 100.0));
                } else if state.loaded == 0 && state.reserve > 0 {
                    ui.text_disabled("R — перезарядить");
                }
            }
        });
}
