//! What the integration tests share: made-up tokens and recorded answers.

#![allow(
    dead_code,
    unreachable_pub,
    clippy::unwrap_used,
    reason = "each test program uses a part of it; a panic is how a test fails"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use asya_drive_gdrive::{
    AccessToken, AccessTokens, Error, GoogleDrive, IssuedToken, ItemId, MyDrive, TokenFuture,
};

/// The root folder of every fake drive.
pub const ROOT: &str = "ROOTFOLDERID";

/// Tokens `SECRETTOKEN1`, `SECRETTOKEN2`, …: a new one for every renewal.
#[derive(Debug)]
pub struct Tokens {
    issue: AtomicU64,
    pub renewals: AtomicU64,
}

impl Tokens {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            issue: AtomicU64::new(1),
            renewals: AtomicU64::new(0),
        })
    }
}

impl AccessTokens for Tokens {
    fn current(&self) -> TokenFuture<'_, IssuedToken> {
        let issue = self.issue.load(Ordering::SeqCst);
        Box::pin(std::future::ready(Ok(IssuedToken {
            token: AccessToken::new(format!("SECRETTOKEN{issue}")),
            issue,
        })))
    }

    fn renew(&self, refused: u64) -> TokenFuture<'_, ()> {
        if self.issue.load(Ordering::SeqCst) == refused {
            self.issue.fetch_add(1, Ordering::SeqCst);
            self.renewals.fetch_add(1, Ordering::SeqCst);
        }
        Box::pin(std::future::ready(Ok(())))
    }
}

/// An account whose sign-in no longer works.
#[derive(Debug)]
pub struct SignedOut;

impl AccessTokens for SignedOut {
    fn current(&self) -> TokenFuture<'_, IssuedToken> {
        Box::pin(std::future::ready(Err(Error::SignInAgain {
            details: None,
        })))
    }

    fn renew(&self, _refused: u64) -> TokenFuture<'_, ()> {
        Box::pin(std::future::ready(Ok(())))
    }
}

pub fn id(text: &str) -> ItemId {
    ItemId::new(text).unwrap()
}

/// The account at the fake server `uri`.
pub fn account(uri: &str) -> GoogleDrive {
    GoogleDrive::for_tests(&format!("{uri}/"), Tokens::new()).unwrap()
}

pub fn my_drive(uri: &str) -> MyDrive {
    account(uri).my_drive(id(ROOT))
}

/// A recorded answer.
pub fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).unwrap()
}
