//! Shows the commands plugins register ([`Command`]): a menu item for one
//! whose place is a menu, and for one with a role a command panel drawn
//! from its parameters. They go in the registry with what their plugin
//! registers itself, so menus, the palette, the rail and Update treat them
//! as any other.

use std::cell::RefCell;
use std::sync::Arc;

use eframe::egui;
use gw_plugin_api::names::{icon_named, shortcut_named};
use gw_plugin_api::{
    BarButton, Check, Command, CommandAction, CommandInput, CommandPlace, EditorContext, JobHandle,
    Menu, MenuAbout, MenuItem, Notice, Panel, PanelAbout, PanelKind, Param, ParamKind, ParamRange,
    ParamValues, Plugin, Registry, Role, Run, command_values, glam, has_effect, icons,
    saved_values, serde_json,
};
use gw_plugin_kit::PerEdit;
use gw_plugin_kit::widgets::{self, PanelJob, choice, format_count, on_off, value_line, xyz_line};
use serde_json::{Value, json};

/// A plugin with its commands shown.
pub(crate) struct Shown<P>(pub(crate) P);

impl<P: Plugin> Plugin for Shown<P> {
    fn id(&self) -> &str {
        self.0.id()
    }

    fn name(&self) -> &str {
        self.0.name()
    }

    fn register(&self, registry: &mut Registry) {
        let before = registry.commands().iter().count();
        self.0.register(registry);
        let added: Vec<_> = registry
            .commands()
            .iter()
            .skip(before)
            .map(|(_, command)| command.clone())
            .collect();
        for command in added {
            match command.about().place {
                CommandPlace::Menu(menu, _) => {
                    registry.register_menu_item(Item::new(command, menu));
                }
                CommandPlace::Panel(role) => {
                    registry.register_panel(CommandPanel::new(command, role));
                }
                CommandPlace::Own => {}
            }
        }
    }
}

/// The glyph of icon `name`, a puzzle piece if there's none.
fn glyph(name: &str) -> &'static str {
    icon_named(name).unwrap_or(icons::PUZZLE_PIECE)
}

/// `button` with its icon's glyph in place of its name.
fn bar_button(button: BarButton<'_>) -> BarButton<'_> {
    BarButton {
        icon: glyph(button.icon),
        ..button
    }
}

/// What a command runs on: `ctx`'s document, and its active layer unless
/// another kind of object is the active one.
fn input<'a>(ctx: &EditorContext<'a>) -> CommandInput<'a> {
    let doc = ctx.document();
    let shown = |&layer: &usize| doc.layers().get(layer).is_some_and(|l| !l.removed);
    CommandInput::new(doc)
        .on_layer(ctx.active_object().layer().filter(shown))
        .with_counts(ctx.counts(), ctx.face_counts())
}

/// A command's last [`Command::check`], kept until the document, what's
/// active in it or the values change. In a cell, as the app asks for it
/// through `&self`.
#[derive(Default)]
struct Checked(RefCell<PerEdit<Check, (Option<usize>, ParamValues)>>);

impl Checked {
    fn get(&self, command: &dyn Command, ctx: &EditorContext<'_>, values: &ParamValues) -> Check {
        let input = input(ctx);
        let key = (input.active_layer(), values.clone());
        let mut kept = self.0.borrow_mut();
        kept.get(ctx.document(), key, || command.check(&input, values))
            .clone()
    }
}

/// Runs `command` with `values`, returning the job it started if it did,
/// and saying why if it couldn't.
fn run(
    command: &dyn Command,
    ctx: &mut EditorContext<'_>,
    values: &ParamValues,
) -> Option<JobHandle> {
    match command.run(&input(ctx), values) {
        Ok(Run::Edit(name, edit)) => ctx.edit(name, *edit),
        Ok(Run::Job(work)) => return Some(ctx.run_job(command.about().name, work)),
        Err(message) => ctx.notify(Notice::Error, message),
    }
    None
}

/// The menu item of a command, which it runs with its defaults.
struct Item {
    command: Arc<dyn Command>,
    menu: Menu,
    shortcuts: Vec<egui::KeyboardShortcut>,
    values: ParamValues,
    checked: Checked,
}

impl Item {
    fn new(command: Arc<dyn Command>, menu: Menu) -> Self {
        let about = command.about();
        let shortcuts = about
            .shortcuts
            .iter()
            .filter_map(|keys| shortcut_named(keys).ok())
            .collect();
        Self {
            menu,
            shortcuts,
            values: command.defaults(),
            checked: Checked::default(),
            command,
        }
    }
}

