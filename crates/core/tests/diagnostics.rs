//! "Save diagnostics" (DESIGN §9.5) of a real core with a real folder: an account full of names nobody
//! else has and secrets in every place text comes from, none of which is in the report; and the saving.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

mod common;

use std::{
    collections::HashMap,
    fs,
    io::Write as _,
    path::Path,
    process::{Command, Stdio},
    sync::Once,
    time::Duration,
};

use asya_drive_ipc::{
    Backend as _, DaemonError, OwnedFile,
    types::{AccountState, DiagnosticsPreview, SetupResult},
};
use asya_drive_log::Options;
use common::{Account, Daemon, DeltaReply, KeyringState, World, caller, root};
use serde_json::{Value, json};

/// Names of the user's, each of them found nowhere else.
const NAMES: [&str; 5] = [
    "Zanzibar",
    "Quokka",
    "Marzipan",
    "person@example.com",
    "Pumpernickel",
];
const DEVICE: &str = "wombat-laptop";
/// The whole name of the computer, with its organisation's.
const HOST: &str = "wombat-laptop.zebrafish.example";
const JWT: &str = "eyJhbGciOiJub25l.eyJzdWIiOiJwbGFudGVk.c2lnbmF0dXJl";
const REFRESH: &str = "M.C5xx_BAY.0.U.-Cq0pLaNtEd*tOkEn$$";
const SHAREPOINT: &str = "https://contoso-my.sharepoint.com/personal/x?tempauth=v1.pLaNtEd";
const SECRETS: [&str; 6] = [JWT, REFRESH, SHAREPOINT, "tempauth", "contoso", "pLaNtEd"];

/// Keeps the log as the daemon does, and shows none of it.
fn keep_the_log() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let options = Options {
            directives: Some("off".to_owned()),
            keep: true,
            ..Options::default()
        };
        asya_drive_log::init(options).unwrap();
    });
}

/// A text of a provider's or the system's that says everything it should not.
fn planted(home: &Path) -> String {
    format!(
        "cannot read {}/Quokka/Zanzibar.xlsx on {HOST}: {SHAREPOINT} said {JWT} and {REFRESH} to \
         10.20.30.40:443",
        home.display()
    )
}

async fn core(world: &World) -> Daemon {
    let mut env = world.env().await;
    DEVICE.clone_into(&mut env.machine.device);
    HOST.clone_into(&mut env.machine.host);
    common::core_in(env).await
}

/// An account that syncs a folder, with names everywhere, and a second one that was signed out with a
/// message of Microsoft's.
async fn world_full_of_names() -> (World, Daemon, String) {
    keep_the_log();
    let mut world = World::new(Some(KeyringState::Unlocked)).await;
    world.timing.check_now_gap = Duration::ZERO;
    world.microsoft.script(|script| {
        script.sign_in_as = Account::Personal;
        let folder = common::folder("D1", "ROOT", "Quokka");
        let files = vec![
            root(),
            folder,
            script.put("F1", "D1", "Zanzibar.xlsx", "alpha"),
        ];
        script.delta.insert("", DeltaReply::Last(files, "first"));
    });
    let mut daemon = core(&world).await;
    let id = {
        let core = &daemon.core;
        let sign_in = core.begin_sign_in(caller(1), "onedrive".to_owned(), None);
        let sign_in = sign_in.await.unwrap();
        daemon.events.sign_in(&sign_in).await.1.unwrap()
    };
    let folder = world.home().join("Marzipan");
    let path = folder.to_str().unwrap().to_owned();
    let check = daemon.core.check_sync_root(caller(1), id.clone(), path);
    let token = check.await.unwrap().check_token.unwrap();
    let setup = daemon
        .core
        .finish_setup(caller(1), id.clone(), token, Vec::new());
    assert_eq!(setup.await.unwrap().result, SetupResult::Ok);
    let name = "Pumpernickel".to_owned();
    daemon.core.rename_account(id.clone(), name).await.unwrap();
    common::eventually(|| async {
        let status = daemon.core.account_status(id.clone()).await.unwrap();
        status.state == AccountState::UpToDate && folder.join("Quokka/Zanzibar.xlsx").exists()
    })
    .await;
    daemon.stop().await;

    let mut file = world.account_file_json();
    let mut other = file["accounts"][0].clone();
    other["id"] = json!("fedcba9876543210fedcba9876543210");
    other["identity"]["user_id"] = json!("fedcba9876543210");
    other["identity"]["drive_id"] = json!("fedcba9876543210");
    other["name"] = json!("Zanzibar");
    other["signed_out"] = json!({
        "reason": "ended",
        "details": format!("Asya Drive error: sign_in_again\nMessage: {}", planted(&world.home())),
    });
    let other_fields = other.as_object_mut().unwrap();
    other_fields.remove("folder");
    other_fields.remove("database_id");
    file["accounts"].as_array_mut().unwrap().push(other);
    fs::write(world.account_file(), file.to_string()).unwrap();
    let daemon = core(&world).await;
    let accounts = daemon.core.list_accounts().await.unwrap();
    assert_eq!(accounts.len(), 2, "{accounts:?}");
    common::eventually(|| async {
        let status = daemon.core.account_status(id.clone()).await.unwrap();
        let progress = daemon.core.sync_progress(id.clone()).await.unwrap();
        status.state == AccountState::UpToDate && progress.total_files == Some(1)
    })
    .await;

    let said = planted(&world.home());
    tracing::warn!(
        target: "asya_drive_core::test",
        account = %id,
        attempt = 3_u64,
        error = %said,
        path = %world.home().join("Marzipan").display(),
        item = "F1!Zanzibar",
        reason = "Zanzibar.xlsx",
        "a made-up line"
    );
    tracing::warn!(target: "a_library", "{said}");
    (world, daemon, id)
}

