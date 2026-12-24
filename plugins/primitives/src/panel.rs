//! The panel: its lines, what changing them sets, and its main action.

use gausswerk_plugin::glam::Vec3;
use gausswerk_plugin::maths::format_count;
use gausswerk_plugin::prelude::*;

use crate::settings::{ColorMode, Kind, Output, Settings, has_selection};

/// The Color line's options, a mesh's without the last.
const COLOR_MODES: [(&str, &str, ColorMode); 3] = [
    ("Solid", "", ColorMode::Solid),
    (
        "Average",
        "The average color of the selected splats and faces.",
        ColorMode::Average,
    ),
    (
        "Texture",
        "Each splat gets the color of a random selected splat, so the primitive takes on the \
         selection's texture.",
        ColorMode::Texture,
    ),
];

pub fn view(p: &Settings, ui: &Ui) -> Result<(), String> {
    let mesh = p.output == Output::Mesh;
    let fitted = p.at_selection && has_selection();
    what_lines(p, ui)?;
    ui.separator();

    place_lines(p, ui)?;
    size_lines(p, ui, fitted && p.fit_size)?;
    if mesh {
        detail_line(p, ui)?;
    } else {
        let spacing = ui.number("spacing", "Spacing", p.spacing.into());
        spacing.set_speed(f64::from(p.spacing * 0.01).max(1e-5))?;
        spacing.set_range(Some(1e-5), None)?;
        let matched = fitted && p.match_spacing;
        spacing.set_enabled(!matched);
        spacing.set_hint(match matched {
            true => "Matched to the selected splats.",
            false => "Distance between neighbouring splats.",
        });
    }
    ui.separator();

    color_lines(p, ui)?;
    if !mesh {
        ui.begin_collapsing("advanced", "Advanced", false);
        style_lines(p, ui)?;
        ui.end();
    }
    Ok(())
}

/// The Make and Shape lines: what it makes.
fn what_lines(p: &Settings, ui: &Ui) -> Result<(), String> {
    let outputs = ["Splats", "Mesh"].map(String::from);
    let make = ui.choice("make", "Make", &outputs, p.output as u32);
    make.set_option_hints(
        &[
            "Flat splats on the surface, for patching holes.",
            "Triangles, for stand-ins such as blockers over windows.",
        ]
        .map(String::from),
    )?;
    if p.output != Output::Splats {
        make.set_reset("Splats")?;
    }
    let kinds = Kind::ALL.map(|kind| kind.label().to_owned());
    let shape = ui.choice("shape", "Shape", &kinds, p.kind as u32);
    shape.set_option_icons(&Kind::ALL.map(|kind| kind.icon().to_owned()))?;
    if p.kind != Kind::Plane {
        shape.set_reset(Kind::Plane.label())?;
    }
    Ok(())
}

/// Whether it's placed at the selection, and what it takes from it.
fn place_lines(p: &Settings, ui: &Ui) -> Result<(), String> {
    let at = checkbox(ui, "at-selection", "At the selection", p.at_selection)?;
    at.set_hint(
        "Place it in the selection, turned to its axes (a plane lies in a flat selection). \
         Without a selection, or unticked, it goes to the point the camera orbits around \
         (middle-click to move that).",
    );
    let hint = |widget: &Widget, hint: &str| {
        widget.set_enabled(p.at_selection);
        match p.at_selection {
            true if hint.is_empty() => {}
            true => widget.set_hint(hint),
            false => widget.set_hint("Only when placed at the selection."),
        }
    };
    ui.begin_indented();
    hint(&checkbox(ui, "fit-size", "Fit size to it", p.fit_size)?, "");
    if p.output == Output::Splats {
        hint(
            &checkbox(ui, "match-spacing", "Match its splat size", p.match_spacing)?,
            "Set the spacing from the size of the selected splats.",
        );
    }
    ui.end();
    Ok(())
}

/// A checkbox that's on by default.
fn checkbox(ui: &Ui, id: &str, label: &str, on: bool) -> Result<Widget, String> {
    let checkbox = ui.checkbox(id, label, on);
    if !on {
        checkbox.set_reset("on")?;
    }
    Ok(checkbox)
}

