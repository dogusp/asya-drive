//! What the window draws, as plain values: the machine makes a [`View`] after every change, and
//! the bridge hands QML the parts that differ. Nothing here decides anything.
//!
//! Every text in a view is finished: text from outside is cut, escaped and isolated (DESIGN
//! §14) by the module that made the sentence.

use std::sync::Arc;

use asya_drive_ipc::types::{DiagnosticsFile, GooglePage};

use super::{
    folders::InPlace,
    libraries::{FindView, LibrariesView, SharedView, SiteEntry},
    tree,
};
use crate::appearance::Choice;

/// A value QML reads. The bridge turns it into a `QVariant`.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Text.
    Text(String),
    /// Yes or no.
    Flag(bool),
    /// A number.
    Number(f64),
    /// Named values.
    Record(Record),
    /// Several of them, in order: a short list drawn whole, never one that can grow long.
    List(Vec<Record>),
}

/// Named values, in the order they are declared.
pub type Record = Vec<(&'static str, Value)>;

impl From<&str> for Value {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

impl From<&String> for Value {
    fn from(text: &String) -> Self {
        Self::Text(text.clone())
    }
}

impl From<bool> for Value {
    fn from(flag: bool) -> Self {
        Self::Flag(flag)
    }
}

impl From<f64> for Value {
    fn from(number: f64) -> Self {
        Self::Number(number)
    }
}

impl From<Record> for Value {
    fn from(record: Record) -> Self {
        Self::Record(record)
    }
}

impl From<Vec<Record>> for Value {
    fn from(records: Vec<Record>) -> Self {
        Self::List(records)
    }
}

/// The tone of a status circle, a dot or a bar; `Theme.toneNamed` in QML knows the names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tone {
    /// `subtle` behind `muted`.
    #[default]
    Muted,
    /// Under way, ordinary.
    Accent,
    /// All is well.
    Success,
    /// Needs a look.
    Warning,
    /// Something failed.
    Danger,
}

impl Tone {
    /// The name QML knows it by.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Muted => "muted",
            Self::Accent => "accent",
            Self::Success => "success",
            Self::Warning => "warning",
            Self::Danger => "danger",
        }
    }
}

/// The shape of the mark at the right of a row in the sidebar (DESIGN §22.2): colour alone tells nobody a
/// state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mark {
    /// It waits, or nothing is known of it: a hollow disc.
    #[default]
    Waits,
    /// Up to date: a disc.
    Done,
    /// Syncing, getting ready: a ring.
    Working,
    /// Two bars.
    Paused,
    /// Needs attention: "!".
    Attention,
}

impl Mark {
    /// The name QML knows it by (`StatusMark`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Waits => "waits",
            Self::Done => "done",
            Self::Working => "working",
            Self::Paused => "paused",
            Self::Attention => "attention",
        }
    }
}

/// What a button or a key asks for; QML sends the name back when it is pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    /// **Add account**.
    AddAccount,
    /// Settings.
    OpenSettings,
    /// Settings › About.
    OpenAbout,
    /// Esc and Alt+Left: back, or stop what the page is doing.
    Back,
    /// F5, **Try again** on the account page and its Storage card.
    CheckNow,
    /// **Unlock**: ask the password store to unlock its keyring.
    Unlock,
    /// **Try again** on the page "Asya Drive can't load your accounts".
    LoadAccounts,
    /// **Sign in** on the account page.
    SignIn,
    /// **Sign in with the built-in ID**.
    SignInBuiltIn,
    /// **Change client ID…**, **Use your own client ID…**, for the account shown.
    ChangeClientId,
    /// **Sign in with browser** and **Try again** in a sign-in.
    StartSignIn,
    /// **Cancel** in a sign-in: this attempt only.
    CancelAttempt,
    /// **Cancel setup**.
    CancelSetup,
    /// **Copy sign-in address**.
    CopySignInAddress,
    /// **Open it again**.
    OpenSignInAddress,
    /// **Show account** on "already added".
    ShowAccount,
    /// **Copy details** of the error on screen.
    CopyDetails,
    /// **Copy a request for your administrator**.
    CopyRequest,
    /// **How to create one**.
    ClientIdHelp,
    /// The redirect address beside a client ID field.
    CopyRedirectUri,
    /// **Use the built-in ID** in the client ID dialog.
    UseBuiltInId,
    /// **Back** to the field of the client ID dialog.
    EditClientId,
    /// **Sign out**, confirmed; **Try again** in the sign-out dialog.
    SignOut,
    /// **Remove anyway**.
    RemoveAnyway,
    /// **Cancel**, **Close** and Esc in a dialog.
    CloseDialog,
    /// Ctrl+?.
    Shortcuts,
    /// **Source code**.
    OpenSource,
    /// **Report a problem**.
    ReportProblem,
    /// **Continue setup**: the Folder step of the account shown.
    ContinueSetup,
    /// **Choose…** on the Folder step: the desktop's folder chooser.
    ChooseFolder,
    /// **Try again** under the folder field.
    CheckFolder,
    /// **Start syncing**.
    StartSyncing,
    /// **Use another account**.
    UseAnotherAccount,
    /// **Copy** beside a command for the user to run.
    CopyCommand,
    /// **Open folder** and Ctrl+O.
    OpenFolder,
    /// **Pause**.
    Pause,
    /// **Resume**.
    Resume,
    /// **Locate folder…**, **Choose another…**.
    LocateFolder,
    /// **Use this folder…**: the one that is at the path now.
    UseFolder,
    /// **Download again**; the dialog asks first.
    DownloadAgain,
    /// **Go on with this folder**.
    GoOnWithFolder,
    /// **Sync with the new {service}…**.
    AdoptDrive,
    /// The action of a dialog about the folder. The answer carries the question's number
    /// ([`DialogView::question`]); this alone does nothing.
    ConfirmFolder,
    /// **Copy path** in a toast.
    CopyPath,
    /// **Sync both ways…**, for an account that only downloads; the dialog asks first.
    SyncBothWays,
    /// **Review** and the links to the page "Files that can't sync".
    ReviewFiles,
    /// **Got it** on the news about Live Photos.
    DismissPhotos,
    /// **Got it** on the news about documents that only open in the browser.
    DismissDocuments,
    /// **Bring back link**, in the row of a document whose link was deleted here.
    BringBackLink,
    /// **Move document to trash**, in the same row.
    BinDocument,
    /// **Restore document**, in the row of a link whose document is in the drive's trash.
    RestoreDocument,
    /// **Open on Google Drive**, in the row of a file.
    SeeOnWeb,
    /// **Move all to trash…**, in the row of the group.
    BinDocuments,
    /// **Open Google Drive's trash**, in the row of a group.
    SeeWebTrash,
    /// A click on a button that decides was not taken, as the row under it had just moved there.
    ListMoved,
    /// Yes to moving all of them to the trash.
    ConfirmBin,
    /// **Copy** beside the command that makes a trash.
    CopyTrashCommand,
    /// **Show all** beside the recent activity.
    ShowActivity,
    /// **Review** in the header of a safety stop.
    ReviewStop,
    /// **Review all** on the safety page.
    ReviewStopFiles,
    /// **Try again** where a list or the safety stop could not be read.
    ReadAgain,
    /// The files of a safety stop by name.
    SortByName,
    /// The same by folder.
    SortByFolder,
    /// The same, the largest first.
    SortBySize,
    /// **Sync anyway** on a metered network.
    SyncAnyway,
    /// **Try again** under starting at login.
    RetryLogin,
    /// **Try again** where the settings could not be read.
    ReadSettings,
    /// **Check for a new version** and **Check again** in Settings.
    CheckVersion,
    /// **Cancel** while it checks.
    CancelVersion,
    /// **Open its page** and **Open the page** there.
    OpenVersion,
    /// **Copy** beside the command that updates Asya Drive.
    CopyUpdateCommand,
    /// **Save diagnostics…** in Settings.
    SaveDiagnostics,
    /// **Try again** where no report could be prepared.
    PrepareReport,
    /// **Save…** in that dialog: the desktop asks where.
    SaveReport,
    /// **Show in folder** in a toast.
    ShowSaved,
    /// **Quit** in Settings: the daemon stops, and the window with it.
    Quit,
    /// **Back to waiting**, from what Google's page says to the sign-in that goes on.
    BackToWaiting,
    /// **Change client…** on an error or an account's page: give Asya Drive another Google client.
    ChangeClient,
    /// **Choose file…** and **Change** for the file of a Google client.
    ChooseClientFile,
    /// The typed client changed: the one it made before does not count any more.
    EditClient,
    /// **Save** and **Save and sign in** in the dialog about a Google client.
    SaveClient,
    /// **For several accounts or an organisation**.
    LongerWay,
    /// **Copy** beside the scope of the longer way.
    CopyScope,
    /// **Open Google's page**, the one that is meant.
    GooglePage(GooglePage),
    /// **Copy address** of that page.
    CopyGooglePage(GooglePage),
    /// **Continue** on the Folder step: on to the folders.
    ToFolders,
    /// **Choose folders** on an account's page.
    ChooseFolders,
    /// **Choose folders** in a toast about a choice that did not go through.
    ReviewChoice,
    /// **Apply** on the page with the folder tree.
    ApplyFolders,
    /// **Select all** there.
    SelectAll,
    /// **Clear** there.
    ClearAll,
    /// **Show them**: the folders as they were chosen somewhere else.
    ShowStoredFolders,
    /// **Discard** in "Discard your folder changes?".
    DiscardChoice,
    /// **Undo** in a toast.
    Undo,
    /// **Review** in the banner about files that changed in two places.
    ReviewConflicts,
    /// **Review** in a toast about a choice that did not go through.
    SeeConflicts,
    /// **Keep only this** on the drive's version. This and the four after it are sent with the row and the
    /// state of the versions the user saw; alone they do nothing.
    KeepDriveVersion,
    /// **Keep only this** on this computer's version.
    KeepHereVersion,
    /// **Show in folder** of the drive's version.
    ShowDriveVersion,
    /// **Show in folder** of this computer's version.
    ShowHereVersion,
    /// **Keep both**.
    KeepBoth,
    /// **Keep both for all**, up to the newest one that was on screen.
    KeepAllBoth,
    /// **Manage** and **Free up space** on the account page: its page "Files on this computer".
    ManageFiles,
    /// **Change how files are kept**: Settings, at the account's row.
    ChangeHow,
    /// **Change…** in that row; which account comes with it.
    ChangeFiles,
    /// **Stop** in that row, while everything is downloaded.
    StopEverything,
    /// **Show them** in that row: the files that could not come.
    ShowStillOnline,
    /// The action of the dialog that changes how files are kept, and **Try again** in it.
    ConfirmChangeFiles,
    /// **Choose folders…** in that dialog.
    ChooseInstead,
    /// **Choose folder…** in that dialog: where the files go.
    ChoosePlace,
    /// **Download everything first…** in the sign-out dialog.
    DownloadFirst,
    /// **Files download when you open them** on the Folder step.
    DownloadWhenOpened,
    /// **Keep everything on this computer** there.
    KeepEverything,
    /// **Try again** on the page "Files on this computer".
    ReadFiles,
    /// **Add folder…** there.
    KeepFolder,
    /// **Add files…** there.
    KeepFiles,
    /// **Show more** under what is always kept.
    MoreKept,
    /// **Free up space** of everything that isn't always kept.
    FreeAll,
    /// **Choose folder…** beside it.
    FreeFolder,
    /// **Choose files…** beside it.
    FreeFiles,
    /// **Why?** in a toast: the files that stayed.
    WhyStayed,
    /// **Dismiss** on the banner of files that could not be opened.
    DismissNotOpened,
    /// **Copy** beside the command that installs what files on demand need.
    CopyFilesCommand,
    /// **Allow in browser** on the page that adds a library: a sign-in that asks for one permission more.
    AllowSites,
    /// **Copy a request for your administrator**, for the same.
    CopySitesRequest,
    /// **Check again**: ask Microsoft once more about it.
    CheckSitesAgain,
    /// **Copy details** of its refusal.
    CopySitesDetails,
    /// **Try again** where the sites could not be read.
    ReadSitesAgain,
    /// **Allow in browser**, for uploads over 250 MB.
    AllowUploads,
    /// **Copy a request for your administrator**, for the same.
    CopyUploadsRequest,
    /// **Copy details** of its refusal.
    CopyUploadsDetails,
    /// **Try again**: send the large files once more.
    RetryUploads,
    /// **Open in the browser**: the library's own page.
    OpenSite,
    /// **Why?**: why the files of a library are only read here.
    WhyReadOnly,
    /// **Got it** on the news that they are.
    DismissReadOnly,
    /// **Try again** in that dialog: the library's settings were changed.
    TryWriting,
    /// **Show {account}**: the account a library belongs to.
    ShowOwner,
    /// **Resume {account}** on a library's page.
    ResumeOwner,
    /// **Stop syncing…** on a library's page; the dialog asks first.
    StopLibrary,
    /// **Stop syncing** in that dialog.
    ConfirmStopLibrary,
    /// **Delete for everyone** in its dialog, after a safety stop of a library.
    ConfirmDeleteForEveryone,
}

