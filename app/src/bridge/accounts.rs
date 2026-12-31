//! `Accounts`, the `QObject` that shows QML the account screens (DESIGN §15): a list model of
//! the accounts, for the sidebar and Settings, and one property for each part of the window.
//! [`crate::accounts`] decides everything; this turns its [`Report`]s into properties, rows and
//! signals on the Qt thread, and sends what the user does to it.
//!
//! The parts are maps of finished texts and names ([`View`]'s records): each is set only when
//! it differs, so a page redraws only what changed.

use std::{pin::Pin, sync::Arc};

use cxx_qt::{CxxQtType as _, Threading as _};
use cxx_qt_lib::{
    QByteArray, QHash, QHashPair_i32_QByteArray, QList, QMap, QMapPair_QString_QVariant,
    QModelIndex, QString, QStringList, QVariant,
};

use asya_drive_ipc::types::DiagnosticsFile;
use zeroize::Zeroizing;

use super::{desktop, row_list};
use crate::{
    accounts::{
        Limits, Link, Remembered, Report, libraries,
        machine::{ClientFile, Input, ProjectPage},
        rows::{RowChange, changes},
        sealed::Sealed,
        view::{Action, Record, Row, Switch, Value, View},
        words::{self, google},
    },
    appearance::Choice,
    window_state,
};

type Map = QMap<QMapPair_QString_QVariant>;

