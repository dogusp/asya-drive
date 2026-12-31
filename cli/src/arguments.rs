//! The command line.

use std::{ffi::OsString, path::Path};

use asya_drive_ipc::types::{FilesMode, PathsAre, Permission, StopChoice, check_paths};
use asya_drive_log::escape;

/// The deepest `--depth`; far more levels than OneDrive's 400 characters of path hold in practice.
pub(crate) const DEPTH_MAX: u32 = 200;

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    /// Print [`help`].
    Help,
    /// Print the version.
    Version,
    /// Add an account.
    Add(Add),
    /// Sign an account in again.
    SignIn(SignIn),
    /// List the accounts.
    Accounts { json: bool },
    /// Find `SharePoint` sites.
    Sites(Look),
    /// List the libraries that are synced here, or those of a site.
    Libraries(Look),
    /// Sync a library.
    AddLibrary(AddLibrary),
    /// End syncing one.
    StopLibrary(StopLibrary),
    /// Show the folders of an account.
    Folders(Folders),
    /// Choose the folder an account is synced with.
    Setup(Setup),
    /// Choose which folders of the drive are kept here.
    Choose(Choose),
    /// Show what is on this computer and what is online only, or change how files are kept.
    Files(Files),
    /// Always keep files on this computer, or no longer.
    AlwaysKeep { files: OnDrive, kept: bool },
    /// Download files once.
    Download(OnDrive),
    /// Remove from this computer what is safely on the drive.
    FreeUp { files: OnDrive, yes: bool },
    /// Do one of these for the files a file manager names on the standard input.
    FromFileManager(FileAction),
    /// Show how syncing goes, for one account or all.
    Status(Of),
    /// List what does not sync.
    Issues(Issues),
    /// List the files that changed in two places, or say which version stays.
    Conflicts(Conflicts),
    /// Show the documents that wait for the user, or say what becomes of them.
    Documents(Documents),
    /// Print the address of a file on the drive's website.
    WebPage(WebPage),
    /// Stop syncing until told otherwise.
    Pause(Of),
    /// Go on syncing.
    Resume(Of),
    /// Show a safety stop, or answer it.
    Review(Review),
    /// Say which folder to go on with, when the sync folder cannot be used.
    Locate(Locate),
    /// Sync with the drive that replaced the account's.
    UseNewDrive(UseNewDrive),
    /// Sync the large files on a metered network too.
    SyncAnyway(Of),
    /// Show the settings, or change one.
    Settings(Settings),
    /// Ask whether there is a newer version.
    NewVersion { json: bool },
    /// Stop Asya Drive.
    Quit { json: bool },
    /// Make the folders ordinary ones, before the programs are removed.
    BeforeRemoval(BeforeRemoval),
}

/// `asya-drive-cli before-removal`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BeforeRemoval {
    /// Only say what would happen.
    pub(crate) check: bool,
    pub(crate) yes: bool,
    /// How many online-only files the user was told of.
    pub(crate) online_only: Option<u64>,
    pub(crate) json: bool,
}

/// `asya-drive-cli add`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Add {
    /// The provider's id or name; `None`: the only one there is.
    pub(crate) service: Option<String>,
    /// The client to sign in with; `None`: the built-in one, or the user is led through making one.
    pub(crate) client: Option<Client>,
    /// By entering a code on another device.
    pub(crate) device_code: bool,
    pub(crate) json: bool,
}

/// `asya-drive-cli sign-in`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SignIn {
    /// The account's name, e-mail address or id; `None`: the only one.
    pub(crate) account: Option<String>,
    /// The client it signs in with from now on; `None`: the one it has.
    pub(crate) client: Option<Client>,
    /// By entering a code on another device.
    pub(crate) device_code: bool,
    /// Ask for this permission with it, with the client it has.
    pub(crate) allow: Option<Permission>,
    pub(crate) json: bool,
}

/// `asya-drive-cli sites` and `libraries`: an account and what is looked for. Either may be left out, so which of the
/// two a single name is only the accounts there are can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Look {
    pub(crate) first: Option<String>,
    pub(crate) second: Option<String>,
    pub(crate) json: bool,
}

/// `asya-drive-cli add-library`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AddLibrary {
    /// The account's name, e-mail address or id; `None`: the only one that can have libraries.
    pub(crate) account: Option<String>,
    /// The address of the library, of a folder in it or of its site.
    pub(crate) address: String,
    /// How it is set up; its account is the library itself, once that has an id.
    pub(crate) setup: Setup,
}

/// `asya-drive-cli stop-library`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StopLibrary {
    /// The library's name or id.
    pub(crate) library: String,
    /// Do not ask.
    pub(crate) yes: bool,
    pub(crate) json: bool,
}

/// A client of the user's own. Its secret is never an argument: every program can read those.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Client {
    /// In this file of Google's.
    File(String),
    /// With this ID; for Google its secret is asked for.
    Id(String),
    /// The one this Google account has.
    Of(String),
}

/// `asya-drive-cli review`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Review {
    /// The account's name, e-mail address or id; `None`: the only one.
    pub(crate) account: Option<String>,
    /// What becomes of the files; `None`: only show them.
    pub(crate) choice: Option<StopChoice>,
    /// The id of the stop that was shown: the answer holds for no other.
    pub(crate) stop: Option<String>,
    /// Do not ask.
    pub(crate) yes: bool,
    pub(crate) json: bool,
}

/// `asya-drive-cli locate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Locate {
    /// The account's name, e-mail address or id; `None`: the only one.
    pub(crate) account: Option<String>,
    pub(crate) how: How,
    /// How many files are in the folder that is there: agreed to for no other number.
    pub(crate) files: Option<u64>,
    /// The folder may be synced with the drive that replaced the account's.
    pub(crate) new_drive: bool,
    /// The address the account has to be signed in with; `None`: any.
    pub(crate) signed_in_as: Option<String>,
    /// Do not ask.
    pub(crate) yes: bool,
    pub(crate) json: bool,
}

/// How syncing goes on when the folder cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum How {
    /// With this folder; `None`: with what is at the folder's place.
    Folder(Option<String>),
    /// With the folder created again and everything downloaded.
    DownloadAgain,
    /// With the folder that is there, which lost only Asya Drive's marker.
    SameFolder,
}

/// `asya-drive-cli use-new-drive`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UseNewDrive {
    /// The account's name, e-mail address or id; `None`: the only one.
    pub(crate) account: Option<String>,
    /// The id of the new drive that was shown: the answer holds for no other.
    pub(crate) drive: Option<String>,
    /// The address the account has to be signed in with; `None`: any.
    pub(crate) signed_in_as: Option<String>,
    /// Do not ask.
    pub(crate) yes: bool,
    pub(crate) json: bool,
}

/// `asya-drive-cli settings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Settings {
    /// What to turn on or off; `None`: only show them.
    pub(crate) change: Option<(Setting, bool)>,
    pub(crate) json: bool,
}

/// A setting that is on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Setting {
    StartAtLogin,
    Tray,
    WaitOnMetered,
}

impl Setting {
    pub(crate) const ALL: [Self; 3] = [Self::StartAtLogin, Self::Tray, Self::WaitOnMetered];

    /// What it is called on the command line.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::StartAtLogin => "start-at-login",
            Self::Tray => "tray",
            Self::WaitOnMetered => "wait-on-metered",
        }
    }
}

/// A command about an account, with nothing else to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Of {
    /// The account's name, e-mail address or id; `None`: the only one, or all for `status`.
    pub(crate) account: Option<String>,
    pub(crate) json: bool,
}

/// `asya-drive-cli issues`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Issues {
    /// The account's name, e-mail address or id; `None`: the only one.
    pub(crate) account: Option<String>,
    /// Once they are listed, do not tell again of those that are only news.
    pub(crate) dismiss: bool,
    pub(crate) json: bool,
}

/// `asya-drive-cli conflicts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Conflicts {
    /// The account's name, e-mail address or id; `None`: the only one.
    pub(crate) account: Option<String>,
    /// What stays; `None`: only list them.
    pub(crate) choice: Option<ConflictChoice>,
    /// The state of both versions that was shown: the answer holds for no other.
    pub(crate) as_shown: Option<String>,
    /// Do not ask.
    pub(crate) yes: bool,
    pub(crate) json: bool,
}

/// What stays of the conflict with this id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConflictChoice {
    /// Only the drive's version.
    Drive(u64),
    /// Only this computer's.
    Computer(u64),
    Both(u64),
    /// Both, of this one and of every older one.
    BothUpTo(u64),
}

/// `asya-drive-cli documents`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Documents {
    /// The account's name, e-mail address or id; `None`: the only one.
    pub(crate) account: Option<String>,
    /// What becomes of them; `None`: only show them.
    pub(crate) choice: Option<DocumentChoice>,
    /// The links that are meant, one name per level; empty: all.
    pub(crate) only: Vec<Vec<String>>,
    /// The id of the list that was shown: the answer holds for no other.
    pub(crate) list: Option<String>,
    /// Do not ask.
    pub(crate) yes: bool,
    pub(crate) json: bool,
}

/// What becomes of documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DocumentChoice {
    /// Their links, deleted here, are made again.
    BringBack,
    /// They follow their deleted links, to the drive's trash.
    Trash,
    /// They come out of the drive's trash.
    Restore,
}

impl DocumentChoice {
    #[cfg(test)]
    pub(crate) const ALL: [Self; 3] = [Self::BringBack, Self::Trash, Self::Restore];

    /// The word for the JSON.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::BringBack => "bring_back",
            Self::Trash => "trash",
            Self::Restore => "restore",
        }
    }
}

/// `asya-drive-cli web-page`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WebPage {
    /// The account's name, e-mail address or id; `None`: the only one.
    pub(crate) account: Option<String>,
    /// The file, as it was typed: its name can hold a slash. `None`: the drive's trash.
    pub(crate) path: Option<String>,
    pub(crate) json: bool,
}

/// `asya-drive-cli setup`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Setup {
    /// The account's name, e-mail address or id; `None`: the only one.
    pub(crate) account: Option<String>,
    /// The folder on this computer; `None`: the one Asya Drive proposes.
    pub(crate) folder: Option<String>,
    /// The folders on the drive to leave out, one name per level.
    pub(crate) exclude: Vec<Vec<String>>,
    /// The address the account has to be signed in with; `None`: any.
    pub(crate) signed_in_as: Option<String>,
    /// Do not ask.
    pub(crate) yes: bool,
    /// Of an account that only downloads: send what is changed here too.
    pub(crate) both_ways: bool,
    /// How its files are to be kept; `None`: as Asya Drive proposes.
    pub(crate) files: Option<FilesMode>,
    pub(crate) json: bool,
}

/// `asya-drive-cli files`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Files {
    /// The account's name, e-mail address or id; `None`: the only one.
    pub(crate) account: Option<String>,
    /// How they are to be kept; `None`: only show how they are.
    pub(crate) change: Option<FilesMode>,
    /// The folder in which the one with everything is to be, where the system had chosen it (a Mac).
    pub(crate) folder: Option<String>,
    /// Do not ask.
    pub(crate) yes: bool,
    pub(crate) json: bool,
}