impl Action {
    /// Every action.
    pub const ALL: &'static [Self] = &[
        Self::AddAccount,
        Self::OpenSettings,
        Self::OpenAbout,
        Self::Back,
        Self::CheckNow,
        Self::Unlock,
        Self::LoadAccounts,
        Self::SignIn,
        Self::SignInBuiltIn,
        Self::ChangeClientId,
        Self::StartSignIn,
        Self::CancelAttempt,
        Self::CancelSetup,
        Self::CopySignInAddress,
        Self::OpenSignInAddress,
        Self::ShowAccount,
        Self::CopyDetails,
        Self::CopyRequest,
        Self::ClientIdHelp,
        Self::CopyRedirectUri,
        Self::UseBuiltInId,
        Self::EditClientId,
        Self::SignOut,
        Self::RemoveAnyway,
        Self::CloseDialog,
        Self::Shortcuts,
        Self::OpenSource,
        Self::ReportProblem,
        Self::ContinueSetup,
        Self::ChooseFolder,
        Self::CheckFolder,
        Self::StartSyncing,
        Self::UseAnotherAccount,
        Self::CopyCommand,
        Self::OpenFolder,
        Self::Pause,
        Self::Resume,
        Self::LocateFolder,
        Self::UseFolder,
        Self::DownloadAgain,
        Self::GoOnWithFolder,
        Self::AdoptDrive,
        Self::ConfirmFolder,
        Self::CopyPath,
        Self::SyncBothWays,
        Self::ReviewFiles,
        Self::DismissPhotos,
        Self::DismissDocuments,
        Self::BringBackLink,
        Self::BinDocument,
        Self::RestoreDocument,
        Self::SeeOnWeb,
        Self::BinDocuments,
        Self::SeeWebTrash,
        Self::ListMoved,
        Self::ConfirmBin,
        Self::CopyTrashCommand,
        Self::ShowActivity,
        Self::ReviewStop,
        Self::ReviewStopFiles,
        Self::ReadAgain,
        Self::SortByName,
        Self::SortByFolder,
        Self::SortBySize,
        Self::SyncAnyway,
        Self::RetryLogin,
        Self::ReadSettings,
        Self::CheckVersion,
        Self::CancelVersion,
        Self::OpenVersion,
        Self::CopyUpdateCommand,
        Self::SaveDiagnostics,
        Self::PrepareReport,
        Self::SaveReport,
        Self::ShowSaved,
        Self::Quit,
        Self::BackToWaiting,
        Self::ChangeClient,
        Self::ChooseClientFile,
        Self::EditClient,
        Self::SaveClient,
        Self::LongerWay,
        Self::CopyScope,
        Self::ToFolders,
        Self::ChooseFolders,
        Self::ReviewChoice,
        Self::ApplyFolders,
        Self::SelectAll,
        Self::ClearAll,
        Self::ShowStoredFolders,
        Self::DiscardChoice,
        Self::Undo,
        Self::ReviewConflicts,
        Self::SeeConflicts,
        Self::KeepDriveVersion,
        Self::KeepHereVersion,
        Self::ShowDriveVersion,
        Self::ShowHereVersion,
        Self::KeepBoth,
        Self::KeepAllBoth,
        Self::ManageFiles,
        Self::ChangeHow,
        Self::ChangeFiles,
        Self::StopEverything,
        Self::ShowStillOnline,
        Self::ConfirmChangeFiles,
        Self::ChooseInstead,
        Self::ChoosePlace,
        Self::DownloadFirst,
        Self::DownloadWhenOpened,
        Self::KeepEverything,
        Self::ReadFiles,
        Self::KeepFolder,
        Self::KeepFiles,
        Self::MoreKept,
        Self::FreeAll,
        Self::FreeFolder,
        Self::FreeFiles,
        Self::WhyStayed,
        Self::DismissNotOpened,
        Self::CopyFilesCommand,
        Self::AllowSites,
        Self::CopySitesRequest,
        Self::CheckSitesAgain,
        Self::CopySitesDetails,
        Self::ReadSitesAgain,
        Self::AllowUploads,
        Self::CopyUploadsRequest,
        Self::CopyUploadsDetails,
        Self::RetryUploads,
        Self::OpenSite,
        Self::WhyReadOnly,
        Self::DismissReadOnly,
        Self::TryWriting,
        Self::ShowOwner,
        Self::ResumeOwner,
        Self::StopLibrary,
        Self::ConfirmStopLibrary,
        Self::ConfirmDeleteForEveryone,
        Self::GooglePage(GooglePage::NewClient),
        Self::GooglePage(GooglePage::EnableApi),
        Self::GooglePage(GooglePage::Clients),
        Self::GooglePage(GooglePage::Audience),
        Self::GooglePage(GooglePage::Branding),
        Self::GooglePage(GooglePage::DataAccess),
        Self::GooglePage(GooglePage::NewProject),
        Self::GooglePage(GooglePage::Connections),
        Self::CopyGooglePage(GooglePage::NewClient),
        Self::CopyGooglePage(GooglePage::EnableApi),
        Self::CopyGooglePage(GooglePage::Clients),
        Self::CopyGooglePage(GooglePage::Audience),
        Self::CopyGooglePage(GooglePage::Branding),
        Self::CopyGooglePage(GooglePage::DataAccess),
        Self::CopyGooglePage(GooglePage::NewProject),
        Self::CopyGooglePage(GooglePage::Connections),
    ];

    /// The name QML sends.
    #[must_use]
    #[allow(clippy::too_many_lines, reason = "one name for each action")]
    pub const fn name(self) -> &'static str {
        match self {
            Self::AddAccount => "addAccount",
            Self::OpenSettings => "openSettings",
            Self::OpenAbout => "openAbout",
            Self::Back => "back",
            Self::CheckNow => "checkNow",
            Self::Unlock => "unlock",
            Self::LoadAccounts => "loadAccounts",
            Self::SignIn => "signIn",
            Self::SignInBuiltIn => "signInBuiltIn",
            Self::ChangeClientId => "changeClientId",
            Self::StartSignIn => "startSignIn",
            Self::CancelAttempt => "cancelAttempt",
            Self::CancelSetup => "cancelSetup",
            Self::CopySignInAddress => "copySignInAddress",
            Self::OpenSignInAddress => "openSignInAddress",
            Self::ShowAccount => "showAccount",
            Self::CopyDetails => "copyDetails",
            Self::CopyRequest => "copyRequest",
            Self::ClientIdHelp => "clientIdHelp",
            Self::CopyRedirectUri => "copyRedirectUri",
            Self::UseBuiltInId => "useBuiltInId",
            Self::EditClientId => "editClientId",
            Self::SignOut => "signOut",
            Self::RemoveAnyway => "removeAnyway",
            Self::CloseDialog => "closeDialog",
            Self::Shortcuts => "shortcuts",
            Self::OpenSource => "openSource",
            Self::ReportProblem => "reportProblem",
            Self::ContinueSetup => "continueSetup",
            Self::ChooseFolder => "chooseFolder",
            Self::CheckFolder => "checkFolder",
            Self::StartSyncing => "startSyncing",
            Self::UseAnotherAccount => "useAnotherAccount",
            Self::CopyCommand => "copyCommand",
            Self::OpenFolder => "openFolder",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::LocateFolder => "locateFolder",
            Self::UseFolder => "useFolder",
            Self::DownloadAgain => "downloadAgain",
            Self::GoOnWithFolder => "goOnWithFolder",
            Self::AdoptDrive => "adoptDrive",
            Self::ConfirmFolder => "confirmFolder",
            Self::CopyPath => "copyPath",
            Self::SyncBothWays => "syncBothWays",
            Self::ReviewFiles => "reviewFiles",
            Self::DismissPhotos => "dismissPhotos",
            Self::DismissDocuments => "dismissDocuments",
            Self::BringBackLink => "bringBackLink",
            Self::BinDocument => "binDocument",
            Self::RestoreDocument => "restoreDocument",
            Self::SeeOnWeb => "seeOnWeb",
            Self::BinDocuments => "binDocuments",
            Self::SeeWebTrash => "seeWebTrash",
            Self::ListMoved => "listMoved",
            Self::ConfirmBin => "confirmBin",
            Self::CopyTrashCommand => "copyTrashCommand",
            Self::ShowActivity => "showActivity",
            Self::ReviewStop => "reviewStop",
            Self::ReviewStopFiles => "reviewStopFiles",
            Self::ReadAgain => "readAgain",
            Self::SortByName => "sortByName",
            Self::SortByFolder => "sortByFolder",
            Self::SortBySize => "sortBySize",
            Self::SyncAnyway => "syncAnyway",
            Self::RetryLogin => "retryLogin",
            Self::ReadSettings => "readSettings",
            Self::CheckVersion => "checkVersion",
            Self::CancelVersion => "cancelVersion",
            Self::OpenVersion => "openVersion",
            Self::CopyUpdateCommand => "copyUpdateCommand",
            Self::SaveDiagnostics => "saveDiagnostics",
            Self::PrepareReport => "prepareReport",
            Self::SaveReport => "saveReport",
            Self::ShowSaved => "showSaved",
            Self::Quit => "quitAsyaDrive",
            Self::BackToWaiting => "backToWaiting",
            Self::ChangeClient => "changeClient",
            Self::ChooseClientFile => "chooseClientFile",
            Self::EditClient => "editClient",
            Self::SaveClient => "saveClient",
            Self::LongerWay => "longerWay",
            Self::CopyScope => "copyScope",
            Self::ToFolders => "toFolders",
            Self::ChooseFolders => "chooseFolders",
            Self::ReviewChoice => "reviewChoice",
            Self::ApplyFolders => "applyFolders",
            Self::SelectAll => "selectAll",
            Self::ClearAll => "clearAll",
            Self::ShowStoredFolders => "showStoredFolders",
            Self::DiscardChoice => "discardChoice",
            Self::Undo => "undo",
            Self::ReviewConflicts => "reviewConflicts",
            Self::SeeConflicts => "seeConflicts",
            Self::KeepDriveVersion => "keepDriveVersion",
            Self::KeepHereVersion => "keepHereVersion",
            Self::ShowDriveVersion => "showDriveVersion",
            Self::ShowHereVersion => "showHereVersion",
            Self::KeepBoth => "keepBoth",
            Self::KeepAllBoth => "keepAllBoth",
            Self::ManageFiles => "manageFiles",
            Self::ChangeHow => "changeHow",
            Self::ChangeFiles => "changeFiles",
            Self::StopEverything => "stopEverything",
            Self::ShowStillOnline => "showStillOnline",
            Self::ConfirmChangeFiles => "confirmChangeFiles",
            Self::ChooseInstead => "chooseInstead",
            Self::ChoosePlace => "choosePlace",
            Self::DownloadFirst => "downloadFirst",
            Self::DownloadWhenOpened => "downloadWhenOpened",
            Self::KeepEverything => "keepEverything",
            Self::ReadFiles => "readFiles",
            Self::KeepFolder => "keepFolder",
            Self::KeepFiles => "keepFiles",
            Self::MoreKept => "moreKept",
            Self::FreeAll => "freeAll",
            Self::FreeFolder => "freeFolder",
            Self::FreeFiles => "freeFiles",
            Self::WhyStayed => "whyStayed",
            Self::DismissNotOpened => "dismissNotOpened",
            Self::CopyFilesCommand => "copyFilesCommand",
            Self::AllowSites => "allowSites",
            Self::CopySitesRequest => "copySitesRequest",
            Self::CheckSitesAgain => "checkSitesAgain",
            Self::CopySitesDetails => "copySitesDetails",
            Self::ReadSitesAgain => "readSitesAgain",
            Self::AllowUploads => "allowUploads",
            Self::CopyUploadsRequest => "copyUploadsRequest",
            Self::CopyUploadsDetails => "copyUploadsDetails",
            Self::RetryUploads => "retryUploads",
            Self::OpenSite => "openSite",
            Self::WhyReadOnly => "whyReadOnly",
            Self::DismissReadOnly => "dismissReadOnly",
            Self::TryWriting => "tryWriting",
            Self::ShowOwner => "showOwner",
            Self::ResumeOwner => "resumeOwner",
            Self::StopLibrary => "stopLibrary",
            Self::ConfirmStopLibrary => "confirmStopLibrary",
            Self::ConfirmDeleteForEveryone => "confirmDeleteForEveryone",
            Self::GooglePage(GooglePage::NewClient) => "openGoogleNewClient",
            Self::GooglePage(GooglePage::EnableApi) => "openGoogleEnableApi",
            Self::GooglePage(GooglePage::Clients) => "openGoogleClients",
            Self::GooglePage(GooglePage::Audience) => "openGoogleAudience",
            Self::GooglePage(GooglePage::Branding) => "openGoogleBranding",
            Self::GooglePage(GooglePage::DataAccess) => "openGoogleDataAccess",
            Self::GooglePage(GooglePage::NewProject) => "openGoogleNewProject",
            Self::GooglePage(GooglePage::Connections) => "openGoogleConnections",
            Self::CopyGooglePage(GooglePage::NewClient) => "copyGoogleNewClient",
            Self::CopyGooglePage(GooglePage::EnableApi) => "copyGoogleEnableApi",
            Self::CopyGooglePage(GooglePage::Clients) => "copyGoogleClients",
            Self::CopyGooglePage(GooglePage::Audience) => "copyGoogleAudience",
            Self::CopyGooglePage(GooglePage::Branding) => "copyGoogleBranding",
            Self::CopyGooglePage(GooglePage::DataAccess) => "copyGoogleDataAccess",
            Self::CopyGooglePage(GooglePage::NewProject) => "copyGoogleNewProject",
            Self::CopyGooglePage(GooglePage::Connections) => "copyGoogleConnections",
        }
    }

    /// The action QML names, if it is one.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|action| action.name() == name)
    }
}