#[cxx_qt::bridge]
pub(crate) mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        /// Qt's string.
        type QString = cxx_qt_lib::QString;
        include!("cxx-qt-lib/qstringlist.h");
        /// Lines of text.
        type QStringList = cxx_qt_lib::QStringList;
        include!("cxx-qt-lib/qvariant.h");
        /// Qt's variant.
        type QVariant = cxx_qt_lib::QVariant;
        include!("cxx-qt-lib/qmodelindex.h");
        /// A row's index.
        type QModelIndex = cxx_qt_lib::QModelIndex;
        include!("cxx-qt-lib/qmap.h");
        /// Named values.
        type QMap_QString_QVariant = cxx_qt_lib::QMap<cxx_qt_lib::QMapPair_QString_QVariant>;
        include!("cxx-qt-lib/qhash.h");
        /// The names of the roles.
        type QHash_i32_QByteArray = cxx_qt_lib::QHash<cxx_qt_lib::QHashPair_i32_QByteArray>;
        include!("cxx-qt-lib/qlist.h");
        /// Role numbers.
        type QList_i32 = cxx_qt_lib::QList<i32>;
    }

    unsafe extern "C++" {
        include!(<QtCore/QAbstractListModel>);
        /// Qt's base of list models.
        type QAbstractListModel;
    }

    extern "RustQt" {
        /// The account screens. One per window, created by `App.qml`.
        #[qobject]
        #[base = QAbstractListModel]
        #[qml_element]
        #[qproperty(QString, screen, READ, NOTIFY)]
        #[qproperty(bool, sidebar, READ, NOTIFY)]
        #[qproperty(i32, current, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, unavailable, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, account, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, storage, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, sign_in, cxx_name = "signIn", READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, dialog, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, folder, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, files, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, transfers, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, activity, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, setup, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, choose, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, banners, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, list, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, stop, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, services, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, google, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, switch_on, cxx_name = "switchOn", READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, libraries, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, sites, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, shared, READ, NOTIFY)]
        #[qproperty(i32, tab, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, settings, READ, NOTIFY)]
        #[qproperty(i32, appearance, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, toast, READ, NOTIFY)]
        #[qproperty(QString, service, READ, NOTIFY)]
        #[qproperty(QString, version, READ, CONSTANT)]
        #[qproperty(QString, installed, READ, NOTIFY)]
        #[qproperty(QString, stopped_note, cxx_name = "stoppedNote", READ, NOTIFY)]
        #[qproperty(
            QMap_QString_QVariant,
            new_version,
            cxx_name = "newVersion",
            READ,
            NOTIFY
        )]
        #[qproperty(QString, source_address, cxx_name = "sourceAddress", READ, CONSTANT)]
        #[qproperty(QString, issues_address, cxx_name = "issuesAddress", READ, CONSTANT)]
        type Accounts = super::AccountsRust;

        /// An account left from Settings: the Name field of the card at `row` takes the focus.
        #[qsignal]
        #[cxx_name = "cardFocused"]
        fn card_focused(self: Pin<&mut Accounts>, row: i32);

        /// The Files row of the card at `row` in Settings takes the focus.
        #[qsignal]
        #[cxx_name = "cardFilesFocused"]
        fn card_files_focused(self: Pin<&mut Accounts>, row: i32);

        /// The rows of the long list differ: its page's `RowList` is to take them in.
        #[qsignal]
        #[cxx_name = "rowsChanged"]
        fn rows_changed(self: Pin<&mut Accounts>);

        /// Asya Drive quits: the window is to close.
        #[qsignal]
        fn quitting(self: Pin<&mut Accounts>);

        /// Starts following the daemon, if that did not work when this was made (the window's
        /// background thread could not start). Does nothing otherwise.
        #[qinvokable]
        fn start(self: Pin<&mut Accounts>);

        /// A button or a key: the name of a `crate::accounts::view::Action`.
        #[qinvokable]
        fn act(self: &Accounts, action: &QString);

        /// The account at `row` was chosen in the sidebar.
        #[qinvokable]
        #[cxx_name = "showAccount"]
        fn show_account(self: &Accounts, row: i32);

        /// The `SharePoint` library with this id was chosen in the sidebar.
        #[qinvokable]
        #[cxx_name = "showLibrary"]
        fn show_library(self: &Accounts, library: &QString);

        /// **Add a library** to `account`.
        #[qinvokable]
        #[cxx_name = "addLibrary"]
        fn add_library(self: &Accounts, account: &QString);

        /// The libraries of `account` are to be hidden in the sidebar (`away`), or shown again.
        #[qinvokable]
        #[cxx_name = "foldLibraries"]
        fn fold_libraries(self: &Accounts, account: &QString, away: bool);

        /// The text in the field that finds a site changed and rested; `sure` when Enter sent it.
        #[qinvokable]
        #[cxx_name = "typeSite"]
        fn type_site(self: &Accounts, text: &QString, sure: bool);

        /// Whether `text` is an address, which is looked at without waiting for more.
        #[qinvokable]
        #[cxx_name = "isSiteAddress"]
        fn is_site_address(self: &Accounts, text: &QString) -> bool;

        /// A tab of Settings was chosen.
        #[qinvokable]
        #[cxx_name = "showTab"]
        fn show_tab(self: &Accounts, tab: i32);

        /// Settings: the switch `name` (of `crate::accounts::view::Switch`) was turned on or off.
        #[qinvokable]
        #[cxx_name = "setSwitch"]
        fn set_switch(self: &Accounts, name: &QString, on: bool);

        /// Settings: the row `choice` of the Appearance box was chosen, a `Theme.Choice`.
        #[qinvokable]
        #[cxx_name = "chooseAppearance"]
        fn choose_appearance(self: &Accounts, choice: i32);

        /// The window became the active one, or no longer is.
        #[qinvokable]
        #[cxx_name = "setFocused"]
        fn set_focused(self: &Accounts, focused: bool);

        /// The toast with this number was on screen for its time.
        #[qinvokable]
        #[cxx_name = "toastShown"]
        fn toast_shown(self: &Accounts, serial: i32);

        /// The pointer or the keyboard focus came to the toast with this number, or left it.
        #[qinvokable]
        #[cxx_name = "toastHeld"]
        fn toast_held(self: &Accounts, serial: i32, held: bool);

        /// The text in the Sign in page's client ID field changed.
        #[qinvokable]
        #[cxx_name = "typeClientId"]
        fn type_client_id(self: &Accounts, text: &QString);

        /// **Save and sign in** in the client ID dialog.
        #[qinvokable]
        #[cxx_name = "saveClientId"]
        fn save_client_id(self: &Accounts, text: &QString);

        /// What is wrong with `text` as a client ID; empty when it is one, or empty itself.
        #[qinvokable]
        #[cxx_name = "clientIdProblem"]
        fn client_id_problem(self: &Accounts, text: &QString) -> QString;

        /// A row of the page that asks which service was chosen: the provider's name.
        #[qinvokable]
        #[cxx_name = "chooseService"]
        fn choose_service(self: &Accounts, provider: &QString);

        /// The two fields of a Google client, once they rest. The secret goes to the daemon and is
        /// kept nowhere here. What it gives back is to be emptied at once: "file" for both fields (one
        /// held a whole client file), "id" for the ID's, which held what is no ID and may be a secret,
        /// or nothing.
        #[qinvokable]
        #[cxx_name = "typeClient"]
        fn type_client(self: &Accounts, id: &QString, secret: &QString) -> QString;

        /// A file was dropped on the page of a Google client: its address.
        #[qinvokable]
        #[cxx_name = "dropClientFile"]
        fn drop_client_file(self: &Accounts, address: &QString);

        /// **Use the client of {account}**.
        #[qinvokable]
        #[cxx_name = "useClientOf"]
        fn use_client_of(self: &Accounts, account: &QString);

        /// A row of **What does Google's page say?**: Google's code.
        #[qinvokable]
        #[cxx_name = "googleSays"]
        fn google_says(self: &Accounts, code: &QString);

        /// Settings: **How to make one** for the client of `account`.
        #[qinvokable]
        #[cxx_name = "clientHelp"]
        fn client_help(self: &Accounts, account: &QString);

        /// "Save diagnostics": **Include file, folder and account names** was ticked or cleared.
        #[qinvokable]
        #[cxx_name = "includeNames"]
        fn include_names(self: &Accounts, names: bool);

        /// "Save diagnostics": the lines of the file at `row`, as they would be saved.
        #[qinvokable]
        #[cxx_name = "diagnosticsLines"]
        fn diagnostics_lines(self: &Accounts, row: i32) -> QStringList;

        /// The text in the Folder step's field changed.
        #[qinvokable]
        #[cxx_name = "typeFolder"]
        fn type_folder(self: &Accounts, text: &QString);

        /// The recent activity's entry `entry` of `account` was chosen: its file is shown in its
        /// folder.
        #[qinvokable]
        #[cxx_name = "showFile"]
        fn show_file(self: &Accounts, account: &QString, entry: &QString);

        /// The rows `first` to `last` of the long list are on screen.
        #[qinvokable]
        fn seen(self: &Accounts, first: i32, last: i32);

        /// The row that `key` names was chosen: it opens or closes.
        #[qinvokable]
        #[cxx_name = "openRow"]
        fn open_row(self: &Accounts, key: &QString);

        /// The box of the row that `key` names was clicked.
        #[qinvokable]
        #[cxx_name = "turnRow"]
        fn turn_row(self: &Accounts, key: &QString);

        /// The rows beside the one that `key` names are to open, and it.
        #[qinvokable]
        #[cxx_name = "openBeside"]
        fn open_beside(self: &Accounts, key: &QString);

        /// The button of the row that `key` names.
        #[qinvokable]
        #[cxx_name = "pressRow"]
        fn press_row(self: &Accounts, key: &QString);

        /// Another button of the row that `key` names, by the name of its action.
        #[qinvokable]
        #[cxx_name = "actOnRow"]
        fn act_on_row(self: &Accounts, key: &QString, action: &QString);

        /// A button of the conflict that `key` names, by the name of its action; `stamp` is the one of its
        /// versions on screen.
        #[qinvokable]
        #[cxx_name = "actOnConflict"]
        fn act_on_conflict(self: &Accounts, key: &QString, stamp: &QString, action: &QString);

        /// **Show in folder** of the row that `key` names.
        #[qinvokable]
        #[cxx_name = "showRow"]
        fn show_row(self: &Accounts, key: &QString);

        /// **Copy the path** of the row that `key` names.
        #[qinvokable]
        #[cxx_name = "copyRow"]
        fn copy_row(self: &Accounts, key: &QString);

        /// **Copy details** of the row that `key` names.
        #[qinvokable]
        #[cxx_name = "copyRowDetails"]
        fn copy_row_details(self: &Accounts, key: &QString);

        /// An answer on the safety page: `stop` is the id that page showed when it was given.
        #[qinvokable]
        #[cxx_name = "answerStop"]
        fn answer_stop(self: &Accounts, stop: &QString, choice: &QString);

        /// The action of the dialog about a folder: `question` is the number of what it asked.
        #[qinvokable]
        #[cxx_name = "answerFolder"]
        fn answer_folder(self: &Accounts, question: i32);

        /// Settings: **Open** beside the folder of `account`.
        #[qinvokable]
        #[cxx_name = "openFolder"]
        fn open_folder(self: &Accounts, account: &QString);

        /// Settings: **Choose folders** beside the folder of `account`.
        #[qinvokable]
        #[cxx_name = "chooseFolders"]
        fn choose_folders(self: &Accounts, account: &QString);

        /// Settings: a button in the Files row of `account`, by the name of its action.
        #[qinvokable]
        #[cxx_name = "actOnAccount"]
        fn act_on_account(self: &Accounts, account: &QString, action: &QString);

        /// "Files on this computer": the button that ends keeping what `key` names.
        #[qinvokable]
        #[cxx_name = "stopKeeping"]
        fn stop_keeping(self: &Accounts, key: &QString);

        /// **Stop** beside a file that downloads because it was opened: `key` is its row's `fetch`.
        #[qinvokable]
        #[cxx_name = "stopFetch"]
        fn stop_fetch(self: &Accounts, key: &QString);

        /// The box in the dialog that changes how files are kept was ticked or cleared.
        #[qinvokable]
        #[cxx_name = "setFreeUp"]
        fn set_free_up(self: &Accounts, on: bool);

        /// Settings: the card of `account` came into view.
        #[qinvokable]
        #[cxx_name = "cardShown"]
        fn card_shown(self: &Accounts, account: &QString);

        /// Settings: the text in the Name field of `account` changed.
        #[qinvokable]
        #[cxx_name = "typeName"]
        fn type_name(self: &Accounts, account: &QString, name: &QString);

        /// The window closes: what was typed is saved.
        #[qinvokable]
        fn closing(self: &Accounts);

        /// Settings: the name typed for `account` is to be saved.
        #[qinvokable]
        fn rename(self: &Accounts, account: &QString, name: &QString);

        /// Settings: **Try again** in the Storage row of `account`.
        #[qinvokable]
        #[cxx_name = "checkAccount"]
        fn check_account(self: &Accounts, account: &QString);

        /// Settings: **Change…** for the client ID of `account`.
        #[qinvokable]
        #[cxx_name = "changeClientId"]
        fn change_client_id(self: &Accounts, account: &QString);

        /// Settings: **Sign out** of `account`; the dialog asks first.
        #[qinvokable]
        #[cxx_name = "signOut"]
        fn sign_out(self: &Accounts, account: &QString);
    }

    extern "RustQt" {
        #[qinvokable]
        #[cxx_override]
        fn data(self: &Accounts, index: &QModelIndex, role: i32) -> QVariant;

        #[qinvokable]
        #[cxx_override]
        #[cxx_name = "rowCount"]
        fn row_count(self: &Accounts, parent: &QModelIndex) -> i32;

        #[qinvokable]
        #[cxx_override]
        #[cxx_name = "roleNames"]
        fn role_names(self: &Accounts) -> QHash_i32_QByteArray;
    }

    unsafe extern "RustQt" {
        /// `QAbstractItemModel::beginInsertRows`.
        #[inherit]
        #[cxx_name = "beginInsertRows"]
        fn begin_insert_rows(self: Pin<&mut Accounts>, parent: &QModelIndex, first: i32, last: i32);

        /// `QAbstractItemModel::endInsertRows`.
        #[inherit]
        #[cxx_name = "endInsertRows"]
        fn end_insert_rows(self: Pin<&mut Accounts>);

        /// `QAbstractItemModel::beginRemoveRows`.
        #[inherit]
        #[cxx_name = "beginRemoveRows"]
        fn begin_remove_rows(self: Pin<&mut Accounts>, parent: &QModelIndex, first: i32, last: i32);

        /// `QAbstractItemModel::endRemoveRows`.
        #[inherit]
        #[cxx_name = "endRemoveRows"]
        fn end_remove_rows(self: Pin<&mut Accounts>);

        /// `QAbstractListModel::index`.
        #[inherit]
        fn index(self: &Accounts, row: i32, column: i32, parent: &QModelIndex) -> QModelIndex;

        /// `QAbstractItemModel::dataChanged`.
        #[inherit]
        #[qsignal]
        #[cxx_name = "dataChanged"]
        fn data_changed(
            self: Pin<&mut Accounts>,
            top_left: &QModelIndex,
            bottom_right: &QModelIndex,
            roles: &QList_i32,
        );
    }

    impl cxx_qt::Threading for Accounts {}
    impl cxx_qt::Initialize for Accounts {}
}

