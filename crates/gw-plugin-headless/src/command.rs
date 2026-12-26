//! Commands: what a feature does to a document, as an id, parameters and a
//! function, for menus, panels, `gwcli` and recipes to run alike.

use std::cell::Cell;
use std::sync::Arc;

use gw_core::faces::FaceCounts;
use gw_core::{Document, Edit, StateCounts};

use crate::param::{self, Param, ParamKind, ParamValues};
use crate::{BarButton, JobWork, Menu, Message, Role};

/// Something done to a document with parameters, such as Decimate or Hide
/// Selected. It draws nothing and knows no window: the app makes a menu
/// item or a panel of it, and `gwcli` and recipes run it by its id.
pub trait Command: Send + Sync {
    /// What it is, for showing it and finding it.
    fn about(&self) -> CommandAbout<'_>;

    /// Its parameters, in the order a panel shows them. None by default.
    fn params(&self) -> &[Param<'_>] {
        &[]
    }

    /// Each parameter's value when it isn't given, usually
    /// `to_values(&Settings::default())` ([`crate::to_values`]).
    fn defaults(&self) -> ParamValues {
        ParamValues::new()
    }

    /// Whether it can run on `input` with `values`, and what that would make.
    /// Asked again whenever the document or the values change while it's
    /// shown, so a pass over the splats is fine but no more. By default it
    /// can.
    fn check(&self, _input: &CommandInput<'_>, _values: &ParamValues) -> Check {
        Check::default()
    }

    /// If it trains splats on the GPU with `values` ([`crate::SplatRefine`]),
    /// which `gwcli` can't: what to give to do without ("refine=false").
    fn without_gpu(&self, _values: &ParamValues) -> Option<&str> {
        None
    }

    /// Does it: the edit it makes of `input`, or the work that ends in one.
    /// `values` has every parameter, checked against [`Self::params`]. Work
    /// that needs the document takes what it needs here, or a
    /// [`snapshot`](Document::snapshot), which copies nothing.
    fn run(&self, input: &CommandInput<'_>, values: &ParamValues) -> Result<Run, Message>;
}

/// What running a command comes to ([`Command::run`]).
pub enum Run {
    /// An edit, and its name in the history.
    Edit(String, Box<Edit>),
    /// Work for the background, whose output has the edit.
    Job(JobWork),
}

impl Run {
    /// `edit`, named `name` in the history.
    pub fn edit(name: impl Into<String>, edit: Edit) -> Self {
        Self::Edit(name.into(), Box::new(edit))
    }

    /// `work`, in the background.
    pub fn job(
        work: impl FnOnce(&gw_core::progress::Progress) -> Result<crate::JobOutput, crate::JobError>
        + Send
        + 'static,
    ) -> Self {
        Self::Job(Box::new(work))
    }
}

/// Whether a command can run, and what it would make ([`Command::check`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Check {
    /// Why it can't, and what to do, as a sentence ("Select some splats
    /// first."). `None`: it can.
    pub why_not: Option<String>,
    /// What it would make, in a line ("5,000 splats → 2,500"). May be empty.
    pub outcome: String,
}

impl Check {
    /// It can run if `can`, else `why_not` says why it can't.
    pub fn unless(can: bool, why_not: &str) -> Self {
        Self {
            why_not: (!can).then(|| why_not.into()),
            ..Self::default()
        }
    }
}

/// What a command runs on: a document, with what's asked of it often.
pub struct CommandInput<'a> {
    document: &'a Document,
    active_layer: Option<usize>,
    counts: Cell<Option<StateCounts>>,
    face_counts: Cell<Option<FaceCounts>>,
}

impl<'a> CommandInput<'a> {
    /// `document` and its active layer.
    pub fn new(document: &'a Document) -> Self {
        let layer = document.active_layer();
        let there = document.layers().get(layer).is_some_and(|l| !l.removed);
        Self {
            document,
            active_layer: there.then_some(layer),
            counts: Cell::new(None),
            face_counts: Cell::new(None),
        }
    }

    /// With `layer` in the active one's place: `None` while what's active
    /// isn't a layer.
    #[must_use]
    pub fn on_layer(self, layer: Option<usize>) -> Self {
        Self {
            active_layer: layer,
            ..self
        }
    }

    /// With the document's counts, for a caller that has them.
    #[must_use]
    pub fn with_counts(self, counts: StateCounts, face_counts: FaceCounts) -> Self {
        Self {
            counts: Cell::new(Some(counts)),
            face_counts: Cell::new(Some(face_counts)),
            ..self
        }
    }

    pub fn document(&self) -> &'a Document {
        self.document
    }

    /// The active layer, unless there's none or it's deleted.
    pub fn active_layer(&self) -> Option<usize> {
        self.active_layer
    }

    /// The active layer if it's one of splats.
    pub fn active_splat_layer(&self) -> Option<usize> {
        self.active_layer
            .filter(|&layer| !self.document.layers()[layer].is_mesh())
    }

    /// Selected, hidden, locked and deleted splats.
    pub fn counts(&self) -> StateCounts {
        kept(&self.counts, || self.document.state_counts())
    }

    /// Selected, hidden and locked mesh faces.
    pub fn face_counts(&self) -> FaceCounts {
        kept(&self.face_counts, || self.document.face_counts())
    }
}

/// The value in `cell`, worked out the first time.
fn kept<T: Copy>(cell: &Cell<Option<T>>, work: impl FnOnce() -> T) -> T {
    let value = cell.get().unwrap_or_else(work);
    cell.set(Some(value));
    value
}