/// A button: what it reads and what it asks for. An empty text is no button.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Button {
    /// The words on it.
    pub text: String,
    /// What it asks for.
    pub action: Option<Action>,
    /// Its work is under way: a spinner, and it cannot be pressed.
    pub busy: bool,
}

impl Button {
    /// A button reading `text` that asks for `action`.
    #[must_use]
    pub fn new(text: &str, action: Action) -> Self {
        Self {
            text: text.to_owned(),
            action: Some(action),
            busy: false,
        }
    }

    /// The same button, `busy` or not.
    #[must_use]
    pub fn busy(mut self, busy: bool) -> Self {
        self.busy = busy;
        self
    }

    fn record(&self) -> Record {
        vec![
            ("text", (&self.text).into()),
            ("action", self.action.map_or("", Action::name).into()),
            ("busy", self.busy.into()),
        ]
    }
}

/// Which page fills the window once the daemon answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    /// The accounts are being read: the Connecting page stays.
    #[default]
    Loading,
    /// "Asya Drive can't load your accounts".
    Unavailable,
    /// The first run.
    Welcome,
    /// The add-account flow's first page, when there is more than one service: which one.
    Services,
    /// Its sign-in at Google, before it starts: the client the user makes.
    GoogleClient,
    /// Adding a `SharePoint` library to an account: its sites and libraries.
    AddLibrary,
    /// The add-account flow.
    AddAccount,
    /// A later step, and an account whose setup goes on: where the files go.
    Folder,
    /// The last step, and an account's page: which folders are on this computer.
    Choose,
    /// Before that step: the Google Drive API is off for the user's project.
    SwitchOn,
    /// An account's page.
    Account,
    /// Its files that can't sync.
    Files,
    /// Which of its files are on this computer, where they download when they are opened.
    FilesHere,
    /// Everything that was done.
    Activity,
    /// Its files that changed in two places.
    Conflicts,
    /// Its safety stop.
    Stop,
    /// All the files of the stop.
    StopFiles,
    /// Settings.
    Settings,
}

impl Screen {
    /// The name QML knows it by.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Unavailable => "unavailable",
            Self::Welcome => "welcome",
            Self::Services => "services",
            Self::GoogleClient => "googleClient",
            Self::AddLibrary => "addLibrary",
            Self::AddAccount => "addAccount",
            Self::Folder => "folder",
            Self::Choose => "choose",
            Self::SwitchOn => "switchOn",
            Self::Account => "account",
            Self::Files => "files",
            Self::FilesHere => "filesHere",
            Self::Activity => "activity",
            Self::Conflicts => "conflicts",
            Self::Stop => "stop",
            Self::StopFiles => "stopFiles",
            Self::Settings => "settings",
        }
    }
}

/// The page "Asya Drive can't load your accounts" (DESIGN §4.5).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnavailableView {
    /// "Details: {message}".
    pub detail: String,
    /// **Try again** is under way.
    pub retrying: bool,
}

impl UnavailableView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        vec![
            ("detail", (&self.detail).into()),
            ("retrying", self.retrying.into()),
        ]
    }
}

/// The Storage card, and the Storage row of Settings (DESIGN §5.5).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StorageView {
    /// The figure, or the sentence in its place; empty until the daemon has said anything.
    pub figure: String,
    /// `figure` is a figure, not "Checking storage…" or "Couldn't check your storage.".
    pub known: bool,
    /// The first check runs: a spinner beside "Checking storage…".
    pub first_check: bool,
    /// How much of the bar is filled, 0 to 1; `None` draws no bar.
    pub filled: Option<f64>,
    /// The bar's colour.
    pub tone: Tone,
    /// The bar's value in words, for a screen reader.
    pub value_text: String,
    /// The state line; empty for none.
    pub state: String,
    /// The caption under the bar: that the service gives no limit, or what else its figure counts;
    /// empty for none.
    pub note: String,
    /// What is in the service's trash, once it is nearly full; empty for none.
    pub in_bin: String,
    /// The freshness line; empty for none.
    pub freshness: String,
    /// **Try again** shows beside the freshness line.
    pub retry: Button,
    /// The level, for announcing a change of it: empty while nothing needs a word.
    pub level: &'static str,
}

impl StorageView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        vec![
            ("figure", (&self.figure).into()),
            ("known", self.known.into()),
            ("firstCheck", self.first_check.into()),
            ("bar", self.filled.is_some().into()),
            ("filled", self.filled.unwrap_or_default().into()),
            ("tone", self.tone.name().into()),
            ("valueText", (&self.value_text).into()),
            ("state", (&self.state).into()),
            ("note", (&self.note).into()),
            ("inBin", (&self.in_bin).into()),
            ("freshness", (&self.freshness).into()),
            ("retry", self.retry.record().into()),
            ("level", self.level.into()),
        ]
    }
}

/// An account's page: its identity line and status header (DESIGN §5.1, §15.5).
#[allow(
    clippy::struct_excessive_bools,
    reason = "each says how one part of the page is drawn; they are what QML reads, not a state"
)]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AccountView {
    /// The account's id, so a page knows when another account shows.
    pub id: String,
    /// Its name.
    pub name: String,
    /// "{email} · personal account".
    pub identity: String,
    /// The status is known: the header shows.
    pub ready: bool,
    /// The circle's icon.
    pub icon: &'static str,
    /// A spinner turns in the circle instead of the icon.
    pub spinner: bool,
    /// The state comes and goes by itself: a screen reader is not told of it.
    pub quiet: bool,
    /// The circle's tone.
    pub tone: Tone,
    /// The address behind the identity line, where that doesn't say it; empty where it does.
    pub identity_tip: String,
    /// The title.
    pub title: String,
    /// The library's name, on a line of its own above a detail that is a sentence; empty for an account, and
    /// where the detail begins with it.
    pub over: String,
    /// The detail line.
    pub detail: String,
    /// A button before the secondary one: **Open folder** beside two others.
    pub extra: Button,
    /// The secondary button.
    pub secondary: Button,
    /// The primary button.
    pub primary: Button,
    /// **Report a problem** shows beside **Show details**.
    pub report: bool,
    /// What **Show details** opens; empty for no expander.
    pub details: String,
    /// A command for the user to run; empty for none.
    pub command: String,
}

impl AccountView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        vec![
            ("id", (&self.id).into()),
            ("name", (&self.name).into()),
            ("identity", (&self.identity).into()),
            ("ready", self.ready.into()),
            ("icon", self.icon.into()),
            ("spinner", self.spinner.into()),
            ("quiet", self.quiet.into()),
            ("tone", self.tone.name().into()),
            ("title", (&self.title).into()),
            ("identityTip", (&self.identity_tip).into()),
            ("over", (&self.over).into()),
            ("detail", (&self.detail).into()),
            ("extra", self.extra.record().into()),
            ("secondary", self.secondary.record().into()),
            ("primary", self.primary.record().into()),
            ("report", self.report.into()),
            ("details", (&self.details).into()),
            ("command", (&self.command).into()),
        ]
    }
}

