//! Bodies that fold open and closed over a moment, under a header that
//! stays: the sections in the context area and the command panel's
//! settings.

use eframe::egui;

/// How long a body takes to open or fold, in seconds: longer than egui's
/// own animations, which for a body as tall as a section read as a jump.
const FOLD_TIME: f32 = 0.2;

/// Draws `add` as a body that opens and folds with `open`, animated under
/// `id`: nothing once folded, all of it once open, and in between its top,
/// as tall as the animation has got, with the rest clipped off. The body's
/// full height is remembered under `id` for that; one never seen open
/// grows from a guess the first frame. With the style's animations off
/// (`animation_time` 0, as in tests), it opens and folds at once.
pub(super) fn fold_body<R>(
    ui: &mut egui::Ui,
    id: egui::Id,
    open: bool,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    let time = if ui.style().animation_time > 0.0 {
        FOLD_TIME
    } else {
        0.0
    };
    let openness =
        ui.ctx()
            .animate_bool_with_time_and_easing(id, open, time, egui::emath::easing::cubic_out);
    if openness <= 0.0 {
        return None;
    }
    let height_id = id.with("height");
    let full = ui.data(|d| d.get_temp::<f32>(height_id));
    let visible = (openness < 1.0).then(|| (full.unwrap_or(20.0) * openness).round());
    // A child the body is laid out in whole, its rect then given to `ui`
    // cut to what shows: the same child (and so the same widget ids)
    // whether it's animating or not.
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(id)
            .max_rect(ui.available_rect_before_wrap())
            .layout(*ui.layout()),
    );
    if let Some(visible) = visible {
        let mut clip = child.clip_rect();
        clip.max.y = clip.max.y.min(child.max_rect().top() + visible);
        child.set_clip_rect(clip);
    }
    let inner = add(&mut child);
    let mut rect = child.min_rect();
    ui.data_mut(|d| d.insert_temp(height_id, rect.height()));
    if let Some(visible) = visible {
        rect.max.y = rect.max.y.min(rect.top() + visible);
    }
    ui.advance_cursor_after_rect(rect);
    Some(inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame each `DT` seconds.
    const DT: f32 = 0.05;

    /// The height `fold_body` takes in frame `frame`, for a body 100
    /// points tall.
    fn height_at(ctx: &egui::Context, frame: u32, open: bool) -> f32 {
        let input = egui::RawInput {
            time: Some(f64::from(frame) * f64::from(DT)),
            predicted_dt: DT,
            ..Default::default()
        };
        let mut height = 0.0;
        let mut output = ctx.run_ui(input, |ui| {
            let top = ui.min_rect().top();
            fold_body(ui, egui::Id::new("body"), open, |ui| {
                ui.allocate_exact_size(egui::vec2(10.0, 100.0), egui::Sense::hover());
            });
            height = ui.min_rect().bottom() - top;
        });
        // No renderer takes the fonts' texture.
        output.textures_delta.clear();
        height
    }

    #[test]
    fn a_body_opens_and_folds_over_a_moment() {
        let ctx = egui::Context::default();
        // Seen open first: open at once.
        let first = height_at(&ctx, 0, true);
        assert!((first - 100.0).abs() < 1.0, "{first}");
        // Folding: part of it shows midway, none once the time is up.
        let frames = (FOLD_TIME / DT).round() as u32;
        let midway = height_at(&ctx, frames / 2, false);
        assert!(midway > 1.0 && midway < 99.0, "{midway}");
        let mut last = midway;
        for frame in frames / 2 + 1..=frames + 1 {
            last = height_at(&ctx, frame, false);
        }
        assert!(last < 0.5, "{last}");
        // Without animations, at once.
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let opened = height_at(&ctx, frames + 2, true);
        assert!((opened - 100.0).abs() < 1.0, "{opened}");
    }
}
