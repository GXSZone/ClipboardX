//! Ditto migration driver for the storage page: runs the incremental import step by step on the
//! background executor and reports progress after each bounded batch.

use std::path::PathBuf;

use cbx_config::t;
use cbx_domain::{ClipboardXError, DittoImportStats, DittoImportStep, SettingsTab};
use cbx_ipc::host::UiEvent;
use gpui_kit::Context;

use super::SettingsView;

impl SettingsView {
    /// Drives an incremental Ditto import one bounded step at a time on the background executor,
    /// showing progress after each step. The import keeps running if the settings view closes.
    pub(super) fn run_ditto_import(&mut self, path: PathBuf, cx: &mut Context<'_, Self>) {
        if self.storage.ditto_importing {
            return;
        }
        self.storage.ditto_importing = true;
        self.storage.status = Some((t!("settings.storage.ditto_importing").into_owned(), false));
        cx.notify();

        let history = self.host.history();
        let modal_guard = self.host.shell().enter_modal_dialog();
        cx.spawn(async move |this, cx| {
            let _modal_guard = modal_guard;
            let opened = cx
                .background_executor()
                .spawn(async move { history.begin_ditto_import(&path) })
                .await;
            let outcome = match opened {
                Ok(mut run) => loop {
                    let (returned, step) = cx
                        .background_executor()
                        .spawn(async move {
                            let step = run.step();
                            (run, step)
                        })
                        .await;
                    run = returned;
                    match step {
                        Ok(DittoImportStep::Progress { processed, total }) => {
                            let _ = this.update(cx, |view, cx| {
                                view.storage.status = Some((
                                    t!(
                                        "settings.storage.ditto_import_progress",
                                        processed = processed,
                                        total = total
                                    )
                                    .into_owned(),
                                    false,
                                ));
                                cx.notify();
                            });
                        }
                        Ok(DittoImportStep::Finished(stats)) => break Ok(stats),
                        Err(err) => break Err(err),
                    }
                },
                Err(err) => Err(err),
            };
            let _ = this.update(cx, |view, cx| view.finish_ditto_import(outcome, cx));
        })
        .detach();
    }

    fn finish_ditto_import(
        &mut self,
        result: Result<DittoImportStats, ClipboardXError>,
        cx: &mut Context<'_, Self>,
    ) {
        self.storage.ditto_importing = false;
        // Always refresh metrics and history UI even on mid-stream errors because earlier
        // groups or records may already have been committed into SQLite.
        self.refresh_tab_metrics(SettingsTab::StorageBackup);
        self.host.shell().notify_ui(UiEvent::HistoryUpdated);
        match result {
            Ok(stats) => {
                let msg = if stats.skipped_unsupported > 0 {
                    t!(
                        "settings.storage.ditto_import_ok_unsupported",
                        imported = stats.imported_items,
                        groups = stats.groups_created,
                        skipped = stats.skipped_duplicates,
                        unsupported = stats.skipped_unsupported
                    )
                    .into_owned()
                } else {
                    t!(
                        "settings.storage.ditto_import_ok",
                        imported = stats.imported_items,
                        groups = stats.groups_created,
                        skipped = stats.skipped_duplicates
                    )
                    .into_owned()
                };
                self.set_storage_feedback(msg, false, false, cx);
            }
            Err(err) => self.set_storage_feedback(err.to_string(), true, false, cx),
        }
    }
}
