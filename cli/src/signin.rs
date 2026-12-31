//! Signing in at the command line: adding an account, signing one in again, and giving a Google account
//! another client. It works on a machine without a browser too: the address is printed, and the one where
//! the browser of another device ends can be pasted.
//!
//! For OneDrive there is a device code besides, only when the user asks for it (`--device-code`): such codes
//! are what phishing abuses, and many organisations refuse them (ARCHITECTURE §5). What is shown is the
//! address the service checked, the code and a warning; Microsoft's own message never is.
//!
//! A Google client's secret comes from the file Google offers, which the service reads itself, or is typed
//! without being shown, and goes on through a pipe: it is never on the command line, where other programs
//! can read it, nor in a message of the bus.

use std::{
    fs::File,
    io::{self, Write as _},
    pin::pin,
};

use asya_drive_ipc::{
    DaemonClient, DaemonError, Error as IpcError, Signals, lend,
    types::{
        AccountStatus, CLIENT_SECRET_MAX, GOOGLES_PAGE, GooglePage, PASTED_ADDRESS_MAX,
        PROVIDER_GOOGLE, PROVIDER_ONEDRIVE, PastedAddress, Permission, SignInError, SignInStep,
        TreeProblem,
    },
};
use asya_drive_log::escape;
use futures_util::StreamExt as _;
use serde_json::json;
use tokio::task::spawn_blocking;

use crate::{
    arguments::{Add, Client, SignIn},
    libraries, reasons,
    run::{Failure, note, now, pick, print},
    service::{Place, Service},
    show,
    sync::account_json,
    terminal::{self, Input, Line},
    words::counted,
};

/// What to give for a Google account when nobody can be asked.
const CLIENT_OPTIONS: &str = "--client FILE, --client-id ID or --client-of ACCOUNT";

/// What is said when Ctrl+C ends a sign-in with a device code.
const STOPPED_CODE: &str = "stopped. A code that was shown is of no use any more; run the command again \
                            for another one";

fn refused(text: impl Into<String>) -> Failure {
    Failure::NotSetUp(text.into())
}

/// What the user types could not be read.
fn unreadable(error: &io::Error) -> Failure {
    let why = escape(&error.to_string());
    refused(format!(
        "nothing was changed: the answer can't be read ({why})"
    ))
}

/// An answer that has to be there.
fn answered(line: io::Result<Option<Line>>) -> Result<Line, Failure> {
    line.map_err(|error| unreadable(&error))?
        .ok_or_else(|| refused("nothing was changed: the input ended"))
}

/// Runs `work` until it ends or Ctrl+C is pressed. The terminal is as before then, and the service stops
/// the sign-in when this program is gone; a device code is worth nothing from then on.
async fn interruptible<T>(
    device_code: bool,
    work: impl Future<Output = Result<T, Failure>>,
) -> Result<T, Failure> {
    tokio::select! {
        ended = work => ended,
        Ok(()) = tokio::signal::ctrl_c() => {
            note("");
            Err(refused(if device_code { STOPPED_CODE } else { "stopped" }))
        }
    }
}

pub(crate) async fn add(daemon: &DaemonClient, asked: &Add) -> Result<(), Failure> {
    interruptible(asked.device_code, add_account(daemon, asked)).await
}

pub(crate) async fn sign_in(daemon: &DaemonClient, asked: &SignIn) -> Result<(), Failure> {
    interruptible(asked.device_code, sign_in_again(daemon, asked)).await
}

/// The id of the provider `wanted` names, by its id or name, among those there are.
fn provider(providers: &[(String, String)], wanted: Option<&str>) -> Result<String, Failure> {
    let commands = || {
        let commands: Vec<String> = providers
            .iter()
            .map(|(id, _)| format!("`asya-drive-cli add {}`", escape(id)))
            .collect();
        commands.join(" or ")
    };
    match (wanted, providers) {
        (None, [(only, _)]) => Ok(only.clone()),
        (None, _) => Err(Failure::Usage(format!("say which one: {}", commands()))),
        (Some(wanted), _) => {
            let same = |text: &str| text.to_lowercase() == wanted.to_lowercase();
            providers
                .iter()
                .find(|(id, name)| same(id) || same(name))
                .map(|(id, _)| id.clone())
                .ok_or_else(|| {
                    Failure::Usage(format!(
                        "Asya Drive can't add an account of \"{}\"; there is {}",
                        escape(wanted),
                        commands()
                    ))
                })
        }
    }
}