/// The Folder card (DESIGN §5.1).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FolderCard {
    /// Its path; empty for no card.
    pub path: String,
    /// How much is on this computer while the first sync runs; empty afterwards.
    pub line: String,
    /// That changes here do not reach the drive; empty when they do.
    pub note: &'static str,
    /// **Sync both ways…**, beside the note.
    pub both_ways: Button,
    /// The way to what does not sync, while there is any.
    pub files: Button,
    /// The folders that were left out and could not go yet; empty for none.
    pub leaving: String,
    /// **Choose folders**.
    pub choose: Button,
    /// How much of the files is on this computer; empty for an account that keeps everything.
    pub here: String,
    /// **Manage**, beside it.
    pub manage: Button,
    /// "3 libraries", of an account that has some, for a window without its sidebar.
    pub libraries: String,
}

impl FolderCard {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        vec![
            ("path", (&self.path).into()),
            ("line", (&self.line).into()),
            ("note", self.note.into()),
            ("bothWays", self.both_ways.record().into()),
            ("files", self.files.record().into()),
            ("leaving", (&self.leaving).into()),
            ("choose", self.choose.record().into()),
            ("here", (&self.here).into()),
            ("manage", self.manage.record().into()),
            ("libraries", (&self.libraries).into()),
        ]
    }
}

/// A file on its way.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TransferRow {
    /// Which way it goes.
    pub icon: &'static str,
    /// Its name.
    pub name: String,
    /// "1.2 MB of 48 MB", or "queued".
    pub figure: String,
    /// How much of the bar is filled, 0 to 1.
    pub filled: f64,
    /// "{name}, 12 percent".
    pub spoken: String,
    /// The number of the download, for one that runs because the file was opened; empty for the others.
    pub fetch: String,
    /// "Opened by {program}".
    pub by: String,
    /// "Stop downloading {name}".
    pub stop: String,
}

/// The Transfers card (DESIGN §5.7), in place of the Folder and Storage cards.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TransfersView {
    /// The first files; none for no card.
    pub rows: Vec<TransferRow>,
    /// "and 12 more"; empty for none.
    pub more: String,
}

impl TransfersView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        let rows: Vec<Record> = self
            .rows
            .iter()
            .map(|row| {
                vec![
                    ("icon", row.icon.into()),
                    ("name", (&row.name).into()),
                    ("figure", (&row.figure).into()),
                    ("filled", row.filled.into()),
                    ("spoken", (&row.spoken).into()),
                    ("fetch", (&row.fetch).into()),
                    ("by", (&row.by).into()),
                    ("stop", (&row.stop).into()),
                ]
            })
            .collect();
        vec![("rows", rows.into()), ("more", (&self.more).into())]
    }
}

/// Something that was done (DESIGN §5.1, "Recent activity").
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActivityRow {
    /// The entry's id, as QML gives it back.
    pub id: String,
    /// The chip's icon.
    pub icon: &'static str,
    /// The file's name, or "12 files".
    pub name: String,
    /// The folder it is in.
    pub place: String,
    /// "Downloaded".
    pub action: String,
    /// When.
    pub time: String,
    /// The whole row in words.
    pub spoken: String,
    /// It leads somewhere: to the file in the file manager, or to the files that stayed.
    pub shows: bool,
    /// It leads to the files that stayed, on the page of what does not sync.
    pub stayed: bool,
    /// It leads to the page of conflicts.
    pub conflict: bool,
}

/// Where a row that shows something leads.
const fn hint(shows: bool, stayed: bool, conflict: bool) -> &'static str {
    match (shows, stayed, conflict) {
        (false, ..) => "",
        (true, _, true) => "Show the conflicts",
        (true, true, false) => "Show the files that stayed",
        (true, false, false) => "Show in folder",
    }
}

/// The account page's recent activity.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActivityView {
    /// The part shows: the account has a folder and its activity was read.
    pub shows: bool,
    /// The newest entries.
    pub rows: Vec<ActivityRow>,
}

impl ActivityView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        let rows: Vec<Record> = self
            .rows
            .iter()
            .map(|row| {
                vec![
                    ("id", (&row.id).into()),
                    ("icon", row.icon.into()),
                    ("name", (&row.name).into()),
                    ("place", (&row.place).into()),
                    ("action", (&row.action).into()),
                    ("time", (&row.time).into()),
                    ("spoken", (&row.spoken).into()),
                    ("shows", row.shows.into()),
                    ("hint", hint(row.shows, row.stayed, row.conflict).into()),
                ]
            })
            .collect();
        vec![("shows", self.shows.into()), ("rows", rows.into())]
    }
}

/// Something that needs a look while syncing goes on (DESIGN §5.3).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BannerView {
    /// Its colours.
    pub tone: Tone,
    /// Its icon.
    pub icon: &'static str,
    /// What it says.
    pub text: String,
    /// A command for the user to run; empty for none.
    pub command: String,
    /// What can be done about it.
    pub button: Button,
    /// Something to do before that; no text for nothing.
    pub first: Button,
}

/// The banners of an account's page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BannersView {
    /// At most two.
    pub rows: Vec<BannerView>,
    /// "Also: …": what there was no room for; the button leads to it. Empty for nothing.
    pub also: Vec<Button>,
}

impl BannersView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        let rows: Vec<Record> = self
            .rows
            .iter()
            .map(|row| {
                vec![
                    ("tone", row.tone.name().into()),
                    ("icon", row.icon.into()),
                    ("text", (&row.text).into()),
                    ("command", (&row.command).into()),
                    ("button", row.button.record().into()),
                    ("first", row.first.record().into()),
                ]
            })
            .collect();
        let also: Vec<Record> = self.also.iter().map(Button::record).collect();
        vec![("rows", rows.into()), ("also", also.into())]
    }
}

/// What a [`ListRow`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RowKind {
    /// The heading over groups.
    #[default]
    Section,
    /// Files that do not sync for the same reason; opens to them.
    Group,
    /// One of them.
    File,
    /// Something that was done.
    Entry,
    /// A file of a safety stop.
    StopFile,
    /// More is being read.
    Reading,
    /// It could not be read; its button tries again.
    Failed,
    /// A folder of the drive, with its box.
    Folder,
    /// What is in no folder, and always comes.
    Always,
    /// More folders are being read. The keyboard can stop here, to hear it.
    Wait,
    /// A file that changed in two places, with both versions.
    Conflict,
    /// A sentence about what the list does not have. The keyboard can stop here, to hear it.
    Note,
}

impl RowKind {
    /// The name QML knows it by.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Section => "section",
            Self::Group => "group",
            Self::File => "file",
            Self::Entry => "entry",
            Self::StopFile => "stopFile",
            Self::Reading => "reading",
            Self::Failed => "failed",
            Self::Folder => "folder",
            Self::Always => "always",
            Self::Wait => "wait",
            Self::Conflict => "conflict",
            Self::Note => "note",
        }
    }

    /// Whether the arrow keys stop at it.
    #[must_use]
    pub const fn stops(self) -> bool {
        !matches!(self, Self::Section | Self::Reading)
    }
}

/// What a row of the folder tree has beside the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TreeCell {
    /// How deep it is, 0 for the top level.
    pub level: usize,
    /// Its box; `None` for a row without one.
    pub mark: Option<tree::Mark>,
    /// The box waits for something, and turns by itself.
    pub busy: bool,
}

/// One of the two versions of a file that changed in two places (DESIGN §10.1).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VersionView {
    /// Whose it is: "OneDrive version".
    pub label: String,
    /// The name it has now.
    pub name: String,
    /// When it changed, and by whom.
    pub changed: String,
    /// How large it is.
    pub size: String,
    /// **Show in folder**.
    pub show: Button,
    /// What that is called without the box around it.
    pub show_name: String,
    /// **Keep only this**; not there when it can't be kept alone.
    pub keep: Button,
    /// What that is called without the box around it.
    pub keep_name: String,
}

impl VersionView {
    fn record(&self) -> Record {
        vec![
            ("label", (&self.label).into()),
            ("name", (&self.name).into()),
            ("changed", (&self.changed).into()),
            ("size", (&self.size).into()),
            ("show", self.show.record().into()),
            ("showName", (&self.show_name).into()),
            ("keep", self.keep.record().into()),
            ("keepName", (&self.keep_name).into()),
        ]
    }
}

/// What a row has as a file that changed in two places.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConflictView {
    /// Both versions as they are drawn, in one word: a choice carries it, so that it is about what the user saw.
    pub stamp: String,
    /// The drive's version.
    pub drive: VersionView,
    /// This computer's.
    pub here: VersionView,
    /// What becomes of it, or why nothing did.
    pub line: Line,
    /// Its choices wait for **Keep both for all** and take no press.
    pub held: bool,
    /// **Keep both**.
    pub both: Button,
}

impl ConflictView {
    fn record(&self) -> Record {
        vec![
            ("stamp", (&self.stamp).into()),
            (
                "versions",
                vec![self.drive.record(), self.here.record()].into(),
            ),
            ("line", self.line.record().into()),
            ("held", self.held.into()),
            ("both", self.both.record().into()),
        ]
    }
}

/// A row of the one long list a page can have: files that can't sync, the activity, the files of
/// a safety stop, the folders of the drive, the files that changed in two places.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each says how one part of the row is drawn; they are no states of one thing"
)]
pub struct ListRow {
    /// Names it, for the list model and for what the user does with it. Not to be shown.
    pub key: String,
    /// What it is.
    pub kind: RowKind,
    /// Its icon; empty for none.
    pub icon: &'static str,
    /// The first line.
    pub title: String,
    /// The line under it.
    pub text: String,
    /// Why, and where it is in the trash.
    pub reason: String,
    /// The first column at the right: what was done, or the folder.
    pub action: String,
    /// The last one: when, or how large.
    pub figure: String,
    /// All of it in words.
    pub spoken: String,
    /// The group is open.
    pub opened: bool,
    /// It opens and closes something: a group, or its details.
    pub opens: bool,
    /// What can be done about all of a group, or the file.
    pub button: Button,
    /// What else can be done; each has an action, which names it.
    pub more: Vec<Button>,
    /// It leads somewhere: to its file in the file manager, or to the files that stayed.
    pub shows: bool,
    /// It leads to the files that stayed, on the page of what does not sync.
    pub stayed: bool,
    /// Its full path in the trash, to be copied; empty for none.
    pub path: String,
    /// Its details, while they are open.
    pub details: String,
    /// What it has as a row of the folder tree.
    pub tree: TreeCell,
    /// Something that was done, which leads to the page of conflicts.
    pub to_conflicts: bool,
    /// What it has as a file that changed in two places.
    pub conflict: Option<Box<ConflictView>>,
    /// What it is on the page that adds a library; it is all QML gets of such a row.
    pub site: Option<Box<SiteEntry>>,
}

