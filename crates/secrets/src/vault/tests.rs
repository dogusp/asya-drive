//! [`SecretStore`](super::store::SecretStore) over a store in memory that locks, asks and hangs as a system's can.

use std::{
    future::{pending, ready},
    sync::{Arc, Mutex},
    time::Duration,
};

use secrecy::{ExposeSecret as _, SecretString};

use super::{Vault, memory::Memory, store::SecretStore};
use crate::{
    AccountKey, Availability, Error, ItemLabel, OwnClient, SignInSecrets, UnknownItem, Unlocked,
};

fn store() -> (Arc<Memory>, SecretStore) {
    let memory = Arc::new(Memory::default());
    let store = SecretStore::over(Arc::clone(&memory) as Arc<dyn Vault>)
        .with_recheck_interval(Duration::from_millis(5));
    (memory, store)
}

fn key() -> AccountKey {
    AccountKey::new("a").unwrap()
}

fn label() -> ItemLabel {
    ItemLabel::sign_in("OneDrive", "ada@example.com")
}

fn token(text: &str) -> SignInSecrets {
    SignInSecrets::token_alone(SecretString::from(text)).unwrap()
}

fn with_client() -> SignInSecrets {
    let client = OwnClient {
        provider: "google",
        id: "1",
    };
    SignInSecrets::with_client(client, "secret".into(), "token".into()).unwrap()
}

async fn eventually(what: impl Fn() -> bool) {
    let looked = async {
        while !what() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), looked)
        .await
        .expect("in time");
}

#[tokio::test]
async fn a_sign_in_is_stored_read_and_deleted() {
    let (_, store) = store();
    assert_eq!(store.availability().await.unwrap(), Availability::Unlocked);
    assert!(store.read(&key()).await.unwrap().is_none());
    store
        .store(&key(), &label(), &token("t1"), pending())
        .await
        .unwrap();
    let there = store.read(&key()).await.unwrap().unwrap();
    assert_eq!(there.refresh_token_alone().unwrap().expose_secret(), "t1");
    assert_eq!(store.delete(&key(), pending()).await.unwrap(), 1);
    assert_eq!(store.delete(&key(), pending()).await.unwrap(), 0);
}

#[tokio::test]
async fn a_token_alone_never_replaces_a_client_secret() {
    let (memory, store) = store();
    let put = async |secrets: &SignInSecrets, unknown| {
        let secrets = (secrets, unknown);
        store
            .store_telling(&key(), &label(), secrets, |_| ready(()), pending())
            .await
    };
    put(&with_client(), UnknownItem::Keep).await.unwrap();
    for unknown in [UnknownItem::Keep, UnknownItem::Replace] {
        let refused = put(&token("t"), unknown).await;
        assert!(matches!(refused, Err(Error::OtherClient)), "{refused:?}");
    }
    memory.set(|state| {
        let later = "asya-drive sign-in 9: something".to_owned();
        state.items.insert("a".to_owned(), later);
    });
    let refused = put(&token("t"), UnknownItem::Keep).await;
    assert!(matches!(refused, Err(Error::UnknownForm)), "{refused:?}");
    put(&token("t"), UnknownItem::Replace).await.unwrap();
    assert_eq!(memory.get(|state| state.items["a"].clone()), "t");
}

#[tokio::test]
async fn what_was_not_kept_is_not_called_stored() {
    let (memory, store) = store();
    memory.set(|state| state.forgets = true);
    let failed = store.store(&key(), &label(), &token("t"), pending()).await;
    assert!(matches!(failed, Err(Error::Protocol(_))), "{failed:?}");
}

