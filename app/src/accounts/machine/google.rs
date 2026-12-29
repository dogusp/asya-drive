//! A Google account's own things (DESIGN §18): which service an account is added of, the client the
//! user makes at Google and gives to Asya Drive, what stands on Google's page, and the project whose
//! API is off.
//!
//! - **The window holds no secret.** A file or a typed text is handed to the daemon as a [`Sealed`]
//!   one, and what comes back is a *draft*: a number for a client the daemon keeps while this
//!   connection lasts. The sealed file leaves the machine with the call.
//! - **One question at a time.** Only the answer to the last file or text given counts. A draft that
//!   comes too late is dropped at the daemon.
//! - **A good client is kept until there is a better one.** A file that can't be used changes nothing
//!   about the client before it.
//! - **Leaving forgets.** When neither the add-account flow nor the dialog that changes a client
//!   shows, its draft is dropped.

use asya_drive_ipc::{
    DaemonError,
    types::{
        ClientCheck, ClientDraft, ClientFileProblem, ClientIdProblem, ClientSecretProblem,
        GooglePage, PROVIDER_GOOGLE, PROVIDER_ONEDRIVE, SignInError, TreeProblem, codes,
    },
};

use super::{
    Account, Attempt, Call, CallError, Dialog, Effect, Machine, OTHER_VERSION, Page, Purposes,
    Reply, Stage, message,
};
use crate::{
    accounts::{
        format::Clock,
        open::GoogleAddress,
        sealed::Sealed,
        service::Service,
        states,
        view::{
            Action, Button, ClientFocus, ClientOwner, DialogKind, DialogView, GoogleView, Line,
            Look, ServiceRow, ServicesView, SignInStage, SwitchOnView,
        },
        words::google::{self, TypedId},
    },
    text::{details_from_outside, from_outside, isolated},
};

/// What the user did in the desktop's file chooser, or dropped on the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientFile {
    /// Gave a file, which nobody has read yet.
    Given(Sealed),
    /// Gave one the system refuses to open, for this reason.
    Unreadable(String),
    /// Closed the chooser.
    Cancelled,
    /// Nothing: the desktop has no chooser.
    Unavailable,
}

/// A client the daemon keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Draft {
    /// Names it to the daemon.
    id: String,
    client_id: String,
    project: Option<String>,
    /// It came from the two fields, so it is gone once they change.
    typed: bool,
}

/// Why there is no client, or why the one before stayed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Trouble {
    /// What is wrong with the file, and its details.
    File(ClientFileProblem, String),
    /// The daemon could not look at the fields, and the details.
    Unchecked(String),
    /// The daemon forgot the client.
    Lost,
}

/// A client being given: on the page of the add-account flow, or in the dialog that changes one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a fact of its own about the page or its fields, not a step of one state"
)]
pub(super) struct ClientForm {
    draft: Option<Draft>,
    trouble: Option<Trouble>,
    /// The text of the ID field, when it is an ID: nothing else is kept.
    id: String,
    /// What the window itself saw in that field.
    seen: Option<ClientIdProblem>,
    id_problem: Option<ClientIdProblem>,
    secret_problem: Option<ClientSecretProblem>,
    /// The question whose answer counts.
    asking: Option<u64>,
    /// The sign-in was wanted before the answer came.
    starts: bool,
    /// The sign-in was wanted: an empty field says so now.
    wanted: bool,
    /// Counts up when the fields are to be emptied.
    wiped: u32,
    /// The pages of the first and the third task were opened.
    made: bool,
    switched: bool,
    /// The user came back to give another client.
    changing: bool,
    /// The desktop's file chooser is open.
    choosing: bool,
}

impl ClientForm {
    /// The daemon went away, and its drafts with it.
    pub(super) fn disconnected(&mut self) {
        if self.draft.take().is_some() {
            self.trouble = Some(Trouble::Lost);
        }
        self.asking = None;
        self.starts = false;
        self.choosing = false;
    }

