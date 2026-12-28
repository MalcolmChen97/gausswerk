//! Calls the code must not make, a lint each, so that an exception for one allows no other:
//! [`CALLS`] has them all.

use clippy_utils::diagnostics::span_lint_and_help;
use dylint_linting::{declare_lint, impl_lint_pass};
use rustc_hir::Expr;
use rustc_hir::def::DefKind;
use rustc_hir::def_id::DefId;
use rustc_lint::{LateContext, LateLintPass, Lint, LintPass, LintStore};
use rustc_middle::ty;

declare_lint! {
    /// ### What it does
    /// Finds `std::thread::spawn` and `std::thread::scope`.
    ///
    /// ### Why
    /// The web has no such threads.
    ///
    /// ### Instead
    /// `gw_threads::spawn` for background work, rayon for parallel loops. Code only the
    /// desktop runs says so in an `#[expect(std_thread, reason = "..")]`.
    pub STD_THREAD,
    Warn,
    "a thread of std's, which the web doesn't have",
}

declare_lint! {
    /// ### What it does
    /// Finds `std::sync::mpsc::Receiver::recv_timeout`.
    ///
    /// ### Why
    /// It reads std's clock, which panics on the web.
    ///
    /// ### Instead
    /// Wait on a `gw_threads::queue`'s bell, or poll `try_recv`.
    ///
    /// `std::time::Instant::now` panics there too, and isn't looked for: tests and timing
    /// logs call it in dozens of places, each of which would need an `#[expect]`.
    pub STD_RECV_TIMEOUT,
    Warn,
    "a wait by std's clock, which panics on the web",
}

declare_lint! {
    /// ### What it does
    /// Finds `transform_gizmo_egui::GizmoExt::interact`.
    ///
    /// ### Why
    /// It puts a widget under the cursor every frame, which steals the viewport's drags.
    ///
    /// ### Instead
    /// `gw_plugin_kit::gizmo::interact`.
    pub GIZMO_STEALS_DRAGS,
    Warn,
    "a gizmo's own `interact`, which steals the viewport's drags",
}

declare_lint! {
    /// ### What it does
    /// Finds `egui::Ui::color_edit_button_rgb`.
    ///
    /// ### Why
    /// It takes linear light, and the app's colors are display values.
    ///
    /// ### Instead
    /// `gw_plugin_kit::form`'s color, or `color_edit_button_srgb`.
    pub LINEAR_COLOR_BUTTON,
    Warn,
    "a color button in linear light, for colors that are display values",
}

declare_lint! {
    /// ### What it does
    /// Finds `wgpu::Adapter::request_device`.
    ///
    /// ### Why
    /// Tests share one device per test binary: NVIDIA's driver deadlocks on devices created
    /// side by side.
    ///
    /// ### Instead
    /// `gw_gpu::testing::device()`, or the app tests' `shared_gpu()`.
    pub OWN_GPU_DEVICE,
    Warn,
    "a GPU device beside the one the tests share",
}

struct Calls;

impl_lint_pass!(Calls => [
    STD_THREAD,
    STD_RECV_TIMEOUT,
    GIZMO_STEALS_DRAGS,
    LINEAR_COLOR_BUTTON,
    OWN_GPU_DEVICE,
]);

pub fn register(store: &mut LintStore) {
    store.register_lints(&Calls.get_lints());
    store.register_late_lint_pass(Box::new(|_| Box::new(Calls)));
}

/// A function no code may call.
struct Call {
    lint: &'static Lint,
    krate: &'static str,
    /// The type or trait it's a method of, or the module at its crate's root it's in.
    of: &'static str,
    name: &'static str,
    why: &'static str,
    instead: &'static str,
}

const NO_THREADS: &str = "the web has no threads of std's";

const CALLS: [Call; 6] = [
    Call {
        lint: STD_THREAD,
        krate: "std",
        of: "thread",
        name: "spawn",
        why: NO_THREADS,
        instead: "use `gw_threads::spawn` for background work, rayon for parallel loops",
    },
    Call {
        lint: STD_THREAD,
        krate: "std",
        of: "thread",
        name: "scope",
        why: NO_THREADS,
        instead: "write parallel loops with rayon",
    },
    Call {
        lint: STD_RECV_TIMEOUT,
        krate: "std",
        of: "Receiver",
        name: "recv_timeout",
        why: "this reads std's clock, which panics on the web",
        instead: "wait on a `gw_threads::queue`'s bell, or poll `try_recv`",
    },
    Call {
        lint: GIZMO_STEALS_DRAGS,
        krate: "transform_gizmo_egui",
        of: "GizmoExt",
        name: "interact",
        why: "this puts a widget under the cursor every frame, which steals the viewport's drags",
        instead: "use `gw_plugin_kit::gizmo::interact`",
    },
    Call {
        lint: LINEAR_COLOR_BUTTON,
        krate: "egui",
        of: "Ui",
        name: "color_edit_button_rgb",
        why: "this takes linear light, and the app's colors are display values",
        instead: "use `gw_plugin_kit::form`'s color, or `color_edit_button_srgb`",
    },
    Call {
        lint: OWN_GPU_DEVICE,
        krate: "wgpu",
        of: "Adapter",
        name: "request_device",
        why: "NVIDIA's driver deadlocks on devices created side by side, as tests would",
        instead: "use the test binary's one device: `gw_gpu::testing::device()`, or the app \
                  tests' `shared_gpu()`",
    },
];

impl<'tcx> LateLintPass<'tcx> for Calls {
    fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
        let Some(called) = crate::function_named(cx, expr) else {
            return;
        };
        if let Some(call) = CALLS.iter().find(|call| call.is(cx, called)) {
            span_lint_and_help(cx, call.lint, expr.span, call.why, None, call.instead);
        }
    }
}

impl Call {
    fn is(&self, cx: &LateContext<'_>, called: DefId) -> bool {
        let tcx = cx.tcx;
        if tcx.item_name(called).as_str() != self.name
            || tcx.crate_name(called.krate).as_str() != self.krate
        {
            return false;
        }
        if tcx.def_kind(called) == DefKind::Fn {
            return crate::in_module(cx, called, self.krate, self.of);
        }
        let of = tcx.parent(called);
        let of = match tcx.def_kind(of) {
            DefKind::Impl { .. } => {
                match tcx
                    .type_of(of)
                    .instantiate_identity()
                    .skip_norm_wip()
                    .kind()
                {
                    ty::Adt(adt, _) => adt.did(),
                    _ => return false,
                }
            }
            _ => of,
        };
        tcx.item_name(of).as_str() == self.of
    }
}