impl ListRow {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        if let Some(site) = &self.site {
            return site.record();
        }
        let more: Vec<Record> = self.more.iter().map(Button::record).collect();
        vec![
            ("key", (&self.key).into()),
            ("kind", self.kind.name().into()),
            ("icon", self.icon.into()),
            ("title", (&self.title).into()),
            ("text", (&self.text).into()),
            ("reason", (&self.reason).into()),
            ("action", (&self.action).into()),
            ("figure", (&self.figure).into()),
            ("spoken", (&self.spoken).into()),
            ("opened", self.opened.into()),
            ("opens", self.opens.into()),
            ("button", self.button.record().into()),
            ("more", more.into()),
            ("shows", self.shows.into()),
            (
                "hint",
                hint(self.shows, self.stayed, self.to_conflicts).into(),
            ),
            ("path", (&self.path).into()),
            ("details", (&self.details).into()),
            (
                "level",
                f64::from(u32::try_from(self.tree.level).unwrap_or(u32::MAX)).into(),
            ),
            (
                "mark",
                match self.tree.mark {
                    Some(tree::Mark::Checked) => "checked",
                    Some(tree::Mark::Partly) => "partly",
                    Some(tree::Mark::Unchecked) => "unchecked",
                    None => "",
                }
                .into(),
            ),
            ("busy", self.tree.busy.into()),
            (
                "conflict",
                self.conflict
                    .as_deref()
                    .map(ConflictView::record)
                    .unwrap_or_default()
                    .into(),
            ),
        ]
    }
}

/// The page with the folder tree, but for its rows (DESIGN §7.5, §8).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each says how one part of the page is drawn; they are no states of one thing"
)]
pub struct ChooseView {
    /// The account's name and folder, over the title; empty in the setup.
    pub caption: String,
    /// "Step 3 of 3"; empty after the setup.
    pub step: &'static str,
    /// The title.
    pub title: &'static str,
    /// The sentence under it.
    pub body: String,
    /// How sure the tree is.
    pub progress: Line,
    /// What stands in place of the tree; its title is empty while there are rows.
    pub place: InPlace,
    /// **Select all** can be pressed.
    pub can_select: bool,
    /// **Clear** can be pressed.
    pub can_clear: bool,
    /// What of the drive is not in the tree.
    pub foot: &'static str,
    /// What the choice does.
    pub summary: Line,
    /// More about that.
    pub more: Vec<Line>,
    /// What stands in the way, or went differently.
    pub note: Line,
    /// What can be done about it.
    pub note_button: Button,
    /// What **Show details** opens; empty for no expander.
    pub details: String,
    /// The quiet button at the left.
    pub cancel: Button,
    /// **Back**, in the setup.
    pub back: Button,
    /// **Apply** or **Start syncing**.
    pub primary: Button,
    /// It can be pressed.
    pub can_apply: bool,
    /// The choice is on its way: nothing can be changed.
    pub held: bool,
    /// Something to read out, once: the box that was turned.
    pub news: Once<String>,
    /// The key of the row the keyboard goes to, once: the folder a shortcut led to.
    pub reached: Once<String>,
}

impl ChooseView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        let more: Vec<Record> = self.more.iter().map(Line::record).collect();
        vec![
            ("caption", (&self.caption).into()),
            ("step", self.step.into()),
            ("title", self.title.into()),
            ("body", (&self.body).into()),
            ("progress", self.progress.record().into()),
            ("placeTitle", self.place.title.into()),
            ("placeText", (&self.place.text).into()),
            ("placeButton", self.place.button.record().into()),
            ("placeWaits", self.place.waits.into()),
            ("loading", self.place.loading.into()),
            ("canSelect", self.can_select.into()),
            ("canClear", self.can_clear.into()),
            ("foot", self.foot.into()),
            ("summary", self.summary.record().into()),
            ("more", more.into()),
            ("note", self.note.record().into()),
            ("noteButton", self.note_button.record().into()),
            ("details", (&self.details).into()),
            ("cancel", self.cancel.record().into()),
            ("back", self.back.record().into()),
            ("primary", self.primary.record().into()),
            ("canApply", self.can_apply.into()),
            ("held", self.held.into()),
            ("newsSerial", f64::from(self.news.serial).into()),
            ("news", (&self.news.value).into()),
            ("reachedSerial", f64::from(self.reached.serial).into()),
            ("reached", (&self.reached.value).into()),
        ]
    }
}

/// The page with the long list, but for its rows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListView {
    /// The account's name, over the title.
    pub caption: String,
    /// The title.
    pub title: &'static str,
    /// The sentence under it.
    pub body: String,
    /// The ways to sort it; none for one order only.
    pub sorts: Vec<Button>,
    /// Which of them holds.
    pub sorted: usize,
    /// It is being read for the first time.
    pub loading: bool,
    /// What stands in place of the rows: the icon, the title and the sentence, and a button.
    pub empty_icon: &'static str,
    /// Empty while there are rows.
    pub empty_title: &'static str,
    /// The sentence under it.
    pub empty_text: String,
    /// **Try again**.
    pub empty_button: Button,
    /// Something to read out, once.
    pub news: Once<String>,
    /// The row the page starts at, where it was opened for one.
    pub start: Option<usize>,
    /// What can be done about all of the list, beside its title.
    pub all: Button,
    /// The key of the newest row it is meant of.
    pub newest: String,
}

impl ListView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        let sorts: Vec<Record> = self.sorts.iter().map(Button::record).collect();
        vec![
            ("caption", (&self.caption).into()),
            ("title", self.title.into()),
            ("body", (&self.body).into()),
            ("sorts", sorts.into()),
            (
                "sorted",
                f64::from(u32::try_from(self.sorted).unwrap_or(0)).into(),
            ),
            ("loading", self.loading.into()),
            ("emptyIcon", self.empty_icon.into()),
            ("emptyTitle", self.empty_title.into()),
            ("emptyText", (&self.empty_text).into()),
            ("emptyButton", self.empty_button.record().into()),
            ("newsSerial", f64::from(self.news.serial).into()),
            ("news", (&self.news.value).into()),
            (
                "start",
                self.start
                    .and_then(|row| i32::try_from(row).ok())
                    .map_or(-1.0, f64::from)
                    .into(),
            ),
            ("all", self.all.record().into()),
            ("newest", (&self.newest).into()),
        ]
    }
}

/// An answer to a safety stop (DESIGN §6).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StopCard {
    /// The name QML gives back when it is chosen.
    pub choice: &'static str,
    /// What it does, and where.
    pub title: String,
    /// What that means, and when to choose it.
    pub text: String,
    /// Its button.
    pub button: Button,
    /// It is the one Asya Drive recommends.
    pub recommended: bool,
}

/// The safety page (DESIGN §6).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StopView {
    /// The account's name, over the title.
    pub caption: String,
    /// The stop on the page; empty while it is read, or could not be. An answer names it.
    pub id: String,
    /// It is being read.
    pub loading: bool,
    /// What went differently from what the user expected; empty for nothing.
    pub note: String,
    /// The title.
    pub title: String,
    /// What happened.
    pub body: String,
    /// The answers; none when only looking again helps.
    pub cards: Vec<StopCard>,
    /// An answer is under way: none can be given.
    pub held: bool,
    /// The background service carries the answer out: nothing is asked any more.
    pub answered: bool,
    /// **Check again**, or **Try again** when it could not be read.
    pub check: Button,
    /// What stands over the first files.
    pub files_title: String,
    /// The first files.
    pub files: Vec<ListRow>,
    /// **Review all**.
    pub all: Button,
    /// The limits.
    pub foot: String,
}

impl StopView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        let cards: Vec<Record> = self
            .cards
            .iter()
            .map(|card| {
                vec![
                    ("choice", card.choice.into()),
                    ("title", (&card.title).into()),
                    ("text", (&card.text).into()),
                    ("button", card.button.record().into()),
                    ("recommended", card.recommended.into()),
                ]
            })
            .collect();
        let files: Vec<Record> = self.files.iter().map(ListRow::record).collect();
        vec![
            ("caption", (&self.caption).into()),
            ("id", (&self.id).into()),
            ("loading", self.loading.into()),
            ("note", (&self.note).into()),
            ("title", (&self.title).into()),
            ("body", (&self.body).into()),
            ("cards", cards.into()),
            ("held", self.held.into()),
            ("answered", self.answered.into()),
            ("check", self.check.record().into()),
            ("filesTitle", (&self.files_title).into()),
            ("files", files.into()),
            ("all", self.all.record().into()),
            ("foot", (&self.foot).into()),
        ]
    }
}

/// A line under the folder field: its icon or spinner, its colour and its words.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    /// The words; empty for no line.
    pub text: String,
    /// How they are drawn.
    pub look: Look,
}

/// How a [`Line`] is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Look {
    /// `muted` text alone.
    #[default]
    Plain,
    /// A spinner before `muted` text.
    Checking,
    /// The success icon before `text`.
    Good,
    /// A warning banner.
    Warning,
    /// The danger icon before `danger` text.
    Error,
}

impl Line {
    /// The line `text`, drawn as `look`.
    #[must_use]
    pub fn new(look: Look, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            look,
        }
    }

    fn record(&self) -> Record {
        let look = match self.look {
            Look::Plain => "plain",
            Look::Checking => "checking",
            Look::Good => "good",
            Look::Warning => "warning",
            Look::Error => "error",
        };
        vec![("text", (&self.text).into()), ("look", look.into())]
    }
}

/// The Folder step (DESIGN §7.4).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FolderView {
    /// "Step 2 of 3"; empty when a setup is done again.
    pub step: &'static str,
    /// What the page asks.
    pub title: &'static str,
    /// The name of the library that is set up, in place of the avatar; empty for an account.
    pub library: String,
    /// The avatar's letter.
    pub initial: String,
    /// "Signed in as {email}".
    pub who: String,
    /// "personal account", or the service of an account that has no kinds; empty for what this
    /// version does not know.
    pub kind: String,
    /// The text the field takes when its number changes; what the user types stays theirs.
    pub path: Once<String>,
    /// The sign-in will end, and when; empty for none.
    pub notice: String,
    /// What the check found.
    pub result: Line,
    /// Whether it fits.
    pub space: Line,
    /// A command that makes the folder usable; empty for none.
    pub command: String,
    /// **Try again** beside the result.
    pub retry: Button,
    /// Starting did not work.
    pub trouble: Line,
    /// What **Show details** opens; empty for no expander.
    pub details: String,
    /// What the folder is for: the sentence under the title.
    pub about: String,
    /// What syncing means for the files here, under it. **Start syncing** agrees to it.
    pub note: String,
    /// How files are to be kept.
    pub files: ChoiceView,
    /// **Choose…** is under way.
    pub choosing: bool,
    /// The user has to wait: the setup is being finished or given up.
    pub held: bool,
    /// **Cancel setup**, or **Not now** when a setup is done again.
    pub cancel: Button,
    /// **Use another account**.
    pub another: Button,
    /// **Continue**, to the folders.
    pub start: Button,
    /// It can be pressed.
    pub can_start: bool,
}

