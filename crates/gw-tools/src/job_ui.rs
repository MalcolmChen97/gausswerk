//! Showing a panel's background job.

use gw_plugin_api::egui;
use gw_plugin_api::{JobHandle, JobOutcome};

/// A panel's background job and the message about how the last one went.
#[derive(Default)]
pub(crate) struct PanelJob {
    running: Option<JobHandle>,
    pub status: String,
}

impl PanelJob {
    /// Follows a job that was just started.
    pub fn start(&mut self, handle: JobHandle) {
        self.status.clear();
        self.running = Some(handle);
    }

    /// While the job runs: shows its progress with a Cancel button and
    /// returns `true`. Once it has ended, keeps its message in `status`.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> bool {
        let Some(handle) = &self.running else {
            return false;
        };
        match handle.outcome() {
            None => {
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        handle.cancel();
                    }
                    ui.add(
                        egui::ProgressBar::new(handle.fraction())
                            .show_percentage()
                            .animate(true),
                    );
                });
                true
            }
            Some(outcome) => {
                self.status = match outcome {
                    JobOutcome::Done(message) | JobOutcome::Failed(message) => message,
                    JobOutcome::Cancelled => "Cancelled.".into(),
                };
                self.running = None;
                false
            }
        }
    }
}