    /// The ID of the client that would be used.
    fn client_id(&self) -> &str {
        self.draft
            .as_ref()
            .map_or(self.id.as_str(), |draft| &draft.client_id)
    }

    fn result(&self) -> Line {
        let kept = if self.draft.is_some() {
            " Asya Drive keeps the client you chose before."
        } else {
            ""
        };
        match (&self.trouble, &self.draft) {
            _ if self.asking.is_some() => Line::new(Look::Checking, "Checking…"),
            (Some(Trouble::File(problem, _)), _) => Line::new(
                Look::Error,
                format!("{}{kept}", google::file_problem(*problem)),
            ),
            (Some(Trouble::Unchecked(_)), _) => Line::new(
                Look::Error,
                "Asya Drive couldn't check this client. Close the window and open it again.",
            ),
            (Some(Trouble::Lost), _) => Line::new(Look::Error, google::GIVE_AGAIN),
            (None, Some(draft)) => Line::new(Look::Good, google::ready(&draft.client_id)),
            (None, None) => Line::default(),
        }
    }

    /// What stands under the ID field, and under the secret's.
    fn problems(&self) -> (&'static str, &'static str) {
        let id = self
            .id_problem
            .filter(|problem| self.wanted || *problem != ClientIdProblem::Empty)
            .map_or("", google::id_problem);
        let secret = self
            .secret_problem
            .filter(|problem| self.wanted || *problem != ClientSecretProblem::Empty)
            .map_or("", google::secret_problem);
        (id, secret)
    }
}

/// Whether an error of a sign-in that changes only the secret is said in its form: the secret was not
/// taken, or could not be tried.
fn said_in_form(error: &SignInError) -> bool {
    is_the_secret(error) || google::not_tried(error).is_some()
}

fn is_the_secret(error: &SignInError) -> bool {
    matches!(
        error.code.as_str(),
        codes::CLIENT_SECRET_REPLACED_OR_GONE | codes::CLIENT_SECRET_WRONG
    )
}

impl Machine {
    // ---- Which service ----------------------------------------------------------------------

    /// What accounts can be added of. A daemon that does not know the question has OneDrive only.
    pub(super) fn providers_read(&mut self, result: Result<Reply, CallError>) {
        self.providers = match result {
            Ok(Reply::Providers(providers)) if !providers.is_empty() => providers,
            Err(CallError::Lost) => return,
            _ => Vec::new(),
        };
    }

    /// Accounts of several services can be added.
    pub(super) fn has_several(&self) -> bool {
        self.providers.len() > 1
    }

    pub(super) fn services_view(&self) -> ServicesView {
        let rows: Vec<ServiceRow> = self
            .providers
            .iter()
            .map(|(key, name)| {
                let service = Service::named(key);
                ServiceRow {
                    key: key.clone(),
                    name: if service.is_known {
                        service.name.to_owned()
                    } else {
                        from_outside(name)
                    },
                    caption: if service.is_onedrive {
                        "Personal, work or school account"
                    } else if service.is_google {
                        "Needs a one-time setup on Google's website"
                    } else {
                        "This window is older than the background service. Close it and open it \
                         again."
                    },
                    known: service.is_known,
                    chosen: self.chosen.as_ref() == Some(key),
                }
            })
            .collect();
        let known: Vec<&str> = rows
            .iter()
            .filter(|row| row.known)
            .map(|row| row.name.as_str())
            .collect();
        ServicesView {
            several: self.has_several(),
            names: match (known.as_slice(), rows.first()) {
                ([], None) => Service::ONEDRIVE.name.to_owned(),
                // What the background service calls it is all there is to say.
                ([], Some(row)) => row.name.clone(),
                (known, _) => known.join(" or "),
            },
            rows,
        }
    }