/// The shape's size, greyed out while it's `fitted` to the selection. No
/// defaults: a shape starts sized to the view.
fn size_lines(p: &Settings, ui: &Ui, fitted: bool) -> Result<(), String> {
    let (x, y, z) = (p.size.x, p.size.y, p.size.z);
    let lines: &[_] = match p.kind {
        Kind::Plane => &[("size-x", "Width (X)", x), ("size-z", "Depth (Z)", z)],
        Kind::Box => &[
            ("size-x", "Width (X)", x),
            ("size-y", "Height (Y)", y),
            ("size-z", "Depth (Z)", z),
        ],
        Kind::Disc | Kind::Sphere => &[("size-x", "Diameter", x)],
        Kind::Cylinder => &[("size-x", "Diameter", x), ("size-y", "Height", y)],
    };
    let speed = f64::from(p.size.max_element() * 0.005).max(1e-4);
    for &(id, label, value) in lines {
        let number = ui.number(id, label, value.into());
        number.set_speed(speed)?;
        number.set_range(Some(1e-4), None)?;
        number.set_enabled(!fitted);
        if fitted {
            number.set_hint("Fitted to the selection.");
        }
    }
    Ok(())
}

/// How finely a mesh primitive is divided.
fn detail_line(p: &Settings, ui: &Ui) -> Result<(), String> {
    let d = Settings::default().detail;
    let (id, label, hint, (value, default), (min, max)) = match p.kind {
        Kind::Plane | Kind::Box => (
            "subdivisions",
            "Subdivisions",
            "Quads along each edge of a face, so parts can be selected.",
            (p.detail.subdivisions, d.subdivisions),
            (1.0, 256.0),
        ),
        Kind::Disc | Kind::Sphere | Kind::Cylinder => (
            "segments",
            "Segments",
            "Vertices around the shape.",
            (p.detail.segments, d.segments),
            (3.0, 512.0),
        ),
    };
    let number = ui.number(id, label, value as f64);
    number.set_step(1.0)?;
    number.set_decimals(0)?;
    number.set_range(Some(min), Some(max))?;
    number.set_hint(hint);
    if value != default {
        number.set_reset(&default.to_string())?;
    }
    Ok(())
}

/// The color mode as it's shown. A mesh primitive has one color: Texture
/// makes it the average, so it's shown as that, and kept for splats unless
/// it's changed here.
fn shown_color(p: &Settings) -> ColorMode {
    match (p.output, p.color_mode) {
        (Output::Mesh, ColorMode::Texture) => ColorMode::Average,
        (_, mode) => mode,
    }
}

fn default_color(output: Output) -> ColorMode {
    match output {
        Output::Mesh => ColorMode::Average,
        Output::Splats => ColorMode::Texture,
    }
}

fn color_lines(p: &Settings, ui: &Ui) -> Result<(), String> {
    let modes = match p.output {
        Output::Mesh => &COLOR_MODES[..2],
        Output::Splats => &COLOR_MODES[..],
    };
    let names: Vec<String> = modes.iter().map(|(name, ..)| (*name).into()).collect();
    let hints: Vec<String> = modes.iter().map(|(_, hint, _)| (*hint).into()).collect();
    let (shown, default) = (shown_color(p), default_color(p.output));
    let color = ui.choice("color", "Color", &names, shown as u32);
    color.set_option_hints(&hints)?;
    if shown != default {
        color.set_reset(COLOR_MODES[default as usize].0)?;
    }
    if p.color_mode == ColorMode::Solid {
        let solid = ui.color("solid", "Solid color", p.solid.into());
        if p.solid != Settings::default().solid {
            solid.set_reset("grey")?;
        }
    } else if !has_selection() {
        ui.note("Nothing selected: the solid color is used.");
    }
    Ok(())
}

