//! Opening pages and folders on a Linux desktop.

use std::{collections::HashMap, path::Path, process::Stdio, time::Duration};

use asya_drive_desktop::{Browser, FileManager, Surroundings};
use futures_util::StreamExt as _;
use tracing::{info, warn};
use zbus::{
    Connection, MatchRule, Message, MessageStream, OwnedObjectPath, OwnedVariant, Variant,
    message::Type, names::BusName,
};

use asya_drive_log::chain;

/// The desktop's portals.
pub(in super::super) const PORTAL: &str = "org.freedesktop.portal.Desktop";
/// Their object.
pub(in super::super) const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";

/// How long the portal may take to take the request.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the user may take in the portal's chooser.
const CHOOSER_TIMEOUT: Duration = Duration::from_secs(120);
/// How long `xdg-open` is watched: one that fails does so at once.
const LAUNCH_GRACE: Duration = Duration::from_secs(5);

/// The user's browser.
pub(super) fn browser(connection: Connection) -> Browser {
    Browser::new(connection)
}

/// The user's file manager.
pub(super) fn file_manager(connection: Connection) -> FileManager {
    FileManager::new(connection, Surroundings::detect())
}

/// Opens a page at an address that was checked; false when no browser could be opened.
pub(super) async fn page(connection: &Connection, address: &str) -> bool {
    match portal(connection, address).await {
        Ok(opened) => opened || fallback(address).await,
        Err(error) => {
            info!(reason = %chain(&error), "the OpenURI portal did not open a page");
            fallback(address).await
        }
    }
}

/// Asks the portal. True when it opened the address or the user closed its chooser (or left it
/// open), false when it could not.
async fn portal(connection: &Connection, address: &str) -> zbus::Result<bool> {
    let options: HashMap<&str, Variant<'_>> = HashMap::new();
    let arguments = ("", address, options);
    let call = connection.call_method(
        Some(PORTAL),
        PORTAL_PATH,
        Some("org.freedesktop.portal.OpenURI"),
        "OpenURI",
        &arguments,
    );
    let end = async {
        tokio::time::sleep(CHOOSER_TIMEOUT).await;
        Left::Open
    };
    // 0: opened; 1: the user closed the chooser.
    Ok(response(connection, call, end)
        .await?
        .is_none_or(|(code, _)| code <= 1))
}

/// What becomes of a portal's window that nobody waits for any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Left {
    /// The user may still use it.
    Open,
    /// It goes.
    Closed,
}

/// Makes `call`, a method of the desktop's portal that answers with a request, and waits for the
/// response of that request: its code and results, or `None` when none came before `end`, which says
/// what becomes of the request.
pub(in super::super) async fn response(
    connection: &Connection,
    call: impl Future<Output = zbus::Result<Message>>,
    end: impl Future<Output = Left>,
) -> zbus::Result<Option<(u32, HashMap<String, OwnedVariant>)>> {
    let late = || zbus::Error::Failure("the portal did not answer in time".to_owned());
    // Listened to before asking, so the response cannot come first.
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface("org.freedesktop.portal.Request")
        .member("Response")
        .build()?;
    let mut responses = MessageStream::for_match_rule(rule, connection, None).await?;
    let reply = tokio::time::timeout(CALL_TIMEOUT, call)
        .await
        .map_err(|_| late())??;
    let portal = reply.header().sender().cloned().map(|name| name.to_owned());
    let request: OwnedObjectPath = reply.body().deserialize()?;
    let response = async {
        while let Some(message) = responses.next().await {
            let message = message?;
            let header = message.header();
            if header
                .path()
                .is_some_and(|path| path.as_str() == request.as_str())
                && header.sender().map(|name| BusName::from(name.clone()))
                    == portal.clone().map(BusName::from)
            {
                return message.body().deserialize();
            }
        }
        Err(zbus::Error::Failure("the bus closed".to_owned()))
    };
    let left = tokio::select! {
        biased;
        answered = response => return answered.map(Some),
        left = end => left,
    };
    if left == Left::Closed {
        let closed = connection.call_method(
            Some(PORTAL),
            request.as_str(),
            Some("org.freedesktop.portal.Request"),
            "Close",
            &(),
        );
        // Answered in this moment, it is gone already.
        match tokio::time::timeout(CALL_TIMEOUT, closed).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => info!(reason = %chain(&error), "a portal's request was not closed"),
            Err(_) => info!("a portal's request was not closed in time"),
        }
    }
    Ok(None)
}

/// Hands the address to `xdg-open`; not in the Flatpak, where only the portal can open it.
async fn fallback(address: &str) -> bool {
    if Path::new("/.flatpak-info").exists() {
        return false;
    }
    let child = tokio::process::Command::new("xdg-open")
        .arg(address)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Its own process group: Ctrl+C in the window's terminal is not for the browser.
        .process_group(0)
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            warn!(%error, "xdg-open could not be started");
            return false;
        }
    };
    match tokio::time::timeout(LAUNCH_GRACE, child.wait()).await {
        Ok(Ok(status)) => status.success(),
        Ok(Err(_)) => false,
        // It runs the browser itself: opened, and the browser outlives this window.
        Err(_) => true,
    }
}
