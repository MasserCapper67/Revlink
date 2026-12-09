//! The system's file explorer, for choosing a folder or a picture. The
//! dialog runs on its own thread, so the launcher keeps drawing.

use eframe::egui;
use std::path::PathBuf;
use std::sync::mpsc;

/// What a chosen path is for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    GameDir,
    CardImport,
    CardExport,
    CardPicture,
}

#[derive(Default)]
pub struct Picker {
    rx: Option<mpsc::Receiver<(Target, Option<PathBuf>)>>,
    /// Set when the dialog could not open.
    pub error: Option<String>,
}

impl Picker {
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    /// Opens a folder chooser (or, with `file`, a picture chooser) starting at `start`.
    pub fn open(&mut self, ctx: &egui::Context, target: Target, file: bool, start: Option<PathBuf>) {
        if self.busy() {
            return;
        }
        self.error = None;
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name("file-dialog".into()).spawn(move || {
            let mut dialog = rfd::FileDialog::new();
            if let Some(dir) = start.filter(|d| d.is_dir()) {
                dialog = dialog.set_directory(dir);
            }
            let chosen = if file { dialog.add_filter("Pictures", &["png", "jpg", "jpeg", "webp"]).pick_file() } else { dialog.pick_folder() };
            let _ = tx.send((target, chosen));
            ctx.request_repaint();
        });
        if let Err(e) = spawned {
            self.rx = None;
            self.error = Some(format!("Could not open the file explorer: {e}"));
        }
    }

    /// The path the user chose, once the dialog has closed. A cancelled
    /// dialog gives nothing.
    pub fn take(&mut self) -> Option<(Target, PathBuf)> {
        let rx = self.rx.as_ref()?;
        match rx.try_recv() {
            Ok((target, path)) => {
                self.rx = None;
                path.map(|p| (target, p))
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                self.error = Some("The file explorer closed without an answer.".to_owned());
                None
            }
        }
    }
}