/// Files and folders on the drive of an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OnDrive {
    /// The account's name, e-mail address or id; `None`: the only one.
    pub(crate) account: Option<String>,
    /// Each with a slash at its start and one between the names, as [`check_paths`] takes them. Empty only for
    /// `free-up --all`.
    pub(crate) paths: Vec<String>,
    pub(crate) json: bool,
}

/// What can be done with files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileAction {
    Download,
    AlwaysKeep,
    StopKeeping,
    FreeUp,
}

/// `asya-drive-cli choose`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Choose {
    /// The account's name, e-mail address or id; `None`: the only one.
    pub(crate) account: Option<String>,
    /// The folders on the drive to leave out from now on, one name per level.
    pub(crate) exclude: Vec<Vec<String>>,
    /// Those to keep, with all that is in them.
    pub(crate) include: Vec<Vec<String>>,
    /// The id of the preview that was shown: the answer holds for no other.
    pub(crate) preview: Option<String>,
    /// The address the account has to be signed in with; `None`: any.
    pub(crate) signed_in_as: Option<String>,
    /// Do not ask.
    pub(crate) yes: bool,
    pub(crate) json: bool,
}

/// `asya-drive-cli folders`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Folders {
    /// The account's name, e-mail address or id; `None`: the only one.
    pub(crate) account: Option<String>,
    /// The folder, one name per level; empty: the top level.
    pub(crate) path: Vec<String>,
    /// How many levels below it are shown.
    pub(crate) depth: u32,
    pub(crate) json: bool,
}

/// A command line the program does not accept. Arguments are shown escaped, so none can change
/// the terminal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum UsageError {
    #[error("no command given")]
    NoCommand,
    #[error("unknown command `{0}`")]
    UnknownCommand(String),
    #[error("unknown option `{0}`")]
    UnknownOption(String),
    #[error("unexpected argument `{0}`")]
    TooMany(String),
    #[error("`--depth` needs a number from 1 to {DEPTH_MAX}")]
    Depth,
    #[error("`--exclude` needs a folder on the drive, such as /Pictures")]
    Exclude,
    #[error("`--include` needs a folder on the drive, such as /Pictures")]
    Include,
    #[error("`choose` needs at least one folder, with `--exclude PATH` or `--include PATH`")]
    Choose,
    #[error("`--preview` needs the id `asya-drive-cli choose` shows")]
    Preview,
    #[error("give only one of `--bring-back`, `--keep-here` and `--delete`")]
    OneChoice,
    #[error("`--as` needs the address the account has to be signed in with")]
    As,
    #[error("`--stop` needs the id `asya-drive-cli review` shows, and one of the choices")]
    Stop,
    #[error("give only one of `--bring-back`, `--trash` and `--restore`")]
    OneDocumentChoice,
    #[error("`--only` needs the path of a link as `asya-drive-cli documents` shows it")]
    Only,
    #[error("`--list` needs the id that is shown, and one of the choices")]
    List,
    #[error("`--keep` needs `drive`, `computer` or `both`, once")]
    Keep,
    #[error(
        "`--keep` goes with `--conflict` and the number `asya-drive-cli conflicts` shows; `--keep both` \
         can go with `--up-to` instead"
    )]
    Conflict,
    #[error("`--as-shown` needs the id that is shown, and `--keep drive` or `--keep computer`")]
    AsShown,
    #[error("give only one of FOLDER, `--download-again` and `--same-folder`")]
    OneFolder,
    #[error("`--files` goes with `--same-folder` and needs the number of files `locate` shows")]
    Files,
    #[error("`--new-drive` needs the FOLDER to sync with the new drive")]
    NewDrive,
    #[error("`--drive` needs the id `asya-drive-cli use-new-drive` shows")]
    Drive,
    #[error(
        "to change a setting, give its name and `on` or `off`, such as `settings tray off`; the \
         names are start-at-login, tray and wait-on-metered"
    )]
    Setting,
    #[error(
        "give only one of `--client FILE`, `--client-id ID` and, for `add`, `--client-of ACCOUNT`"
    )]
    Client,
    #[error(
        "`--allow` needs `sites` or `uploads`, and goes with neither another client nor `--device-code`"
    )]
    Allow,
    #[error(
        "`add-library` needs the address of a library as the browser shows it, which begins with https://"
    )]
    Address,
    #[error("`stop-library` needs the name of a library, as `asya-drive-cli libraries` shows it")]
    Library,
    #[error("give only one of `--when-opened` and `--everything`")]
    OneWay,
    #[error("`--folder` needs the folder in which the files are to be, and `--everything`")]
    Folder,
    #[error("this needs at least one file or folder on the drive, such as /Documents/Plan.odt")]
    Paths,
    #[error(
        "`free-up` needs files or folders on the drive, such as /Pictures, or `--all` for everything \
         that isn't always kept"
    )]
    FreeUp,
    #[error(
        "with `--from-file-manager` the files come on the standard input; only `always-keep` takes one \
         more option, `--stop`"
    )]
    FromFileManager,
    #[error("give only one of `--check` and `--yes`")]
    Check,
    #[error(
        "`--online-only` goes with `--yes` and needs the number of files `before-removal --check` shows"
    )]
    OnlineOnly,
    #[error("the argument `{0}` is not valid UTF-8")]
    NotUtf8(String),
}

/// Reads the arguments that follow the program's name.
pub(crate) fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Command, UsageError> {
    let mut arguments = arguments
        .into_iter()
        .map(|argument| {
            argument
                .into_string()
                .map_err(|argument| UsageError::NotUtf8(escape(&argument.to_string_lossy())))
        })
        .collect::<Result<Vec<_>, _>>()?
        .into_iter();
    let command = arguments.next().ok_or(UsageError::NoCommand)?;
    let kind = match command.as_str() {
        "-h" | "--help" | "help" => return Ok(Command::Help),
        "-V" | "--version" => return Ok(Command::Version),
        "add" => Kind::Add,
        "sign-in" => Kind::SignIn,
        "accounts" => Kind::Accounts,
        "sites" => Kind::Look(Command::Sites),
        "libraries" => Kind::Look(Command::Libraries),
        "add-library" => Kind::AddLibrary,
        "stop-library" => Kind::StopLibrary,
        "folders" => Kind::Folders,
        "setup" => Kind::Setup,
        "choose" => Kind::Choose,
        "files" => Kind::Files,
        "always-keep" => Kind::Named(FileAction::AlwaysKeep),
        "download" => Kind::Named(FileAction::Download),
        "free-up" => Kind::Named(FileAction::FreeUp),
        "status" => Kind::Of(Command::Status),
        "issues" => Kind::Issues,
        "conflicts" => Kind::Conflicts,
        "documents" => Kind::Documents,
        "web-page" => Kind::WebPage,
        "pause" => Kind::Of(Command::Pause),
        "resume" => Kind::Of(Command::Resume),
        "review" => Kind::Review,
        "locate" => Kind::Locate,
        "use-new-drive" => Kind::UseNewDrive,
        "sync-anyway" => Kind::Of(Command::SyncAnyway),
        "settings" => Kind::Settings,
        "new-version" => Kind::NewVersion,
        "quit" => Kind::Quit,
        "before-removal" => Kind::BeforeRemoval,
        option if option.starts_with('-') => {
            return Err(UsageError::UnknownOption(escape(option)));
        }
        other => return Err(UsageError::UnknownCommand(escape(other))),
    };
    match Given::read(kind, arguments)? {
        Some(given) => given.command(kind),
        None => Ok(Command::Help),
    }
}

/// Which command was given.
#[derive(Clone, Copy)]
enum Kind {
    Add,
    SignIn,
    Accounts,
    /// One that looks for something, with an account or without.
    Look(fn(Look) -> Command),
    AddLibrary,
    StopLibrary,
    Folders,
    Setup,
    Choose,
    Files,
    /// One about files on the drive that are named.
    Named(FileAction),
    Issues,
    Conflicts,
    Documents,
    WebPage,
    Review,
    Locate,
    UseNewDrive,
    Settings,
    NewVersion,
    Quit,
    BeforeRemoval,
    /// One that takes an account and nothing else.
    Of(fn(Of) -> Command),
}

/// The arguments that are no options, in their order.
type Names = std::iter::Peekable<std::vec::IntoIter<String>>;

/// What followed the command.
#[derive(Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is an option of the command line"
)]
struct Given {
    names: Vec<String>,
    depth: u32,
    exclude: Vec<Vec<String>>,
    include: Vec<Vec<String>>,
    preview: Option<String>,
    signed_in_as: Option<String>,
    yes: bool,
    both_ways: bool,
    dismiss: bool,
    choice: Option<StopChoice>,
    stop: Option<String>,
    documents: Option<DocumentChoice>,
    only: Vec<Vec<String>>,
    list: Option<String>,
    of_conflict: OfConflict,
    /// How to go on without naming a folder.
    how: Option<How>,
    files: Option<u64>,
    new_drive: bool,
    drive: Option<String>,
    client: Option<Client>,
    device_code: bool,
    allow: Option<Permission>,
    keep_files: Option<FilesMode>,
    /// Of `files`: where they are to be.
    folder: Option<String>,
    /// Of `always-keep`: no longer.
    no_longer: bool,
    all: bool,
    from_file_manager: bool,
    /// Of `before-removal`.
    check: bool,
    online_only: Option<u64>,
    json: bool,
}

/// The options of `conflicts`.
#[derive(Default)]
struct OfConflict {
    keep: Option<String>,
    one: Option<u64>,
    up_to: Option<u64>,
    as_shown: Option<String>,
}

impl OfConflict {
    fn read(
        &mut self,
        option: &str,
        value: Option<String>,
        arguments: &mut impl Iterator<Item = String>,
    ) -> Result<(), UsageError> {
        if !matches!(option, "--keep" | "--conflict" | "--up-to" | "--as-shown") {
            return Err(UsageError::UnknownOption(escape(option)));
        }
        let value = value.or_else(|| arguments.next());
        let number = || {
            let number = value.as_deref().and_then(|text| text.parse().ok());
            number
                .filter(|&id: &u64| id > 0)
                .ok_or(UsageError::Conflict)
        };
        match option {
            // Of two that differ one would be passed over without a word.
            "--keep" if self.keep.is_some() => return Err(UsageError::Keep),
            "--keep" => self.keep = Some(value.ok_or(UsageError::Keep)?),
            "--conflict" => self.one = Some(number()?),
            "--up-to" => self.up_to = Some(number()?),
            _ => self.as_shown = Some(value.ok_or(UsageError::AsShown)?),
        }
        Ok(())
    }

    /// The command these make.
    fn command(
        self,
        account: Option<String>,
        yes: bool,
        json: bool,
    ) -> Result<Command, UsageError> {
        Ok(Command::Conflicts(Conflicts {
            account,
            choice: self.choice()?,
            as_shown: self.as_shown,
            yes,
            json,
        }))
    }