async fn add_account(daemon: &DaemonClient, asked: &Add) -> Result<(), Failure> {
    let provider = provider(&daemon.providers().await?, asked.service.as_deref())?;
    if asked.device_code {
        let id = client_for_code(&provider, asked.client.as_ref())?;
        let attempt = Attempt {
            daemon,
            service: Service::of(&provider),
            account: None,
            draft: None,
            device_code: true,
        };
        let begun = daemon.begin_device_sign_in(&provider, id);
        let ended = attempt.follow(begun, &mut Input::default()).await?;
        return attempt.tell(&ended, "added", asked.json).await;
    }
    let mut input = Input::default();
    let mut attempt = Attempt {
        daemon,
        service: Service::of(&provider),
        account: None,
        draft: None,
        device_code: false,
    };
    let ended = match (&asked.client, provider.as_str()) {
        (client, PROVIDER_GOOGLE) => {
            let draft = match client {
                Some(client) => attempt.client(client, &mut input).await?,
                None if terminal::is_there() && !asked.json => attempt.guide(&mut input).await?,
                None => {
                    return Err(refused(format!(
                        "nothing was changed: a Google account needs a client you make at Google; \
                         add {CLIENT_OPTIONS} (`man asya-drive-cli` says how to make one)"
                    )));
                }
            };
            attempt.draft = Some(draft.clone());
            let begun = daemon.begin_sign_in_with_client(&provider, &draft);
            attempt.follow(begun, &mut input).await?
        }
        (None, _) => {
            let begun = daemon.begin_sign_in(&provider, None);
            attempt.follow(begun, &mut input).await?
        }
        (Some(Client::Id(id)), PROVIDER_ONEDRIVE) => {
            let begun = daemon.begin_sign_in(&provider, Some(id));
            attempt.follow(begun, &mut input).await?
        }
        (Some(_), _) => return Err(only_google()),
    };
    attempt.tell(&ended, "added", asked.json).await
}

fn only_google() -> Failure {
    Failure::Usage("`--client` and `--client-of` are for Google accounts".to_owned())
}

/// The client id to ask for a device code with, when there may be one at `provider` and with `client`.
fn client_for_code<'a>(
    provider: &str,
    client: Option<&'a Client>,
) -> Result<Option<&'a str>, Failure> {
    match (provider, client) {
        (PROVIDER_ONEDRIVE, None) => Ok(None),
        (PROVIDER_ONEDRIVE, Some(Client::Id(id))) => Ok(Some(id)),
        (PROVIDER_ONEDRIVE, Some(_)) => Err(only_google()),
        _ => Err(Failure::Usage(
            "`--device-code` is for OneDrive: Google has no such codes for a whole Drive. Leave it out, \
             open the address on any device and paste the one its browser ends at"
                .to_owned(),
        )),
    }
}

async fn sign_in_again(daemon: &DaemonClient, asked: &SignIn) -> Result<(), Failure> {
    let accounts = daemon.list_accounts().await?;
    let account = &pick(&accounts, asked.account.as_deref())?;
    if let Some(permission) = asked.allow {
        return allow(daemon, account, permission, asked.json).await;
    }
    if asked.device_code {
        let id = client_for_code(&account.provider, asked.client.as_ref())?;
        let attempt = Attempt {
            daemon,
            service: account.service(),
            account: Some(account.id.clone()),
            draft: None,
            device_code: true,
        };
        note(&format!(
            "Sign in as {}: another account is refused.",
            escape(&account.email)
        ));
        let begun = daemon.reauthenticate_with_device_code(&account.id, id);
        let ended = attempt.follow(begun, &mut Input::default()).await?;
        return attempt.tell(&ended, "signed_in", asked.json).await;
    }
    let mut input = Input::default();
    let mut attempt = Attempt {
        daemon,
        service: account.service(),
        account: Some(account.id.clone()),
        draft: None,
        device_code: false,
    };
    let ended = match (&asked.client, account.provider.as_str()) {
        (None, _) => {
            let begun = daemon.reauthenticate_account(&account.id);
            attempt.follow(begun, &mut input).await?
        }
        (Some(client), PROVIDER_GOOGLE) => {
            let draft = attempt.client(client, &mut input).await?;
            attempt.draft = Some(draft.clone());
            let begun = daemon.set_client(&account.id, &draft);
            attempt.follow(begun, &mut input).await?
        }
        (Some(Client::Id(id)), PROVIDER_ONEDRIVE) => {
            let begun = daemon.set_client_id(&account.id, Some(id));
            attempt.follow(begun, &mut input).await?
        }
        (Some(_), _) => return Err(only_google()),
    };
    attempt.tell(&ended, "signed_in", asked.json).await
}