/// `Qt::UserRole`: the first role number of a model's own.
const FIRST_ROLE: i32 = 0x0100;

/// What a role gives of a row.
type Read = fn(&Row) -> QVariant;

/// The roles, numbered from [`FIRST_ROLE`], and what each gives.
const ROLES: [(&str, Read); 19] = [
    ("accountId", |row| text(&row.id)),
    ("name", |row| text(&row.name)),
    ("initial", |row| text(&row.initial)),
    ("stateText", |row| text(&row.state)),
    ("dot", |row| text(row.dot.name())),
    ("mark", |row| text(row.mark.name())),
    ("spoken", |row| text(&row.accessible)),
    ("identity", |row| text(&row.identity)),
    ("storage", |row| QVariant::from(&map(row.storage.record()))),
    ("clientId", |row| text(&row.client_id)),
    ("givenName", |row| text(&row.given_name)),
    ("nameError", |row| text(row.name_error)),
    ("folderPath", |row| text(&row.folder)),
    ("trashed", |row| text(&row.trashed)),
    ("trashName", |row| text(row.trash)),
    ("changesClient", |row| QVariant::from(&row.changes_client)),
    ("googleClient", |row| QVariant::from(&row.google_client)),
    ("files", |row| QVariant::from(&map(row.files_record()))),
    ("libraries", |row| {
        records(row.libraries.iter().map(Row::card_record).collect())
    }),
];

fn text(text: &str) -> QVariant {
    QVariant::from(&QString::from(text))
}