/// Every id in the account file: what is under a key that names an id, a marker or a disk.
fn ids(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (name, value) in fields {
                let is_id = name.ends_with("id") || matches!(name.as_str(), "marker" | "disk");
                match value {
                    Value::String(id) if is_id && id.len() > 8 => found.push(id.clone()),
                    _ => ids(value, found),
                }
            }
        }
        Value::Array(values) => values.iter().for_each(|value| ids(value, found)),
        _ => {}
    }
}

/// The files of a report by their names; checked against what the preview says of them.
fn texts(preview: &DiagnosticsPreview) -> HashMap<&str, &str> {
    let files = preview.files.iter();
    let texts: HashMap<&str, &str> = files
        .map(|file| {
            assert_eq!(file.size, file.text.len() as u64);
            (file.name.as_str(), file.text.as_str())
        })
        .collect();
    assert_eq!(texts.len(), 5);
    texts
}

/// Fails when `text` holds one of `never`, in upper or lower case.
fn assert_without(text: &str, never: &[String]) {
    let lower = text.to_lowercase();
    for name in never {
        assert!(!lower.contains(&name.to_lowercase()), "{name:?} in {text}");
    }
}

/// What no report holds, with the names or without.
fn always_private(world: &World) -> Vec<String> {
    let mut never = Vec::new();
    ids(&world.account_file_json(), &mut never);
    assert!(never.len() >= 6, "{never:?}");
    // The client ID is Asya Drive's own, the same for everybody, and is not shown either.
    never.push(world.home().to_str().unwrap().to_owned());
    never.push(DEVICE.to_owned());
    never.push("zebrafish".to_owned());
    never.push("10.20.30.40".to_owned());
    never.extend(SECRETS.map(str::to_owned));
    never
}

#[tokio::test(flavor = "multi_thread")]
async fn a_report_names_nobody() {
    let (world, daemon, id) = world_full_of_names().await;
    let preview = daemon.core.prepare_diagnostics(caller(1), false);
    let preview = preview.await.unwrap();
    let texts = texts(&preview);
    let mut never = always_private(&world);
    never.extend(NAMES.map(str::to_owned));
    never.push(id);
    for text in texts.values() {
        assert_without(text, &never);
    }

    // It is still of use.
    let version = texts["version.txt"];
    assert!(version.contains(env!("CARGO_PKG_VERSION")), "{version}");
    assert!(texts["settings.txt"].contains("Show the tray icon: yes\n"));
    let accounts = texts["accounts.txt"];
    for fact in [
        "Accounts: 2\n",
        "Account 1\n  Provider: onedrive\n",
        "  State: up_to_date\n",
        "  Files: 1\n",
        "  State: signed_out\n",
        "  Error: sign_in_again\n",
    ] {
        assert!(accounts.contains(fact), "{fact:?} is not in {accounts}");
    }
    let log = texts["log.txt"];
    // How long before the newest line, and no date.
    assert!(log.starts_with("Times are "), "{log}");
    assert!(
        log.lines().skip(1).all(|line| line.starts_with(['-', '+'])),
        "{log}"
    );
    assert!(
        log.contains(
            " WARN asya_drive_core::test: a made-up line account=\"1\" attempt=\"3\" \
             [left out: error, path, item, reason]\n"
        ),
        "{log}"
    );
    assert!(log.contains(" WARN a_library: [left out: message]\n"));
    daemon.stop().await;
}