/// Signs `account` in again with one permission more. The sign-in it has stays until that worked.
async fn allow(
    daemon: &DaemonClient,
    account: &Place<'_>,
    permission: Permission,
    as_json: bool,
) -> Result<(), Failure> {
    let attempt = Attempt {
        daemon,
        service: account.service(),
        account: Some(account.id.clone()),
        draft: None,
        device_code: false,
    };
    note(&format!(
        "Sign in as {}: another account is refused.",
        escape(&account.email)
    ));
    let begun = daemon.begin_permission(&account.id, permission);
    let ended = attempt.follow(begun, &mut Input::default()).await?;
    // Signing in worked; whether Microsoft gave the permission with it is another question.
    let allowed = if permission == Permission::Sites {
        libraries::may_look_for_sites(daemon, account).await
    } else {
        Ok(())
    };
    // A script learns both: that it is signed in, and that this did not help.
    let result = if allowed.is_ok() {
        "signed_in"
    } else {
        "not_allowed"
    };
    if as_json || allowed.is_ok() {
        attempt.tell(&ended, result, as_json).await?;
    }
    allowed
}

/// How a sign-in ended well, with the account's id.
#[derive(Debug, PartialEq, Eq)]
enum Ended {
    SignedIn(String),
    /// Only its client's new secret was needed.
    Saved(String),
}

/// One run of a sign-in.
struct Attempt<'a> {
    daemon: &'a DaemonClient,
    service: Service,
    /// The account that signs in again.
    account: Option<String>,
    /// The Google client it signs in with, when that is a new one.
    draft: Option<String>,
    /// The user asked for a code to enter on another device.
    device_code: bool,
}

