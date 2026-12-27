//! Sandboxed panels: the host's side of the `panels` interface of
//! `wit/gausswerk.wit`. A plugin
//! describes its widgets as data (`view`); [`WasmPanel`] checks them, draws
//! them with egui (see `widget.rs`) and sends what the user did back as
//! events (`update`), then asks for the widgets again. A command's main
//! action is the app's to draw, from what `commands.action` says. Its marks in the
//! viewport (`overlay`) are data too; a section's handles among them are
//! dragged here, and the drags told to the plugin (`handle-moved`).

use std::rc::Rc;

use gw_plugin_api::egui::{Pos2, Rect};
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::{Document, ShaderColors};
use gw_plugin_api::{
    Answer, BarButton, CommandAction, EditorContext, OverlayContext, Panel, PanelAbout, PanelKind,
    RequestId, RunState, SectionRow, ToolContext, ViewInfo, egui,
};
use gw_plugin_kit::SurfacePicker;
use gw_plugin_kit::overlay::{HANDLE_REACH, across_screen, to_screen};

use crate::answer::{Asking, Caller, Pending};
use crate::registry::{Keywords, PanelSpec};
use crate::viewport::{HandleDrag, Mark, camera_of, draw_marks, point};
use crate::widget::{Event, Hearing, Images, Row, Typing, Widget, draw, draw_panel};
use crate::{CallError, Instance, Owner, host};

/// The most a panel's or tool's saved settings may take, in bytes; larger
/// ones aren't kept.
const MAX_SETTINGS: usize = 64 << 10;

/// `saved`, if it's small enough to keep; `owner` (a panel's title, a
/// tool's name) tags the warning if it isn't.
pub(crate) fn kept_settings(saved: String, owner: &str) -> Option<String> {
    if saved.len() > MAX_SETTINGS {
        log::warn!("{owner}: settings over {MAX_SETTINGS} bytes not kept");
        return None;
    }
    Some(saved)
}

/// What a cached view is for: the document state
/// ([`host::revision`]) and the plugin's [`Instance::changes`].
type Key = (u64, u64);

/// What a cached overlay is for: as a view, and the selection's color.
type OverlayKey = (Key, egui::Color32);

/// One of a component's panels.
pub(crate) struct WasmPanel {
    id: String,
    /// `id`, as what the instance keeps for it goes by.
    owner: Owner,
    title: String,
    description: String,
    help: String,
    keywords: Keywords,
    icon: &'static str,
    /// A page, a section or a command.
    kind: PanelKind,
    order: i32,
    /// The label and order of its button in the selection bar, if it has one.
    bar: Option<(String, i32)>,
    instance: Rc<Instance>,
    /// What the last `view` gave, checked: the widgets, or why they can't
    /// be shown.
    view: Result<Vec<Widget>, String>,
    /// `view`, asked for again when the document or the plugin changes.
    asking_view: Asking<Key, Result<Vec<Widget>, CallError>>,
    /// The view's images on the GPU.
    images: Images,
    /// What of the user's doing `update` is told, and when.
    hearing: Hearing,
    typing: Typing,
    /// The last `update`, until it has run.
    updating: Option<Pending<()>>,
    /// What the last `overlay` drew, checked: empty if it couldn't be
    /// drawn.
    overlay: Vec<Mark>,
    /// `overlay`'s answer: none keeps the marks drawn.
    asking_overlay: Asking<OverlayKey, Result<Option<Vec<Mark>>, CallError>>,
    /// The colors the plugin's calls for the panel set last: the app
    /// drops a panel's colors while it's closed, so they're set again when
    /// it opens.
    colors: Option<ShaderColors>,
    /// What its row says while it's closed, and its switches, as `row` last said.
    row: Row,
    /// `row`, asked for again when the document or the plugin changes.
    asking_row: Asking<Key, Result<Row, CallError>>,
    /// A command's main action, as `action` last said.
    action: Option<CommandAction>,
    /// `action`, asked for again when the document or the plugin changes.
    asking_action: Asking<Key, Result<Option<CommandAction>, CallError>>,
    /// The state ([`host::revision`]) of the document it was last drawn
    /// with, which `action` is about.
    drawn: u64,
    /// The handle being dragged, by its id, and where it was last told
    /// it's dragged to.
    dragging: Option<(u64, Vec3)>,
    /// The surface under the pointer while a handle is dragged.
    picker: SurfacePicker,
}