    /// What the add-account flow starts with; `None` for the page that asks which service. That page
    /// shows for a single one too when this window doesn't know it: its row says why nothing can be
    /// added.
    pub(super) fn first_attempt(&self) -> Option<Attempt> {
        if self.has_several() {
            return None;
        }
        let only = self
            .providers
            .first()
            .map(|(provider, _)| provider.as_str());
        match only {
            None | Some(PROVIDER_ONEDRIVE) => Some(Attempt::new(Purposes::Add)),
            Some(PROVIDER_GOOGLE) => Some(Attempt::new(Purposes::AddGoogle)),
            Some(_) => None,
        }
    }

    /// A row of the page that asks which service.
    pub(super) fn choose_service(&mut self, provider: String) {
        if self.dialog.is_some()
            || !matches!(self.page, Page::AddAccount { .. })
            || self.attempt.is_some()
        {
            return;
        }
        let purpose = match provider.as_str() {
            PROVIDER_ONEDRIVE => Purposes::Add,
            PROVIDER_GOOGLE => Purposes::AddGoogle,
            // The row says why it can't be chosen.
            _ => return,
        };
        self.chosen = Some(provider);
        self.attempt = Some(Attempt::new(purpose));
    }

    // ---- Giving the client --------------------------------------------------------------------

    /// The form, while a client can be given: not while a sign-in with it runs.
    fn open_form(&mut self) -> Option<&mut ClientForm> {
        let open = self.attempt.as_ref().is_some_and(|attempt| {
            attempt.purpose.takes_a_client()
                && matches!(attempt.stage, Stage::Ready | Stage::Failed(_))
        });
        open.then(|| self.client.get_or_insert_default())
    }

    /// The form belongs to the add-account flow and to its dialog, and leaves with them.
    pub(super) fn tidy_client(&mut self) {
        let wanted = matches!(self.page, Page::AddAccount { .. })
            || matches!(self.dialog, Some(Dialog::GoogleClient { .. }));
        if !wanted && let Some(draft) = self.client.take().and_then(|form| form.draft) {
            self.call(Call::DropClient(draft.id));
        }
    }

    /// Asks the daemon about a client; the answer to a question before counts no more.
    fn ask_about_client(&mut self, call: Call) {
        let request = self.call(call);
        if let Some(form) = &mut self.client {
            form.asking = request;
        }
    }

    /// The two fields rest, or the focus left them. The secret is on its way to the daemon with this;
    /// what is no ID stays here.
    pub(super) fn type_client(&mut self, id: TypedId, secret: Sealed) {
        let Some(form) = self.open_form() else { return };
        form.trouble = None;
        form.seen = id.problem();
        form.id = match id {
            TypedId::Id(id) => id,
            _ => String::new(),
        };
        // Without an ID the secret is judged by itself.
        let call = Call::CheckClient(form.id.clone(), secret);
        self.forget_refusal();
        self.ask_about_client(call);
    }

    /// A key in one of the fields: a client they made before is not what they hold.
    pub(super) fn edit_client(&mut self) {
        let Some(form) = self.open_form() else { return };
        form.asking = None;
        form.starts = false;
        form.wanted = false;
        form.id_problem = None;
        form.secret_problem = None;
        let old = form.draft.take_if(|draft| draft.typed);
        if let Some(draft) = old {
            self.call(Call::DropClient(draft.id));
        }
        self.forget_refusal();
    }

    /// In the dialog, what was said of the client before is not about the next one.
    fn forget_refusal(&mut self) {
        if let Some(attempt) = &mut self.attempt
            && matches!(attempt.purpose, Purposes::GoogleClient { .. })
        {
            attempt.stage = Stage::Ready;
        }
    }

    /// **Choose file…**.
    pub(super) fn choose_client_file(&mut self) {
        let Some(form) = self.open_form() else { return };
        if !form.choosing {
            form.choosing = true;
            self.effects.push(Effect::ChooseClientFile);
        }
    }