impl MenuItem for Item {
    fn about(&self) -> MenuAbout<'_> {
        let about = self.command.about();
        MenuAbout {
            group: match about.place {
                CommandPlace::Menu(_, group) => group,
                _ => "",
            },
            order: about.order,
            shortcut: self.shortcuts.first().copied(),
            alt_shortcuts: self.shortcuts.get(1..).unwrap_or_default(),
            selection_bar: about.selection_bar.map(bar_button),
            icon: glyph(about.icon),
            description: about.description,
            help: about.help,
            keywords: about.keywords,
            ..MenuAbout::new(about.id, about.name, self.menu)
        }
    }

    fn enabled(&self, ctx: &EditorContext<'_>) -> bool {
        ctx.can_edit() && self.why_not(ctx).is_none()
    }

    fn why_not(&self, ctx: &EditorContext<'_>) -> Option<String> {
        self.checked
            .get(self.command.as_ref(), ctx, &self.values)
            .why_not
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        run(self.command.as_ref(), ctx, &self.values);
    }
}

/// The panel of a command, drawn from its parameters.
struct CommandPanel {
    command: Arc<dyn Command>,
    role: Role,
    /// Every parameter's value, those without an effect now too.
    values: ParamValues,
    checked: Checked,
    job: PanelJob,
}

impl CommandPanel {
    fn new(command: Arc<dyn Command>, role: Role) -> Self {
        Self {
            role,
            values: command.defaults(),
            checked: Checked::default(),
            job: PanelJob::default(),
            command,
        }
    }

    /// What the command runs with: the values without those that have no
    /// effect, which take their defaults.
    fn effective(&self) -> Result<ParamValues, String> {
        let params = self.command.params();
        let mut given = self.values.clone();
        given.retain(|id, _| {
            let param = params.iter().find(|p| p.id == id);
            param.is_some_and(|p| has_effect(p, params, &self.values))
        });
        command_values(self.command.as_ref(), &given)
    }

    /// The lines of the parameters under Advanced, or of those that aren't.
    fn lines(&mut self, ui: &mut egui::Ui, advanced: bool) {
        let command = self.command.clone();
        let (params, defaults) = (command.params(), command.defaults());
        for param in params.iter().filter(|p| p.advanced == advanced) {
            if !has_effect(param, params, &self.values) {
                continue;
            }
            if let (Some(value), Some(default)) =
                (self.values.get_mut(param.id), defaults.get(param.id))
            {
                value_ui(ui, param, value, default);
            }
        }
    }
}