impl FolderView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        vec![
            ("step", self.step.into()),
            ("title", self.title.into()),
            ("library", (&self.library).into()),
            ("initial", (&self.initial).into()),
            ("who", (&self.who).into()),
            ("kind", (&self.kind).into()),
            ("pathSerial", f64::from(self.path.serial).into()),
            ("path", (&self.path.value).into()),
            ("notice", (&self.notice).into()),
            ("result", self.result.record().into()),
            ("space", self.space.record().into()),
            ("command", (&self.command).into()),
            ("retry", self.retry.record().into()),
            ("trouble", self.trouble.record().into()),
            ("details", (&self.details).into()),
            ("about", (&self.about).into()),
            ("note", (&self.note).into()),
            ("files", self.files.record().into()),
            ("choosing", self.choosing.into()),
            ("held", self.held.into()),
            ("cancel", self.cancel.record().into()),
            ("another", self.another.record().into()),
            ("start", self.start.record().into()),
            ("canStart", self.can_start.into()),
        ]
    }
}

/// One of the two ways to keep files (DESIGN §20.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OptionView {
    /// What it is called.
    pub title: &'static str,
    /// What it means, or why it can't be had.
    pub text: String,
    /// It is the one that is chosen.
    pub selected: bool,
    /// It can be chosen.
    pub enabled: bool,
}

impl OptionView {
    fn record(&self) -> Record {
        vec![
            ("title", self.title.into()),
            ("text", (&self.text).into()),
            ("selected", self.selected.into()),
            ("enabled", self.enabled.into()),
        ]
    }
}

/// The choice of how files are kept, on the Folder step (DESIGN §20.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChoiceView {
    /// The background service offers it.
    pub shows: bool,
    /// Files download when they are opened.
    pub when_opened: OptionView,
    /// Everything is on this computer.
    pub everything: OptionView,
    /// Nothing can be changed: the setup is being finished.
    pub held: bool,
    /// The command that installs what is missing; empty for none.
    pub command: String,
    /// **Try again**, where the user can do something about it.
    pub retry: Button,
    /// What **Show details** opens; empty for no expander.
    pub details: String,
    /// In place of the folder field where the system chooses the folder; empty elsewhere.
    pub system_folder: &'static str,
}

impl ChoiceView {
    fn record(&self) -> Record {
        vec![
            ("shows", self.shows.into()),
            ("whenOpened", self.when_opened.record().into()),
            ("everything", self.everything.record().into()),
            ("held", self.held.into()),
            ("command", (&self.command).into()),
            ("retry", self.retry.record().into()),
            ("details", (&self.details).into()),
            ("systemFolder", self.system_folder.into()),
        ]
    }
}

/// Something that is always kept on this computer (DESIGN §20.5).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeptRow {
    /// Names it, for what the user does with it. Not to be shown.
    pub key: String,
    /// A folder or a file.
    pub icon: &'static str,
    /// Its name.
    pub name: String,
    /// "in Documents".
    pub place: String,
    /// "1.2 GB · On this computer".
    pub figure: String,
    /// All of it in words.
    pub spoken: String,
    /// "Stop always keeping {name}".
    pub stop: String,
}

/// The page "Files on this computer" (DESIGN §20.5).
#[derive(Debug, Clone, PartialEq, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each says how one part of the page is drawn; they are no states of one thing"
)]
pub struct FilesView {
    /// "{Account} · {path}".
    pub caption: String,
    /// It can't be read: why; empty when it can.
    pub trouble: String,
    /// There are figures, perhaps of before.
    pub known: bool,
    /// **Try again**.
    pub retry: Button,
    /// The figures are being read for the first time.
    pub loading: bool,
    /// "12 GB on this computer"; empty while nobody knows.
    pub here: String,
    /// The bar shows, filled so far.
    pub share: Option<f64>,
    /// The same in words.
    pub share_text: String,
    /// What is online only; empty while nobody knows.
    pub online: String,
    /// "40 GB free on this disk"; empty while nobody knows.
    pub free: String,
    /// What is always kept.
    pub kept: Vec<KeptRow>,
    /// It was read, so an empty list is one.
    pub kept_known: bool,
    /// The list could not be read.
    pub kept_trouble: &'static str,
    /// **Show more**.
    pub more: Button,
    /// **Add folder…**.
    pub keep_folder: Button,
    /// **Add files…**.
    pub keep_files: Button,
    /// The line under "Everything that isn't always kept".
    pub freeable: String,
    /// There may be something to free.
    pub can_free: bool,
    /// **Free up space**.
    pub free_all: Button,
    /// **Choose folder…**.
    pub free_folder: Button,
    /// **Choose files…**.
    pub free_files: Button,
    /// Where else this can be done; empty for nowhere.
    pub elsewhere: &'static str,
    /// What freeing space means.
    pub about_freeing: String,
}

impl FilesView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        let kept: Vec<Record> = self
            .kept
            .iter()
            .map(|row| {
                vec![
                    ("key", (&row.key).into()),
                    ("icon", row.icon.into()),
                    ("name", (&row.name).into()),
                    ("place", (&row.place).into()),
                    ("figure", (&row.figure).into()),
                    ("spoken", (&row.spoken).into()),
                    ("stop", (&row.stop).into()),
                ]
            })
            .collect();
        vec![
            ("caption", (&self.caption).into()),
            ("trouble", (&self.trouble).into()),
            ("known", self.known.into()),
            ("retry", self.retry.record().into()),
            ("loading", self.loading.into()),
            ("here", (&self.here).into()),
            ("hasShare", self.share.is_some().into()),
            ("share", self.share.unwrap_or_default().into()),
            ("shareText", (&self.share_text).into()),
            ("online", (&self.online).into()),
            ("free", (&self.free).into()),
            ("kept", kept.into()),
            ("keptKnown", self.kept_known.into()),
            ("keptTrouble", self.kept_trouble.into()),
            ("more", self.more.record().into()),
            ("keepFolder", self.keep_folder.record().into()),
            ("keepFiles", self.keep_files.record().into()),
            ("freeable", (&self.freeable).into()),
            ("canFree", self.can_free.into()),
            ("freeAll", self.free_all.record().into()),
            ("freeFolder", self.free_folder.record().into()),
            ("freeFiles", self.free_files.record().into()),
            ("elsewhere", self.elsewhere.into()),
            ("aboutFreeing", (&self.about_freeing).into()),
        ]
    }
}

/// A file whose space was not freed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StayedRow {
    /// Its path in the account's folder.
    pub name: String,
    /// Why.
    pub why: String,
    /// Both in words.
    pub spoken: String,
}

/// Where a sign-in stands (DESIGN §7.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SignInStage {
    /// Nothing runs: **Sign in with browser**, or the field of the client ID dialog.
    #[default]
    Ready,
    /// The daemon checks the password store and opens the browser.
    Starting,
    /// The user signs in in the browser.
    Waiting,
    /// The password store shows its own window.
    Keyring,
    /// It ended without a sign-in.
    Error,
}

impl SignInStage {
    /// The name QML knows it by.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Starting => "starting",
            Self::Waiting => "waiting",
            Self::Keyring => "keyring",
            Self::Error => "error",
        }
    }
}

/// A sign-in, on the Sign in page or in a dialog.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each says whether one part of the page shows; they are what QML draws, not a state"
)]
pub struct SignInView {
    /// "Step 1 of 3".
    pub step: &'static str,
    /// Where it stands.
    pub stage: SignInStage,
    /// The error's icon; empty for no circle.
    pub icon: &'static str,
    /// The circle's tone.
    pub tone: Tone,
    /// The title.
    pub title: String,
    /// The body.
    pub body: String,
    /// The spinner's accessible name; empty for no spinner.
    pub spinner: &'static str,
    /// The sign-in address can be copied and opened again.
    pub address: bool,
    /// No browser opened, so copying the address is the primary action.
    pub address_first: bool,
    /// The line under **Cancel**; empty for none.
    pub note: &'static str,
    /// **Cancel** shows: it stops this attempt.
    pub cancel: bool,
    /// The secondary action of an error.
    pub secondary: Button,
    /// The primary action.
    pub primary: Button,
    /// **Back to waiting**, where neither of the two is it.
    pub waits: Button,
    /// **Back**, to the choice of the service.
    pub back: Button,
    /// What Google's page may say, under **What does Google's page say?**; empty for no expander.
    pub answers: Vec<GoogleAnswer>,
    /// **Report a problem** shows.
    pub report: bool,
    /// What **Show details** opens; empty for no expander.
    pub details: String,
    /// The Advanced section shows (on the page only).
    pub advanced: bool,
    /// The Advanced section opens by itself.
    pub advanced_open: bool,
    /// The client ID typed so far.
    pub client_id: String,
}

impl SignInView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        vec![
            ("step", self.step.into()),
            ("stage", self.stage.name().into()),
            ("icon", self.icon.into()),
            ("tone", self.tone.name().into()),
            ("title", (&self.title).into()),
            ("body", (&self.body).into()),
            ("spinner", self.spinner.into()),
            ("address", self.address.into()),
            ("addressFirst", self.address_first.into()),
            ("note", self.note.into()),
            ("cancel", self.cancel.into()),
            ("secondary", self.secondary.record().into()),
            ("primary", self.primary.record().into()),
            ("waits", self.waits.record().into()),
            ("back", self.back.record().into()),
            (
                "answers",
                self.answers
                    .iter()
                    .map(GoogleAnswer::record)
                    .collect::<Vec<_>>()
                    .into(),
            ),
            ("report", self.report.into()),
            ("details", (&self.details).into()),
            ("advanced", self.advanced.into()),
            ("advancedOpen", self.advanced_open.into()),
            ("clientId", (&self.client_id).into()),
        ]
    }
}

/// A row of **What does Google's page say?** (DESIGN §18.4).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GoogleAnswer {
    /// What chooses it: the first code of Google's in it. Empty where `note` is all there is.
    pub key: &'static str,
    /// What stands on Google's page.
    pub name: String,
    /// What the row says in place, when it opens.
    pub note: &'static str,
}

impl GoogleAnswer {
    fn record(&self) -> Record {
        vec![
            ("key", self.key.into()),
            ("name", (&self.name).into()),
            ("note", self.note.into()),
        ]
    }
}

/// A service on the page that asks which one (DESIGN §18.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServiceRow {
    /// What chooses it: the provider's name at the daemon.
    pub key: String,
    /// What it is called.
    pub name: String,
    /// The line under that.
    pub caption: &'static str,
    /// This window knows how to add an account of it.
    pub known: bool,
    /// It was chosen before: the focus starts here.
    pub chosen: bool,
}

/// The page that asks which service (DESIGN §18.2), and what holds wherever services are named.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServicesView {
    /// The services, in the daemon's order.
    pub rows: Vec<ServiceRow>,
    /// Accounts of more than one can be added, so a text about none in particular names them.
    pub several: bool,
    /// "OneDrive", or "OneDrive or Google Drive".
    pub names: String,
}

impl ServicesView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        let rows: Vec<Record> = self
            .rows
            .iter()
            .map(|row| {
                vec![
                    ("key", (&row.key).into()),
                    ("name", (&row.name).into()),
                    ("caption", row.caption.into()),
                    ("known", row.known.into()),
                    ("chosen", row.chosen.into()),
                ]
            })
            .collect();
        vec![
            ("rows", rows.into()),
            ("several", self.several.into()),
            ("names", (&self.names).into()),
        ]
    }
}