    fn choice(&self) -> Result<Option<ConflictChoice>, UsageError> {
        let Some(keep) = &self.keep else {
            return match (self.one.or(self.up_to), &self.as_shown) {
                (None, None) => Ok(None),
                (Some(_), _) => Err(UsageError::Conflict),
                (None, Some(_)) => Err(UsageError::AsShown),
            };
        };
        let choice = match (keep.as_str(), self.one, self.up_to) {
            ("drive", Some(id), None) => ConflictChoice::Drive(id),
            ("computer", Some(id), None) => ConflictChoice::Computer(id),
            ("both", Some(id), None) => ConflictChoice::Both(id),
            ("both", None, Some(id)) => ConflictChoice::BothUpTo(id),
            ("drive" | "computer" | "both", ..) => return Err(UsageError::Conflict),
            _ => return Err(UsageError::Keep),
        };
        // Keeping both moves nothing, whatever the versions are by now.
        if keep == "both" && self.as_shown.is_some() {
            return Err(UsageError::AsShown);
        }
        Ok(Some(choice))
    }
}

/// Has files downloaded, or takes them from this computer.
fn of_space(kind: Kind) -> bool {
    matches!(kind, Kind::Files | Kind::Named(FileAction::FreeUp))
}

/// The number an option was given.
fn number(given: Option<String>, missing: UsageError) -> Result<u64, UsageError> {
    given.and_then(|given| given.parse().ok()).ok_or(missing)
}

/// What an option was given, which must not be empty.
fn filled(given: Option<String>, missing: UsageError) -> Result<String, UsageError> {
    given.filter(|given| !given.is_empty()).ok_or(missing)
}

impl Given {
    /// Reads the arguments that `kind` takes; `None` when one asks for the help.
    #[allow(clippy::too_many_lines, reason = "the table of the options")]
    fn read(
        kind: Kind,
        mut arguments: impl Iterator<Item = String>,
    ) -> Result<Option<Self>, UsageError> {
        let is_folders = matches!(kind, Kind::Folders);
        let is_setup = matches!(kind, Kind::Setup);
        let sets_up = is_setup || matches!(kind, Kind::AddLibrary);
        let is_choose = matches!(kind, Kind::Choose);
        let is_review = matches!(kind, Kind::Review);
        let is_locate = matches!(kind, Kind::Locate);
        let is_add = matches!(kind, Kind::Add);
        let signs_in = is_add || matches!(kind, Kind::SignIn);
        let is_documents = matches!(kind, Kind::Documents);
        let is_conflicts = matches!(kind, Kind::Conflicts);
        // Has files synced with an account, or others than before.
        let syncs = sets_up || is_choose || is_locate || matches!(kind, Kind::UseNewDrive);
        let is_removal = matches!(kind, Kind::BeforeRemoval);
        let is_stop = matches!(kind, Kind::StopLibrary);
        let asks = syncs
            || is_review
            || is_documents
            || is_conflicts
            || is_removal
            || is_stop
            || of_space(kind);
        let mut given = Self {
            depth: 1,
            ..Self::default()
        };
        // After `--` everything is a name, also what starts with a dash.
        let mut only_names = false;
        while let Some(argument) = arguments.next() {
            if only_names || !argument.starts_with('-') {
                given.names.push(argument);
                continue;
            }
            // `--option=value` is the same as `--option value`.
            let (option, value) = match argument.split_once('=') {
                Some((option, value)) => (option, Some(value.to_owned())),
                None => (argument.as_str(), None),
            };
            match (option, &value) {
                ("--", None) => only_names = true,
                ("-h" | "--help", None) => return Ok(None),
                ("--json", None) => given.json = true,
                ("-y" | "--yes", None) if asks => given.yes = true,
                ("--as", _) if syncs => {
                    let address = value.or_else(|| arguments.next());
                    given.signed_in_as = Some(filled(address, UsageError::As)?);
                }
                ("--both-ways", None) if is_setup => given.both_ways = true,
                ("--dismiss", None) if matches!(kind, Kind::Issues) => given.dismiss = true,
                ("--bring-back", None) if is_review => given.choose(StopChoice::BringBack)?,
                ("--keep-here", None) if is_review => given.choose(StopChoice::KeepHere)?,
                ("--delete", None) if is_review => given.choose(StopChoice::ApplyDeletions)?,
                ("--stop", _) if is_review => {
                    given.stop = Some(value.or_else(|| arguments.next()).ok_or(UsageError::Stop)?);
                }
                ("--when-opened" | "--everything", None)
                    if sets_up || matches!(kind, Kind::Files) =>
                {
                    given.keep(option)?;
                }
                ("--folder", _) if matches!(kind, Kind::Files) => {
                    let folder = value.or_else(|| arguments.next());
                    given.folder = Some(filled(folder, UsageError::Folder)?);
                }
                ("--download-again", None) if is_locate => given.go_on(How::DownloadAgain)?,
                ("--same-folder", None) if is_locate => given.go_on(How::SameFolder)?,
                ("--files", _) if is_locate => {
                    let files = value.or_else(|| arguments.next());
                    given.files = Some(number(files, UsageError::Files)?);
                }
                ("--check", None) if is_removal => given.check = true,
                ("--online-only", _) if is_removal => {
                    let files = value.or_else(|| arguments.next());
                    given.online_only = Some(number(files, UsageError::OnlineOnly)?);
                }
                ("--new-drive", None) if is_locate => given.new_drive = true,
                ("--drive", _) if matches!(kind, Kind::UseNewDrive) => {
                    given.drive = Some(
                        value
                            .or_else(|| arguments.next())
                            .ok_or(UsageError::Drive)?,
                    );
                }
                ("--client" | "--client-id" | "--client-of", _)
                    if signs_in && (is_add || option != "--client-of") =>
                {
                    let given_value = value.or_else(|| arguments.next());
                    given.sign_in_with(option, given_value)?;
                }
                ("--device-code", None) if signs_in => given.device_code = true,
                ("--allow", _) if matches!(kind, Kind::SignIn) => {
                    let permission = value.or_else(|| arguments.next());
                    given.allow = Some(permission_called(permission.as_deref())?);
                }
                ("--depth", _) if is_folders => {
                    let depth = value.or_else(|| arguments.next());
                    given.depth = parse_depth(&depth.ok_or(UsageError::Depth)?)?;
                }
                ("--exclude", _) if sets_up || is_choose => {
                    let folder = value.or_else(|| arguments.next());
                    given.exclude.push(one_folder(folder, UsageError::Exclude)?);
                }
                ("--include", _) if is_choose => {
                    let folder = value.or_else(|| arguments.next());
                    given.include.push(one_folder(folder, UsageError::Include)?);
                }
                ("--preview", _) if is_choose => {
                    given.preview = Some(
                        value
                            .or_else(|| arguments.next())
                            .ok_or(UsageError::Preview)?,
                    );
                }
                _ if is_conflicts => {
                    given.of_conflict.read(option, value, &mut arguments)?;
                }
                _ if is_documents => {
                    given.of_documents(option, value, &mut arguments)?;
                }
                _ => given.of_named(kind, &argument)?,
            }
        }
        given.is_whole(kind)?;
        Ok(Some(given))
    }

    /// Whether what `kind` needs beside the options that were given is there.
    fn is_whole(&self, kind: Kind) -> Result<(), UsageError> {
        match kind {
            // Documents are named only to say what becomes of them.
            Kind::Documents if self.documents.is_none() && self.list.is_some() => {
                Err(UsageError::List)
            }
            Kind::Documents if self.documents.is_none() && !self.only.is_empty() => {
                Err(UsageError::Only)
            }
            Kind::SignIn if self.allow.is_some() && (self.client.is_some() || self.device_code) => {
                Err(UsageError::Allow)
            }
            Kind::Choose if self.exclude.is_empty() && self.include.is_empty() => {
                Err(UsageError::Choose)
            }
            Kind::Files
                if self.folder.is_some() && self.keep_files != Some(FilesMode::Everything) =>
            {
                Err(UsageError::Folder)
            }
            // A stop is named only to answer it.
            Kind::Review if self.stop.is_some() && self.choice.is_none() => Err(UsageError::Stop),
            _ => Ok(()),
        }
    }

    /// Reads an option that only the commands about named files have.
    fn of_named(&mut self, kind: Kind, argument: &str) -> Result<(), UsageError> {
        match (argument, kind) {
            ("--stop", Kind::Named(FileAction::AlwaysKeep)) => self.no_longer = true,
            ("--all", Kind::Named(FileAction::FreeUp)) => self.all = true,
            ("--from-file-manager", Kind::Named(_)) => self.from_file_manager = true,
            _ => return Err(UsageError::UnknownOption(escape(argument))),
        }
        Ok(())
    }

    fn keep(&mut self, option: &str) -> Result<(), UsageError> {
        let files = if option == "--everything" {
            FilesMode::Everything
        } else {
            FilesMode::WhenOpened
        };
        match self.keep_files.replace(files) {
            Some(before) if before != files => Err(UsageError::OneWay),
            _ => Ok(()),
        }
    }

    /// The command about named files these make: with `action`, or its opposite.
    fn of_files(self, action: FileAction, names: &mut Names) -> Result<Command, UsageError> {
        let action = if self.no_longer {
            FileAction::StopKeeping
        } else {
            action
        };
        if self.from_file_manager {
            // Nothing is asked, nothing is printed, and a file of one kind is not mixed with the other.
            if self.yes || self.all || self.json || names.peek().is_some() {
                return Err(UsageError::FromFileManager);
            }
            return Ok(Command::FromFileManager(action));
        }
        let account = names.next_if(|name| !name.starts_with('/'));
        let paths = names
            .map(|path| on_drive(&path))
            .collect::<Option<Vec<_>>>();
        let error = if action == FileAction::FreeUp {
            UsageError::FreeUp
        } else {
            UsageError::Paths
        };
        let Some(paths) = paths.filter(|paths| paths.is_empty() == self.all) else {
            return Err(error);
        };
        let files = OnDrive {
            account,
            paths,
            json: self.json,
        };
        Ok(match action {
            FileAction::Download => Command::Download(files),
            FileAction::AlwaysKeep => Command::AlwaysKeep { files, kept: true },
            FileAction::StopKeeping => Command::AlwaysKeep { files, kept: false },
            FileAction::FreeUp => Command::FreeUp {
                files,
                yes: self.yes,
            },
        })
    }

    fn choose(&mut self, choice: StopChoice) -> Result<(), UsageError> {
        match self.choice.replace(choice) {
            Some(before) if before != choice => Err(UsageError::OneChoice),
            _ => Ok(()),
        }
    }