#[tokio::test]
async fn a_locked_store_is_opened_only_when_that_is_asked_for() {
    let (memory, store) = store();
    memory.set(|state| state.locked = true);
    assert_eq!(store.availability().await.unwrap(), Availability::Locked);
    assert!(matches!(store.read(&key()).await, Err(Error::Locked)));
    let refused = store.store(&key(), &label(), &token("t"), pending()).await;
    assert!(matches!(refused, Err(Error::Locked)), "{refused:?}");
    assert!(matches!(
        store.delete(&key(), pending()).await,
        Err(Error::Locked)
    ));
    assert_eq!(memory.get(|state| state.asked), 0);

    memory.set(|state| state.refuses = true);
    assert!(matches!(
        store.unlock(pending()).await,
        Err(Error::Dismissed)
    ));
    memory.set(|state| state.refuses = false);
    assert_eq!(store.unlock(pending()).await.unwrap(), Unlocked::Unlocked);
    let again = store.unlock(pending()).await.unwrap();
    assert_eq!(again, Unlocked::AlreadyUnlocked);
    memory.set(|state| state.missing = true);
    assert!(matches!(
        store.unlock(pending()).await,
        Err(Error::NoKeyring)
    ));
}

/// A question that nobody waits for any more is still open: the store says so, others are told that it is locked, and
/// what is answered still counts.
#[tokio::test]
async fn a_question_outlives_the_call_that_asked() {
    let (memory, store) = store();
    memory.set(|state| (state.asks, state.thinks) = (true, true));
    let refused = store
        .store_without_prompt(&key(), &label(), &token("t"), pending())
        .await;
    assert!(matches!(refused, Err(Error::PromptNeeded)), "{refused:?}");
    assert_eq!(memory.get(|state| state.asked), 0);

    let owner = Mutex::new(None);
    let secrets = (&token("t"), UnknownItem::Keep);
    let given_up = store
        .store_telling(
            &key(),
            &label(),
            secrets,
            |asks| {
                *owner.lock().unwrap() = Some(asks);
                ready(())
            },
            eventually(|| memory.get(|state| state.asked) == 1),
        )
        .await;
    assert!(matches!(given_up, Err(Error::Cancelled)), "{given_up:?}");
    let owner = owner.lock().unwrap().take().unwrap();
    assert!(store.may_still_ask(&owner).await.unwrap());
    assert!(matches!(store.read(&key()).await, Err(Error::Locked)));

    memory.set(|state| state.thinks = false);
    eventually(|| memory.get(|state| state.items.contains_key("a"))).await;
    while store.may_still_ask(&owner).await.unwrap() {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(store.read(&key()).await.unwrap().is_some());
    let other = crate::PromptOwner::new(&"0".repeat(32), ":1.0").unwrap();
    assert!(!store.may_still_ask(&other).await.unwrap());
}

#[tokio::test]
async fn a_deletion_asks_only_when_it_may() {
    let (memory, store) = store();
    memory.set(|state| {
        state.items.insert("a".to_owned(), "t".to_owned());
        state.asks = true;
    });
    let refused = store.delete_without_prompt(&key(), pending()).await;
    assert!(matches!(refused, Err(Error::PromptNeeded)), "{refused:?}");
    assert_eq!(store.delete(&key(), pending()).await.unwrap(), 1);
    assert_eq!(memory.get(|state| state.asked), 1);
}

#[tokio::test]
async fn a_store_that_does_not_answer_is_not_waited_for() {
    let (memory, store) = store();
    let store = store.with_call_timeout(Duration::from_millis(50));
    memory.set(|state| state.hangs = true);
    assert!(matches!(store.read(&key()).await, Err(Error::TimedOut)));
    // The next one waits for its turn, and no longer either.
    assert!(matches!(store.read(&key()).await, Err(Error::TimedOut)));
    memory.set(|state| state.hangs = false);
    let answered = async { while store.read(&key()).await.is_err() {} };
    tokio::time::timeout(Duration::from_secs(10), answered)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_change_is_noticed_by_those_who_wait() {
    let (memory, store) = store();
    memory.set(|state| state.locked = true);
    let watch = store.watch().await.unwrap();
    let mut changes = watch.changes();
    // How it was before is not known.
    changes.next().await.unwrap();
    let still = tokio::time::timeout(Duration::from_millis(60), changes.next()).await;
    assert!(still.is_err());
    memory.set(|state| state.locked = false);
    tokio::time::timeout(Duration::from_secs(10), changes.next())
        .await
        .unwrap()
        .unwrap();
}
