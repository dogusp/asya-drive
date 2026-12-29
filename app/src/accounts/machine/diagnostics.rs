//! "Save diagnostics" (DESIGN §9.5): the daemon prepares a report, the user reads it, and it is saved
//! where the user says.
//!
//! What is saved is what was shown: the report is saved by the id its texts came with, and a new one
//! is shown before it can be saved. One report is prepared at a time. The daemon keeps only the last
//! ones, so an older one that is still on its way could push out the one that is wanted.

use std::sync::Arc;

use asya_drive_ipc::{
    DaemonError,
    types::{DiagnosticsFile, ShowResult},
};

use super::{Call, CallError, Dialog, Effect, Machine, OTHER_VERSION, Offer, Page, Reply, message};
use crate::{
    accounts::{
        format::{Rounding, size},
        sealed::Sealed,
        states,
        view::{Action, Button, DiagnosticsRow, DiagnosticsView, DialogKind, DialogView},
    },
    text::details_from_outside,
};

/// Where the user wants the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// In the file at this address, which may not exist yet.
    At(String),
    /// Nowhere: the chooser was closed.
    Cancelled,
    /// Nobody knows: the desktop has no chooser.
    Unavailable,
}

/// The file a report is saved into, open for writing, and the folder it is in. Both are held open, so
/// that what is shown afterwards is this very file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ReportFile {
    /// The file.
    pub file: Sealed,
    /// Its folder.
    pub folder: Sealed,
    /// Its name.
    pub name: String,
    /// The path of its folder; `None` where that says nothing to the user, as in the Flatpak.
    pub path: Option<String>,
}

/// The way from **Save…** to a saved file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Nothing is under way.
    Rest,
    /// The desktop's chooser is open, for the question with this number.
    Choosing(u32),
    /// The file is being opened.
    Opening(u32),
    /// The daemon writes it: the call with this number.
    Writing(u64),
}

/// What the daemon prepared.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Prepared {
    id: String,
    /// Another number for each one.
    serial: u32,
    files: Arc<Vec<DiagnosticsFile>>,
}

/// What went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Trouble {
    text: &'static str,
    /// For **Show details**; empty for none.
    details: String,
}

impl Trouble {
    fn new(text: &'static str, code: &str, why: &str) -> Self {
        Self {
            text,
            details: details_from_outside(&format!("Asya Drive error: {code}\n{why}")),
        }
    }
}

/// The dialog "Save diagnostics".
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Report {
    /// The names of files, folders and accounts are wanted in it.
    names: bool,
    /// What shows. While another one is prepared it stays, and cannot be saved.
    prepared: Option<Prepared>,
    /// The call that prepares the next one, and whether with names.
    preparing: Option<(u64, bool)>,
    step: Step,
    trouble: Option<Trouble>,
}

impl Report {
    /// What **Show details** opens.
    pub(super) fn details(&self) -> String {
        self.trouble
            .as_ref()
            .map(|trouble| trouble.details.clone())
            .unwrap_or_default()
    }

    /// What the dialog shows.
    pub(super) fn view(&self) -> DialogView {
        let preparing = self.preparing.is_some();
        let files = self
            .prepared
            .as_ref()
            .map(|prepared| Arc::clone(&prepared.files))
            .unwrap_or_default();
        let (heading, spoken) = if preparing {
            ("Preparing…", "Preparing…".to_owned())
        } else if files.is_empty() {
            ("", String::new())
        } else {
            ("The archive holds:", holds(&files))
        };
        DialogView {
            kind: DialogKind::Diagnostics,
            title: "Save diagnostics".to_owned(),
            trouble: self
                .trouble
                .as_ref()
                .map_or("", |trouble| trouble.text)
                .to_owned(),
            details: self.details(),
            cancel: Button::new("Cancel", Action::CloseDialog),
            primary: if preparing || self.prepared.is_some() {
                Button::new("Save…", Action::SaveReport).busy(self.step != Step::Rest)
            } else {
                Button::new("Try again", Action::PrepareReport)
            },
            careful: true,
            diagnostics: DiagnosticsView {
                names: self.names,
                held: self.step != Step::Rest,
                preparing,
                heading: heading.to_owned(),
                spoken,
                rows: files
                    .iter()
                    .map(|file| DiagnosticsRow {
                        name: file.name.clone(),
                        size: size(file.size, Rounding::Nearest),
                    })
                    .collect(),
                serial: self.prepared.as_ref().map_or(0, |prepared| prepared.serial),
                files,
            },
            ..DialogView::default()
        }
    }
}