/// A record as a `QVariantMap`, which QML reads as an object.
pub(super) fn map(record: Record) -> Map {
    let mut map = Map::default();
    for (name, value) in record {
        let value = match value {
            Value::Text(value) => text(&value),
            Value::Flag(value) => QVariant::from(&value),
            Value::Number(value) => QVariant::from(&value),
            Value::Record(value) => QVariant::from(&self::map(value)),
            Value::List(value) => records(value),
        };
        map.insert(QString::from(name), value);
    }
    map
}

/// Records as a list, which QML reads as an array of objects.
fn records(records: Vec<Record>) -> QVariant {
    let mut list = QList::<QVariant>::default();
    for record in records {
        list.append(QVariant::from(&map(record)));
    }
    QVariant::from(&list)
}

/// The Rust side of `Accounts`: the view as QML has it.
pub struct AccountsRust {
    shown: View,
    screen: QString,
    sidebar: bool,
    current: i32,
    unavailable: Map,
    account: Map,
    storage: Map,
    sign_in: Map,
    dialog: Map,
    folder: Map,
    files: Map,
    transfers: Map,
    activity: Map,
    setup: Map,
    choose: Map,
    banners: Map,
    list: Map,
    stop: Map,
    services: Map,
    google: Map,
    switch_on: Map,
    libraries: Map,
    sites: Map,
    shared: Map,
    tab: i32,
    settings: Map,
    appearance: i32,
    toast: Map,
    service: QString,
    version: QString,
    installed: QString,
    stopped_note: QString,
    new_version: Map,
    source_address: QString,
    issues_address: QString,
    /// The texts of the report in the open dialog.
    report: Arc<Vec<DiagnosticsFile>>,
    link: Option<Link>,
}

impl Default for AccountsRust {
    fn default() -> Self {
        let shown = View::default();
        Self {
            screen: QString::from(shown.screen.name()),
            sidebar: shown.sidebar,
            current: number(shown.current),
            unavailable: map(shown.unavailable.record()),
            account: map(shown.account.record()),
            storage: map(shown.storage.record()),
            sign_in: map(shown.sign_in.record()),
            dialog: map(shown.dialog.record()),
            folder: map(shown.folder.record()),
            files: map(shown.files.record()),
            transfers: map(shown.transfers.record()),
            activity: map(shown.activity.record()),
            setup: map(shown.setup.record()),
            choose: map(shown.choose.record()),
            banners: map(shown.banners.record()),
            list: map(shown.list.record()),
            stop: map(shown.stop.record()),
            services: map(shown.services.record()),
            google: map(shown.google.record()),
            switch_on: map(shown.switch_on.record()),
            libraries: map(shown.libraries.record()),
            sites: map(shown.sites.record()),
            shared: map(shown.shared.record()),
            tab: 0,
            settings: map(shown.settings.record()),
            appearance: look(shown.appearance),
            toast: map(shown.toast.record()),
            service: QString::default(),
            version: QString::from(crate::VERSION),
            installed: QString::from(shown.installed),
            stopped_note: QString::from(shown.stopped_note),
            new_version: map(shown.new_version.record()),
            source_address: QString::from(ProjectPage::Source.address()),
            issues_address: QString::from(ProjectPage::Issues.address()),
            report: Arc::default(),
            shown,
            link: None,
        }
    }
}

impl Drop for AccountsRust {
    /// The window is gone from the screen: a name typed last still reaches the daemon.
    fn drop(&mut self) {
        if let Some(link) = &self.link {
            link.finish();
        }
    }
}

/// A row as QML counts them, -1 for none.
fn number(row: Option<usize>) -> i32 {
    row.and_then(|row| i32::try_from(row).ok()).unwrap_or(-1)
}

/// A choice as `Theme.choice` has it.
fn look(choice: Choice) -> i32 {
    i32::from(choice.number())
}

impl cxx_qt::Initialize for qobject::Accounts {
    fn initialize(mut self: Pin<&mut Self>) {
        // The window opens as it looked last time; the daemon has the last word.
        let remembered = window_state::remembered_appearance();
        {
            let mut rust = self.as_mut().rust_mut();
            rust.appearance = look(remembered);
            rust.shown.appearance = remembered;
        }
        // It shows no rows yet: a page must not begin with those of a window before this one.
        row_list::publish(Arc::default());
        self.start();
    }
}

impl qobject::Accounts {
    fn start(mut self: Pin<&mut Self>) {
        if self.link.is_some() {
            return;
        }
        let thread = self.qt_thread();
        // Without the runtime there is no connection either; its page says so and tries again,
        // and `Main.qml` comes back here once the daemon runs.
        let Ok(runtime) = crate::runtime::handle() else {
            return;
        };
        let link = Link::spawn(
            &runtime,
            crate::connection::window_sessions().subscribe(),
            Arc::new(desktop::SystemClock),
            Limits::default(),
            Remembered {
                account: window_state::remembered_account(),
                folded: window_state::folded_accounts(),
                look: window_state::remembered_appearance(),
            },
            move |report| {
                // Fails only when the QObject is gone, as the window closes.
                let _ = thread.queue(move |object| object.take(report));
            },
        );
        self.as_mut().rust_mut().link = Some(link);
    }

    fn send(&self, input: Input) {
        if let Some(link) = &self.link {
            link.send(input);
        }
    }

    fn act(&self, action: &QString) {
        let name = action.to_string();
        if let Some(action) = Action::from_name(&name) {
            self.send(Input::Act(action));
        } else {
            tracing::warn!(?name, "the view asked for an action there is not");
        }
    }

    fn show_account(&self, row: i32) {
        // The account the user saw in this row, whatever the list has become since.
        let row = usize::try_from(row)
            .ok()
            .and_then(|row| self.shown.rows.get(row));
        if let Some(row) = row {
            self.send(Input::Show(row.id.clone()));
        }
    }

    fn show_library(&self, library: &QString) {
        self.send(Input::Show(library.to_string()));
    }

    fn add_library(&self, account: &QString) {
        self.send(Input::AddLibrary(account.to_string()));
    }

    fn fold_libraries(&self, account: &QString, away: bool) {
        self.send(Input::FoldLibraries(account.to_string(), away));
    }

    fn type_site(&self, text: &QString, sure: bool) {
        self.send(Input::TypeSite(text.to_string(), sure));
    }