/// An account whose client can be used for another one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClientOwner {
    /// The account's id.
    pub id: String,
    /// Its name.
    pub name: String,
}

/// Where the focus starts on the page of a Google client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClientFocus {
    /// The first task's **Open Google's page**.
    #[default]
    Make,
    /// The second task.
    Give,
    /// **Sign in with browser**: there is a client.
    Start,
}

impl ClientFocus {
    /// The name QML knows it by.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Make => "make",
            Self::Give => "give",
            Self::Start => "start",
        }
    }
}

/// Giving Asya Drive a Google client: the page of the add-account flow (DESIGN §18.3), and the form
/// of the dialog that changes one (§18.7).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each says how one part of the page is drawn; they are what QML reads, not a state"
)]
pub struct GoogleView {
    /// **Choose file…**, or **Change** once there is a client.
    pub choose: Button,
    /// What was found: a client that is ready, or what is wrong with the file.
    pub result: Line,
    /// A caption under it; empty for none.
    pub note: &'static str,
    /// What **Show details** opens; empty for no expander.
    pub details: String,
    /// The text the ID field starts with.
    pub client_id: String,
    /// What is wrong with the typed ID; empty for nothing.
    pub id_error: &'static str,
    /// The same of the secret.
    pub secret_error: &'static str,
    /// Counts up when the fields are to be emptied: their client is known, or not wanted.
    pub wiped: u32,
    /// The page of the first task was opened.
    pub made: bool,
    /// The page of the third one was opened.
    pub switched: bool,
    /// The third task's words.
    pub switch_on: String,
    /// The accounts whose client can be used here too.
    pub owners: Vec<ClientOwner>,
    /// There is a client to go on with.
    pub ready: bool,
    /// Where the focus starts.
    pub focus: ClientFocus,
}

impl GoogleView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        let owners: Vec<Record> = self
            .owners
            .iter()
            .map(|owner| vec![("id", (&owner.id).into()), ("name", (&owner.name).into())])
            .collect();
        vec![
            ("choose", self.choose.record().into()),
            ("result", self.result.record().into()),
            ("note", self.note.into()),
            ("details", (&self.details).into()),
            ("clientId", (&self.client_id).into()),
            ("idError", self.id_error.into()),
            ("secretError", self.secret_error.into()),
            ("wiped", f64::from(self.wiped).into()),
            ("made", self.made.into()),
            ("switched", self.switched.into()),
            ("switchOn", (&self.switch_on).into()),
            ("owners", owners.into()),
            ("ready", self.ready.into()),
            ("focus", self.focus.name().into()),
        ]
    }
}

/// The page "Switch on the Google Drive API" (DESIGN §18.5).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SwitchOnView {
    /// Who is signed in, and what is missing.
    pub body: String,
    /// Google's page was opened: **Check again** is the primary button now.
    pub opened: bool,
    /// **Open Google's page**.
    pub open: Button,
    /// **Check again**.
    pub check: Button,
    /// What **Show details** opens; empty for no expander.
    pub details: String,
}

impl SwitchOnView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        vec![
            ("body", (&self.body).into()),
            ("opened", self.opened.into()),
            ("open", self.open.record().into()),
            ("check", self.check.record().into()),
            ("details", (&self.details).into()),
        ]
    }
}

/// Which dialog is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DialogKind {
    /// None.
    #[default]
    None,
    /// "Sign in to {account}".
    SignIn,
    /// "Use your own client ID".
    ClientId,
    /// The same, to read only.
    ClientIdHelp,
    /// "Sign out of {account}?" and what follows.
    SignOut,
    /// "Keyboard shortcuts".
    Shortcuts,
    /// "Asya Drive's background service refused this".
    Refused,
    /// A question about the sync folder, or why one cannot be used (DESIGN §5.2).
    Folder,
    /// "Change the Google client of {account}".
    GoogleClient,
    /// How to make one: the three tasks, to read.
    GoogleHelp,
    /// "For several accounts or an organisation".
    LongerWay,
    /// "Save diagnostics".
    Diagnostics,
    /// "Discard your folder changes?"
    Discard,
    /// "Move 12 documents to the trash on Google Drive?"
    Documents,
    /// "Download files only when you open them?" and "Keep everything on this computer?"
    ChangeFiles,
    /// "Files that stayed on this computer".
    Stayed,
    /// "Let Asya Drive look for sites" and "Allow uploads over 250 MB".
    Permission,
    /// "Stop syncing {library}?"
    StopLibrary,
    /// "Delete 412 files for everyone?"
    DeleteForEveryone,
    /// "Why {library} is only read here".
    WhyReadOnly,
}

impl DialogKind {
    /// The name QML knows it by.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "",
            Self::SignIn => "signIn",
            Self::ClientId => "clientId",
            Self::ClientIdHelp => "clientIdHelp",
            Self::SignOut => "signOut",
            Self::Shortcuts => "shortcuts",
            Self::Refused => "refused",
            Self::Folder => "folder",
            Self::GoogleClient => "googleClient",
            Self::GoogleHelp => "googleHelp",
            Self::LongerWay => "longerWay",
            Self::Diagnostics => "diagnostics",
            Self::Discard => "discard",
            Self::Documents => "documents",
            Self::ChangeFiles => "changeFiles",
            Self::Stayed => "stayed",
            Self::Permission => "permission",
            Self::StopLibrary => "stopLibrary",
            Self::DeleteForEveryone => "deleteForEveryone",
            Self::WhyReadOnly => "whyReadOnly",
        }
    }
}

/// One file of the report in the dialog "Save diagnostics".
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiagnosticsRow {
    /// Its name in the archive.
    pub name: String,
    /// Its size: "1.2 KB".
    pub size: String,
}

/// The report in the dialog "Save diagnostics" (DESIGN §9.5).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiagnosticsView {
    /// **Include file, folder and account names** is ticked.
    pub names: bool,
    /// It cannot be changed now: the report is being saved.
    pub held: bool,
    /// The daemon prepares it. The one before stays, dimmed.
    pub preparing: bool,
    /// "Preparing…" or "The archive holds:"; empty when there is none.
    pub heading: String,
    /// What a screen reader says for it: which files there are.
    pub spoken: String,
    /// The files.
    pub rows: Vec<DiagnosticsRow>,
    /// Another number for every report, so its texts are read again.
    pub serial: u32,
    /// The files with their texts. They stay out of the record: QML asks for the lines of a file
    /// that is opened.
    pub files: Arc<Vec<DiagnosticsFile>>,
}

impl DiagnosticsView {
    fn record(&self) -> Record {
        let rows: Vec<Record> = self
            .rows
            .iter()
            .map(|row| vec![("name", (&row.name).into()), ("size", (&row.size).into())])
            .collect();
        vec![
            ("names", self.names.into()),
            ("held", self.held.into()),
            ("preparing", self.preparing.into()),
            ("heading", (&self.heading).into()),
            ("spoken", (&self.spoken).into()),
            ("rows", rows.into()),
            ("serial", f64::from(self.serial).into()),
        ]
    }
}

/// The open dialog.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each says how one part of the dialog is drawn; they are what QML reads, not a state"
)]
pub struct DialogView {
    /// Which one.
    pub kind: DialogKind,
    /// The number of a question about a folder or documents, another one whenever what is asked
    /// changes; 0 for the other dialogs. The answer about a folder carries it back.
    pub question: u32,
    /// The title.
    pub title: String,
    /// The body.
    pub body: String,
    /// The line under the body or the field; empty for none.
    pub note: String,
    /// What went wrong with saving a Google client; empty for nothing.
    pub trouble: String,
    /// The link to Google's page of connected apps shows.
    pub connections: bool,
    /// The redirect address of the client ID dialogs.
    pub redirect_uri: String,
    /// A command for the user to run; empty for none.
    pub command: String,
    /// The account's own client ID is set, so **Use the built-in ID** shows.
    pub built_in: bool,
    /// The spinner's accessible name; empty for no spinner.
    pub spinner: &'static str,
    /// **Cancel** (or **Close**).
    pub cancel: Button,
    /// **Back**, from an error to the field of the client ID dialog.
    pub back: Button,
    /// The quiet, destructive action.
    pub destructive: Button,
    /// The action, primary.
    pub primary: Button,
    /// The action is destructive: a danger button that Enter does not press by itself.
    pub danger: bool,
    /// The focus starts on **Cancel**, and Enter does not press the action by itself.
    pub careful: bool,
    /// **Report a problem** shows.
    pub report: bool,
    /// What **Show details** opens; empty for no expander.
    pub details: String,
    /// The report of "Save diagnostics".
    pub diagnostics: DiagnosticsView,
    /// The words of the check box; empty for none.
    pub tick: String,
    /// The line under them.
    pub tick_text: String,
    /// It is ticked.
    pub ticked: bool,
    /// The action can't be pressed: something stands in the way.
    pub blocked: bool,
    /// A link that helps.
    pub link: Button,
    /// Where the files go, as a sentence; empty where that needs no word.
    pub place: String,
    /// Another way out, quiet and not destructive.
    pub other: Button,
    /// The files that stayed.
    pub stayed: Vec<StayedRow>,
}

impl DialogView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        let stayed: Vec<Record> = self
            .stayed
            .iter()
            .map(|row| {
                vec![
                    ("name", (&row.name).into()),
                    ("why", (&row.why).into()),
                    ("spoken", (&row.spoken).into()),
                ]
            })
            .collect();
        vec![
            ("kind", self.kind.name().into()),
            ("question", f64::from(self.question).into()),
            ("title", (&self.title).into()),
            ("body", (&self.body).into()),
            ("note", (&self.note).into()),
            ("trouble", (&self.trouble).into()),
            ("connections", self.connections.into()),
            ("redirectUri", (&self.redirect_uri).into()),
            ("command", (&self.command).into()),
            ("builtIn", self.built_in.into()),
            ("spinner", self.spinner.into()),
            ("cancel", self.cancel.record().into()),
            ("back", self.back.record().into()),
            ("destructive", self.destructive.record().into()),
            ("primary", self.primary.record().into()),
            ("danger", self.danger.into()),
            ("careful", self.careful.into()),
            ("report", self.report.into()),
            ("details", (&self.details).into()),
            ("diagnostics", self.diagnostics.record().into()),
            ("place", (&self.place).into()),
            ("tick", (&self.tick).into()),
            ("tickText", (&self.tick_text).into()),
            ("ticked", self.ticked.into()),
            ("blocked", self.blocked.into()),
            ("link", self.link.record().into()),
            ("other", self.other.record().into()),
            ("stayed", stayed.into()),
        ]
    }
}