    /// Reads an option that only `documents` has.
    fn of_documents(
        &mut self,
        option: &str,
        value: Option<String>,
        arguments: &mut impl Iterator<Item = String>,
    ) -> Result<(), UsageError> {
        let choice = match (option, &value) {
            ("--bring-back", None) => DocumentChoice::BringBack,
            ("--trash", None) => DocumentChoice::Trash,
            ("--restore", None) => DocumentChoice::Restore,
            ("--only", _) => {
                let link = value.or_else(|| arguments.next());
                self.only.push(one_folder(link, UsageError::Only)?);
                return Ok(());
            }
            ("--list", _) => {
                let list = value.or_else(|| arguments.next());
                self.list = Some(list.ok_or(UsageError::List)?);
                return Ok(());
            }
            _ => return Err(UsageError::UnknownOption(escape(option))),
        };
        match self.documents.replace(choice) {
            Some(before) if before != choice => Err(UsageError::OneDocumentChoice),
            _ => Ok(()),
        }
    }

    fn sign_in_with(&mut self, option: &str, value: Option<String>) -> Result<(), UsageError> {
        let value = value.filter(|value| !value.is_empty());
        let value = value.ok_or(UsageError::Client)?;
        let client = match option {
            "--client" => Client::File(value),
            "--client-id" => Client::Id(value),
            _ => Client::Of(value),
        };
        match self.client.replace(client) {
            None => Ok(()),
            Some(_) => Err(UsageError::Client),
        }
    }

    fn go_on(&mut self, how: How) -> Result<(), UsageError> {
        if self.how.as_ref().is_some_and(|before| *before != how) {
            return Err(UsageError::OneFolder);
        }
        self.how = Some(how);
        Ok(())
    }

    fn setup(self, names: &mut Names) -> Command {
        // A quoted `~/…` reaches us as it is; the service knows the home folder.
        let account = names.next_if(|name| !is_place(name));
        Command::Setup(self.set_up(account, names))
    }

    fn add_library(self, names: &mut Names) -> Result<Command, UsageError> {
        let account = names.next_if(|name| !is_address(name));
        let address = names.next_if(|name| is_address(name));
        Ok(Command::AddLibrary(AddLibrary {
            account,
            address: address.ok_or(UsageError::Address)?,
            setup: self.set_up(None, names),
        }))
    }

    fn stop_library(self, names: &mut Names) -> Result<Command, UsageError> {
        Ok(Command::StopLibrary(StopLibrary {
            library: filled(names.next(), UsageError::Library)?,
            yes: self.yes,
            json: self.json,
        }))
    }

    fn locate(self, names: &mut Names) -> Result<Command, UsageError> {
        Ok(Command::Locate(Locate {
            account: names.next_if(|name| !is_place(name)),
            how: located(self.how, names.next(), self.files, self.new_drive)?,
            files: self.files,
            new_drive: self.new_drive,
            signed_in_as: self.signed_in_as,
            yes: self.yes,
            json: self.json,
        }))
    }

    /// How `account` is set up, with the folder that comes next.
    fn set_up(self, account: Option<String>, names: &mut Names) -> Setup {
        Setup {
            account,
            folder: names.next(),
            exclude: self.exclude,
            signed_in_as: self.signed_in_as,
            yes: self.yes,
            both_ways: self.both_ways,
            files: self.keep_files,
            json: self.json,
        }
    }

    fn before_removal(&self) -> Result<Command, UsageError> {
        if self.check && self.yes {
            return Err(UsageError::Check);
        }
        if self.online_only.is_some() && !self.yes {
            return Err(UsageError::OnlineOnly);
        }
        Ok(Command::BeforeRemoval(BeforeRemoval {
            check: self.check,
            yes: self.yes,
            online_only: self.online_only,
            json: self.json,
        }))
    }

    /// The command these make of `kind`.
    fn command(mut self, kind: Kind) -> Result<Command, UsageError> {
        let json = self.json;
        let mut names = std::mem::take(&mut self.names).into_iter().peekable();
        // `/…` can only be meant as a path, so with one account its name may be left out.
        let command = match kind {
            Kind::Add => Command::Add(Add {
                service: names.next(),
                client: self.client,
                device_code: self.device_code,
                json,
            }),
            Kind::SignIn => Command::SignIn(SignIn {
                account: names.next(),
                client: self.client,
                device_code: self.device_code,
                allow: self.allow,
                json,
            }),
            Kind::Accounts => Command::Accounts { json },
            Kind::Look(command) => command(Look {
                first: names.next(),
                second: names.next(),
                json,
            }),
            Kind::AddLibrary => self.add_library(&mut names)?,
            Kind::StopLibrary => self.stop_library(&mut names)?,
            Kind::Folders => Command::Folders(Folders {
                account: names.next_if(|name| !name.starts_with('/')),
                path: names.next().map_or_else(Vec::new, |path| levels(&path)),
                depth: self.depth,
                json,
            }),
            Kind::Setup => self.setup(&mut names),
            Kind::Files => Command::Files(Files {
                account: names.next(),
                change: self.keep_files,
                folder: self.folder,
                yes: self.yes,
                json,
            }),
            Kind::Named(action) => self.of_files(action, &mut names)?,
            Kind::Choose => Command::Choose(Choose {
                account: names.next(),
                exclude: self.exclude,
                include: self.include,
                preview: self.preview,
                signed_in_as: self.signed_in_as,
                yes: self.yes,
                json,
            }),
            Kind::Issues => Command::Issues(Issues {
                account: names.next(),
                dismiss: self.dismiss,
                json,
            }),
            Kind::Conflicts => self.of_conflict.command(names.next(), self.yes, json)?,
            Kind::Documents => Command::Documents(Documents {
                account: names.next(),
                choice: self.documents,
                only: self.only,
                list: self.list,
                yes: self.yes,
                json,
            }),
            Kind::WebPage => Command::WebPage(WebPage {
                account: names.next_if(|name| !name.starts_with('/')),
                path: names.next(),
                json,
            }),
            Kind::Review => Command::Review(Review {
                account: names.next(),
                choice: self.choice,
                stop: self.stop,
                yes: self.yes,
                json,
            }),
            Kind::Locate => self.locate(&mut names)?,
            Kind::UseNewDrive => Command::UseNewDrive(UseNewDrive {
                account: names.next(),
                drive: self.drive,
                signed_in_as: self.signed_in_as,
                yes: self.yes,
                json,
            }),
            Kind::Settings => Command::Settings(Settings {
                change: changed(names.next(), names.next().as_deref())?,
                json,
            }),
            Kind::NewVersion => Command::NewVersion { json },
            Kind::Quit => Command::Quit { json },
            Kind::BeforeRemoval => self.before_removal()?,
            Kind::Of(command) => command(Of {
                account: names.next(),
                json,
            }),
        };
        match names.next() {
            None => Ok(command),
            Some(extra) => Err(UsageError::TooMany(escape(&extra))),
        }
    }
}

/// How `locate` goes on: with the `folder` that was named, or as an option says. The number of files and
/// the word for another drive each belong to one of these.
fn located(
    how: Option<How>,
    folder: Option<String>,
    files: Option<u64>,
    new_drive: bool,
) -> Result<How, UsageError> {
    let how = match (how, folder) {
        (None, folder) => How::Folder(folder),
        (Some(how), None) => how,
        (Some(_), Some(_)) => return Err(UsageError::OneFolder),
    };
    if files.is_some() && how != How::SameFolder {
        return Err(UsageError::Files);
    }
    if new_drive && !matches!(how, How::Folder(Some(_))) {
        return Err(UsageError::NewDrive);
    }
    Ok(how)
}

/// The permission `--allow` names.
fn permission_called(name: Option<&str>) -> Result<Permission, UsageError> {
    match name {
        Some("sites") => Ok(Permission::Sites),
        Some("uploads") => Ok(Permission::Uploads),
        _ => Err(UsageError::Allow),
    }
}

/// Whether `text` is meant as an address of a website, not as a name.
pub(crate) fn is_address(text: &str) -> bool {
    text.contains("://") || text.to_ascii_lowercase().contains(".sharepoint.")
}