/// "The archive holds 2 files: version.txt and log.txt."
fn holds(files: &[DiagnosticsFile]) -> String {
    let names: Vec<&str> = files.iter().map(|file| file.name.as_str()).collect();
    match names.as_slice() {
        [] => String::new(),
        [one] => format!("The archive holds 1 file: {one}."),
        [first @ .., last] => format!(
            "The archive holds {} files: {} and {last}.",
            names.len(),
            first.join(", ")
        ),
    }
}

impl Machine {
    /// **Save diagnostics…** on the About tab.
    pub(super) fn open_diagnostics(&mut self) {
        if self.dialog.is_some() || self.page != Page::Settings || !self.online {
            return;
        }
        self.dialog = Some(Dialog::Diagnostics(Report {
            names: false,
            prepared: None,
            preparing: None,
            step: Step::Rest,
            trouble: None,
        }));
        self.prepare_report();
    }

    fn report(&mut self) -> Option<&mut Report> {
        match &mut self.dialog {
            Some(Dialog::Diagnostics(report)) => Some(report),
            _ => None,
        }
    }

    /// Has the daemon prepare a report as it is wanted now, unless it is at one.
    pub(super) fn prepare_report(&mut self) {
        let Some(names) = self
            .report()
            .filter(|report| report.preparing.is_none() && report.step == Step::Rest)
            .map(|report| report.names)
        else {
            return;
        };
        if let Some(request) = self.call(Call::PrepareDiagnostics(names))
            && let Some(report) = self.report()
        {
            report.preparing = Some((request, names));
            report.trouble = None;
        }
    }

    /// The box **Include file, folder and account names** was ticked or cleared.
    pub(super) fn include_names(&mut self, names: bool) {
        if let Some(report) = self.report()
            && report.step == Step::Rest
            && report.names != names
        {
            report.names = names;
            self.prepare_report();
        }
    }

    /// The daemon prepared a report, or could not.
    pub(super) fn report_prepared(&mut self, request: u64, result: Result<Reply, CallError>) {
        // One asked for by a dialog that has closed since is of no use.
        let Some((_, names)) = self
            .report()
            .and_then(|report| report.preparing)
            .filter(|(preparing, _)| *preparing == request)
        else {
            return;
        };
        let serial = self.next_question();
        let Some(report) = self.report() else { return };
        report.preparing = None;
        if report.names != names {
            // The box was changed meanwhile.
            self.prepare_report();
            return;
        }
        let trouble = match result {
            Ok(Reply::Diagnostics(preview)) => {
                report.prepared = Some(Prepared {
                    id: preview.id,
                    serial,
                    files: Arc::new(preview.files),
                });
                return;
            }
            Err(CallError::Lost) => return,
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => {
                self.dialog = Some(Dialog::Refused);
                return;
            }
            Err(CallError::Refused(error)) => Trouble::new(
                "Asya Drive couldn't prepare the report.",
                "diagnostics_not_prepared",
                &message(error),
            ),
            Ok(_) | Err(CallError::Unsupported) => Trouble::new(
                "The background service is another version and can't prepare a report for this \
                 window. It updates when you log out and back in.",
                "unsupported",
                OTHER_VERSION,
            ),
        };
        // What shows is not what was asked for.
        report.prepared = None;
        report.trouble = Some(trouble);
    }

    /// **Save…**: the desktop asks where.
    pub(super) fn save_report(&mut self) {
        let ready = self.report().is_some_and(|report| {
            report.step == Step::Rest && report.preparing.is_none() && report.prepared.is_some()
        });
        if !ready || !self.online {
            return;
        }
        let question = self.next_question();
        if let Some(report) = self.report() {
            report.step = Step::Choosing(question);
            report.trouble = None;
        }
        self.effects.push(Effect::ChooseReportPlace(question));
    }

    /// The dialog closes. The desktop's, which would then save nothing, closes with it. A report being
    /// written is written; the toast says how it ended.
    pub(super) fn close_report(&mut self) {
        let asks = self
            .report()
            .is_some_and(|report| matches!(report.step, Step::Choosing(_)));
        self.dialog = None;
        if asks {
            self.effects.push(Effect::CloseReportPlace);
        }
    }

    /// The user chose a place in the moment the dialog closed.
    fn report_dropped(&mut self) {
        self.toast("The diagnostics weren't saved: their window was closed.".to_owned());
    }