/// The text with every path written as on Linux.
fn alike(text: &str) -> String {
    if cfg!(windows) {
        text.replace(r"\\", "/").replace('\\', "/")
    } else {
        text.to_owned()
    }
}

/// With the names, names are there, and still nothing else of the user's.
#[tokio::test(flavor = "multi_thread")]
async fn a_report_with_names_holds_no_ids_and_no_secrets() {
    let (world, daemon, id) = world_full_of_names().await;
    let preview = daemon.core.prepare_diagnostics(caller(1), true);
    let preview = preview.await.unwrap();
    let texts = texts(&preview);
    let mut never = always_private(&world);
    never.push(id);
    for text in texts.values() {
        assert_without(text, &never);
    }
    let accounts = &alike(texts["accounts.txt"]);
    for fact in [
        "  Name: Pumpernickel\n",
        "  E-mail address: person@example.com\n",
        "  Folder: ~/Marzipan\n",
        " on [computer]: [removed] said [removed] and [removed] to [address]",
    ] {
        assert!(accounts.contains(fact), "{fact:?} is not in {accounts}");
    }
    let log = &alike(texts["log.txt"]);
    let error = " error=\"cannot read ~/Quokka/Zanzibar.xlsx on [computer]: [removed] said";
    assert!(log.contains(error), "{log}");
    assert!(log.contains(" path=\"~/Marzipan\""), "{log}");
    assert!(log.contains(" reason=\"Zanzibar.xlsx\""), "{log}");
    daemon.stop().await;
}

fn fd(file: &fs::File) -> OwnedFile {
    file.try_clone().unwrap().into()
}

/// What was shown is what is saved, only for the connection it was shown to, and only as a file.
#[tokio::test]
async fn a_report_is_saved_as_it_was_shown() {
    keep_the_log();
    let world = World::new(None).await;
    let daemon = core(&world).await;
    let core = &daemon.core;
    let preview = core.prepare_diagnostics(caller(1), false).await.unwrap();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("report.tar.gz");
    // Longer than the archive: nothing of it may stay behind.
    fs::write(&path, vec![b'x'; 2 * 1024 * 1024]).unwrap();
    let file = fs::File::options().write(true).open(&path).unwrap();

    let save = |who: u32, id: &str, file: OwnedFile| {
        core.save_diagnostics(caller(who), id.to_owned(), file)
    };
    let unknown = save(2, &preview.id, fd(&file)).await;
    assert!(matches!(unknown, Err(DaemonError::UnknownCheck(_))));
    let unknown = save(1, &"0".repeat(32), fd(&file)).await;
    assert!(matches!(unknown, Err(DaemonError::UnknownCheck(_))));
    let (_reader, pipe) = std::io::pipe().unwrap();
    let refused = save(1, &preview.id, pipe.into()).await;
    assert!(matches!(refused, Err(DaemonError::Failed(_))));
    let only_read = fs::File::open(&path).unwrap();
    let refused = save(1, &preview.id, fd(&only_read)).await;
    assert!(matches!(refused, Err(DaemonError::Failed(_))));
    assert_eq!(fs::metadata(&path).unwrap().len(), 2 * 1024 * 1024);

    save(1, &preview.id, fd(&file)).await.unwrap();
    let mut tar = Command::new("tar")
        .args(["--extract", "--gzip", "--file=-", "--directory"])
        .arg(folder.path())
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let archive = fs::read(&path).unwrap();
    tar.stdin.take().unwrap().write_all(&archive).unwrap();
    assert!(tar.wait().unwrap().success());
    for file in &preview.files {
        let saved = folder
            .path()
            .join("asya-drive-diagnostics")
            .join(&file.name);
        assert_eq!(fs::read_to_string(saved).unwrap(), file.text);
    }

    // Only the last two of a connection are kept, and none once it is gone.
    let second = core.prepare_diagnostics(caller(1), true).await.unwrap();
    let third = core.prepare_diagnostics(caller(1), false).await.unwrap();
    let unknown = save(1, &preview.id, fd(&file)).await;
    assert!(matches!(unknown, Err(DaemonError::UnknownCheck(_))));
    save(1, &second.id, fd(&file)).await.unwrap();
    core.connection_closed(&caller(1));
    let unknown = save(1, &third.id, fd(&file)).await;
    assert!(matches!(unknown, Err(DaemonError::UnknownCheck(_))));
    daemon.stop().await;
}
