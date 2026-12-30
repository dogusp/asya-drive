//! A store in memory that locks, asks and hangs as a system's can: for the tests of this crate, and as it is at
//! first, open and asking nothing, for those of others.

use std::{
    collections::HashMap,
    sync::{Condvar, Mutex, PoisonError},
};

use secrecy::{ExposeSecret as _, SecretString};

use super::{Ask, Vault};
use crate::{AccountKey, Availability, Error, ItemLabel};

/// A password store in memory, open and asking nothing: for the tests of other crates, on the systems whose own
/// store is the user's.
#[cfg(all(feature = "testing", not(target_os = "linux")))]
#[derive(Debug, Clone, Default)]
pub struct InMemory(std::sync::Arc<Memory>);

#[cfg(all(feature = "testing", not(target_os = "linux")))]
impl InMemory {
    /// What reads and writes it.
    #[must_use]
    pub fn store(&self) -> super::store::SecretStore {
        super::store::SecretStore::over(std::sync::Arc::clone(&self.0) as std::sync::Arc<dyn Vault>)
    }

    /// The label and the text of what is stored, by account.
    #[must_use]
    pub fn sign_ins(&self) -> HashMap<String, (String, String)> {
        let state = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        let items = state.items.iter();
        items
            .map(|(account, text)| {
                let label = state.labels.get(account).cloned().unwrap_or_default();
                (account.clone(), (label, text.clone()))
            })
            .collect()
    }
}

#[derive(Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is one thing a system can do"
)]
pub(super) struct State {
    pub(super) items: HashMap<String, String>,
    pub(super) labels: HashMap<String, String>,
    pub(super) locked: bool,
    pub(super) missing: bool,
    /// A change needs the user's permission.
    pub(super) asks: bool,
    /// The user refuses.
    pub(super) refuses: bool,
    /// The user does not answer.
    pub(super) thinks: bool,
    /// The system does not.
    pub(super) hangs: bool,
    /// What is written is not kept.
    pub(super) forgets: bool,
    pub(super) asked: usize,
}

#[derive(Debug, Default)]
pub(super) struct Memory {
    state: Mutex<State>,
    changed: Condvar,
}

impl Memory {
    #[cfg(test)]
    pub(super) fn set(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner));
        self.changed.notify_all();
    }

    #[cfg(test)]
    pub(super) fn get<T>(&self, look: impl FnOnce(&State) -> T) -> T {
        look(&self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// One call: waits while it hangs, and asks when it has to.
    fn call<T>(
        &self,
        change: Option<Ask>,
        done: impl FnOnce(&mut State) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.missing {
            return Err(Error::NoKeyring);
        }
        if state.locked {
            return Err(Error::Locked);
        }
        if change.is_some() && state.asks {
            if change == Some(Ask::Never) {
                return Err(Error::PromptNeeded);
            }
            state.asked += 1;
            state = self
                .changed
                .wait_while(state, |state| state.thinks)
                .unwrap_or_else(PoisonError::into_inner);
            if state.refuses {
                return Err(Error::Dismissed);
            }
        } else {
            state = self
                .changed
                .wait_while(state, |state| state.hangs)
                .unwrap_or_else(PoisonError::into_inner);
        }
        done(&mut state)
    }
}

impl Vault for Memory {
    fn availability(&self) -> Result<Availability, Error> {
        match self.call(None, |_| Ok(())) {
            Ok(()) => Ok(Availability::Unlocked),
            Err(Error::Locked) => Ok(Availability::Locked),
            Err(_) => Ok(Availability::NoDefaultKeyring),
        }
    }

    fn unlock(&self) -> Result<(), Error> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.asked += 1;
        state = self
            .changed
            .wait_while(state, |state| state.thinks)
            .unwrap_or_else(PoisonError::into_inner);
        if state.refuses {
            return Err(Error::Dismissed);
        }
        state.locked = false;
        Ok(())
    }

    fn read(&self, account: &AccountKey) -> Result<Option<SecretString>, Error> {
        self.call(None, |state| {
            let text = state.items.get(account.as_str());
            Ok(text.map(|text| SecretString::from(text.as_str())))
        })
    }

    fn write(
        &self,
        account: &AccountKey,
        label: &ItemLabel,
        text: &SecretString,
        ask: Ask,
    ) -> Result<(), Error> {
        self.call(Some(ask), |state| {
            if !state.forgets {
                let text = text.expose_secret().to_owned();
                let account = account.as_str().to_owned();
                state
                    .labels
                    .insert(account.clone(), label.as_str().to_owned());
                state.items.insert(account, text);
            }
            Ok(())
        })
    }

    fn delete(&self, account: &AccountKey, ask: Ask) -> Result<usize, Error> {
        self.call(Some(ask), |state| {
            Ok(usize::from(state.items.remove(account.as_str()).is_some()))
        })
    }
}