/// How the splats look, for the few who change it.
fn style_lines(p: &Settings, ui: &Ui) -> Result<(), String> {
    let d = Settings::default();
    let slider = |id: &str, label: &str, (value, default): (f32, f32), (min, max), hint: &str| {
        let slider = ui.slider(id, label, value.into(), min, max);
        if !hint.is_empty() {
            slider.set_hint(hint);
        }
        if value != default {
            slider.set_reset(&default.to_string())?;
        }
        Ok::<_, String>(slider)
    };
    slider(
        "splat-size",
        "Splat size",
        (p.style.size, d.style.size),
        (0.3, 1.5),
        "Around 0.7 the splats blend into a closed surface.",
    )?
    .set_suffix(" × spacing")?;
    slider(
        "thickness",
        "Thickness",
        (p.style.thickness, d.style.thickness),
        (0.01, 1.0),
        "1 makes round blobs, small values flat discs.",
    )?;
    slider(
        "opacity",
        "Opacity",
        (p.style.opacity, d.style.opacity),
        (0.01, 1.0),
        "",
    )?;
    slider(
        "jitter",
        "Jitter",
        (p.jitter, d.jitter),
        (0.0, 1.0),
        "Moves splats randomly so their regular pattern doesn't show.",
    )?;
    slider(
        "variation",
        "Variation",
        (p.variation, d.variation),
        (0.0, 0.5),
        "Random brightness changes per splat.",
    )?;
    Ok(())
}

/// Sets what `event`'s line shows, to its default at a click on ↺.
pub fn update(p: &mut Settings, event: &Event) -> Result<(), String> {
    let d = Settings::default();
    let reset = event.reset();
    // What the line has now, or `default` at a reset.
    let number = |default: f32| match reset {
        true => Ok(default),
        false => event.number().map(|v| v as f32).ok_or("not a number"),
    };
    let count = |default: usize| match reset {
        true => Ok(default),
        false => event.number().map(|v| v as usize).ok_or("not a number"),
    };
    let on = || match reset {
        true => Ok(true),
        false => event.on().ok_or("not a checkbox"),
    };
    let picked = |default: usize| match reset {
        true => Ok(default),
        false => event.picked().map(|k| k as usize).ok_or("not a choice"),
    };
    match event.id().as_str() {
        "make" => {
            p.output = match picked(0)? {
                0 => Output::Splats,
                _ => Output::Mesh,
            }
        }
        "shape" => p.kind = *Kind::ALL.get(picked(0)?).ok_or("no such shape")?,
        "at-selection" => p.at_selection = on()?,
        "fit-size" => p.fit_size = on()?,
        "match-spacing" => p.match_spacing = on()?,
        "size-x" => p.size.x = number(d.size.x)?,
        "size-y" => p.size.y = number(d.size.y)?,
        "size-z" => p.size.z = number(d.size.z)?,
        "spacing" => p.spacing = number(d.spacing)?,
        "subdivisions" => p.detail.subdivisions = count(d.detail.subdivisions)?,
        "segments" => p.detail.segments = count(d.detail.segments)?,
        "color" => {
            let k = picked(default_color(p.output) as usize)?;
            p.color_mode = COLOR_MODES.get(k).ok_or("no such color")?.2;
        }
        "solid" if reset => p.solid = d.solid,
        "solid" => p.solid = Vec3::from(event.color().ok_or("not a color")?),
        "splat-size" => p.style.size = number(d.style.size)?,
        "thickness" => p.style.thickness = number(d.style.thickness)?,
        "opacity" => p.style.opacity = number(d.style.opacity)?,
        "jitter" => p.jitter = number(d.jitter)?,
        "variation" => p.variation = number(d.variation)?,
        id => return Err(format!("no widget {id}")),
    }
    Ok(())
}

/// The Create button, with how many splats or triangles it will make. The
/// count of splats sized to the selection is known once they're made; the
/// size doesn't change how many triangles there are.
pub fn action(p: &Settings, action: &CommandAction) {
    let fitted = p.at_selection && has_selection();
    action.set_label(&format!("Create {}", p.kind.label()));
    action.set_hint("Adds it as a new layer. Move it with the transform tools.");
    if p.too_many(fitted) {
        action.set_why_not("Too many. Make it smaller or coarser.");
    }
    let shape = p.shape();
    action.set_outcome(&match p.output {
        Output::Splats if fitted => "Sized to the selection".to_owned(),
        Output::Splats => format!("≈ {} splats", format_count(shape.estimate_count(p.spacing))),
        Output::Mesh => format!("{} triangles", format_count(shape.triangle_count(p.detail))),
    });
}