/// One account, in the sidebar and in Settings › Accounts.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Row {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// The avatar's letter.
    pub initial: String,
    /// The sidebar's second line.
    pub state: String,
    /// The mark's tone.
    pub dot: Tone,
    /// The mark's shape.
    pub mark: Mark,
    /// "{name}, {service}, {state}".
    pub accessible: String,
    /// "{email} · personal account".
    pub identity: String,
    /// The Storage row.
    pub storage: StorageView,
    /// "Built-in", or the account's own client ID.
    pub client_id: String,
    /// **Advanced** shows, with the client ID and **Change…**: this window knows what they are at
    /// the account's service.
    pub changes_client: bool,
    /// It is a client the user made at Google (DESIGN §18.7).
    pub google_client: bool,
    /// The path of its sync folder; empty without one.
    pub folder: String,
    /// "About 340 MB" of its files are in the trash; empty under 1 MB.
    pub trashed: String,
    /// What the trash of this computer is called for it.
    pub trash: &'static str,
    /// Its name once everything sent and still to be sent is done; what Esc gives back.
    pub given_name: String,
    /// Why the name typed last was not taken; empty when it was.
    pub name_error: &'static str,
    /// How its files are kept (DESIGN §20.4); empty where the background service can't say.
    pub files: &'static str,
    /// The line under it.
    pub files_line: String,
    /// What can be done about it.
    pub files_button: Button,
    /// **Stop**, beside a button that does something else.
    pub files_stop: Button,
    /// Its `SharePoint` libraries, whose cards follow its own (DESIGN §22.9).
    pub libraries: Vec<Row>,
}

impl Row {
    /// The row "Files" of its card.
    #[must_use]
    pub fn files_record(&self) -> Record {
        vec![
            ("title", self.files.into()),
            ("line", (&self.files_line).into()),
            ("button", self.files_button.record().into()),
            ("stop", self.files_stop.record().into()),
        ]
    }

    /// The card of a library: a row without a name to change, storage or a client ID.
    #[must_use]
    pub fn card_record(&self) -> Record {
        vec![
            ("id", (&self.id).into()),
            ("name", (&self.name).into()),
            ("identity", (&self.identity).into()),
            ("folder", (&self.folder).into()),
            ("trashed", (&self.trashed).into()),
            ("trash", self.trash.into()),
            ("files", self.files_record().into()),
        ]
    }
}

/// The sentence at the bottom of the window. It stays until QML says that it has been shown,
/// whatever happens to the page meanwhile.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Toast {
    /// Another number for every sentence; 0 when there is none.
    pub serial: u32,
    /// What it says.
    pub text: String,
    /// Another one waits for its turn.
    pub waiting: bool,
    /// Its button.
    pub button: Button,
    /// It is about something that still waits: it stays until the Rust side takes it away, and says
    /// when the user is at it.
    pub stays: bool,
}

impl Toast {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        vec![
            ("serial", f64::from(self.serial).into()),
            ("text", (&self.text).into()),
            ("waiting", self.waiting.into()),
            ("button", self.button.record().into()),
            ("stays", self.stays.into()),
        ]
    }
}

/// Something that happens once: QML acts when the number changes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Once<T> {
    /// Counts up with each one; 0 before the first.
    pub serial: u32,
    /// What it carries.
    pub value: T,
}

impl<T> Once<T> {
    /// The next one, carrying `value`.
    pub fn send(&mut self, value: T) {
        self.serial = self.serial.wrapping_add(1).max(1);
        self.value = value;
    }
}

/// A setting that is on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    /// Start Asya Drive when you log in.
    Login,
    /// Show in the system tray.
    Tray,
    /// Pause large transfers on metered networks.
    Metered,
}

impl Switch {
    /// The switch QML names, if it is one.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "login" => Some(Self::Login),
            "tray" => Some(Self::Tray),
            "metered" => Some(Self::Metered),
            _ => None,
        }
    }
}

/// A switch of Settings, and the line under its words.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SwitchView {
    /// On or off; `None` when nobody can say.
    pub on: Option<bool>,
    /// It can't be changed; the line says why.
    pub held: bool,
    /// A change is under way.
    pub busy: bool,
    /// The line; empty for none.
    pub line: &'static str,
    /// The line is a warning.
    pub warning: bool,
    /// For **Show details**; empty for none.
    pub details: String,
    /// **Try again**.
    pub retry: Button,
}

impl SwitchView {
    fn record(&self) -> Record {
        vec![
            ("known", self.on.is_some().into()),
            ("on", self.on.unwrap_or_default().into()),
            ("held", self.held.into()),
            ("busy", self.busy.into()),
            ("line", self.line.into()),
            ("warning", self.warning.into()),
            ("details", (&self.details).into()),
            ("retry", self.retry.record().into()),
        ]
    }
}

/// The settings that hold for the whole of Asya Drive: Settings › General and Settings › Sync.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SettingsView {
    /// They are read, and the rows below hold.
    pub known: bool,
    /// Why they are not; empty while they are being read.
    pub trouble: String,
    /// For **Show details**.
    pub details: String,
    /// **Try again**.
    pub retry: Button,
    /// Start Asya Drive when you log in.
    pub login: SwitchView,
    /// Show in the system tray.
    pub tray: SwitchView,
    /// Pause large transfers on metered networks.
    pub metered: SwitchView,
    /// The chosen appearance; `None` for one this window does not know.
    pub appearance: Option<Choice>,
    /// **Quit**.
    pub quit: Button,
    /// What starting at login being off means for files that download when they are opened; empty for nothing.
    pub login_files: String,
    /// The same of quitting.
    pub quit_files: &'static str,
}

impl SettingsView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        let appearance = self
            .appearance
            .map_or(-1.0, |choice| f64::from(choice.number()));
        vec![
            ("known", self.known.into()),
            ("trouble", (&self.trouble).into()),
            ("details", (&self.details).into()),
            ("retry", self.retry.record().into()),
            ("login", self.login.record().into()),
            ("tray", self.tray.record().into()),
            ("metered", self.metered.record().into()),
            ("appearance", appearance.into()),
            ("quit", self.quit.record().into()),
            ("loginFiles", (&self.login_files).into()),
            ("quitFiles", self.quit_files.into()),
        ]
    }
}

/// Settings › About › "A new version" (DESIGN §21.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewVersionView {
    /// There is something to say.
    pub shown: bool,
    /// There is a newer version: a card of its own colour, with every button under the texts.
    pub newer: bool,
    /// This version is old: its button is the primary one.
    pub urgent: bool,
    /// The icon before the title; empty for none.
    pub icon: &'static str,
    /// Its colour.
    pub tone: Tone,
    /// The title.
    pub title: String,
    /// The line under it.
    pub line: String,
    /// The command that updates Asya Drive; empty for none.
    pub command: &'static str,
    /// For **Show details**; empty for none.
    pub details: String,
    /// The one that opens a page.
    pub open: Button,
    /// The one that checks, or ends a check.
    pub check: Button,
    /// What is read out when `serial` changes.
    pub spoken: String,
    /// Counts what is read out.
    pub serial: u32,
    /// Counts the checks that ended with an answer: the first button takes the focus.
    pub answers: u32,
}

impl NewVersionView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        vec![
            ("shown", self.shown.into()),
            ("newer", self.newer.into()),
            ("urgent", self.urgent.into()),
            ("icon", self.icon.into()),
            ("tone", self.tone.name().into()),
            ("title", (&self.title).into()),
            ("line", (&self.line).into()),
            ("command", self.command.into()),
            ("details", (&self.details).into()),
            ("open", self.open.record().into()),
            ("check", self.check.record().into()),
            ("spoken", (&self.spoken).into()),
            ("serial", f64::from(self.serial).into()),
            ("answers", f64::from(self.answers).into()),
        ]
    }
}

/// The tabs of Settings, in their order.
pub mod tabs {
    /// General.
    pub const GENERAL: usize = 0;
    /// Sync.
    pub const SYNC: usize = 1;
    /// Accounts.
    pub const ACCOUNTS: usize = 2;
    /// About: the last one.
    pub const ABOUT: usize = 3;
}

/// Everything the window shows while the daemon runs.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct View {
    /// The page.
    pub screen: Screen,
    /// The sidebar shows.
    pub sidebar: bool,
    /// The accounts, in the order added.
    pub rows: Vec<Row>,
    /// The selected account's row.
    pub current: Option<usize>,
    /// The page of accounts that could not be loaded.
    pub unavailable: UnavailableView,
    /// The account page.
    pub account: AccountView,
    /// Its Storage card.
    pub storage: StorageView,
    /// Its Folder card.
    pub folder: FolderCard,
    /// What moves right now.
    pub transfers: TransfersView,
    /// What was done lately.
    pub activity: ActivityView,
    /// What needs a look.
    pub banners: BannersView,
    /// The page with a long list.
    pub list: ListView,
    /// Its rows, as far as they are held.
    pub list_rows: Arc<Vec<ListRow>>,
    /// The safety page.
    pub stop: StopView,
    /// The page "Files on this computer".
    pub files: FilesView,
    /// What the page "Asya Drive stopped" adds, once an account downloads files when they are opened.
    pub stopped_note: &'static str,
    /// The services accounts can be added of.
    pub services: ServicesView,
    /// The form for a Google client.
    pub google: GoogleView,
    /// The page before the Folder step, for a Google project whose API is off.
    pub switch_on: SwitchOnView,
    /// The Folder step.
    pub setup: FolderView,
    /// The page with the folder tree; its rows are `list_rows`.
    pub choose: ChooseView,
    /// The sign-in of the add-account flow or of the open dialog.
    pub sign_in: SignInView,
    /// The open dialog.
    pub dialog: DialogView,
    /// The libraries, by account.
    pub libraries: LibrariesView,
    /// The page that adds one; its rows are `list_rows`.
    pub sites: FindView,
    /// The card "Shared library" on a library's page.
    pub shared: SharedView,
    /// The Settings tab, one of [`tabs`].
    pub tab: usize,
    /// Its first two tabs.
    pub settings: SettingsView,
    /// How Asya Drive was installed, on the About tab; empty while nobody can say.
    pub installed: &'static str,
    /// The card about a newer version there.
    pub new_version: NewVersionView,
    /// Light, dark or as the desktop is: for every page.
    pub appearance: Choice,
    /// "The background service is version …" on the About tab; empty when it is the window's.
    pub service: String,
    /// The toast to show now.
    pub toast: Toast,
    /// After an account left from Settings: the card whose Name field takes the focus.
    pub focus_card: Once<usize>,
    /// Settings: the card in this row whose Files row takes the focus.
    pub focus_files: Once<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_is_read_back_from_its_name() {
        let mut names = std::collections::HashSet::new();
        for action in Action::ALL {
            assert_eq!(Action::from_name(action.name()), Some(*action));
            assert!(names.insert(action.name()));
        }
        assert_eq!(Action::from_name(""), None);
        assert_eq!(Action::from_name("quit"), None);
    }

    #[test]
    fn a_switch_nobody_can_say_is_not_off() {
        let known = |on| {
            let record = SwitchView {
                on,
                ..SwitchView::default()
            }
            .record();
            (record[0].clone(), record[1].clone())
        };
        assert_eq!(known(None), (("known", false.into()), ("on", false.into())));
        assert_eq!(
            known(Some(false)),
            (("known", true.into()), ("on", false.into()))
        );
        assert_eq!(
            known(Some(true)),
            (("known", true.into()), ("on", true.into()))
        );
    }

    #[test]
    fn a_thing_that_happens_twice_has_two_numbers() {
        let mut card = Once::default();
        assert_eq!(card.serial, 0);
        card.send("Signed in".to_owned());
        card.send("Signed in".to_owned());
        assert_eq!(card.serial, 2);
        card.serial = u32::MAX;
        card.send(String::new());
        assert_eq!(card.serial, 1, "never 0 again");
    }
}
