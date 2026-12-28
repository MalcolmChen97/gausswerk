//! Read Color: a tool that says which color is seen at a click
//! (`requests.ask-color`) and copies it, as "#3366cc": the surface's own, or
//! with Shift as it's lit.

use std::sync::Mutex;

use gausswerk_plugin::prelude::*;
use gausswerk_plugin::requests::{ask_color, color};

pub const ID: &str = "color";

/// How far around the pointer the color is averaged, in points.
const RADIUS: f32 = 3.0;

/// The request a click made, until it's answered.
static READING: Mutex<Option<u64>> = Mutex::new(None);

pub fn register(app: &Registrar) -> Result<(), String> {
    let tool = app.add_tool(ID, "Read Color")?;
    tool.set_role(names::role::COLOR)?;
    tool.set_icon(names::icon::EYEDROPPER)?;
    tool.set_description("Copies the color you click.")?;
    tool.set_instructions("Click: copy the color · Shift+click: with the light on it");
    Ok(())
}

pub fn input(input: &InputEvent) -> Result<(), String> {
    if let (InputKind::Press, Some(at)) = (input.kind(), input.position()) {
        let radius = RADIUS * input.camera().pixels_per_point();
        *READING.lock().unwrap() = Some(ask_color(at, radius, input.shift())?);
    }
    Ok(())
}

pub fn answered(id: u64) -> Option<Result<(), String>> {
    READING.lock().unwrap().take_if(|reading| *reading == id)?;
    Some(color(id).and_then(|seen| {
        let Some((r, g, b)) = seen else {
            return app_control::status("Nothing is seen there");
        };
        let [r, g, b] = [r, g, b].map(|c| (c * 255.0).round() as u8);
        let text = format!("#{r:02x}{g:02x}{b:02x}");
        app_control::copy_text(&text)?;
        app_control::status(&format!("Copied {text}"))
    }))
}