impl WasmPanel {
    /// `title` is the panel's (made unique by the caller), not necessarily
    /// the plugin's.
    pub(crate) fn new(info: &PanelSpec, title: String, instance: Rc<Instance>) -> Self {
        Self {
            id: info.id.clone(),
            owner: Owner::Panel(info.id.clone()),
            title,
            description: info.description.clone(),
            help: info.help.clone(),
            keywords: info.keywords.clone(),
            icon: info.icon,
            kind: info.kind,
            order: info.order,
            bar: info.bar.clone(),
            instance,
            view: Ok(Vec::new()),
            asking_view: Asking::default(),
            images: Images::default(),
            hearing: Hearing::default(),
            typing: Typing::default(),
            updating: None,
            overlay: Vec::new(),
            asking_overlay: Asking::default(),
            colors: None,
            row: Row::default(),
            asking_row: Asking::default(),
            action: None,
            asking_action: Asking::default(),
            drawn: 0,
            dragging: None,
            picker: SurfacePicker::default(),
        }
    }

    /// It, as the calls it makes name it.
    fn caller(&self) -> Caller {
        Caller::of(&self.owner, &self.title)
    }

    /// Sets the colors the plugin's calls for the panel set
    /// ([`Instance::keep_panel_colors`]) with the panel's context, so the
    /// app keeps them while it's open, and sets them again when it opens
    /// after the app dropped them. Another's colors replace them for good.
    fn show_colors(&mut self, ctx: &mut EditorContext<'_>) {
        if let Some(colors) = self.instance.panel_colors.borrow_mut().remove(&self.id) {
            ctx.set_splat_colors(colors.clone());
            self.colors = colors;
            return;
        }
        let Some(ours) = &self.colors else {
            return;
        };
        match ctx.splat_colors() {
            None => ctx.set_splat_colors(Some(ours.clone())),
            Some(shown) if shown != ours => self.colors = None,
            Some(_) => {}
        }
    }

    fn is_section(&self) -> bool {
        matches!(self.kind, PanelKind::Section(_))
    }

    fn key(&self, doc: &Document) -> Key {
        (host::revision(doc), self.instance.changes.get())
    }

    /// For a section: asks for what its row says again if it's out of
    /// date, and takes the answer once it has come.
    fn refresh_row(&mut self, doc: &Document) {
        if !self.is_section() || self.instance.broken().is_some() {
            return;
        }
        let key = self.key(doc);
        let ask = || self.instance.ask_row(&self.id);
        self.asking_row.ask_for(key, ask);
        match self.asking_row.answer() {
            Some(Ok(row)) => self.row = row,
            Some(Err(CallError::Plugin(e))) => {
                log::warn!("{}: row not shown: {e}", self.title);
                self.row = Row::default();
            }
            Some(Err(CallError::Trapped(_))) => self.row = Row::default(),
            None => {}
        }
    }

    /// For a command: asks for its main action again if it's out of date,
    /// and takes the answer once it has come.
    fn refresh_action(&mut self, doc: &Document) {
        if !matches!(self.kind, PanelKind::Command(_)) {
            return;
        }
        self.drawn = host::revision(doc);
        let key = self.key(doc);
        let ask = || self.instance.ask_action(&self.id);
        self.asking_action.ask_for(key, ask);
        match self.asking_action.answer() {
            Some(Ok(action)) => self.action = action,
            Some(Err(e)) => {
                log::warn!("{}: action not shown: {e}", self.title);
                self.action = None;
            }
            None => {}
        }
    }

    /// Tells the plugin what's to be told now of `events` and of a move held
    /// back ([`Hearing::next`]), if anything: whether there was. The edits it
    /// asks for are made by its frame hook, later in the frame.
    fn tell(&mut self, events: Vec<Event>) -> bool {
        self.updating.take_if(|update| update.try_take().is_some());
        let events = self.hearing.next(events, self.updating.is_some());
        for event in &events {
            self.update(event);
        }
        !events.is_empty()
    }

    /// Tells the plugin of the move held back, if any: before a call that goes
    /// by it.
    fn tell_held(&mut self) {
        if let Some(event) = self.hearing.held() {
            self.update(&event);
        }
    }

    fn update(&mut self, event: &Event) {
        let updating = (self.instance).ask_update(&self.caller(), &self.id, event);
        self.updating = Some(updating);
    }