    /// The chooser closed, a file was dropped, or a whole one was pasted into a field.
    pub(super) fn client_file(&mut self, file: ClientFile) {
        let Some(form) = self.open_form() else { return };
        form.choosing = false;
        match file {
            ClientFile::Cancelled => {}
            ClientFile::Given(file) => {
                form.trouble = None;
                self.forget_refusal();
                self.ask_about_client(Call::ReadClientFile(file));
            }
            ClientFile::Unreadable(why) => {
                form.trouble = Some(Trouble::File(
                    ClientFileProblem::Unreadable,
                    google::unreadable(&why),
                ));
            }
            ClientFile::Unavailable => self.toast(
                "Asya Drive couldn't open your desktop's file chooser. Drop the file on this page, \
                 or enter the ID and secret instead."
                    .to_owned(),
            ),
        }
    }

    /// **Use the client of {account}**: the daemon has it, and gives its secret to nobody.
    pub(super) fn use_client_of(&mut self, account: String) {
        if self.account(&account).is_some()
            && let Some(form) = self.open_form()
        {
            form.trouble = None;
            self.forget_refusal();
            self.ask_about_client(Call::UseClientOf(account));
        }
    }

    /// What the daemon made of a file or of another account's client.
    pub(super) fn client_read(&mut self, request: u64, result: Result<Reply, CallError>) {
        let read = match result {
            Ok(Reply::Client(read)) => *read,
            Err(CallError::Lost) => return,
            Err(CallError::Refused(error)) => unreadable(&message(error)),
            Ok(_) | Err(CallError::Unsupported) => unreadable(OTHER_VERSION),
        };
        let ClientDraft {
            draft,
            client_id,
            project,
            problem,
            details,
        } = read;
        let draft = draft.map(|id| Draft {
            id,
            client_id: from_outside(&client_id.unwrap_or_default()),
            project,
            typed: false,
        });
        let Some(form) = self.answers_client(request) else {
            self.drop_late(draft);
            return;
        };
        if draft.is_some() {
            form.id.clear();
            form.seen = None;
            form.id_problem = None;
            form.secret_problem = None;
            form.wanted = false;
            form.wiped = form.wiped.wrapping_add(1).max(1);
            self.take_draft(draft);
        } else {
            form.starts = false;
            form.trouble = Some(Trouble::File(
                problem.unwrap_or(ClientFileProblem::Unknown),
                details
                    .as_deref()
                    .map(details_from_outside)
                    .unwrap_or_default(),
            ));
        }
    }

    /// What the daemon made of the two fields.
    pub(super) fn client_checked(&mut self, request: u64, result: Result<Reply, CallError>) {
        let check = match result {
            Ok(Reply::ClientChecked(check)) => check,
            Err(CallError::Lost) => return,
            Err(CallError::Refused(error)) => {
                self.check_failed(request, &message(error));
                return;
            }
            Ok(_) | Err(CallError::Unsupported) => {
                self.check_failed(request, OTHER_VERSION);
                return;
            }
        };
        let ClientCheck {
            draft,
            id_problem,
            secret_problem,
        } = check;
        let Some(form) = self.answers_client(request) else {
            self.drop_late(draft.map(|id| Draft {
                id,
                client_id: String::new(),
                project: None,
                typed: true,
            }));
            return;
        };
        form.id_problem = form.seen.or(id_problem);
        form.secret_problem = secret_problem;
        let draft = draft.map(|id| Draft {
            id,
            client_id: form.id.clone(),
            project: None,
            typed: true,
        });
        if draft.is_some() {
            self.take_draft(draft);
        } else {
            form.starts = false;
        }
    }

    fn check_failed(&mut self, request: u64, why: &str) {
        if let Some(form) = self.answers_client(request) {
            form.starts = false;
            form.trouble = Some(Trouble::Unchecked(google::unreadable(why)));
        }
    }

    /// The form, when it waits for the answer to `request`.
    fn answers_client(&mut self, request: u64) -> Option<&mut ClientForm> {
        let form = self
            .client
            .as_mut()
            .filter(|form| form.asking == Some(request))?;
        form.asking = None;
        Some(form)
    }

    fn drop_late(&mut self, draft: Option<Draft>) {
        if let Some(draft) = draft {
            self.call(Call::DropClient(draft.id));
        }
    }