    /// The user chose where, for the question with this number.
    pub(super) fn report_place(&mut self, question: u32, place: Place) {
        let Some(report) = self
            .report()
            .filter(|report| report.step == Step::Choosing(question))
        else {
            if matches!(place, Place::At(_)) {
                self.report_dropped();
            }
            return;
        };
        report.step = Step::Rest;
        match place {
            Place::Cancelled => {}
            Place::Unavailable => {
                report.trouble = Some(Trouble::new(
                    "Asya Drive couldn't open your desktop's save dialog.",
                    "no_file_chooser",
                    "The FileChooser portal (org.freedesktop.portal.FileChooser) didn't open one. \
                     It comes with the package xdg-desktop-portal and the one for your desktop.",
                ));
            }
            Place::At(address) => {
                report.step = Step::Opening(question);
                self.effects.push(Effect::OpenReportFile(question, address));
            }
        }
    }

    /// The file for the report is open, or why it is not.
    pub(super) fn report_file(&mut self, question: u32, opened: Result<ReportFile, String>) {
        let Some(report) = self
            .report()
            .filter(|report| report.step == Step::Opening(question))
        else {
            if opened.is_ok() {
                self.report_dropped();
            }
            return;
        };
        report.step = Step::Rest;
        let file = match opened {
            Ok(file) => file,
            Err(why) => {
                report.trouble = Some(Trouble::new(
                    "Asya Drive can't write there. Choose another place.",
                    "diagnostics_place",
                    &why,
                ));
                return;
            }
        };
        let Some(id) = report.prepared.as_ref().map(|prepared| prepared.id.clone()) else {
            return;
        };
        if let Some(request) = self.call(Call::SaveDiagnostics(id, file))
            && let Some(report) = self.report()
        {
            report.step = Step::Writing(request);
        }
    }

    /// The daemon wrote the archive into `file`, or could not. The dialog may have closed meanwhile:
    /// the user chose the place, so it is said all the same.
    pub(super) fn report_saved(
        &mut self,
        request: u64,
        file: ReportFile,
        result: Result<Reply, CallError>,
    ) {
        let shows = self
            .report()
            .is_some_and(|report| report.step == Step::Writing(request));
        let why = match result {
            Ok(_) => {
                if shows {
                    self.dialog = None;
                }
                self.say(
                    "Diagnostics saved".to_owned(),
                    Some(Offer::Show(file)),
                    None,
                );
                return;
            }
            Err(CallError::Lost) => return,
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => {
                if shows || self.dialog.is_none() {
                    self.dialog = Some(Dialog::Refused);
                }
                return;
            }
            Err(CallError::Refused(DaemonError::UnknownCheck(_))) if shows => {
                self.report_forgotten();
                return;
            }
            Err(CallError::Refused(error)) => message(error),
            Err(CallError::Unsupported) => OTHER_VERSION.to_owned(),
        };
        if let Some(report) = self.report().filter(|_| shows) {
            report.step = Step::Rest;
            report.trouble = Some(Trouble::new(
                "Asya Drive couldn't save the report, and the file may be empty now. Try again, or \
                 choose another place.",
                "diagnostics_not_saved",
                &why,
            ));
        } else {
            self.toast("Asya Drive couldn't save the diagnostics".to_owned());
        }
    }

    /// The daemon does not hold the report any more. Another one is not saved unseen.
    fn report_forgotten(&mut self) {
        if let Some(report) = self.report() {
            report.step = Step::Rest;
            report.prepared = None;
        }
        self.prepare_report();
        if let Some(report) = self.report() {
            report.trouble = Some(Trouble {
                text: "The report had to be prepared again and isn't saved yet. Look at it, then \
                       save it.",
                details: String::new(),
            });
        }
    }

    /// **Show in folder** in the toast on screen.
    pub(super) fn show_saved(&mut self) {
        let file = match self.toasts.front().and_then(|said| said.offer.as_ref()) {
            Some(Offer::Show(file)) => file.clone(),
            _ => return,
        };
        // The toast has done its work.
        self.toasts.pop_front();
        self.effects.push(Effect::ShowReport(file));
    }

    /// What became of showing it.
    pub(super) fn report_shown(&mut self, file: &ReportFile, result: ShowResult) {
        let said = match (&file.path, result) {
            (None, ShowResult::Failed | ShowResult::Unknown) => Some((
                "Asya Drive couldn't open a file manager. The report is where you saved it."
                    .to_owned(),
                None,
            )),
            (path, result) => states::not_shown(
                result,
                &file.name,
                path.as_deref().unwrap_or_default(),
                false,
            ),
        };
        if let Some((text, copies)) = said {
            self.say(text, copies.map(Offer::Copy), None);
        }
    }
}
