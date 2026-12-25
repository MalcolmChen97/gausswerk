//! The calls menu items make.

use super::{Instance, Reply, Running};
use crate::answer::Caller;
use crate::{CallError, allowing, allowing_shows};

impl Instance {
    /// Runs menu item `id`, which can't edit if it's `view_only`, for a paste of
    /// `pasted` if given; `deliver` gets its reply.
    pub(crate) fn run_menu_item(
        &self,
        id: &str,
        view_only: bool,
        pasted: Option<String>,
        deliver: impl FnOnce(Result<Reply, CallError>) + Send + 'static,
    ) {
        let id = id.to_owned();
        let call = move |Running { store, menus, .. }: &mut Running, doc| {
            let menus = menus.as_ref().expect("only menus' plugins have menu items");
            let run = |store: &mut _| {
                crate::requests::by_the_user(store, |store| {
                    crate::engine::now(menus.call_run_menu_item(store, &id, doc))
                })
            };
            store.data_mut().app.pasted = pasted;
            let ran = match view_only {
                true => allowing_shows(store, run),
                false => allowing(store, run),
            };
            store.data_mut().app.pasted = None;
            ran
        };
        self.call_editing(call, deliver);
    }

    /// Runs menu item `id`, and sends the answer to the frame hook;
    /// `label` tags a failure.
    pub(crate) fn ask_menu_item(
        &self,
        label: &str,
        id: &str,
        view_only: bool,
        pasted: Option<String>,
    ) {
        // What it asks the GPU for is asked by the frame hook: a menu item
        // gets no answers.
        let answers = match view_only {
            true => &self.shows,
            false => &self.answers,
        };
        self.run_menu_item(
            id,
            view_only,
            pasted,
            answers.deliver(&Caller::menu_item(label), false),
        );
    }
}