    /// There is a client to go on with; the one before is not needed any more.
    fn take_draft(&mut self, draft: Option<Draft>) {
        let Some(form) = &mut self.client else { return };
        form.trouble = None;
        let old = std::mem::replace(&mut form.draft, draft);
        let starts = std::mem::take(&mut form.starts);
        self.drop_late(old);
        if starts {
            self.start_sign_in();
        }
    }

    /// The call a sign-in with the given client starts with. Without one, the fields say what is
    /// missing, or the sign-in follows the answer that is on its way.
    pub(super) fn start_with_client(&mut self) -> Option<Call> {
        let purpose = self.attempt.as_ref()?.purpose.clone();
        let form = self.client.get_or_insert_default();
        // From now on an empty field says so.
        form.wanted = true;
        if form.asking.is_some() {
            form.starts = true;
            return None;
        }
        let Some(draft) = &form.draft else {
            // The fields were never filled in.
            if form.id_problem.is_none() && form.id.is_empty() {
                form.id_problem = Some(ClientIdProblem::Empty);
            }
            form.secret_problem = form.secret_problem.or(Some(ClientSecretProblem::Empty));
            return None;
        };
        let draft = draft.id.clone();
        form.changing = false;
        Some(match purpose {
            Purposes::GoogleClient { account } => Call::SetClient(account, draft),
            _ => Call::BeginWithClient(draft),
        })
    }

    /// The daemon does not have the client: the page asks for it again.
    pub(super) fn client_lost(&mut self) {
        // The dialog of an account starts with its ID, as when it was opened.
        let id = match &self.dialog {
            Some(Dialog::GoogleClient { account }) => {
                self.account(account).map(own_client).unwrap_or_default()
            }
            _ => String::new(),
        };
        if let Some(form) = &mut self.client {
            form.draft = None;
            form.trouble = Some(Trouble::Lost);
            form.changing = true;
            // What was typed is asked for again as well: nobody checked what still stands there.
            form.id = id;
            form.seen = None;
            form.id_problem = None;
            form.secret_problem = None;
            form.wanted = false;
            form.wiped = form.wiped.wrapping_add(1).max(1);
        }
        if let Some(attempt) = &mut self.attempt {
            attempt.stage = Stage::Ready;
        }
    }

    /// The ID the attempt signs in with.
    pub(super) fn given_client_id(&self) -> Option<String> {
        let form = self.client.as_ref()?;
        form.draft.as_ref().map(|draft| draft.client_id.clone())
    }

    /// **Change client…**, from an error or from the page of an account.
    pub(super) fn change_client(&mut self) {
        let purpose = self.attempt.as_ref().map(|attempt| attempt.purpose.clone());
        match purpose {
            Some(Purposes::AddGoogle | Purposes::GoogleClient { .. }) => {
                self.stop_attempt();
                if let Some(attempt) = &mut self.attempt {
                    attempt.asked = None;
                }
                self.client.get_or_insert_default().changing = true;
            }
            Some(Purposes::Again { account, .. }) => {
                self.stop_attempt();
                self.attempt = None;
                self.dialog = None;
                self.open_client_dialog(&account);
            }
            Some(_) => {}
            None => {
                if let Some(account) = self.current.clone().filter(|_| self.on_account()) {
                    self.open_client_dialog(&account);
                }
            }
        }
    }

    /// The dialog "Change the Google client of {account}".
    pub(super) fn open_client_dialog(&mut self, id: &str) {
        let Some(account) = self.account(id) else {
            return;
        };
        if self.dialog.is_some() || !Service::of(&account.summary).is_google {
            return;
        }
        let form = ClientForm {
            id: own_client(account),
            ..ClientForm::default()
        };
        self.client = Some(form);
        self.dialog = Some(Dialog::GoogleClient {
            account: id.to_owned(),
        });
        self.attempt = Some(Attempt::new(Purposes::GoogleClient {
            account: id.to_owned(),
        }));
    }