/// Where the app shows a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandPlace<'a> {
    /// As an item of this menu, in this group of it ("hide"). It runs with
    /// its defaults.
    Menu(Menu, &'a str),
    /// On the rail of commands, in this role's group, with a panel of its
    /// parameters.
    Panel(Role),
    /// Nowhere: its plugin has a panel of its own for it.
    Own,
}

/// What a command is ([`Command::about`]). Build it from
/// [`CommandAbout::new`] with `..`, so a field added later keeps its default.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CommandAbout<'a> {
    /// What it's known by among its plugin's commands: lowercase letters,
    /// digits, `-` and `_`, as "hide-selected". Recipes name it by this
    /// with the plugin's id before it ("gausswerk.edit-menu/hide-selected"),
    /// so it's the same in every version, whatever [`Self::name`] becomes.
    pub id: &'a str,
    /// Its name in menus and as a panel's title.
    pub name: &'a str,
    pub place: CommandPlace<'a>,
    /// Its place in its menu or on the rail, lower first.
    pub order: i32,
    /// The name of its icon, one of Phosphor's (<https://phosphoricons.com>):
    /// "arrows-in".
    pub icon: &'a str,
    /// The keys that run it, for one in a menu: a key after the modifiers
    /// held with it, as "h" or "ctrl+shift+a" (Ctrl is Cmd on a Mac). The
    /// first is the one menus show.
    pub shortcuts: &'a [&'a str],
    /// Also a button in the selection bar, its icon by name as
    /// [`Self::icon`]. `None` (the default): not there.
    pub selection_bar: Option<BarButton<'a>>,
    /// Tooltip: what it does, as a sentence with its full stop.
    pub description: &'a str,
    /// Tooltip of a panel's button that runs it: how it does it, and on
    /// what, in full sentences. Empty (the default):
    /// [`Self::description`] stands in.
    pub details: &'a str,
    /// What it's for and how to get the most out of it, for lists of
    /// features. Empty (the default): [`Self::description`] stands in.
    pub help: &'a str,
    /// Other words to find it by.
    pub keywords: &'a [&'a str],
}

impl<'a> CommandAbout<'a> {
    /// A command known by `id` and named `name`, shown at `place`, the
    /// rest at its defaults.
    pub const fn new(id: &'a str, name: &'a str, place: CommandPlace<'a>) -> Self {
        Self {
            id,
            name,
            place,
            order: i32::MAX,
            icon: "puzzle-piece",
            shortcuts: &[],
            selection_bar: None,
            description: "",
            details: "",
            help: "",
            keywords: &[],
        }
    }
}

/// The commands plugins registered, each known by its full id.
#[derive(Clone, Default)]
pub struct Commands {
    list: Vec<(String, Arc<dyn Command>)>,
}

impl Commands {
    /// Adds `command` of the plugin with id `plugin`.
    ///
    /// # Panics
    /// If the plugin has another command with its id.
    pub fn add(&mut self, plugin: &str, command: Arc<dyn Command>) {
        let id = format!("{plugin}/{}", command.about().id);
        assert!(self.get(&id).is_none(), "command {id} is registered twice");
        self.list.push((id, command));
    }

    /// Takes out the commands of the plugin with id `plugin`.
    pub fn remove(&mut self, plugin: &str) {
        self.list
            .retain(|(id, _)| id.split_once('/').is_none_or(|(p, _)| p != plugin));
    }

    /// Each with its full id ("gausswerk.decimate/decimate"), in the order
    /// they were registered.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Arc<dyn Command>)> {
        self.list.iter().map(|(id, command)| (id.as_str(), command))
    }

    /// The command whose full id is `id`.
    pub fn get(&self, id: &str) -> Option<&Arc<dyn Command>> {
        self.iter().find(|&(i, _)| i == id).map(|(_, c)| c)
    }

    /// The command `name` names, by its full id or by the part after the
    /// plugin's where only one has it, with its full id.
    pub fn find(&self, name: &str) -> Result<(&str, &Arc<dyn Command>), String> {
        let short = |id: &str| id.split_once('/').is_some_and(|(_, own)| own == name);
        let found: Vec<_> = self
            .iter()
            .filter(|&(id, _)| id == name || short(id))
            .collect();
        match found[..] {
            [one] => Ok(one),
            [] => Err(format!("there's no command {name}")),
            _ => {
                let ids: Vec<_> = found.iter().map(|&(id, _)| id).collect();
                Err(format!(
                    "{name} may be {}: give the full id",
                    ids.join(" or ")
                ))
            }
        }
    }
}

/// The values to run `command` with where `given` are given: the others are
/// its defaults. Or what's wrong with `given`: an unknown name, a value its
/// parameter doesn't take, or one that has no effect with the others.
pub fn command_values(command: &dyn Command, given: &ParamValues) -> Result<ParamValues, String> {
    param::resolve(command.params(), command.defaults(), given)
}

/// `command`'s values as `saved` by an earlier session, perhaps of another
/// version: what it no longer takes is at its default.
pub fn saved_values(command: &dyn Command, saved: &ParamValues) -> ParamValues {
    param::saved(command.params(), command.defaults(), saved)
}

/// What's wrong with how `command` declares itself, for a plugin's tests:
/// parameters without a default, defaults that aren't parameters or that
/// their parameters don't take.
pub fn command_problems(command: &dyn Command) -> Vec<String> {
    let mut problems = param::problems(command.params(), &command.defaults());
    if let CommandPlace::Panel(_) = command.about().place {
        for param in command.params() {
            if param.optional || matches!(param.kind, ParamKind::List { .. }) {
                problems.push(format!(
                    "`{}` is optional or a list, which the app's panels don't draw: \
                     give the command a panel of its own",
                    param.id
                ));
            }
        }
    }
    problems
}