impl Panel for CommandPanel {
    fn about(&self) -> PanelAbout<'_> {
        let about = self.command.about();
        PanelAbout {
            kind: PanelKind::Command(self.role),
            order: about.order,
            icon: glyph(about.icon),
            description: about.description,
            help: about.help,
            keywords: about.keywords,
            ..PanelAbout::new(about.id, about.name)
        }
    }

    fn selection_bar(&self, ctx: &EditorContext<'_>) -> Option<BarButton<'_>> {
        let button = self.command.about().selection_bar?;
        (ctx.target().selected > 0).then(|| bar_button(button))
    }

    fn action(&self, ctx: &EditorContext<'_>) -> Option<CommandAction> {
        let about = self.command.about();
        let check = match self.effective() {
            Ok(values) => self.checked.get(self.command.as_ref(), ctx, &values),
            Err(why_not) => Check {
                why_not: Some(why_not),
                ..Check::default()
            },
        };
        let hint = match about.details {
            "" => about.description,
            details => details,
        };
        Some(CommandAction {
            hint: hint.into(),
            why_not: ctx.why_no_job().or(check.why_not),
            outcome: check.outcome,
            ..CommandAction::new(about.name)
        })
    }

    fn run_action(&mut self, ctx: &mut EditorContext<'_>) {
        let handle = match self.effective() {
            Ok(values) => run(self.command.as_ref(), ctx, &values),
            Err(why_not) => {
                ctx.notify(Notice::Error, why_not);
                None
            }
        };
        if let Some(handle) = handle {
            self.job.start(handle);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {
        self.job.poll();
        self.lines(ui, false);
        if self.command.params().iter().any(|p| p.advanced) {
            let id = format!("{} advanced", self.command.about().id);
            widgets::advanced(ui, id, |ui| self.lines(ui, true));
        }
    }

    fn save_settings(&self) -> Option<String> {
        (!self.values.is_empty()).then(|| Value::Object(self.values.clone()).to_string())
    }

    fn load_settings(&mut self, saved: &str) {
        if let Ok(saved) = serde_json::from_str(saved) {
            self.values = saved_values(self.command.as_ref(), &saved);
        }
    }
}

/// The line of `param`, whose value is `value`.
fn value_ui(ui: &mut egui::Ui, param: &Param<'_>, value: &mut Value, default: &Value) {
    let (name, hint) = (param.name, param.hint);
    match param.kind {
        ParamKind::Switch => {
            let (mut on, default) = (value == &json!(true), default == &json!(true));
            value_line(ui, name, (&mut on, &default), on_off(default), |ui, v| {
                ui.checkbox(v, "").on_hover_text(hint)
            });
            set(value, json!(on));
        }
        ParamKind::Number(range) => {
            let number = |v: &Value| v.as_f64().unwrap_or(range.min);
            let (mut n, default) = (number(value), number(default));
            let text = format!("{default}{}", range.unit);
            value_line(ui, name, (&mut n, &default), &text, |ui, v| {
                let slider = slider(v, range);
                // Finer digits say nothing over a range this wide.
                let slider = match range.max - range.min {
                    span if span >= 10.0 => slider.max_decimals(1),
                    _ => slider,
                };
                ui.add(slider).on_hover_text(hint)
            });
            set(value, json!(n));
        }
        ParamKind::Count(range) => count_ui(ui, param, value, default, range),
        ParamKind::Choice(choices) => {
            let mut id = value.as_str().unwrap_or_default().to_owned();
            let default = default.as_str().unwrap_or_default().to_owned();
            let text = choices.iter().find(|c| c.id == default);
            let text = text.map_or("", |c| c.name);
            value_line(ui, name, (&mut id, &default), text, |ui, v| {
                choice(ui, |ui| {
                    choices
                        .iter()
                        .map(|c| {
                            ui.selectable_value(v, c.id.to_owned(), c.name)
                                .on_hover_text(c.hint)
                        })
                        .reduce(|a, b| a | b)
                        .unwrap_or_else(|| ui.label(""))
                })
            });
            set(value, json!(id));
        }
        ParamKind::Color => {
            let (mut rgb, default) = (three(value), three(default));
            value_line(ui, name, (&mut rgb, &default), "the default", |ui, v| {
                ui.color_edit_button_rgb(v).on_hover_text(hint)
            });
            set(value, json!(rgb));
        }
        ParamKind::Point => {
            let (mut point, default) = (three(value), three(default).into());
            let mut v = glam::Vec3::from(point);
            xyz_line(ui, name, (&mut v, Some(default)), 0.01, "");
            point = v.to_array();
            set(value, json!(point));
        }
        // Commands with a panel of their own alone have these
        // (`command_problems`).
        ParamKind::List { .. } => {}
    }
}

/// The line of a whole number: a slider, or over a range too wide to aim in
/// a field to drag or type into.
fn count_ui(
    ui: &mut egui::Ui,
    param: &Param<'_>,
    value: &mut Value,
    default: &Value,
    range: ParamRange<'_>,
) {
    const SLIDER_MAX: f64 = 100_000.0;
    let count = |v: &Value| v.as_u64().unwrap_or(range.min as u64);
    let (mut n, default) = (count(value), count(default));
    let text = format!("{}{}", format_count(default as usize), range.unit);
    value_line(ui, param.name, (&mut n, &default), &text, |ui, v| {
        let response = if range.max <= SLIDER_MAX {
            ui.add(slider(v, range))
        } else {
            let speed = (*v as f64 * 0.005).max(1.0);
            let field = egui::DragValue::new(v)
                .speed(speed)
                .range(range.min as u64..=range.max as u64)
                .suffix(range.unit);
            ui.add(field)
        };
        response.on_hover_text(param.hint)
    });
    set(value, json!(n));
}

fn slider<'a, N: egui::emath::Numeric>(
    value: &'a mut N,
    range: ParamRange<'a>,
) -> egui::Slider<'a> {
    egui::Slider::new(value, N::from_f64(range.min)..=N::from_f64(range.max))
        .logarithmic(range.logarithmic)
        .suffix(range.unit)
}

/// Puts `new` in `value` if it's another: one that only reads alike (`50`
/// for `50.0`) stays, so that drawing a panel changes no setting.
fn set(value: &mut Value, new: Value) {
    let same = match (value.as_f64(), new.as_f64()) {
        (Some(a), Some(b)) => a == b,
        _ => *value == new,
    };
    if !same {
        *value = new;
    }
}

/// The three numbers of a color or a point.
fn three(value: &Value) -> [f32; 3] {
    std::array::from_fn(|k| value[k].as_f64().unwrap_or(0.0) as f32)
}

#[cfg(test)]
mod tests {
    use gw_plugin_api::command_problems;

    use super::super::plugins::registry;
    use super::*;

    /// What a command says of itself holds: its defaults are values its
    /// parameters take, and its icons and keys exist.
    #[test]
    fn commands_declare_what_exists() {
        let registry = registry();
        for (id, command) in registry.commands().iter() {
            assert_eq!(
                command_problems(command.as_ref()),
                Vec::<String>::new(),
                "{id}"
            );
            let about = command.about();
            let bar = about.selection_bar.map(|b| b.icon);
            for icon in bar.into_iter().chain([about.icon]) {
                assert!(icon_named(icon).is_some(), "{id}: no icon {icon}");
            }
            for keys in about.shortcuts {
                assert!(shortcut_named(keys).is_ok(), "{id}: no keys {keys}");
                assert!(
                    matches!(about.place, CommandPlace::Menu(..)),
                    "{id}: only a menu's commands have keys"
                );
            }
        }
    }
}