    /// Asks for the view again if it's out of date (kept until the
    /// document or the plugin changes, so an idle panel costs no calls),
    /// and takes the answer once it has come.
    fn refresh(&mut self, ui: &egui::Ui, doc: &Document) {
        let key = self.key(doc);
        let mut asked = false;
        // The closure borrows only the fields it uses (`instance`, `id`,
        // `asked`), so `asking_view` can be borrowed mutably meanwhile.
        let ask = || {
            asked = true;
            self.instance.ask_view(&self.id)
        };
        self.asking_view.ask_for(key, ask);
        if asked {
            // The view may change what the overlay shows (the example
            // counts in it), and an overlay asked before it would be made
            // before it: ask again (when the viewport is next drawn), after
            // it. The plugin's thread makes calls in the order asked.
            self.asking_overlay.again();
        }
        let Some(answer) = self.asking_view.answer() else {
            return;
        };
        self.view = answer.map_err(|e| e.to_string());
        match &mut self.view {
            Ok(widgets) => {
                self.typing.keep(ui.ctx(), widgets);
                self.images.update(ui.ctx(), &self.title, widgets);
            }
            Err(_) => self.images = Images::default(),
        }
    }
}

impl Panel for WasmPanel {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: self.kind,
            order: self.order,
            icon: self.icon,
            description: &self.description,
            help: &self.help,
            keywords: self.keywords.kept(),
            ..PanelAbout::new(&self.id, &self.title)
        }
    }

    fn row(&self, _ctx: &EditorContext<'_>) -> SectionRow {
        SectionRow {
            summary: self.row.summary.clone(),
            edited: self.row.edited,
            resettable: self.row.resettable,
        }
    }

    fn row_ui(&mut self, ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {
        if self.row.switches.is_empty() || self.instance.broken().is_some() {
            return;
        }
        // The app greys them out while edits can't be made.
        let mut events = Vec::new();
        ui.spacing_mut().item_spacing.x = 2.0;
        draw(ui, &mut self.row.switches, &self.images, &mut events);
        self.tell(events);
    }

    fn reset(&mut self, _ctx: &mut EditorContext<'_>) {
        self.tell_held();
        self.instance.ask_reset(&self.caller(), &self.id);
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        if let Some(why) = self.instance.broken() {
            ui.label(egui::RichText::new(format!("The plugin stopped: {why}")).weak());
            return;
        }
        self.show_colors(ctx);
        self.instance.previews.panel_shown(&self.id);
        self.refresh(ui, ctx.document());
        self.refresh_action(ctx.document());
        // Collected while drawing and sent afterwards: drawing borrows the
        // widgets, which an answer from the plugin replaces.
        let mut events = Vec::new();
        match &mut self.view {
            Ok(widgets) => {
                // Events may ask for edits, which can't be made while one is
                // under way.
                let images = &self.images;
                let hears = self.instance.previews.hears(&self.owner, ctx);
                let why_not = ctx.why_no_edit().filter(|_| !hears);
                // Others' rows follow a section's.
                let draw = match self.kind {
                    PanelKind::Section(_) => draw,
                    _ => draw_panel,
                };
                let shown = ui.add_enabled_ui(why_not.is_none(), |ui| {
                    draw(ui, widgets, images, &mut events);
                });
                if let Some(why) = why_not {
                    shown.response.on_disabled_hover_text(why);
                }
            }
            Err(message) => {
                ui.colored_label(ui.visuals().error_fg_color, message.as_str());
            }
        }
        self.typing.hear(&events);
        if !self.tell(events) {
            return;
        }
        // Asked for now rather than next frame, after the events.
        self.refresh(ui, ctx.document());
        self.refresh_action(ctx.document());
    }

    fn selection_bar(&self, ctx: &EditorContext<'_>) -> Option<BarButton<'_>> {
        let (label, order) = self.bar.as_ref()?;
        let fits = ctx.target().selected > 0 && self.instance.broken().is_none();
        fits.then(|| BarButton {
            label,
            order: *order,
            ..BarButton::new(self.icon)
        })
    }

    fn action(&self, ctx: &EditorContext<'_>) -> Option<CommandAction> {
        if self.instance.broken().is_some() {
            return None;
        }
        let mut action = self.action.clone()?;
        // Asked right after Update undid the result: whether it can run on
        // that document isn't known until the plugin runs it, which fails
        // if it can't.
        if host::revision(ctx.document()) != self.drawn {
            action.why_not = None;
        }
        Some(action)
    }

    fn run_action(&mut self, _ctx: &mut EditorContext<'_>) {
        self.tell_held();
        self.instance.ask_run(&self.caller(), &self.id);
    }

    fn run_state(&self) -> RunState {
        self.instance.run_state(&self.owner)
    }

    fn viewport_overlay(&mut self, ctx: &OverlayContext<'_>) {
        // Every frame a document is shown, open or not: where a section's
        // closed row learns what to say.
        self.refresh_row(ctx.document());
        if self.instance.broken().is_some() {
            return;
        }
        // A move held back goes on even if the panel was closed since.
        self.tell(Vec::new());
        let key = (self.key(ctx.document()), ctx.selection_color());
        let ppp = ctx.painter().ctx().pixels_per_point();
        let camera = camera_of(ctx.view(), ctx.rect(), ppp, ctx.selection_color());
        let ask = || self.instance.ask_overlay(&self.id, camera);
        self.asking_overlay.ask_for(key, ask);
        match self.asking_overlay.answer() {
            Some(Ok(Some(marks))) => self.overlay = marks,
            Some(Ok(None)) | None => {}
            Some(Err(CallError::Plugin(e))) => {
                log::warn!("{}: overlay not drawn: {e}", self.title);
                self.overlay.clear();
            }
            // Trapped: the panel says so.
            Some(Err(CallError::Trapped(_))) => self.overlay.clear(),
        }
        let at = (&ctx.view(), ctx.rect());
        draw_marks(&self.overlay, ctx.painter(), ctx.scene(), at);
    }

    /// Drags the handles the section's overlay drew (`painter.scene-handle`):
    /// a press on one starts a drag, which follows the surface under the
    /// pointer, else the plane facing the camera through where the handle
    /// was; the plugin hears of the press, each move and the let-go.
    fn handles(&mut self, ctx: &mut ToolContext<'_>) -> bool {
        if !self.is_section() || self.instance.broken().is_some() {
            self.dragging = None;
            return false;
        }
        // Closed too: its handles show then.
        self.instance.previews.panel_shown(&self.id);
        let (pointer, pressed, down) = ctx.ui().input(|i| {
            (
                i.pointer.latest_pos(),
                // Alt + press belongs to the camera.
                i.pointer.primary_pressed() && !i.modifiers.alt,
                i.pointer.primary_down(),
            )
        });
        let (view, rect) = (ctx.view(), ctx.response().rect);
        let Some((id, from)) = self.dragging else {
            // Edits held back (a job runs): the handles show, but don't move.
            let hears = self.instance.previews.hears(&self.owner, ctx);
            if !hears || !ctx.response().hovered() {
                return false;
            }
            let Some((id, at)) =
                pointer.and_then(|pos| handle_under(&self.overlay, &view, rect, pos))
            else {
                return false;
            };
            if pressed {
                self.picker.reset();
                self.dragging = Some((id, at));
                let drag = HandleDrag {
                    id,
                    at,
                    started: true,
                    done: false,
                };
                self.instance
                    .ask_handle_moved(&self.caller(), &self.id, drag);
            }
            return true;
        };
        let _ = self.picker.update(ctx);
        let across = || pointer.and_then(|pos| across_screen(&view, rect, pos, from));
        let at = self.picker.hover().or_else(across).unwrap_or(from);
        let done = !down;
        if at != from || done {
            self.dragging = Some((id, at));
            let drag = HandleDrag {
                id,
                at,
                started: false,
                done,
            };
            self.instance
                .ask_handle_moved(&self.caller(), &self.id, drag);
        }
        if done {
            self.dragging = None;
            self.picker.reset();
        }
        true
    }

    fn answered(&mut self, id: RequestId, answer: Answer, _ctx: &mut EditorContext<'_>) {
        self.picker.answered(id, &answer);
    }

    fn save_settings(&self) -> Option<String> {
        let saved = self.instance.saved_settings(&self.owner)?;
        kept_settings(saved, &self.title)
    }

    fn load_settings(&mut self, saved: &str) {
        // A trap is logged, and switches the plugin off.
        self.instance.load_settings(&self.id, saved);
    }
}

/// The handle among `marks` within reach of `pos` and nearest it (the one
/// drawn last, so on top, if several are as near): its id and where it is.
fn handle_under(marks: &[Mark], view: &ViewInfo, rect: Rect, pos: Pos2) -> Option<(u64, Vec3)> {
    let handles = marks.iter().rev().filter_map(|mark| match mark {
        Mark::Handle(handle) => Some(handle),
        _ => None,
    });
    handles
        .filter_map(|handle| {
            let at = point(handle.at);
            let d = to_screen(view, rect, at)?.distance(pos);
            (d <= handle.radius.max(HANDLE_REACH)).then_some((d, handle.id, at))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, id, at)| (id, at))
}