    /// **How to make one**.
    pub(super) fn client_help(&mut self, account: String) {
        if self.dialog.is_none() && self.service_of(&account).is_google {
            self.dialog = Some(Dialog::GoogleHelp { account });
        }
    }

    // ---- Google's pages -------------------------------------------------------------------------

    /// **Open Google's page** and **Copy address**: the daemon knows the address, with the project of
    /// the client or account the button is about.
    pub(super) fn google_page(&mut self, page: GooglePage, copy: bool) {
        let account = match &self.dialog {
            Some(
                Dialog::SignIn { account }
                | Dialog::GoogleClient { account }
                | Dialog::GoogleHelp { account },
            ) => Some(account.clone()),
            Some(_) => None,
            None if matches!(self.page, Page::AddAccount { .. }) => None,
            None => match &self.folder {
                Some(step) => Some(step.account.clone()),
                None => self.current.clone(),
            },
        };
        let draft = self
            .client
            .as_ref()
            // The longer way is about another project than the client that is there already.
            .filter(|_| !matches!(self.dialog, Some(Dialog::LongerWay)))
            .and_then(|form| form.draft.as_ref())
            .map(|draft| draft.id.clone());
        // One of them says which project it is; the client in hand is the one that is meant.
        let account = account.filter(|_| draft.is_none());
        let call = Call::GooglePage(account, draft, page, copy);
        if !self.calling(&call) {
            self.call(call);
        }
    }

    pub(super) fn google_page_given(
        &mut self,
        page: GooglePage,
        copy: bool,
        result: Result<Reply, CallError>,
    ) {
        let address = match result {
            Ok(Reply::GooglePage(address)) => address,
            Err(CallError::Lost) => return,
            _ => {
                self.toast("Asya Drive couldn't get the address of Google's page".to_owned());
                return;
            }
        };
        // It was used: that is all the window knows of it.
        match page {
            GooglePage::NewClient => {
                if let Some(form) = &mut self.client {
                    form.made = true;
                } else if let Some(form) = self.open_form() {
                    form.made = true;
                }
            }
            GooglePage::EnableApi => {
                if let Some(step) = &mut self.folder {
                    step.switched = true;
                } else if let Some(form) = self.open_form() {
                    form.switched = true;
                }
            }
            _ => {}
        }
        if copy {
            self.effects.push(Effect::Copy(address.as_str().to_owned()));
            self.toast("Address copied".to_owned());
        } else {
            self.effects.push(Effect::OpenGoogle(address));
        }
    }

    /// No browser opened. The tasks have a button that copies the address; elsewhere it is said.
    pub(super) fn google_not_opened(&mut self, address: &GoogleAddress) {
        let has_copy = self
            .attempt
            .as_ref()
            .is_some_and(|attempt| attempt.purpose == Purposes::AddGoogle)
            && self.dialog.is_none();
        self.toast(if has_copy {
            "Asya Drive couldn't open a browser. Copy the address instead.".to_owned()
        } else {
            format!(
                "Asya Drive couldn't open a browser. The address is {}",
                address.as_str()
            )
        });
    }

    /// A row of **What does Google's page say?**: `code` stands on the page.
    pub(super) fn google_says(&mut self, code: &str) {
        if let Some(attempt) = &mut self.attempt
            && matches!(attempt.stage, Stage::Waiting { .. })
        {
            attempt.asked = google::meaning(code);
        }
    }

    /// **Back to waiting**; whether something was shown to go back from.
    pub(super) fn back_to_waiting(&mut self) -> bool {
        self.attempt
            .as_mut()
            .and_then(|attempt| attempt.asked.take())
            .is_some()
    }

    // ---- The API that is off ----------------------------------------------------------------------

    /// The account of the Folder step has a project whose API is off: another page shows, until
    /// Google lets Asya Drive in.
    pub(super) fn needs_switch(&self) -> bool {
        self.folder.as_ref().is_some_and(|step| {
            step.can_leave()
                && self
                    .account(&step.account)
                    .and_then(|account| account.status.as_ref())
                    .is_some_and(|status| status.problem == Some(TreeProblem::ApiNotEnabled))
        })
    }