/// Whether `name` can only be meant as a folder on this computer.
fn is_place(name: &str) -> bool {
    name.starts_with('/')
        || name.starts_with("~/")
        || (cfg!(windows) && (Path::new(name).is_absolute() || name.starts_with(r"~\")))
}

/// What `settings` changes; `None` when no setting is named.
fn changed(
    name: Option<String>,
    value: Option<&str>,
) -> Result<Option<(Setting, bool)>, UsageError> {
    name.map(|name| change(&name, value)).transpose()
}

/// The setting called `name`, and whether it is to be on.
fn change(name: &str, value: Option<&str>) -> Result<(Setting, bool), UsageError> {
    let setting = Setting::ALL
        .into_iter()
        .find(|setting| setting.name() == name)
        .ok_or(UsageError::Setting)?;
    match value {
        Some("on") => Ok((setting, true)),
        Some("off") => Ok((setting, false)),
        _ => Err(UsageError::Setting),
    }
}

/// The names in a path on the drive, one per level.
pub(crate) fn levels(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A file or folder on the drive as the service takes it; `None` for the whole drive, which is no choice among
/// its files, and for what can't be there.
fn on_drive(path: &str) -> Option<String> {
    let names = levels(path);
    let path = format!("/{}", names.join("/"));
    let fits =
        !names.is_empty() && check_paths(PathsAre::Drive, &[path.clone().into_bytes()]).is_ok();
    fits.then_some(path)
}

/// The folder an option names. Without a name it would be the whole drive, which gives `error`.
fn one_folder(path: Option<String>, error: UsageError) -> Result<Vec<String>, UsageError> {
    let folder = path.map(|path| levels(&path));
    folder.filter(|names| !names.is_empty()).ok_or(error)
}

fn parse_depth(text: &str) -> Result<u32, UsageError> {
    text.parse()
        .ok()
        .filter(|depth| (1..=DEPTH_MAX).contains(depth))
        .ok_or(UsageError::Depth)
}

/// How the commands are written.
const USAGE: &str = "Usage:
  asya-drive-cli add [SERVICE] [--client FILE | --client-id ID | --client-of ACCOUNT]
                     [--device-code] [--json]
  asya-drive-cli sign-in [ACCOUNT] [--client FILE | --client-id ID] [--device-code] [--json]
  asya-drive-cli sign-in [ACCOUNT] --allow sites|uploads [--json]
  asya-drive-cli accounts [--json]
  asya-drive-cli sites [ACCOUNT] [WORDS] [--json]
  asya-drive-cli libraries [ACCOUNT] [SITE] [--json]
  asya-drive-cli add-library [ACCOUNT] ADDRESS [FOLDER] [--when-opened | --everything]
                             [--exclude PATH]... [--as ADDRESS] [--yes] [--json]
  asya-drive-cli stop-library LIBRARY [--yes] [--json]
  asya-drive-cli folders [ACCOUNT] [PATH] [--depth N] [--json]
  asya-drive-cli setup [ACCOUNT] [FOLDER] [--when-opened | --everything] [--exclude PATH]...
                       [--as ADDRESS] [--yes] [--json]
  asya-drive-cli setup [ACCOUNT] --both-ways [--as ADDRESS] [--yes] [--json]
  asya-drive-cli choose [ACCOUNT] [--exclude PATH]... [--include PATH]... [--preview ID]
                        [--as ADDRESS] [--yes] [--json]
  asya-drive-cli files [ACCOUNT] [--when-opened | --everything [--folder FOLDER]] [--yes] [--json]
  asya-drive-cli always-keep [ACCOUNT] PATH... [--stop] [--json]
  asya-drive-cli download [ACCOUNT] PATH... [--json]
  asya-drive-cli free-up [ACCOUNT] PATH... | --all [--yes] [--json]
  asya-drive-cli status [ACCOUNT] [--json]
  asya-drive-cli issues [ACCOUNT] [--dismiss] [--json]
  asya-drive-cli conflicts [ACCOUNT] [--json]
  asya-drive-cli conflicts [ACCOUNT] --keep drive|computer --conflict ID [--as-shown ID]
                           [--yes] [--json]
  asya-drive-cli conflicts [ACCOUNT] --keep both --conflict ID|--up-to ID [--json]
  asya-drive-cli documents [ACCOUNT] [--bring-back | --trash | --restore] [--only PATH]...
                           [--list ID] [--yes] [--json]
  asya-drive-cli web-page [ACCOUNT] [PATH] [--json]
  asya-drive-cli pause [ACCOUNT] [--json]
  asya-drive-cli resume [ACCOUNT] [--json]
  asya-drive-cli review [ACCOUNT] [--bring-back | --keep-here | --delete]
                        [--stop ID] [--yes] [--json]
  asya-drive-cli locate [ACCOUNT] [FOLDER [--new-drive] | --download-again |
                        --same-folder [--files N]] [--as ADDRESS] [--yes] [--json]
  asya-drive-cli use-new-drive [ACCOUNT] [--drive ID] [--as ADDRESS] [--yes] [--json]
  asya-drive-cli sync-anyway [ACCOUNT] [--json]
  asya-drive-cli settings [NAME on|off] [--json]
  asya-drive-cli new-version [--json]
  asya-drive-cli quit [--json]
  asya-drive-cli before-removal [--check | --yes [--online-only N]] [--json]
";

/// What they do.
const COMMANDS: &str = "Commands:
  add       Add an account: sign in with a browser here, or on another device by pasting the
            address it ends at
  sign-in   Sign an account in again, or give it another client
  accounts  List the accounts
  sites     List the SharePoint sites you follow, or find some by name
  libraries List the SharePoint libraries that are synced here, or those of a site
  add-library
            Sync a library of a SharePoint site: it becomes a folder on this computer, as with
            `setup`. What you delete in it is deleted for everyone who uses the site
  stop-library
            Stop syncing a library. Its files stay on this computer, but for those that are online
            only, and nothing changes on the site
  folders   Show the folders on an account's drive, with what they hold
  setup     Choose the folder on this computer an account is synced with, and start syncing it
            both ways: changes and deletions on either side reach the other
  choose    Choose which folders of the drive are kept on this computer. One that is left out goes
            to the trash here and stays on the drive
  files     Show how much is on this computer and how much is online only, and what is always kept;
            or change how files are kept
  always-keep
            Always keep files or folders on this computer, or with --stop no longer. Nothing is
            removed by it
  download  Download files or folders that are online only, once: new versions don't come by
            themselves
  free-up   Remove files from this computer that are safely on the drive. They stay visible and
            download when they are opened
  status    Show how syncing goes, for all accounts and their libraries when none is named
  issues    List the files that do not sync, and why
  conflicts List the files that changed in two places, of which both versions are kept, and with
            --keep say which one stays: the other goes to the trash
  documents Show the Google documents whose link was deleted here or that are in Google Drive's
            trash, and with one of the choices say what happens to them
  web-page  Print the address where a file that `issues` lists is seen on Google Drive; without a
            path, of the trash there
  pause     Stop syncing an account until it is resumed
  resume    Go on syncing an account
  review    When syncing stopped because many files would be deleted: show them, and with one of the
            choices say what happens to them
  locate    When the sync folder is missing or another one: say which folder to go on with
  use-new-drive
            When the account has another drive than the one it was set up with: sync with that one
  sync-anyway
            Sync the files over 10 MB that wait for an unmetered network, on this one
  settings  Show the settings, or turn one on or off: start-at-login, tray, wait-on-metered
  new-version
            Ask GitHub whether there is a newer version. Nothing is downloaded
  quit      Stop Asya Drive: nothing syncs until it is started again
  before-removal
            Before Asya Drive is uninstalled: make folders whose files download when they are opened
            ordinary ones, and stop Asya Drive. Online-only files leave them and stay on the drive.
            Accounts are kept. The uninstaller for Windows does this itself
";

/// What it ends with.
const STATUSES: &str = "Exit status:
  0  done
  1  failed; the reason is printed
  2  wrong command-line arguments
  3  the Asya Drive service cannot be reached
  4  no such account or folder
  5  nothing of the drive was read yet
  7  of `before-removal`: files are online only, and that was not confirmed; nothing has changed
  8  of `before-removal`: the folders are ordinary ones, but the service still runs
";

/// A sync folder as an example.
const CLOUD: &str = if cfg!(windows) {
    r"C:\Users\ada\Cloud"
} else if cfg!(target_os = "macos") {
    "/Users/ada/Cloud"
} else {
    "/home/ada/Cloud"
};

/// The text `--help` prints.
pub(crate) fn help() -> String {
    format!(
        "asya-drive-cli {version}
The Asya Drive command line. It asks the Asya Drive service, which is started when needed, and works
without a desktop.

{USAGE}
{COMMANDS}
Arguments:
  SERVICE   Where the account is, such as onedrive; may be left out with only one to choose
  ACCOUNT   The account's name, e-mail address or id; may be left out with only one account. A
            library stands here too, by its name, such as \"Marketing - Documents\", or its id, but
            not for `sign-in`, `sites`, `libraries` and `add-library`
  SITE      A site's name, its address, or its id as `sites` shows it
  WORDS     What to look for in the names of sites, as one argument. A single name that is an
            account's means that account
  PATH      A folder on the drive, such as /Documents/Work; for `folders` the top level when left
            out. For `always-keep`, `download` and `free-up` also a file. Without ACCOUNT it has to
            start with a slash
  FOLDER    A full path on this computer, such as {CLOUD}; the one Asya Drive proposes
            when left out

Options:
      --client FILE   For a Google account: the file of the client you made at Google
      --client-id ID  The ID of a client of your own; for a Google account its secret is asked for,
                      or read from the input
      --client-of ACCOUNT
                      Use the client this Google account has
      --device-code   For OneDrive, when no browser's address can be pasted here: show a code to
                      enter on another device. Some organisations don't allow it
      --allow WHAT    Ask Microsoft for one permission more, once: `sites` to look for SharePoint
                      sites, `uploads` for files over 250 MB
      --depth N       How many levels to show, 1 to {DEPTH_MAX}; 1 when left out
      --exclude PATH  A folder on the drive not to keep on this computer; may be given again
      --include PATH  A folder on the drive to keep on this computer, with everything in it that is
                      not left out in the same command; may be given again
      --preview ID    Do only what was shown with this id by `choose`; needed with --yes
      --dismiss       List them, then say no more of those that are only news, such as files changed
                      as they went to the trash
      --both-ways     Of an account that only downloads: from now on what is changed in its folder
                      is changed on the drive too
      --when-opened   Files download when they are opened. For `setup`, what happens when neither is
                      given and it is possible here
      --everything    Download every file and keep it on this computer
      --folder FOLDER For `files --everything` on a Mac, where macOS had chosen the folder: the
                      files go to a new folder in this one, not to one in the home folder
      --all           For `free-up`: everything that isn't always kept
      --stop          For `always-keep`: no longer
      --from-file-manager
                      For `always-keep`, `download` and `free-up`, as the menus of the file managers
                      call them: paths on this computer come on the standard input, each ended by a
                      NUL byte. Nothing is asked or printed; a notification says what failed
      --bring-back    Restore the files on the side they disappeared from; for `documents`: make the
                      deleted links again
      --keep-here     Keep the files on this computer, no longer synced
      --delete        Delete the files on the other side too: they go to the trash, or to the
                      drive's recycle bin
      --stop ID       For `review`: answer only the stop with this id, as shown there; needed with
                      --yes
      --keep VERSION  Which version of a conflict stays: `drive`, `computer`, or `both`, which only
                      takes it off the list
      --conflict ID   The conflict with this number, as shown by `conflicts`
      --up-to ID      This conflict and every older one, for --keep both
      --as-shown ID   Only if both versions are still those shown with this id; needed with --yes
      --trash         Move the documents whose links were deleted to the trash on Google Drive
      --restore       Take the documents out of the trash on Google Drive
      --only PATH     Only the document with this link, as shown by `documents`; may be given again
      --list ID       Only if the documents are still those shown with this id; needed with
                      --trash --yes
      --download-again
                      Create the sync folder again and download everything into it; files that
                      download when they are opened are only shown in it
      --same-folder   Go on with the folder that is there, which only lost the file
                      .asya-drive-root: files that are missing in it count as deleted by you
      --files N       Go on with it only if it holds this many files, as shown by `locate`; needed
                      with --same-folder --yes. A folder with more files than are counted takes
                      no --yes: answer at a terminal
      --check         For `before-removal`: only show how many files are online only, and where
      --online-only N Go on only if no more than N files are online only, as shown by
                      `before-removal`; needed with --yes when there are any
      --new-drive     The account's drive was replaced: sync FOLDER with the one there is now, as a
                      merge; needed with --yes then
      --drive ID      Use only the new drive with this id, as shown by `use-new-drive`; needed with
                      --yes
      --as ADDRESS    For `setup`, `choose`, `locate` and `use-new-drive`: do nothing unless the
                      account is signed in as this address. A script that adds --yes should give it,
                      as the files go to that account's drive
  -y, --yes           Do it without asking
      --json          Print JSON
  -h, --help          Show this help and exit
  -V, --version       Show the version and exit

{STATUSES}",
        version = env!("CARGO_PKG_VERSION"),
    )
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn read(arguments: &[&str]) -> Result<Command, UsageError> {
        parse(arguments.iter().map(OsString::from))
    }

    fn folders(account: Option<&str>, path: &[&str], depth: u32, json: bool) -> Command {
        Command::Folders(Folders {
            account: account.map(str::to_owned),
            path: path.iter().map(|&name| name.to_owned()).collect(),
            depth,
            json,
        })
    }

    #[test]
    fn commands_and_options_are_read() {
        assert_eq!(read(&["accounts"]), Ok(Command::Accounts { json: false }));
        assert_eq!(
            read(&["accounts", "--json"]),
            Ok(Command::Accounts { json: true })
        );
        assert_eq!(read(&["folders"]), Ok(folders(None, &[], 1, false)));
        assert_eq!(
            read(&["folders", "Personal", "Documents//Work/", "--depth", "3"]),
            Ok(folders(Some("Personal"), &["Documents", "Work"], 3, false))
        );
        assert_eq!(
            read(&["folders", "--json", "/Documents", "--depth=2"]),
            Ok(folders(None, &["Documents"], 2, true))
        );
        assert_eq!(
            read(&["folders", "--", "-odd", "-name"]),
            Ok(folders(Some("-odd"), &["-name"], 1, false))
        );
        for help in [&["--help"][..], &["-h"], &["folders", "x", "--help"]] {
            assert_eq!(read(help), Ok(Command::Help));
        }
        assert_eq!(read(&["-V"]), Ok(Command::Version));
    }

    #[test]
    fn commands_that_sync_take_the_address_that_is_meant() {
        let of = |command: Result<Command, UsageError>| match command {
            Ok(Command::Setup(asked)) => Ok(asked.signed_in_as),
            Ok(Command::Choose(asked)) => Ok(asked.signed_in_as),
            Ok(Command::Locate(asked)) => Ok(asked.signed_in_as),
            Ok(Command::UseNewDrive(asked)) => Ok(asked.signed_in_as),
            other => Err(Box::new(other)),
        };
        for command in [
            &["setup"][..],
            &["choose", "--exclude", "/Old"],
            &["locate", "--download-again"],
            &["use-new-drive"],
        ] {
            let with = |option: &[&'static str]| read(&[command, option].concat());
            let ada = Some("ada@example.com".to_owned());
            assert_eq!(of(with(&["--as", "ada@example.com"])), Ok(ada.clone()));
            assert_eq!(of(with(&["--as=ada@example.com"])), Ok(ada));
            assert_eq!(of(with(&[])), Ok(None));
            assert_eq!(with(&["--as"]), Err(UsageError::As));
            assert_eq!(with(&["--as="]), Err(UsageError::As));
        }
        for command in ["review", "pause", "documents"] {
            let refused = read(&[command, "--as", "ada@example.com"]);
            assert!(matches!(refused, Err(UsageError::UnknownOption(_))));
        }
    }

    #[test]
    fn folders_are_chosen_by_naming_them() {
        let path = |path: &[&str]| -> Vec<String> { path.iter().map(|&n| n.to_owned()).collect() };
        assert_eq!(
            read(&[
                "choose",
                "Personal",
                "--exclude=/Work/2026",
                "--include",
                "Work",
                "--exclude",
                "/Old",
                "--preview",
                "a1",
                "--yes",
            ]),
            Ok(Command::Choose(Choose {
                account: Some("Personal".to_owned()),
                exclude: vec![path(&["Work", "2026"]), path(&["Old"])],
                include: vec![path(&["Work"])],
                preview: Some("a1".to_owned()),
                signed_in_as: None,
                yes: true,
                json: false,
            }))
        );
        for (arguments, error) in [
            (&["choose"][..], UsageError::Choose),
            (&["choose", "Personal", "--yes"], UsageError::Choose),
            (&["choose", "--exclude"], UsageError::Exclude),
            (&["choose", "--exclude", "/"], UsageError::Exclude),
            (&["choose", "--include="], UsageError::Include),
            (
                &["choose", "--include", "/a", "--preview"],
                UsageError::Preview,
            ),
            (
                &["choose", "a", "b", "--include", "/a"],
                UsageError::TooMany("b".to_owned()),
            ),
            (
                &["setup", "--include", "/a"],
                UsageError::UnknownOption("--include".to_owned()),
            ),
        ] {
            assert_eq!(read(arguments), Err(error), "{arguments:?}");
        }
    }

    #[test]
    fn a_client_is_named_in_one_way() {
        let add = |service: Option<&str>, client| {
            Ok(Command::Add(Add {
                service: service.map(str::to_owned),
                client,
                device_code: false,
                json: false,
            }))
        };
        let file = || Some(Client::File("a.json".to_owned()));
        assert_eq!(read(&["add"]), add(None, None));
        for arguments in [
            &["add", "google", "--client", "a.json"][..],
            &["add", "--client=a.json", "google"],
        ] {
            assert_eq!(read(arguments), add(Some("google"), file()));
        }
        assert_eq!(
            read(&["add", "google", "--client-of", "Work"]),
            add(Some("google"), Some(Client::Of("Work".to_owned())))
        );
        assert_eq!(
            read(&["sign-in", "Work", "--client-id", "1-a", "--json"]),
            Ok(Command::SignIn(SignIn {
                account: Some("Work".to_owned()),
                client: Some(Client::Id("1-a".to_owned())),
                device_code: false,
                allow: None,
                json: true,
            }))
        );
        assert_eq!(
            read(&["sign-in", "--device-code"]),
            Ok(Command::SignIn(SignIn {
                account: None,
                client: None,
                device_code: true,
                allow: None,
                json: false,
            }))
        );
        assert_eq!(
            read(&["add", "onedrive", "--device-code", "--client-id=1"]),
            Ok(Command::Add(Add {
                service: Some("onedrive".to_owned()),
                client: Some(Client::Id("1".to_owned())),
                device_code: true,
                json: false,
            }))
        );
        for arguments in [
            &["add", "--client"][..],
            &["add", "--client="],
            &["add", "--client", "a", "--client-id", "b"],
        ] {
            assert_eq!(read(arguments), Err(UsageError::Client), "{arguments:?}");
        }
        for arguments in [
            &["sign-in", "--client-of", "a"][..],
            &["accounts", "--client", "a"],
            &["add", "--client-secret", "a"],
            &["accounts", "--device-code"],
            &["add", "--device-code=1"],
        ] {
            assert!(
                matches!(read(arguments), Err(UsageError::UnknownOption(_))),
                "{arguments:?}"
            );
        }
    }

    #[test]
    fn the_commands_about_syncing_are_read() {
        let of = |account: Option<&str>, json| Of {
            account: account.map(str::to_owned),
            json,
        };
        assert_eq!(read(&["status"]), Ok(Command::Status(of(None, false))));
        assert_eq!(
            read(&["issues", "Personal", "--json"]),
            Ok(Command::Issues(Issues {
                account: Some("Personal".to_owned()),
                dismiss: false,
                json: true,
            }))
        );
        assert_eq!(
            read(&["pause", "x"]),
            Ok(Command::Pause(of(Some("x"), false)))
        );
        assert_eq!(read(&["resume"]), Ok(Command::Resume(of(None, false))));
        assert_eq!(
            read(&["setup"]),
            Ok(Command::Setup(Setup {
                account: None,
                folder: None,
                exclude: Vec::new(),
                signed_in_as: None,
                yes: false,
                both_ways: false,
                files: None,
                json: false,
            }))
        );
        let exclude = vec![
            vec!["Pictures".to_owned()],
            vec!["Work".to_owned(), "a=b".to_owned()],
        ];
        assert_eq!(
            read(&[
                "setup",
                "Personal",
                "--exclude",
                "/Pictures",
                "/home/ada/One",
                "--exclude=Work/a=b",
                "-y",
            ]),
            Ok(Command::Setup(Setup {
                account: Some("Personal".to_owned()),
                folder: Some("/home/ada/One".to_owned()),
                exclude,
                signed_in_as: None,
                yes: true,
                both_ways: false,
                files: None,
                json: false,
            }))
        );
        assert_eq!(
            read(&["setup", "--both-ways"]),
            Ok(Command::Setup(Setup {
                account: None,
                folder: None,
                exclude: Vec::new(),
                signed_in_as: None,
                yes: false,
                both_ways: true,
                files: None,
                json: false,
            }))
        );
    }

    #[test]
    fn the_decisions_are_read() {
        let review = |choice, stop: Option<&str>, yes| {
            Ok(Command::Review(Review {
                account: None,
                choice,
                stop: stop.map(str::to_owned),
                yes,
                json: false,
            }))
        };
        assert_eq!(read(&["review"]), review(None, None, false));
        for (option, choice) in [
            ("--bring-back", StopChoice::BringBack),
            ("--keep-here", StopChoice::KeepHere),
            ("--delete", StopChoice::ApplyDeletions),
        ] {
            assert_eq!(read(&["review", option]), review(Some(choice), None, false));
            assert_eq!(
                read(&["review", option, "--stop", "a1", "-y"]),
                review(Some(choice), Some("a1"), true)
            );
        }
        for arguments in [&["review", "--stop", "a1"][..], &["review", "--stop"]] {
            assert_eq!(read(arguments), Err(UsageError::Stop), "{arguments:?}");
        }
        assert_eq!(
            read(&["review", "--delete", "--bring-back"]),
            Err(UsageError::OneChoice)
        );

        let locate = |account: Option<&str>, how, yes| {
            Ok(Command::Locate(Locate {
                account: account.map(str::to_owned),
                how,
                files: None,
                new_drive: false,
                signed_in_as: None,
                yes,
                json: false,
            }))
        };
        let folder = |path: &str| How::Folder(Some(path.to_owned()));
        assert_eq!(read(&["locate"]), locate(None, How::Folder(None), false));
        assert_eq!(
            read(&["locate", "~/One"]),
            locate(None, folder("~/One"), false)
        );
        assert_eq!(
            read(&["locate", "Personal", "/srv/one", "--yes"]),
            locate(Some("Personal"), folder("/srv/one"), true)
        );
        assert_eq!(
            read(&["locate", "Personal", "--download-again"]),
            locate(Some("Personal"), How::DownloadAgain, false)
        );
        assert_eq!(
            read(&["locate", "--same-folder"]),
            locate(None, How::SameFolder, false)
        );
        for arguments in [
            &["locate", "/srv/one", "--download-again"][..],
            &["locate", "--same-folder", "--download-again"],
        ] {
            assert_eq!(read(arguments), Err(UsageError::OneFolder), "{arguments:?}");
        }
    }

    /// What a script agrees to, it names.
    #[test]
    fn a_folder_and_a_drive_are_agreed_to_by_what_they_are() {
        let locate = |how, files, new_drive| {
            Ok(Command::Locate(Locate {
                account: None,
                how,
                files,
                new_drive,
                signed_in_as: None,
                yes: true,
                json: false,
            }))
        };
        for arguments in [
            &["locate", "--same-folder", "--files", "12", "--yes"][..],
            &["locate", "--files=12", "--same-folder", "--yes"],
        ] {
            assert_eq!(read(arguments), locate(How::SameFolder, Some(12), false));
        }
        assert_eq!(
            read(&["locate", "/srv/one", "--new-drive", "--yes"]),
            locate(How::Folder(Some("/srv/one".to_owned())), None, true)
        );
        for (arguments, error) in [
            (
                &["locate", "--same-folder", "--files"][..],
                UsageError::Files,
            ),
            (
                &["locate", "--same-folder", "--files", "-1"],
                UsageError::Files,
            ),
            (&["locate", "/srv/one", "--files", "3"], UsageError::Files),
            (&["locate", "--new-drive"], UsageError::NewDrive),
            (
                &["locate", "--same-folder", "--new-drive"],
                UsageError::NewDrive,
            ),
            (&["use-new-drive", "--drive"], UsageError::Drive),
        ] {
            assert_eq!(read(arguments), Err(error), "{arguments:?}");
        }
        assert_eq!(
            read(&["use-new-drive", "Contoso", "--drive", "a1", "--yes"]),
            Ok(Command::UseNewDrive(UseNewDrive {
                account: Some("Contoso".to_owned()),
                drive: Some("a1".to_owned()),
                signed_in_as: None,
                yes: true,
                json: false,
            }))
        );
    }

    #[test]
    fn settings_are_shown_or_changed() {
        let settings = |change| {
            Ok(Command::Settings(Settings {
                change,
                json: false,
            }))
        };
        assert_eq!(read(&["settings"]), settings(None));
        for setting in Setting::ALL {
            for (word, on) in [("on", true), ("off", false)] {
                assert_eq!(
                    read(&["settings", setting.name(), word]),
                    settings(Some((setting, on)))
                );
            }
        }
        for arguments in [
            &["settings", "tray"][..],
            &["settings", "tray", "yes"],
            &["settings", "colour", "on"],
        ] {
            assert_eq!(read(arguments), Err(UsageError::Setting), "{arguments:?}");
        }
        assert_eq!(read(&["quit"]), Ok(Command::Quit { json: false }));
        assert_eq!(
            read(&["quit", "x"]),
            Err(UsageError::TooMany("x".to_owned()))
        );
    }

    #[test]
    fn a_new_version_is_asked_for_without_anything_else() {
        for (arguments, json) in [
            (&["new-version"][..], false),
            (&["new-version", "--json"], true),
        ] {
            assert_eq!(read(arguments), Ok(Command::NewVersion { json }));
        }
        assert_eq!(
            read(&["new-version", "1.2.0"]),
            Err(UsageError::TooMany("1.2.0".to_owned()))
        );
    }

    #[test]
    fn files_are_kept_one_way() {
        let files = |account: Option<&str>, change, yes| {
            Ok(Command::Files(Files {
                account: account.map(str::to_owned),
                change,
                folder: None,
                yes,
                json: false,
            }))
        };
        assert_eq!(read(&["files"]), files(None, None, false));
        let Ok(Command::Files(asked)) = read(&["files", "--everything", "--folder", "~/Mine"])
        else {
            panic!("with a folder");
        };
        assert_eq!(asked.folder.as_deref(), Some("~/Mine"));
        for wrong in [
            &["files", "--folder", "~/Mine"][..],
            &["files", "--when-opened", "--folder=~/Mine"],
            &["files", "--everything", "--folder"],
        ] {
            assert_eq!(read(wrong), Err(UsageError::Folder), "{wrong:?}");
        }
        let everything = Some(FilesMode::Everything);
        assert_eq!(
            read(&["files", "Work", "--everything", "--yes"]),
            files(Some("Work"), everything, true)
        );
        let when_opened = Some(FilesMode::WhenOpened);
        assert_eq!(
            read(&["files", "--when-opened"]),
            files(None, when_opened, false)
        );
        for command in ["files", "setup"] {
            assert_eq!(
                read(&[command, "--when-opened", "--everything"]),
                Err(UsageError::OneWay)
            );
        }
        for (option, files) in [("--when-opened", when_opened), ("--everything", everything)] {
            let Ok(Command::Setup(asked)) = read(&["setup", option]) else {
                panic!("{option}");
            };
            assert_eq!(asked.files, files);
        }
    }

    #[test]
    fn files_on_the_drive_are_named() {
        let of = |account: Option<&str>, paths: &[&str]| OnDrive {
            account: account.map(str::to_owned),
            paths: paths.iter().map(|&path| path.to_owned()).collect(),
            json: false,
        };
        assert_eq!(
            read(&["download", "/a//b/", "/c"]),
            Ok(Command::Download(of(None, &["/a/b", "/c"])))
        );
        assert_eq!(
            read(&["always-keep", "Work", "a", "two\nlines", "--", "--stop"]),
            Ok(Command::AlwaysKeep {
                files: of(Some("Work"), &["/a", "/two\nlines", "/--stop"]),
                kept: true,
            })
        );
        assert_eq!(
            read(&["always-keep", "--stop", "/a"]),
            Ok(Command::AlwaysKeep {
                files: of(None, &["/a"]),
                kept: false,
            })
        );
        assert_eq!(
            read(&["free-up", "Work", "--all", "-y"]),
            Ok(Command::FreeUp {
                files: of(Some("Work"), &[]),
                yes: true,
            })
        );
        assert_eq!(
            read(&["free-up", "/a"]),
            Ok(Command::FreeUp {
                files: of(None, &["/a"]),
                yes: false,
            })
        );
        for (arguments, error) in [
            (&["download"][..], UsageError::Paths),
            (&["download", "Work"], UsageError::Paths),
            (&["always-keep", "/"], UsageError::Paths),
            (&["always-keep", "/a/../b"], UsageError::Paths),
            // Everything is freed only when it is said.
            (&["free-up"], UsageError::FreeUp),
            (&["free-up", "Work"], UsageError::FreeUp),
            (&["free-up", "/"], UsageError::FreeUp),
            (&["free-up", "/a", "--all"], UsageError::FreeUp),
        ] {
            assert_eq!(read(arguments), Err(error), "{arguments:?}");
        }
        for arguments in [
            &["download", "/a", "--yes"][..],
            &["download", "/a", "--stop"],
            &["always-keep", "/a", "--stop=1"],
            &["always-keep", "/a", "--all"],
            &["files", "--from-file-manager"],
        ] {
            assert!(
                matches!(read(arguments), Err(UsageError::UnknownOption(_))),
                "{arguments:?}"
            );
        }
    }

    #[test]
    fn a_file_manager_names_the_files_on_the_input_only() {
        for arguments in [
            &["download", "--from-file-manager", "/a"][..],
            &["download", "--from-file-manager", "Work"],
            &["download", "--from-file-manager", "--json"],
            &["free-up", "--from-file-manager", "--all"],
            &["free-up", "--from-file-manager", "--yes"],
        ] {
            assert_eq!(
                read(arguments),
                Err(UsageError::FromFileManager),
                "{arguments:?}"
            );
        }
    }

    /// The add-ons and this program are built apart: each command line of theirs is one that is understood here
    /// (`ad_run` in `file-managers/core`).
    #[test]
    fn the_calls_of_the_file_managers_are_understood() {
        let source = include_str!("../../file-managers/core/asya_drive_files.c");
        let (_, body) = source.split_once("\nint ad_run(").unwrap();
        let (_, table) = body.split_once("words[][2] = {").unwrap();
        let (table, rest) = table.split_once("};").unwrap();
        let (rest, _) = rest.split_once("\n}\n").unwrap();
        // What the words are put into: program, word, switch, second word.
        let (_, arguments) = rest.split_once("arguments[5] = {").unwrap();
        let (arguments, _) = arguments.split_once("};").unwrap();
        let arguments: Vec<&str> = arguments.split_whitespace().collect();
        assert_eq!(
            arguments.join(" "),
            "(char *)program, (char *)words[action][0], (char *)\"--from-file-manager\", \
             (char *)words[action][1], NULL"
        );
        let lines: Vec<&str> = table
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        assert_eq!(lines.len(), 4, "{lines:?}");
        for (name, action) in [
            ("AD_ACTION_DOWNLOAD", FileAction::Download),
            ("AD_ACTION_KEEP", FileAction::AlwaysKeep),
            ("AD_ACTION_STOP_KEEPING", FileAction::StopKeeping),
            ("AD_ACTION_FREE_UP", FileAction::FreeUp),
        ] {
            let start = format!("[{name}] = {{");
            let words = lines.iter().find_map(|line| line.strip_prefix(&start));
            let words = words.unwrap().trim_end_matches("},");
            let words: Vec<&str> = words
                .split(", ")
                .filter(|word| *word != "NULL")
                .map(|word| word.trim_matches('"'))
                .collect();
            let mut call = vec![words[0], "--from-file-manager"];
            call.extend(&words[1..]);
            assert_eq!(read(&call), Ok(Command::FromFileManager(action)), "{name}");
        }
    }

    #[test]
    fn a_removal_is_shown_or_confirmed() {
        let wanted = |check, yes, online_only, json| {
            Ok(Command::BeforeRemoval(BeforeRemoval {
                check,
                yes,
                online_only,
                json,
            }))
        };
        let read = |rest: &[&str]| read(&[&["before-removal"], rest].concat());
        assert_eq!(read(&[]), wanted(false, false, None, false));
        assert_eq!(
            read(&["--check", "--json"]),
            wanted(true, false, None, true)
        );
        assert_eq!(read(&["--yes"]), wanted(false, true, None, false));
        for arguments in [
            &["--yes", "--online-only", "12"][..],
            &["-y", "--online-only=12"],
        ] {
            assert_eq!(read(arguments), wanted(false, true, Some(12), false));
        }
        assert_eq!(read(&["--check", "--yes"]), Err(UsageError::Check));
        for arguments in [
            &["--online-only", "12"][..],
            &["--yes", "--online-only"],
            &["--yes", "--online-only", "many"],
            &["--yes", "--online-only=-1"],
        ] {
            assert_eq!(
                read(arguments),
                Err(UsageError::OnlineOnly),
                "{arguments:?}"
            );
        }
        assert!(matches!(read(&["Work"]), Err(UsageError::TooMany(_))));
    }

    #[test]
    fn options_belong_to_their_commands() {
        for arguments in [
            &["setup", "--delete"][..],
            &["locate", "--stop", "a"],
            &["review", "--same-folder"],
            &["quit", "--yes"],
            &["new-version", "--yes"],
        ] {
            assert!(
                matches!(read(arguments), Err(UsageError::UnknownOption(_))),
                "{arguments:?}"
            );
        }
        for arguments in [
            &["status", "--yes"][..],
            &["status", "--both-ways"],
            &["folders", "--exclude", "/a"],
            &["setup", "--depth", "2"],
            &["pause", "--json=1"],
            &["status", "--dismiss"],
            &["accounts", "--=x"],
        ] {
            assert!(
                matches!(read(arguments), Err(UsageError::UnknownOption(_))),
                "{arguments:?}"
            );
        }
        // Leaving the top level out would leave everything out.
        for arguments in [
            &["setup", "--exclude"][..],
            &["setup", "--exclude", "/"],
            &["setup", "--exclude="],
        ] {
            assert_eq!(read(arguments), Err(UsageError::Exclude), "{arguments:?}");
        }
        assert_eq!(
            read(&["resume", "a", "b"]),
            Err(UsageError::TooMany("b".to_owned()))
        );
    }

    #[test]
    fn a_conflict_is_named_with_what_stays_of_it() {
        let wanted = |choice, as_shown: Option<&str>, yes| {
            Ok(Command::Conflicts(Conflicts {
                account: None,
                choice,
                as_shown: as_shown.map(str::to_owned),
                yes,
                json: false,
            }))
        };
        let read = |arguments: &[&str]| {
            let mut all = vec!["conflicts"];
            all.extend(arguments);
            read(&all)
        };
        assert_eq!(read(&[]), wanted(None, None, false));
        assert_eq!(
            read(&[
                "--keep=drive",
                "--conflict",
                "7",
                "--as-shown",
                "ab",
                "--yes"
            ]),
            wanted(Some(ConflictChoice::Drive(7)), Some("ab"), true)
        );
        for (arguments, choice) in [
            (
                ["--keep", "computer", "--conflict=7"],
                ConflictChoice::Computer(7),
            ),
            (["--conflict=7", "--keep", "both"], ConflictChoice::Both(7)),
            (["--keep", "both", "--up-to=7"], ConflictChoice::BothUpTo(7)),
        ] {
            assert_eq!(read(&arguments), wanted(Some(choice), None, false));
        }
        for (arguments, error) in [
            (&["--keep"][..], UsageError::Keep),
            (&["--keep", "mine", "--conflict", "7"], UsageError::Keep),
            (
                &["--keep", "drive", "--keep", "computer", "--conflict", "7"],
                UsageError::Keep,
            ),
            // One version of many at once is nothing the user can have looked at.
            (&["--keep", "drive", "--up-to", "7"], UsageError::Conflict),
            (&["--keep", "both"], UsageError::Conflict),
            (&["--keep", "both", "--conflict", "0"], UsageError::Conflict),
            (
                &["--keep", "both", "--conflict", "7", "--up-to", "9"],
                UsageError::Conflict,
            ),
            (&["--conflict", "7"], UsageError::Conflict),
            (&["--conflict", "x"], UsageError::Conflict),
            (&["--as-shown", "ab"], UsageError::AsShown),
            (
                &["--keep", "both", "--conflict", "7", "--as-shown", "ab"],
                UsageError::AsShown,
            ),
            (
                &["--trash"],
                UsageError::UnknownOption("--trash".to_owned()),
            ),
        ] {
            assert_eq!(read(arguments), Err(error), "{arguments:?}");
        }
    }

    #[test]
    fn documents_are_named_with_what_becomes_of_them() {
        let shown = Documents {
            account: None,
            choice: None,
            only: Vec::new(),
            list: None,
            yes: false,
            json: false,
        };
        assert_eq!(read(&["documents"]), Ok(Command::Documents(shown.clone())));
        let arguments = [
            "documents",
            "Work",
            "--trash",
            "--only",
            "/Plans/A.html",
            "--only=/B.html",
            "--list",
            "c1",
            "--yes",
            "--json",
        ];
        assert_eq!(
            read(&arguments),
            Ok(Command::Documents(Documents {
                account: Some("Work".to_owned()),
                choice: Some(DocumentChoice::Trash),
                only: vec![
                    vec!["Plans".to_owned(), "A.html".to_owned()],
                    vec!["B.html".to_owned()],
                ],
                list: Some("c1".to_owned()),
                yes: true,
                json: true,
            }))
        );
        for (option, choice) in [
            ("--bring-back", DocumentChoice::BringBack),
            ("--restore", DocumentChoice::Restore),
        ] {
            let choice = Some(choice);
            let wanted = Documents {
                choice,
                ..shown.clone()
            };
            assert_eq!(
                read(&["documents", option, option]),
                Ok(Command::Documents(wanted))
            );
        }
        for (arguments, error) in [
            (&["--trash", "--restore"][..], UsageError::OneDocumentChoice),
            (&["--only", "/a"], UsageError::Only),
            (&["--trash", "--only"], UsageError::Only),
            (&["--trash", "--only", "/"], UsageError::Only),
            (&["--list", "c1"], UsageError::List),
            (&["--trash", "--list"], UsageError::List),
            (
                &["--trash=all"],
                UsageError::UnknownOption("--trash".to_owned()),
            ),
            (
                &["--delete"],
                UsageError::UnknownOption("--delete".to_owned()),
            ),
        ] {
            let mut all = vec!["documents"];
            all.extend(arguments);
            assert_eq!(read(&all), Err(error), "{arguments:?}");
        }
        // Another command has none of them.
        assert!(read(&["review", "--trash"]).is_err());
    }

    #[test]
    fn an_address_is_asked_for_by_path() {
        let page = |account: Option<&str>, path: Option<&str>| {
            Ok(Command::WebPage(WebPage {
                account: account.map(str::to_owned),
                path: path.map(str::to_owned),
                json: false,
            }))
        };
        assert_eq!(read(&["web-page"]), page(None, None));
        assert_eq!(read(&["web-page", "Work"]), page(Some("Work"), None));
        assert_eq!(
            read(&["web-page", "/Plans/a"]),
            page(None, Some("/Plans/a"))
        );
        assert_eq!(
            read(&["web-page", "Work", "Plans"]),
            page(Some("Work"), Some("Plans"))
        );
    }

    #[test]
    fn libraries_are_looked_for_added_and_stopped() {
        let look = |first: Option<&str>, second: Option<&str>| Look {
            first: first.map(str::to_owned),
            second: second.map(str::to_owned),
            json: false,
        };
        assert_eq!(read(&["sites"]), Ok(Command::Sites(look(None, None))));
        assert_eq!(
            read(&["sites", "Contoso", "team plans"]),
            Ok(Command::Sites(look(Some("Contoso"), Some("team plans"))))
        );
        assert_eq!(
            read(&["libraries", "Marketing"]),
            Ok(Command::Libraries(look(Some("Marketing"), None)))
        );
        let address = "https://contoso.sharepoint.com/sites/marketing";
        let added = |account: Option<&str>, folder: Option<&str>| {
            Ok(Command::AddLibrary(AddLibrary {
                account: account.map(str::to_owned),
                address: address.to_owned(),
                setup: Setup {
                    account: None,
                    folder: folder.map(str::to_owned),
                    exclude: vec![vec!["Old".to_owned()]],
                    signed_in_as: None,
                    yes: true,
                    both_ways: false,
                    files: Some(FilesMode::Everything),
                    json: false,
                },
            }))
        };
        let options = ["--yes", "--exclude", "/Old", "--everything"];
        let with = |names: &[&'static str]| read(&[&["add-library"][..], names, &options].concat());
        assert_eq!(with(&[address]), added(None, None));
        assert_eq!(with(&["Contoso", address]), added(Some("Contoso"), None));
        assert_eq!(with(&[address, "/srv/m"]), added(None, Some("/srv/m")));
        assert_eq!(
            read(&["stop-library", "Marketing - Documents", "-y"]),
            Ok(Command::StopLibrary(StopLibrary {
                library: "Marketing - Documents".to_owned(),
                yes: true,
                json: false,
            }))
        );
        let Ok(Command::SignIn(asked)) = read(&["sign-in", "Contoso", "--allow=uploads"]) else {
            panic!("not read");
        };
        assert_eq!(asked.allow, Some(Permission::Uploads));
        for (arguments, error) in [
            (&["add-library"][..], UsageError::Address),
            (&["add-library", "Contoso"], UsageError::Address),
            (&["add-library", "Contoso", "/srv/m"], UsageError::Address),
            (&["stop-library"], UsageError::Library),
            (&["stop-library", ""], UsageError::Library),
            (&["sign-in", "--allow"], UsageError::Allow),
            (&["sign-in", "--allow", "everything"], UsageError::Allow),
            (
                &["sign-in", "--allow", "sites", "--device-code"],
                UsageError::Allow,
            ),
            (
                &["sign-in", "--client-id", "1", "--allow", "sites"],
                UsageError::Allow,
            ),
            (
                &["add-library", address, "--both-ways"],
                UsageError::UnknownOption("--both-ways".to_owned()),
            ),
            (
                &["add", "--allow", "sites"],
                UsageError::UnknownOption("--allow".to_owned()),
            ),
            (
                &["sites", "a", "b", "c"],
                UsageError::TooMany("c".to_owned()),
            ),
        ] {
            assert_eq!(read(arguments), Err(error), "{arguments:?}");
        }
        for text in ["contoso.SharePoint.com/sites/a", "https://example.com"] {
            assert!(is_address(text), "{text}");
        }
        assert!(!is_address("SharePoint plans"));
    }

    #[test]
    fn anything_else_is_a_usage_error() {
        assert_eq!(read(&[]), Err(UsageError::NoCommand));
        assert_eq!(
            read(&["remove"]),
            Err(UsageError::UnknownCommand("remove".to_owned()))
        );
        assert_eq!(
            read(&["accounts", "--depth", "1"]),
            Err(UsageError::UnknownOption("--depth".to_owned()))
        );
        assert_eq!(
            read(&["accounts", "x"]),
            Err(UsageError::TooMany("x".to_owned()))
        );
        assert_eq!(
            read(&["folders", "/a", "/b"]),
            Err(UsageError::TooMany("/b".to_owned()))
        );
        for depth in ["0", "201", "-1", "x", ""] {
            assert_eq!(read(&["folders", "--depth", depth]), Err(UsageError::Depth));
        }
        assert_eq!(read(&["folders", "--depth"]), Err(UsageError::Depth));
        let shown = read(&["--\u{1b}[2J\u{202e}"]).unwrap_err().to_string();
        assert!(!shown.contains(['\u{1b}', '\u{202e}']), "{shown}");
    }

    #[test]
    fn arguments_that_are_not_text_are_refused() {
        #[cfg(unix)]
        let odd: OsString = std::os::unix::ffi::OsStringExt::from_vec(vec![b'a', 0xff]);
        #[cfg(windows)]
        let odd: OsString = std::os::windows::ffi::OsStringExt::from_wide(&[0x61, 0xd800]);
        assert!(matches!(
            parse([OsString::from("folders"), odd]),
            Err(UsageError::NotUtf8(_))
        ));
    }

    #[test]
    fn the_help_says_every_command_and_status() {
        let help = help();
        for expected in [
            "  add ",
            "sign-in",
            "--client ",
            "--client-id",
            "--client-of",
            "--device-code",
            "--allow ",
            "accounts",
            "  sites ",
            "  libraries ",
            "add-library",
            "stop-library",
            "folders",
            "setup",
            "status",
            "issues",
            "conflicts",
            "--keep VERSION",
            "--conflict ID",
            "--up-to",
            "--as-shown",
            "documents",
            "web-page",
            "--trash",
            "--restore",
            "--only",
            "--list",
            "pause",
            "resume",
            "review",
            "locate",
            "use-new-drive",
            "sync-anyway",
            "settings",
            "new-version",
            "quit",
            "before-removal",
            "--check",
            "--online-only",
            "  7  of",
            "  files ",
            "always-keep",
            "  download ",
            "free-up",
            "--when-opened",
            "--everything",
            "--all",
            "--from-file-manager",
            "--bring-back",
            "--keep-here",
            "--delete",
            "--stop",
            "--download-again",
            "--same-folder",
            "--files",
            "--new-drive",
            "--drive",
            "--depth",
            "--exclude",
            "--dismiss",
            "--yes",
            "--both-ways",
            "--json",
            "  5  nothing",
        ] {
            assert!(help.contains(expected), "{expected}");
        }
        for setting in Setting::ALL {
            assert!(help.contains(setting.name()), "{setting:?}");
        }
        assert!(help.lines().all(|line| line.len() <= 100));
    }

    proptest! {
        #[test]
        fn no_command_line_panics(arguments in proptest::collection::vec(".{0,12}", 0..6)) {
            let _ = parse(arguments.into_iter().map(OsString::from));
        }
    }
}