impl Attempt<'_> {
    fn is_google(&self) -> bool {
        self.service.is_google()
    }

    /// The address of a page of Google's, with the project where it is known.
    async fn page(&self, page: GooglePage) -> Result<String, Failure> {
        let account = self.account.as_deref();
        let address = self
            .daemon
            .google_page(account, self.draft.as_deref(), page);
        Ok(escape(&address.await?))
    }

    /// The draft of the client the command line names.
    async fn client(&self, client: &Client, input: &mut Input) -> Result<String, Failure> {
        match client {
            Client::File(path) => self.read_file(path).await?.map_err(refused),
            Client::Id(id) => {
                let secret = answered(input.secret("Client secret (not shown): ").await)?;
                self.typed(id, &secret).await?.map_err(refused)
            }
            Client::Of(name) => {
                let accounts = self.daemon.list_accounts().await?;
                let account = pick(&accounts, Some(name))?;
                if account.provider != PROVIDER_GOOGLE {
                    return Err(Failure::Usage(format!(
                        "\"{}\" is no Google account",
                        escape(&account.name)
                    )));
                }
                let used = self.daemon.use_client_of(&account.id).await?;
                used.draft
                    .ok_or_else(|| refused("the client of this account can't be used"))
            }
        }
    }

    /// The draft of the client in the file at `path`, or what is wrong with it.
    async fn read_file(&self, path: &str) -> Result<Result<String, String>, Failure> {
        let place = path.to_owned();
        let file = spawn_blocking(move || File::open(place))
            .await
            .map_err(io::Error::other)
            .and_then(|file| file);
        let file = match file {
            Ok(file) => file,
            Err(error) => {
                let why = escape(&error.to_string());
                return Ok(Err(format!(
                    "{} can't be opened: {why}",
                    crate::words::here(path)
                )));
            }
        };
        let said = self.daemon.read_client_file(lend(&file)).await?;
        Ok(match &said.draft {
            Some(draft) => Ok(draft.clone()),
            None => Err(reasons::file(&said)),
        })
    }

    /// The draft of the client with this ID and secret, or what is wrong with them.
    async fn typed(&self, id: &str, secret: &Line) -> Result<Result<String, String>, Failure> {
        let failed = |error: io::Error| {
            let why = escape(&error.to_string());
            refused(format!("the secret can't be handed to the service: {why}"))
        };
        let (reader, mut writer) = io::pipe().map_err(failed)?;
        // One byte more than the service takes already shows that it is too long; a pipe holds far more,
        // so this waits for nobody.
        let most = secret.len().min(CLIENT_SECRET_MAX + 1);
        writer
            .write_all(&secret.as_bytes()[..most])
            .map_err(failed)?;
        drop(writer);
        let said = self.daemon.check_client(id, lend(&reader)).await?;
        if let Some(draft) = said.draft {
            return Ok(Ok(draft));
        }
        let mut wrong = Vec::new();
        wrong.extend(said.id_problem.map(reasons::client_id));
        wrong.extend(said.secret_problem.map(reasons::client_secret));
        if wrong.is_empty() {
            wrong.push("Asya Drive can't use this client.");
        }
        Ok(Err(wrong.join(" ")))
    }

    /// Leads through making a client, step by step: its draft.
    async fn guide(&mut self, input: &mut Input) -> Result<String, Failure> {
        note(
            "Google reviews apps before it lets them reach a whole Drive, and it hasn't reviewed Asya \
             Drive. Until it has, you make your own access on Google's website, once. Google calls it \
             a client. Its secret is kept in this computer's password store.\n",
        );
        note(&format!(
            "1. Make your client. Open this page with the account whose Drive you want, choose the \
             application type \"Desktop app\", accept the terms and select Continue:\n   {}\n\n2. Give \
             it to Asya Drive. Google then shows \"OAuth client created\", and the secret only this \
             once. Select Download JSON there.",
            self.page(GooglePage::NewClient).await?
        ));
        let draft = loop {
            let file = input
                .ask("   The downloaded file (Enter alone: type the ID and the secret): ")
                .await;
            let file = answered(file)?;
            let given = if file.is_empty() {
                let id = answered(input.ask("   Client ID: ").await)?;
                let secret = input.secret("   Client secret (not shown): ").await;
                self.typed(&id, &answered(secret)?).await?
            } else {
                self.read_file(&place(&file, home().as_deref())).await?
            };
            match given {
                Ok(draft) => break draft,
                Err(wrong) => note(&format!("   {wrong}")),
            }
        };
        self.draft = Some(draft.clone());
        note(&format!(
            "   The client is ready. Delete the downloaded file once you're signed in: whoever has it \
             has your secret.\n\n3. Switch on the Google Drive API. Check that the page shows the \
             same project, then select Enable:\n   {}",
            self.page(GooglePage::EnableApi).await?
        ));
        answered(
            input
                .ask("   Press Enter when that is done, to sign in: ")
                .await,
        )?;
        Ok(draft)
    }

    /// Starts the sign-in with `begin` and follows it to its end.
    async fn follow(
        &self,
        begin: impl Future<Output = Result<String, IpcError>>,
        input: &mut Input,
    ) -> Result<Ended, Failure> {
        let gone = || refused("the Asya Drive service stopped, and the sign-in with it; try again");
        // Listening before it begins: no step is missed.
        let mut signals = self.daemon.signals().await?;
        let mut end = pin!(self.daemon.watch_end().await?);
        let id = begin.await?;
        let mut listening = false;
        loop {
            tokio::select! {
                biased;
                signal = signals.next() => {
                    let signal = signal.ok_or_else(gone)?;
                    let Some((of, step)) = Signals::sign_in_step(&signal) else { continue };
                    if of != id {
                        continue;
                    }
                    listening |= self.waits_for_browser(&id, &step).await?;
                    if let Some(ended) = self.step(step).await? {
                        return Ok(ended);
                    }
                }
                () = &mut end => return Err(gone()),
                line = input.line(), if listening => match line {
                    Ok(Some(line)) => self.typed_meanwhile(&id, &line).await?,
                    // Nobody can paste an address then; the browser may still come back.
                    Ok(None) | Err(_) => listening = false,
                },
            }
        }
    }

    /// Prints the address when the sign-in waits for a browser now; whether it does.
    async fn waits_for_browser(&self, id: &str, step: &SignInStep) -> Result<bool, Failure> {
        let first = match step {
            SignInStep::BrowserOpened { host } => format!(
                "A sign-in page from {} opened in the browser. Its address, for another browser:",
                escape(host)
            ),
            SignInStep::BrowserFailed => {
                "No browser could be opened. Open this address in one, on \
                                          this computer or another device:"
                    .to_owned()
            }
            _ => return Ok(false),
        };
        let address = match self.daemon.sign_in_address(id).await {
            Ok(address) => address,
            // It has ended meanwhile; the next step says how.
            Err(error) if is_over(&error) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        note(&format!("{first}\n\n  {}\n", escape(&address)));
        if self.is_google() {
            note(
                "Choose the account whose Drive you want. If Google shows a box for Google Drive, \
                 tick it. If it warns that it hasn't verified the app: that is about the client you \
                 made yourself, so go on past the warning.",
            );
        }
        if terminal::is_there() {
            note(
                "On another device the browser ends at a page that doesn't open. Copy the address of \
                 that page and paste it here, and nowhere else: it is good for signing in as you.",
            );
            if self.is_google() {
                note(
                    "If Google's page shows an error, enter its code here, such as access_denied: \
                     Asya Drive then says what to do.",
                );
            }
        }
        Ok(true)
    }

    /// Tells of a step; how the sign-in ended, when it did.
    async fn step(&self, step: SignInStep) -> Result<Option<Ended>, Failure> {
        match step {
            SignInStep::WaitingForKeyring if cfg!(target_os = "macos") => note(
                "Asya Drive keeps your sign-in in your Mac's keychain, and it is locked. Unlock it in the \
                 window macOS opened.",
            ),
            SignInStep::WaitingForKeyring => note(
                "Asya Drive keeps your sign-in in your system's password store, and it is locked. \
                 Unlock it in the window your desktop opened.",
            ),
            SignInStep::CreatingKeyring => note(
                "Your system's password store has no keyring open yet. Create one, or unlock your \
                 existing one, in the window your desktop opened.",
            ),
            SignInStep::Saved {
                account,
                goes_on: false,
            } => return Ok(Some(Ended::Saved(account))),
            SignInStep::Saved { goes_on: true, .. } => note(
                "The new secret works and was saved. The sign-in itself had ended too, so it goes on \
                 in the browser.",
            ),
            // Only the user of this program can have asked for one.
            SignInStep::DeviceCode {
                address,
                code,
                expires_at,
            } if self.device_code => note(&code_text(&address, &code, expires_at, now())),
            SignInStep::Succeeded { account } => return Ok(Some(Ended::SignedIn(account))),
            SignInStep::Failed(error) => return Err(self.failed(&error).await),
            SignInStep::CheckingStore
            | SignInStep::BrowserOpened { .. }
            | SignInStep::BrowserFailed
            | SignInStep::DeviceCode { .. }
            | SignInStep::Unknown(_) => {}
        }
        Ok(None)
    }

    /// Where a code's trouble is mended, as a line; `None` when that is not at Google's.
    async fn where_to(&self, code: &str) -> Option<String> {
        let page = reasons::page(code).filter(|_| self.is_google())?;
        // The sentence stands without its address too.
        let address = self.page(page).await.ok()?;
        Some(format!("Google's page: {address}"))
    }

    async fn failed(&self, error: &SignInError) -> Failure {
        let mut text = reasons::failed(error, self.service, self.device_code, now());
        if let Some(line) = self.where_to(&error.code).await {
            text.push('\n');
            text.push_str(&line);
        }
        if self.account.is_some() && self.is_google() && reasons::needs_client(&error.code) {
            text.push_str(&self.service.say(
                "\n<run sign-in --client FILE> gives the account the client of a file, and \
                 --client-id ID asks for its secret.",
            ));
        }
        refused(text)
    }

    /// What was typed while the sign-in waits: the address where a browser ended, or a code Google's page
    /// shows.
    async fn typed_meanwhile(&self, id: &str, line: &Line) -> Result<(), Failure> {
        let text = line.as_str();
        if text.is_empty() {
            return Ok(());
        }
        let shown = GOOGLES_PAGE
            .iter()
            .find(|(shown, _)| self.is_google() && shown.eq_ignore_ascii_case(text));
        if let Some((_, code)) = shown {
            note(&reasons::meaning(code, self.service).unwrap_or_default());
            if let Some(line) = self.where_to(code).await {
                note(&line);
            }
            note("The sign-in still waits. Ctrl+C stops it.");
            return Ok(());
        }
        let answer = if text.len() > PASTED_ADDRESS_MAX {
            Ok(PastedAddress::NotTheAddress)
        } else {
            self.daemon.submit_sign_in_address(id, text).await
        };
        match answer {
            Ok(PastedAddress::Taken) => note("Got the address; signing in."),
            // The next step says how it ended.
            Ok(PastedAddress::Over) => {}
            Ok(PastedAddress::NotTheAddress | PastedAddress::Unknown) => note(
                "That isn't the address this sign-in ends at. Copy the whole address from the \
                 browser's address bar, after you signed in there.",
            ),
            Err(error) if is_over(&error) => {}
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    /// Says how it ended and what comes next.
    async fn tell(&self, ended: &Ended, done: &str, as_json: bool) -> Result<(), Failure> {
        let (id, result) = match ended {
            Ended::SignedIn(id) => (id, done),
            Ended::Saved(id) => (id, "secret_saved"),
        };
        let accounts = self.daemon.list_accounts().await?;
        let account = &pick(&accounts, Some(id))?;
        let status = self.daemon.account_status(id).await?;
        if as_json {
            print(&show::json(&json!({
                "account": account_json(account),
                "result": result,
                "provider": account.provider,
                "email": status.email,
                "state": status.state,
                "problem": status.problem,
                "sign_in_ends": status.sign_in_ends,
                "expiry": status.expiry,
            })))?;
            return Ok(());
        }
        let (name, email) = (escape(&account.name), escape(&status.email));
        let mut text = match result {
            "added" => format!("Added \"{name}\", signed in as {email}.\n"),
            "secret_saved" => format!("The new secret of \"{name}\" works and was saved.\n"),
            _ => format!("\"{name}\" is signed in as {email}.\n"),
        };
        for line in self.next(&status, account).await {
            text.push_str(&line);
            text.push('\n');
        }
        print(&text)?;
        Ok(())
    }

    /// What the user has to know or do next.
    async fn next(&self, status: &AccountStatus, account: &Place<'_>) -> Vec<String> {
        let service = account.service();
        let mut lines = Vec::new();
        if status.problem == Some(TreeProblem::ApiNotEnabled) {
            lines.push(show::problem(TreeProblem::ApiNotEnabled, self.service));
            lines.extend(api_page(self.daemon, &account.id).await);
        }
        if let Some(at) = status.sign_in_ends {
            lines.push(reasons::will_end(status.expiry, at, now(), service));
        }
        if !account.setup_finished {
            lines.push(service.say("Choose the folder to sync with: <run setup>."));
        }
        lines
    }
}

/// The page where the Google Drive API is switched on for `account`, as a line; `None` when the service
/// does not say.
pub(crate) async fn api_page(daemon: &DaemonClient, account: &str) -> Option<String> {
    let page = daemon.google_page(Some(account), None, GooglePage::EnableApi);
    Some(format!("Google's page: {}", escape(&page.await.ok()?)))
}

/// A device code, where it is entered and what to mind.
fn code_text(address: &str, code: &str, expires_at: i64, now: i64) -> String {
    // Rounded down: it is good for that long at least.
    let left = match u64::try_from(expires_at.saturating_sub(now) / 60).unwrap_or(0) {
        0 => "less than a minute".to_owned(),
        minutes => counted(minutes, "minute"),
    };
    format!(
        "Open this address on any device, and enter the code there:\n\n  {}\n  {}\n\nThe code is good \
         for {left}. Ctrl+C stops the sign-in.\n\nThis code is for you alone. Nobody else should ever \
         ask you for it or send you one: entering somebody else's code lets them in as you.\n\nIf the \
         page says that your organisation doesn't allow this, press Ctrl+C and run the command without \
         --device-code.",
        escape(address),
        escape(code),
    )
}

/// Whether the service has no such sign-in any more.
fn is_over(error: &IpcError) -> bool {
    matches!(error.daemon_error(), Some(DaemonError::UnknownSignIn(_)))
}

/// The user's home folder, when it has a name that is text.
fn home() -> Option<String> {
    std::env::home_dir()?.into_os_string().into_string().ok()
}

/// The path that was typed: with `~/` as a shell would read it, and without the quotation marks a file
/// manager puts around one that is dropped on the terminal.
fn place(typed: &str, home: Option<&str>) -> String {
    let bare = ['\'', '"']
        .into_iter()
        .find_map(|mark| typed.strip_prefix(mark)?.strip_suffix(mark))
        .unwrap_or(typed);
    let below = bare
        .strip_prefix("~/")
        .or_else(|| bare.strip_prefix(r"~\").filter(|_| cfg!(windows)));
    match (below, home) {
        (Some(rest), Some(home)) => format!("{home}/{rest}"),
        _ => bare.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two() -> Vec<(String, String)> {
        [("onedrive", "OneDrive"), ("google", "Google Drive")]
            .map(|(id, name)| (id.to_owned(), name.to_owned()))
            .to_vec()
    }

    #[test]
    fn the_service_is_named_when_there_is_more_than_one() {
        let two = two();
        assert_eq!(provider(&two[..1], None).unwrap(), "onedrive");
        for wanted in ["google", "Google", "google drive"] {
            assert_eq!(provider(&two, Some(wanted)).unwrap(), "google");
        }
        let said = provider(&two, None).unwrap_err().to_string();
        assert_eq!(
            said,
            "say which one: `asya-drive-cli add onedrive` or `asya-drive-cli add google`"
        );
        // One that is not switched on is not there.
        let said = provider(&two[..1], Some("google")).unwrap_err().to_string();
        assert!(
            said.contains("can't add an account of \"google\""),
            "{said}"
        );
    }

    #[test]
    fn a_code_comes_with_its_address_its_time_and_a_warning() {
        let text = code_text("https://microsoft.com/devicelogin", "FAKE1234", 899, 0);
        for said in [
            "  https://microsoft.com/devicelogin\n  FAKE1234\n",
            "good for 14 minutes.",
            "Nobody else should ever ask you for it",
            "without --device-code",
        ] {
            assert!(text.contains(said), "{said}: {text}");
        }
        assert!(code_text("a", "b", 60, 0).contains("good for 1 minute."));
        for at in [0, 59, i64::MIN] {
            assert!(code_text("a", "b", at, 0).contains("less than a minute"));
        }
        // Whatever the service sends, nothing gets at the terminal.
        let text = code_text("\u{1b}[2J", "\u{202e}", i64::MAX, i64::MIN);
        assert!(!text.contains(['\u{1b}', '\u{202e}']), "{text}");
    }

    #[test]
    fn a_code_is_for_onedrive_alone() {
        let id = Client::Id("1".to_owned());
        assert_eq!(client_for_code("onedrive", None).unwrap(), None);
        assert_eq!(client_for_code("onedrive", Some(&id)).unwrap(), Some("1"));
        let said = |provider, client| client_for_code(provider, client).unwrap_err().to_string();
        for client in [None, Some(&id)] {
            assert!(said("google", client).contains("Google has no such codes"));
        }
        let file = Client::File("a.json".to_owned());
        assert!(said("onedrive", Some(&file)).contains("Google accounts"));
    }

    #[test]
    fn a_typed_path_is_read_as_a_shell_would() {
        let home = Some("/home/ada");
        for (typed, path) in [
            ("~/Downloads/a b.json", "/home/ada/Downloads/a b.json"),
            ("'/tmp/a.json'", "/tmp/a.json"),
            ("\"~/a.json\"", "/home/ada/a.json"),
            ("'", "'"),
            ("a.json", "a.json"),
        ] {
            assert_eq!(place(typed, home), path);
        }
        assert_eq!(place("~/a", None), "~/a");
    }
}