    /// Whether it is not known yet if the account with this id needs that page.
    pub(super) fn may_need_switch(&self, id: &str) -> bool {
        self.account(id).is_some_and(|account| {
            Service::of(&account.summary).is_google
                && !account.summary.setup_finished
                && account.status.is_none()
                && account.status_unread.is_none()
        })
    }

    pub(super) fn switch_on_view(&self) -> SwitchOnView {
        let Some(step) = self.folder.as_ref().filter(|_| self.needs_switch()) else {
            return SwitchOnView::default();
        };
        let Some(account) = self.account(&step.account) else {
            return SwitchOnView::default();
        };
        let check = Button::new("Check again", Action::CheckNow);
        SwitchOnView {
            body: google::switch_on_page(
                &account.summary.email,
                account.problem.project.as_deref(),
            ),
            opened: step.switched,
            open: google::open(GooglePage::EnableApi),
            check: if self.calling(&Call::CheckNow(step.account.clone())) {
                states::checking(check).busy(true)
            } else {
                check
            },
            details: account
                .problem
                .details
                .as_deref()
                .map(details_from_outside)
                .unwrap_or_default(),
        }
    }

    // ---- What is drawn ----------------------------------------------------------------------------

    pub(super) fn google_view(&self) -> GoogleView {
        let Some(attempt) = self
            .attempt
            .as_ref()
            .filter(|attempt| attempt.purpose.takes_a_client())
        else {
            return GoogleView::default();
        };
        let nothing = ClientForm::default();
        let form = self.client.as_ref().unwrap_or(&nothing);
        let (id_error, mut secret_error) = form.problems();
        if let Stage::Failed(error) = &attempt.stage
            && self.form_shows()
            && is_the_secret(error)
        {
            secret_error = google::SECRET_NOT_TAKEN;
        }
        let project = form
            .draft
            .as_ref()
            .and_then(|draft| draft.project.as_deref());
        GoogleView {
            choose: Button::new(
                if form.draft.is_some() {
                    "Change"
                } else {
                    "Choose file…"
                },
                Action::ChooseClientFile,
            )
            .busy(form.choosing),
            result: form.result(),
            note: match &form.draft {
                Some(draft) if !draft.typed => google::DELETE_THE_FILE,
                _ => "",
            },
            details: match &form.trouble {
                Some(Trouble::File(_, details) | Trouble::Unchecked(details)) => details.clone(),
                _ => String::new(),
            },
            client_id: form.id.clone(),
            id_error,
            secret_error,
            wiped: form.wiped,
            made: form.made,
            switched: form.switched,
            switch_on: google::switch_on(project),
            owners: self
                .accounts
                .iter()
                .filter(|account| {
                    Service::of(&account.summary).is_google
                        && attempt.account() != Some(account.id())
                })
                .map(|account| ClientOwner {
                    id: account.id().to_owned(),
                    name: from_outside(&account.summary.name),
                })
                .collect(),
            ready: form.draft.is_some() && form.asking.is_none(),
            focus: if form.changing {
                ClientFocus::Give
            } else if form.draft.is_some() {
                ClientFocus::Start
            } else {
                ClientFocus::Make
            },
        }
    }

    /// Only the secret of the account's client changes: the ID is the one it has.
    fn keeps_id(&self, account: &str) -> bool {
        let id = self.client.as_ref().map_or("", ClientForm::client_id);
        self.account(account)
            .and_then(|account| account.details.as_ref())
            .is_some_and(|details| from_outside(&details.client_id) == id)
    }

    /// The dialog that changes a client shows its form, and not a sign-in.
    fn form_shows(&self) -> bool {
        let Some(Attempt {
            purpose: Purposes::GoogleClient { account },
            stage,
            ..
        }) = &self.attempt
        else {
            return false;
        };
        match stage {
            Stage::Ready | Stage::Starting(None) => true,
            Stage::Starting(Some(error)) | Stage::Failed(error) => {
                said_in_form(error) && self.keeps_id(account)
            }
            _ => false,
        }
    }