    #[allow(
        clippy::unused_self,
        reason = "an invokable is a method of the QObject; the rule is the same for every text"
    )]
    fn is_site_address(&self, text: &QString) -> bool {
        libraries::is_address(&text.to_string())
    }

    fn show_tab(&self, tab: i32) {
        if let Ok(tab) = usize::try_from(tab) {
            self.send(Input::Tab(tab));
        }
    }

    fn set_switch(&self, name: &QString, on: bool) {
        let name = name.to_string();
        if let Some(switch) = Switch::from_name(&name) {
            self.send(Input::Switch(switch, on));
        } else {
            tracing::warn!(?name, "the view turned a switch there is not");
        }
    }

    fn choose_appearance(&self, choice: i32) {
        let choice = Choice::ALL.into_iter().find(|known| look(*known) == choice);
        if let Some(choice) = choice {
            self.send(Input::ChooseAppearance(choice));
        }
    }

    fn set_focused(&self, focused: bool) {
        self.send(Input::Focused(focused));
    }

    fn toast_shown(&self, serial: i32) {
        if let Ok(serial) = u32::try_from(serial) {
            self.send(Input::ToastShown(serial));
        }
    }

    fn toast_held(&self, serial: i32, held: bool) {
        if let Ok(serial) = u32::try_from(serial) {
            self.send(Input::ToastHeld(serial, held));
        }
    }

    fn type_client_id(&self, text: &QString) {
        self.send(Input::TypeClientId(text.to_string()));
    }

    fn save_client_id(&self, text: &QString) {
        self.send(Input::SaveClientId(text.to_string()));
    }

    #[allow(
        clippy::unused_self,
        reason = "an invokable is a method of the QObject; the rule is the same for every account"
    )]
    fn client_id_problem(&self, text: &QString) -> QString {
        let text = text.to_string();
        if text.trim().is_empty() || words::client_id(&text).is_some() {
            QString::default()
        } else {
            QString::from(words::NOT_A_CLIENT_ID)
        }
    }

    fn choose_service(&self, provider: &QString) {
        self.send(Input::ChooseService(provider.to_string()));
    }

    fn type_client(&self, id: &QString, secret: &QString) -> QString {
        // Each text made here is overwritten when it goes.
        let id = Zeroizing::new(id.to_string());
        let secret = Zeroizing::new(secret.to_string());
        let file = [&id, &secret]
            .into_iter()
            .find(|text| google::is_a_file(text));
        let typed = google::TypedId::of(&id);
        let (sealed, wipe) = if let Some(file) = file {
            (Sealed::new(file.as_str().to_owned()), "file")
        } else {
            let wipe = if typed.is_out_of_place() { "id" } else { "" };
            (Sealed::new(secret.as_str().to_owned()), wipe)
        };
        self.send(match sealed {
            Ok(file) if wipe == "file" => Input::ClientFile(ClientFile::Given(file)),
            Ok(secret) => Input::TypeClient(typed, secret),
            Err(error) => Input::ClientFile(ClientFile::Unreadable(error.to_string())),
        });
        QString::from(wipe)
    }

    fn drop_client_file(&self, address: &QString) {
        self.send(Input::DropFile(address.to_string()));
    }

    fn use_client_of(&self, account: &QString) {
        self.send(Input::UseClientOf(account.to_string()));
    }

    fn google_says(&self, code: &QString) {
        self.send(Input::GoogleSays(code.to_string()));
    }

    fn client_help(&self, account: &QString) {
        self.send(Input::ClientHelp(account.to_string()));
    }

    fn include_names(&self, names: bool) {
        self.send(Input::IncludeNames(names));
    }

    fn diagnostics_lines(&self, row: i32) -> QStringList {
        let file = usize::try_from(row)
            .ok()
            .and_then(|row| self.report.get(row));
        let text = file.map_or("", |file| file.text.as_str());
        text.lines().map(QString::from).collect()
    }

    fn type_folder(&self, text: &QString) {
        self.send(Input::TypeFolder(text.to_string()));
    }

    fn show_file(&self, account: &QString, entry: &QString) {
        self.send(Input::ShowFile(account.to_string(), entry.to_string()));
    }

    fn seen(&self, first: i32, last: i32) {
        let key = |row: i32| {
            usize::try_from(row)
                .ok()
                .and_then(|row| self.shown.list_rows.get(row))
                .map(|row| row.key.clone())
        };
        if let (Some(first), Some(last)) = (key(first), key(last)) {
            self.send(Input::RowsSeen(first, last));
        }
    }

    fn open_row(&self, key: &QString) {
        self.send(Input::OpenRow(key.to_string()));
    }

    fn turn_row(&self, key: &QString) {
        self.send(Input::TurnRow(key.to_string()));
    }

    fn open_beside(&self, key: &QString) {
        self.send(Input::OpenBeside(key.to_string()));
    }

    fn press_row(&self, key: &QString) {
        self.send(Input::PressRow(key.to_string()));
    }

    fn act_on_row(&self, key: &QString, action: &QString) {
        if let Some(action) = Action::from_name(&action.to_string()) {
            self.send(Input::ActOnRow(key.to_string(), action));
        }
    }

    fn act_on_conflict(&self, key: &QString, stamp: &QString, action: &QString) {
        if let Some(action) = Action::from_name(&action.to_string()) {
            self.send(Input::ActOnConflict(
                key.to_string(),
                stamp.to_string(),
                action,
            ));
        }
    }

    fn show_row(&self, key: &QString) {
        self.send(Input::ShowRow(key.to_string()));
    }

    fn copy_row(&self, key: &QString) {
        self.send(Input::CopyRow(key.to_string()));
    }

    fn copy_row_details(&self, key: &QString) {
        self.send(Input::CopyRowDetails(key.to_string()));
    }

    fn answer_stop(&self, stop: &QString, choice: &QString) {
        self.send(Input::AnswerStop(stop.to_string(), choice.to_string()));
    }

    fn answer_folder(&self, question: i32) {
        if let Ok(question) = u32::try_from(question) {
            self.send(Input::AnswerFolder(question));
        }
    }

    fn open_folder(&self, account: &QString) {
        self.send(Input::OpenFolder(account.to_string()));
    }

    fn choose_folders(&self, account: &QString) {
        self.send(Input::ChooseFolders(account.to_string()));
    }

    fn act_on_account(&self, account: &QString, action: &QString) {
        if let Some(action) = Action::from_name(&action.to_string()) {
            self.send(Input::ActOnAccount(account.to_string(), action));
        }
    }

    fn stop_keeping(&self, key: &QString) {
        self.send(Input::StopKeeping(key.to_string()));
    }

    fn stop_fetch(&self, key: &QString) {
        self.send(Input::StopFetch(key.to_string()));
    }

    fn set_free_up(&self, on: bool) {
        self.send(Input::FreeUpNow(on));
    }

    fn card_shown(&self, account: &QString) {
        self.send(Input::CardShown(account.to_string()));
    }

    fn type_name(&self, account: &QString, name: &QString) {
        self.send(Input::TypeName(account.to_string(), name.to_string()));
    }

    fn closing(&self) {
        self.send(Input::Closing);
    }

    fn rename(&self, account: &QString, name: &QString) {
        self.send(Input::Rename(account.to_string(), name.to_string()));
    }

    fn check_account(&self, account: &QString) {
        self.send(Input::CheckAccount(account.to_string()));
    }

    fn change_client_id(&self, account: &QString) {
        self.send(Input::ChangeClientId(account.to_string()));
    }

    fn sign_out(&self, account: &QString) {
        self.send(Input::AskSignOut(account.to_string()));
    }

    fn data(&self, index: &QModelIndex, role: i32) -> QVariant {
        let row = usize::try_from(index.row())
            .ok()
            .and_then(|row| self.shown.rows.get(row));
        let role = role
            .checked_sub(FIRST_ROLE)
            .and_then(|role| usize::try_from(role).ok())
            .and_then(|role| ROLES.get(role));
        match (row, role) {
            (Some(row), Some((_, value))) => value(row),
            _ => QVariant::default(),
        }
    }

    fn row_count(&self, parent: &QModelIndex) -> i32 {
        // A list's rows have no rows of their own.
        if parent.is_valid() {
            return 0;
        }
        i32::try_from(self.shown.rows.len()).unwrap_or(i32::MAX)
    }

    #[allow(
        clippy::unused_self,
        reason = "Qt asks the model; the roles are the same for every one"
    )]
    fn role_names(&self) -> QHash<QHashPair_i32_QByteArray> {
        let mut names = QHash::<QHashPair_i32_QByteArray>::default();
        for (role, (name, _)) in (FIRST_ROLE..).zip(ROLES) {
            names.insert(role, QByteArray::from(name));
        }
        names
    }

    /// A report of the link, on the Qt thread.
    fn take(self: Pin<&mut Self>, report: Report) {
        match report {
            Report::View(view) => self.show(*view),
            Report::Copy(text) => desktop::copy(&text, false),
            Report::CopyAddress(address) => desktop::copy(address.as_str(), true),
            Report::Alert => super::window_system::alert(),
            Report::Remember(account) => window_state::show_account(account),
            Report::Fold(accounts) => window_state::fold_accounts(accounts),
            Report::Quit => self.quitting(),
        }
    }

    /// Shows `view`: the rows first, then the parts, the page last, so a page that appears
    /// reads its new texts; then the toast, and what happens once.
    pub(crate) fn show(mut self: Pin<&mut Self>, view: View) {
        self.as_mut().show_rows(&view.rows);
        // The parts that differ, each stored and announced.
        macro_rules! part {
            ($part:ident, $changed:ident, $value:expr) => {
                if self.shown.$part != view.$part {
                    self.as_mut().rust_mut().$part = $value;
                    self.as_mut().$changed();
                }
            };
        }
        part!(current, current_changed, number(view.current));
        part!(
            unavailable,
            unavailable_changed,
            map(view.unavailable.record())
        );
        part!(storage, storage_changed, map(view.storage.record()));
        part!(folder, folder_changed, map(view.folder.record()));
        part!(files, files_changed, map(view.files.record()));
        part!(transfers, transfers_changed, map(view.transfers.record()));
        part!(activity, activity_changed, map(view.activity.record()));
        part!(setup, setup_changed, map(view.setup.record()));
        part!(choose, choose_changed, map(view.choose.record()));
        part!(banners, banners_changed, map(view.banners.record()));
        part!(stop, stop_changed, map(view.stop.record()));
        if self.shown.list_rows != view.list_rows {
            // What the page says of a row by its number is meant of these from here on.
            let rows = Arc::clone(&view.list_rows);
            row_list::publish(Arc::clone(&rows));
            self.as_mut().rust_mut().shown.list_rows = rows;
            self.as_mut().rows_changed();
        }
        part!(list, list_changed, map(view.list.record()));
        part!(account, account_changed, map(view.account.record()));
        part!(sign_in, sign_in_changed, map(view.sign_in.record()));
        part!(services, services_changed, map(view.services.record()));
        part!(google, google_changed, map(view.google.record()));
        part!(switch_on, switch_on_changed, map(view.switch_on.record()));
        part!(libraries, libraries_changed, map(view.libraries.record()));
        part!(sites, sites_changed, map(view.sites.record()));
        part!(shared, shared_changed, map(view.shared.record()));
        part!(settings, settings_changed, map(view.settings.record()));
        if self.shown.appearance != view.appearance {
            window_state::show_appearance(view.appearance);
        }
        part!(appearance, appearance_changed, look(view.appearance));
        part!(tab, tab_changed, number(Some(view.tab)));
        part!(
            service,
            service_changed,
            QString::from(view.service.as_str())
        );
        part!(installed, installed_changed, QString::from(view.installed));
        part!(
            stopped_note,
            stopped_note_changed,
            QString::from(view.stopped_note)
        );
        part!(
            new_version,
            new_version_changed,
            map(view.new_version.record())
        );
        part!(sidebar, sidebar_changed, view.sidebar);
        part!(screen, screen_changed, QString::from(view.screen.name()));
        // Its texts are there before the dialog that asks for them.
        self.as_mut().rust_mut().report = Arc::clone(&view.dialog.diagnostics.files);
        part!(dialog, dialog_changed, map(view.dialog.record()));
        part!(toast, toast_changed, map(view.toast.record()));
        let card = (self.shown.focus_card.serial != view.focus_card.serial)
            .then(|| number(Some(view.focus_card.value)));
        let files = (self.shown.focus_files.serial != view.focus_files.serial)
            .then(|| number(Some(view.focus_files.value)));
        self.as_mut().rust_mut().shown = view;
        if let Some(row) = card {
            self.as_mut().card_focused(row);
        }
        if let Some(row) = files {
            self.card_files_focused(row);
        }
    }

    fn show_rows(mut self: Pin<&mut Self>, rows: &[Row]) {
        let parent = QModelIndex::default();
        for change in changes(&self.shown.rows, rows) {
            match change {
                RowChange::Remove(index) => {
                    let row = number(Some(index));
                    self.as_mut().begin_remove_rows(&parent, row, row);
                    self.as_mut().rust_mut().shown.rows.remove(index);
                    self.as_mut().end_remove_rows();
                }
                RowChange::Insert(index, value) => {
                    let row = number(Some(index));
                    self.as_mut().begin_insert_rows(&parent, row, row);
                    self.as_mut().rust_mut().shown.rows.insert(index, value);
                    self.as_mut().end_insert_rows();
                }
                RowChange::Change(index, value) => {
                    self.as_mut().rust_mut().shown.rows[index] = value;
                    let index = self.index(number(Some(index)), 0, &parent);
                    // No roles named: every one may differ.
                    self.as_mut()
                        .data_changed(&index, &index, &QList::<i32>::default());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::{
        accounts::view::{GoogleView, ListRow, Screen, ServiceRow, ServicesView, Toast},
        bridge::test_objects::{
            ffi::{new_accounts, new_row_list},
            on_qt_thread,
        },
    };

    fn row(id: &str, name: &str) -> Row {
        Row {
            id: id.to_owned(),
            name: name.to_owned(),
            ..Row::default()
        }
    }

    #[test]
    fn a_view_becomes_rows_properties_and_signals_once() {
        on_qt_thread(|| {
            crate::runtime::tests::UNAVAILABLE.set(true);
            let mut object = new_accounts();
            let mut object = object.pin_mut();
            assert_eq!(object.screen().to_string(), "loading");
            assert_eq!(object.row_count(&QModelIndex::default()), 0);
            assert_eq!(*object.current(), -1);

            let events = Arc::new(Mutex::new(Vec::new()));
            let seen = Arc::clone(&events);
            let _toasts = object.as_mut().on_toast_changed(move |object| {
                // The page is there before its toast.
                let text = object
                    .toast()
                    .get(&QString::from("text"))
                    .and_then(|text| text.value::<QString>())
                    .unwrap_or_default();
                seen.lock()
                    .unwrap()
                    .push(format!("{} {}", object.screen(), text));
            });
            let seen = Arc::clone(&events);
            let _accounts = object.as_mut().on_account_changed(move |_| {
                seen.lock().unwrap().push("account".to_owned());
            });

            let mut view = View {
                screen: Screen::Account,
                rows: vec![row("1", "Personal"), row("2", "Work")],
                current: Some(1),
                ..View::default()
            };
            view.toast = Toast {
                serial: 1,
                text: "Signed in".to_owned(),
                ..Toast::default()
            };
            view.account.title = "Up to date".to_owned();
            object.as_mut().show(view.clone());
            object.as_mut().show(view.clone());
            assert_eq!(*events.lock().unwrap(), ["account", "account Signed in"]);
            assert_eq!(*object.current(), 1);
            let title = object
                .account()
                .get(&QString::from("title"))
                .and_then(|title| title.value::<QString>());
            assert_eq!(title, Some(QString::from("Up to date")));

            let names = object.role_names();
            let name = (FIRST_ROLE..FIRST_ROLE + 17)
                .find(|role| names.get(role) == Some(QByteArray::from("name")))
                .unwrap();
            let read = |object: &qobject::Accounts, row| {
                let index = object.index(row, 0, &QModelIndex::default());
                object.data(&index, name).value::<QString>()
            };
            assert_eq!(read(&object, 1), Some(QString::from("Work")));
            view.rows = vec![row("2", "Office")];
            view.current = Some(0);
            object.as_mut().show(view);
            assert_eq!(object.row_count(&QModelIndex::default()), 1);
            assert_eq!(read(&object, 0), Some(QString::from("Office")));
            assert_eq!(read(&object, 1), None);
            crate::runtime::tests::UNAVAILABLE.set(false);
        });
    }

    #[test]
    fn the_settings_and_the_appearance_reach_the_window_and_so_does_quitting() {
        on_qt_thread(|| {
            crate::runtime::tests::UNAVAILABLE.set(true);
            let mut object = new_accounts();
            let mut object = object.pin_mut();
            let on = |object: &qobject::Accounts| {
                object
                    .settings()
                    .get(&QString::from("login"))
                    .and_then(|login| login.value::<Map>())
                    .and_then(|login| login.get(&QString::from("known")))
                    .and_then(|known| known.value::<bool>())
            };
            let mut view = View::default();
            view.settings.known = true;
            view.settings.login.on = Some(false);
            view.settings.appearance = Some(Choice::Light);
            view.appearance = Choice::Light;
            object.as_mut().show(view.clone());
            assert_eq!(on(&object), Some(true));
            assert_eq!(*object.appearance(), 1);
            view.settings.login.on = None;
            view.settings.appearance = None;
            object.as_mut().show(view);
            assert_eq!(on(&object), Some(false), "off and not known are two things");
            let chosen = object
                .settings()
                .get(&QString::from("appearance"))
                .and_then(|chosen| chosen.value::<f64>());
            assert_eq!(chosen, Some(-1.0));

            let quits = Arc::new(Mutex::new(0));
            let seen = Arc::clone(&quits);
            let _quits = object.as_mut().on_quitting(move |_| {
                *seen.lock().unwrap() += 1;
            });
            object.as_mut().take(Report::Quit);
            assert_eq!(*quits.lock().unwrap(), 1);
            crate::runtime::tests::UNAVAILABLE.set(false);
        });
    }

    #[test]
    fn the_rows_of_a_card_become_a_list_of_objects() {
        on_qt_thread(|| {
            let row = |name: &str| vec![("name", Value::from(name))];
            let record = vec![("rows", Value::from(vec![row("a.pdf"), row("b.pdf")]))];
            let rows = map(record)
                .get(&QString::from("rows"))
                .and_then(|rows| rows.value::<QList<QVariant>>())
                .unwrap_or_default();
            let names: Vec<String> = rows
                .iter()
                .filter_map(|row| row.value::<Map>()?.get(&QString::from("name")))
                .filter_map(|name| name.value::<QString>())
                .map(|name| name.to_string())
                .collect();
            assert_eq!(names, ["a.pdf", "b.pdf"]);
        });
    }

    #[test]
    fn the_rows_of_the_long_list_are_published_before_the_page_hears_of_them() {
        on_qt_thread(|| {
            crate::runtime::tests::UNAVAILABLE.set(true);
            let mut object = new_accounts();
            let mut object = object.pin_mut();
            let counts = Arc::new(Mutex::new(Vec::new()));
            let seen = Arc::clone(&counts);
            let _rows = object.as_mut().on_rows_changed(move |_| {
                let list = new_row_list();
                seen.lock()
                    .unwrap()
                    .push(list.row_count(&QModelIndex::default()));
            });
            let mut view = View {
                screen: Screen::Files,
                list_rows: Arc::new(vec![ListRow {
                    key: "file 1".to_owned(),
                    ..ListRow::default()
                }]),
                ..View::default()
            };
            object.as_mut().show(view.clone());
            object.as_mut().show(view.clone());
            view.list_rows = Arc::default();
            object.as_mut().show(view);
            assert_eq!(*counts.lock().unwrap(), [1, 0]);
            crate::runtime::tests::UNAVAILABLE.set(false);
        });
    }

    #[test]
    fn a_client_id_is_judged_while_it_is_typed() {
        on_qt_thread(|| {
            crate::runtime::tests::UNAVAILABLE.set(true);
            let object = new_accounts();
            let problem = |text: &str| object.client_id_problem(&QString::from(text)).to_string();
            assert_eq!(problem(""), "");
            assert_eq!(problem(" 1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e6f "), "");
            assert_eq!(problem("1a2b"), words::NOT_A_CLIENT_ID);
            crate::runtime::tests::UNAVAILABLE.set(false);
        });
    }

    #[test]
    fn what_was_pasted_into_a_google_field_says_which_is_emptied() {
        on_qt_thread(|| {
            crate::runtime::tests::UNAVAILABLE.set(true);
            let object = new_accounts();
            let typed = |id: &str, secret: &str| {
                object
                    .type_client(&QString::from(id), &QString::from(secret))
                    .to_string()
            };
            let id = "1-a.apps.googleusercontent.com";
            assert_eq!(typed("", ""), "");
            assert_eq!(typed(id, "GOCSPX-madeup"), "");
            assert_eq!(typed("GOCSPX-madeup", ""), "id");
            assert_eq!(typed("oldsecretwithoutitsprefix", ""), "id");
            assert_eq!(typed(&format!("{id} oldsecret"), ""), "id");
            // A file cut short.
            assert_eq!(typed(&format!("{{\"client_id\": \"{id}\""), ""), "id");
            assert_eq!(typed(&format!("\"{id}\""), ""), "");
            // Somebody is still typing.
            assert_eq!(typed("1-a.apps.goo", ""), "");
            assert_eq!(typed("{\"installed\": {}}", ""), "file");
            assert_eq!(typed(id, "{\"installed\": {}}"), "file");
            crate::runtime::tests::UNAVAILABLE.set(false);
        });
    }

    #[test]
    fn the_services_and_the_client_reach_the_window() {
        on_qt_thread(|| {
            crate::runtime::tests::UNAVAILABLE.set(true);
            let mut object = new_accounts();
            let mut object = object.pin_mut();
            object.as_mut().show(View {
                services: ServicesView {
                    rows: vec![ServiceRow {
                        key: "google".to_owned(),
                        ..ServiceRow::default()
                    }],
                    several: true,
                    names: "OneDrive or Google Drive".to_owned(),
                },
                google: GoogleView {
                    ready: true,
                    ..GoogleView::default()
                },
                ..View::default()
            });
            let text = |map: &Map, name: &str| {
                map.get(&QString::from(name))
                    .and_then(|text| text.value::<QString>())
                    .map(|text| text.to_string())
            };
            let services = object.services();
            assert_eq!(
                text(services, "names").as_deref(),
                Some("OneDrive or Google Drive")
            );
            let rows = services
                .get(&QString::from("rows"))
                .and_then(|rows| rows.value::<QList<QVariant>>())
                .unwrap_or_default();
            let first = rows
                .iter()
                .next()
                .and_then(cxx_qt_lib::QVariant::value::<Map>);
            assert_eq!(
                first.and_then(|row| text(&row, "key")).as_deref(),
                Some("google")
            );
            let ready = object
                .google()
                .get(&QString::from("ready"))
                .and_then(|ready| ready.value::<bool>());
            assert_eq!(ready, Some(true));
            crate::runtime::tests::UNAVAILABLE.set(false);
        });
    }

    #[test]
    fn the_lines_of_a_report_are_there_when_the_dialog_hears_of_it() {
        on_qt_thread(|| {
            crate::runtime::tests::UNAVAILABLE.set(true);
            let mut object = new_accounts();
            let mut object = object.pin_mut();
            let read = Arc::new(Mutex::new(Vec::new()));
            let seen = Arc::clone(&read);
            let _dialogs = object.as_mut().on_dialog_changed(move |object| {
                let lines = QList::<QString>::from(&object.diagnostics_lines(1));
                let lines: Vec<String> = lines.iter().map(ToString::to_string).collect();
                seen.lock().unwrap().push(lines);
            });
            let file = |name: &str, text: &str| DiagnosticsFile {
                name: name.to_owned(),
                size: text.len() as u64,
                text: text.to_owned(),
            };
            let mut view = View::default();
            view.dialog.diagnostics.serial = 1;
            view.dialog.diagnostics.files = Arc::new(vec![
                file("version.txt", "1.0\n"),
                file("log.txt", "first\n\nthird <b>\n"),
            ]);
            object.as_mut().show(view);
            assert_eq!(*read.lock().unwrap(), [["first", "", "third <b>"]]);
            let none = |row| QList::<QString>::from(&object.diagnostics_lines(row)).is_empty();
            assert!(none(2) && none(-1));
            object.as_mut().show(View::default());
            assert!(QList::<QString>::from(&object.diagnostics_lines(0)).is_empty());
            crate::runtime::tests::UNAVAILABLE.set(false);
        });
    }
}
