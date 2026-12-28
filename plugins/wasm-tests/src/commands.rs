//! Commands: ones that can't be declared, and runs that ask for what a
//! command has none of, or crash.

use gausswerk_plugin::job_control::{hand_back, start_job};
use gausswerk_plugin::prelude::*;

pub(crate) fn register(app: &Registrar) -> Result<(), String> {
    let probe = app.add_command("probe", "Probe")?;
    let on = probe.add_switch("on", "On", true)?;
    probe
        .add_count("few", "Few", 2, 1, 5)?
        .set_when("on", None)?;
    let options = [("a".to_owned(), "A".to_owned())];
    let pick = probe.add_choice("pick", "Pick", &options, "a")?;
    let refused = [
        ("a second probe", app.add_command("probe", "Probe").is_err()),
        ("a menu item's id", app.add_command("loop", "Loop").is_err()),
        ("a command's id", app.add_panel("probe", "Probe").is_err()),
        ("no name", app.add_command("nameless", " ").is_err()),
        ("no such role", probe.set_role("nowhere").is_err()),
        ("no such menu", probe.set_menu("nowhere", "").is_err()),
        ("no such icon", probe.set_icon("nothing").is_err()),
        ("no such need", probe.add_need("luck").is_err()),
        ("keys on the rail", probe.add_shortcut("shift+p").is_err()),
        ("a second on", probe.add_switch("on", "On", true).is_err()),
        (
            "an id in capitals",
            probe.add_switch("On", "On", true).is_err(),
        ),
        (
            "a default out of range",
            probe.add_number("n", "N", 2.0, 0.0, 1.0).is_err(),
        ),
        (
            "a default of NaN",
            probe.add_number("n", "N", f64::NAN, 0.0, 1.0).is_err(),
        ),
        (
            "a range backwards",
            probe.add_count("n", "N", 2, 3, 1).is_err(),
        ),
        (
            "a default that's no option",
            probe.add_choice("n", "N", &options, "b").is_err(),
        ),
        (
            "a color past white",
            probe.add_color("n", "N", (2.0, 0.0, 0.0)).is_err(),
        ),
        (
            "a point at infinity",
            probe
                .add_point("n", "N", (f32::INFINITY, 0.0, 0.0))
                .is_err(),
        ),
        ("a switch's unit", on.set_unit("%").is_err()),
        ("a switch's options", on.set_option_hints(&[]).is_err()),
        ("two hints for one option", {
            pick.set_option_hints(&["".into(), "".into()]).is_err()
        }),
        (
            "factors from 0",
            probe
                .add_number("from_0", "N", 0.0, 0.0, 1.0)?
                .set_logarithmic()
                .is_err(),
        ),
        ("a later parameter", on.set_when("pick", Some("a")).is_err()),
        ("no such option", {
            let late = probe.add_switch("late", "Late", false)?;
            late.set_when("pick", Some("b")).is_err()
        }),
    ];
    if let Some((what, _)) = refused.iter().find(|(_, refused)| !refused) {
        return Err(format!("a command took {what}"));
    }
    app.add_command("crash", "Crash").map(drop)
}

/// Asks for what a command's run can't have, and says why each was refused.
pub(crate) fn run(command: &str, values: &CommandValues, doc: &Document) -> Result<(), String> {
    if command == "crash" {
        panic!("a command that crashes");
    }
    let shader = Shader::new(crate::BRIGHTER);
    let refusals = [
        values.number("on").err(),
        values.switch("nothing").err(),
        selecting::select_by_filter(&shader, SelectionMode::Set, "Probe").err(),
        app_control::show_splat_colors(&Shader::new(crate::BY_OPACITY)).err(),
        app_control::show_panel("widgets").err(),
        start_job("Probe", "describe", &[]).err(),
        hand_back(&[1]).err(),
    ];
    for (i, refusal) in refusals.iter().enumerate() {
        if refusal.is_none() {
            return Err(format!("request {i} was granted"));
        }
    }
    let sh = doc.sh_rest(0, 1).len();
    let active = doc.active_object();
    app_control::status(&format!(
        "{} {} {sh} {} {:?}: {}",
        values.switch("on")?,
        values.count("few")?,
        active.kind,
        active.at,
        refusals
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("; ")
    ))
}