    pub(super) fn client_dialog_view(&self, id: &str, clock: &dyn Clock) -> DialogView {
        let same = self.keeps_id(id);
        let email = self
            .account(id)
            .map(|account| account.summary.email.as_str())
            .unwrap_or_default();
        let sign_in = self.sign_in_view(clock);
        let view = DialogView {
            kind: DialogKind::GoogleClient,
            title: format!("Change the Google client of {}", self.name(id)),
            cancel: Button::new("Cancel", Action::CloseDialog),
            ..DialogView::default()
        };
        if !self.form_shows() {
            let failed = sign_in.stage == SignInStage::Error;
            let changes = sign_in.primary.action == Some(Action::ChangeClient);
            return DialogView {
                back: if failed && !changes && !sign_in.primary.busy && !self.asks_google() {
                    Button::new("Back", Action::ChangeClient)
                } else {
                    Button::default()
                },
                cancel: if self.asks_google() {
                    Button::default()
                } else {
                    view.cancel
                },
                primary: sign_in.primary,
                details: sign_in.details,
                report: sign_in.report,
                ..view
            };
        }
        let stage = self.attempt.as_ref().map(|attempt| &attempt.stage);
        let running = matches!(stage, Some(Stage::Starting(_)));
        DialogView {
            body: "Choose the file of a client, or enter its ID and secret.".to_owned(),
            note: google::change_note(same, email),
            trouble: match stage {
                Some(Stage::Failed(error)) => google::not_tried(error).unwrap_or_default(),
                _ => String::new(),
            },
            spinner: if running && same {
                "Checking with Google…"
            } else {
                ""
            },
            cancel: view.cancel.busy(running && same),
            primary: Button::new(
                if same { "Save" } else { "Save and sign in" },
                Action::SaveClient,
            )
            .busy(running),
            ..view
        }
    }

    /// A row of **What does Google's page say?** shows its page.
    pub(super) fn asks_google(&self) -> bool {
        self.attempt
            .as_ref()
            .is_some_and(|attempt| attempt.asked.is_some())
    }

    /// How to make a client, to read (DESIGN §18.7), and the longer way (§18.3).
    pub(super) fn google_help_view(&self, account: Option<&str>) -> DialogView {
        let close = Button::new("Close", Action::CloseDialog);
        match account {
            Some(account) => DialogView {
                kind: DialogKind::GoogleHelp,
                title: "How to make a Google client".to_owned(),
                body: format!(
                    "Do this in the Google Account of {}.",
                    self.account(account)
                        .map(|account| isolated(&account.summary.email))
                        .unwrap_or_default()
                ),
                note: "A client can have two secrets at once. Add the new one, save it here, then \
                       switch the old one off."
                    .to_owned(),
                primary: close,
                ..DialogView::default()
            },
            None => DialogView {
                kind: DialogKind::LongerWay,
                title: "For several accounts or an organisation".to_owned(),
                body: "This client works for more than one account. It takes more steps, and unless \
                       it is only for your organisation, Google warns at the sign-in that it hasn't \
                       verified the app."
                    .to_owned(),
                note: "In every page, check that the project at the top is the one you made."
                    .to_owned(),
                primary: close,
                ..DialogView::default()
            },
        }
    }
}

/// What a read that never happened says.
fn unreadable(why: &str) -> ClientDraft {
    ClientDraft {
        problem: Some(ClientFileProblem::Unreadable),
        details: Some(google::unreadable(why)),
        ..ClientDraft::default()
    }
}

/// The ID of the client the account signs in with; empty when it is not known.
fn own_client(account: &Account) -> String {
    account
        .details
        .as_ref()
        .map(|details| from_outside(&details.client_id))
        .unwrap_or_default()
}

/// Whether the daemon refused a sign-in because it does not have the client.
pub(super) fn is_lost(error: &CallError) -> bool {
    matches!(error, CallError::Refused(DaemonError::UnknownClient(_)))
}
