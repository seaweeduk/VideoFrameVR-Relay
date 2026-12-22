//! Only an explicit send reads the logs for upload. Local exports use the same plain text.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use rune::{FileDialogOptions, Tx};

use super::State;
use crate::text;

pub enum LogStatus {
    Idle,
    Working(&'static str),
    Done(String),
    Failed(&'static str),
}

impl LogStatus {
    pub fn busy(&self) -> bool {
        matches!(self, Self::Working(_))
    }
}

impl State {
    pub fn send_logs(&mut self) {
        if self.logs.busy() || self.report_code.is_some() {
            return;
        }
        let Some(relay) = self.relay.upgrade() else {
            return;
        };
        self.logs = LogStatus::Working("Sending report…");
        let app = self.app.clone();
        let runtime = relay.runtime_handle();
        let read = runtime.spawn_blocking(move || relay.diagnostics());
        runtime.spawn(async move {
            let result = match read.await {
                Ok(Ok(log)) => crate::upload::send(log)
                    .await
                    .map_err(|_| text::SEND_FAILED),
                _ => Err(text::READ_FAILED),
            };
            app.update(move |s, _| match result {
                Ok(code) => {
                    s.report_code = Some(code);
                    s.logs = LogStatus::Done(text::REPORT_SENT.into());
                }
                Err(message) => s.logs = LogStatus::Failed(message),
            });
        });
    }

    pub fn copy_report_code(&mut self, tx: &mut Tx) {
        if self.logs.busy() {
            return;
        }
        let Some(code) = &self.report_code else {
            return;
        };
        self.logs = LogStatus::Working("Copying code…");
        tx.copy_then(code, |s: &mut State, result, _| {
            s.logs = match result {
                Ok(()) => LogStatus::Done("Report code copied.".into()),
                Err(_) => LogStatus::Failed(text::COPY_FAILED),
            };
        });
    }

    pub fn save_logs(&mut self, tx: &mut Tx) {
        if self.logs.busy() {
            return;
        }
        self.logs = LogStatus::Working("Choosing where to save the report…");
        let options = FileDialogOptions {
            title: "Save Relay report".into(),
            file_name: Some("relay-report.txt".into()),
            add_to_recent: false,
            ..FileDialogOptions::default()
        }
        .filter("Plain text", &["txt"]);
        tx.save_file(options, |s: &mut State, chosen, _| match chosen {
            Ok(Some(path)) => s.save_report(path),
            Ok(None) => s.logs = LogStatus::Idle,
            Err(_) => s.logs = LogStatus::Failed(text::SAVE_DIALOG_FAILED),
        });
    }

    fn save_report(&mut self, path: PathBuf) {
        let Some(relay) = self.relay.upgrade() else {
            return;
        };
        self.logs = LogStatus::Working("Saving report…");
        let app = self.app.clone();
        relay.runtime_handle().spawn_blocking(move || {
            let log = relay.diagnostics();
            drop(relay);
            let status = match log {
                Err(_) => LogStatus::Failed(text::READ_FAILED),
                Ok(log) => match save(&path, &log) {
                    Ok(()) => LogStatus::Done(text::report_saved(&path)),
                    Err(_) => LogStatus::Failed(text::SAVE_FAILED),
                },
            };
            app.update(move |s, _| s.logs = status);
        });
    }

    pub fn open_logs(&mut self, tx: &mut Tx) {
        if self.logs.busy() {
            return;
        }
        if let Some(relay) = self.relay.upgrade() {
            let folder = relay.folder().join("logs");
            // The desktop only confirms queuing the request. Show the path as a fallback.
            let _ = tx.open_path(&folder);
            self.logs = LogStatus::Done(text::logs_folder(&folder));
        }
    }
}

fn save(path: &Path, log: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?
        .write_all(log)
}
