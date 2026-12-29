//! What one item holds: a sign-in's refresh token, and with it the client of the user's own that it
//! was given to, where the provider wants a client secret (Google).
//!
//! Token, client secret and client id are useless without each other, so they are **one item**, never
//! more. The Secret Service has no way to change two items at once: with two, a crash in between
//! would leave a new token with an old secret, or a secret whose account is gone. The client id is no
//! secret and is in the account file as well, which is written at another moment: the one in the
//! item says what the secrets beside it belong to. As one they are stored, replaced and deleted
//! together by [`SecretStore`](crate::SecretStore), and older copies that a crash leaves behind are
//! each whole.
//!
//! The item's secrets come out only for the account they are asked for
//! ([`refresh_token_alone`](SignInSecrets::refresh_token_alone),
//! [`of_client`](SignInSecrets::of_client)), so they are never sent with another client's id or to
//! another provider.

use secrecy::{ExposeSecret, SecretString};
use zeroize::Zeroizing;

use crate::Error;

/// The first line of an item with a client; the four are the lines after it. The providers' tokens
/// have no spaces, so none looks like this.
const WITH_CLIENT: &str = "asya-drive sign-in 1: provider, client ID, client secret, refresh token";

/// How the first line of every such item begins, also of one that a later version makes.
const MARK: &str = "asya-drive sign-in ";

/// A client of the user's own at a provider: what a refresh token was given to. Neither is secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnClient<'a> {
    /// The provider, by the fixed word the daemon knows it by ("google"). Not a name to be shown.
    pub provider: &'a str,
    /// The client's id at that provider.
    pub id: &'a str,
}

/// The secrets of a sign-in with a client of the user's own ([`SignInSecrets::of_client`]).
#[derive(Clone, Copy, Debug)]
pub struct ClientSecrets<'a> {
    /// The client's secret.
    pub client_secret: &'a SecretString,
    /// The refresh token that was given to this client.
    pub refresh_token: &'a SecretString,
}

/// The secrets of one account's sign-in, as its item in the Secret Service holds them: what
/// [`SecretStore`](crate::SecretStore) stores and reads. A refresh token by itself is not taken there,
/// so that one that was rotated cannot take the place of an item with a client secret by mistake.
#[derive(Debug)]
pub struct SignInSecrets {
    refresh_token: SecretString,
    client: Option<Client>,
    /// The text of the item.
    item: SecretString,
}

#[derive(Debug)]
struct Client {
    provider: String,
    id: String,
    secret: SecretString,
}

impl SignInSecrets {
    /// A sign-in without a client secret (OneDrive): the item is the refresh token alone, as it always
    /// was.
    ///
    /// Not for an account whose item holds a client secret: the store refuses to put this in its
    /// place ([`Error::OtherClient`]).
    ///
    /// # Errors
    ///
    /// [`Error::Unstorable`] for a token that would read as another form of item.
    pub fn token_alone(refresh_token: SecretString) -> Result<Self, Error> {
        if refresh_token.expose_secret().starts_with(MARK) {
            return Err(Error::Unstorable);
        }
        Ok(Self {
            item: refresh_token.clone(),
            refresh_token,
            client: None,
        })
    }

    /// A sign-in that just finished with a client of the user's own.
    ///
    /// # Errors
    ///
    /// [`Error::Unstorable`] when one of the four is empty or has a line break.
    pub fn with_client(
        client: OwnClient<'_>,
        client_secret: SecretString,
        refresh_token: SecretString,
    ) -> Result<Self, Error> {
        let parts = [
            WITH_CLIENT,
            client.provider,
            client.id,
            client_secret.expose_secret(),
            refresh_token.expose_secret(),
        ];
        if !parts.iter().all(|part| is_line(part)) {
            return Err(Error::Unstorable);
        }
        // As long as it gets, so that no copy is left behind by growing.
        let length: usize = parts.iter().map(|part| part.len() + 1).sum();
        let mut text = Zeroizing::new(String::with_capacity(length));
        for (at, part) in parts.into_iter().enumerate() {
            if at > 0 {
                text.push('\n');
            }
            text.push_str(part);
        }
        Ok(Self {
            item: SecretString::from(text.as_str()),
            client: Some(Client {
                provider: client.provider.to_owned(),
                id: client.id.to_owned(),
                secret: client_secret,
            }),
            refresh_token,
        })
    }

    /// Reads the text of an item. One that is marked as ours and is not whole, or that a later version
    /// of Asya Drive made, is [`Error::UnknownForm`] and never taken for a refresh token.
    pub(crate) fn parse(item: SecretString) -> Result<Self, Error> {
        let text = item.expose_secret();
        if !text.starts_with(MARK) {
            return Ok(Self {
                refresh_token: item.clone(),
                client: None,
                item,
            });
        }
        let lines: Vec<&str> = text.split('\n').collect();
        let [WITH_CLIENT, provider, id, secret, token] = lines[..] else {
            return Err(Error::UnknownForm);
        };
        if ![provider, id, secret, token].into_iter().all(is_line) {
            return Err(Error::UnknownForm);
        }
        Ok(Self {
            refresh_token: SecretString::from(token),
            client: Some(Client {
                provider: provider.to_owned(),
                id: id.to_owned(),
                secret: SecretString::from(secret),
            }),
            item,
        })
    }

    /// The text of the item.
    pub(crate) fn item(&self) -> &SecretString {
        &self.item
    }

    /// Whether the item holds a client secret.
    pub(crate) fn has_client(&self) -> bool {
        self.client.is_some()
    }

    /// The refresh token of an account without a client secret (OneDrive).
    ///
    /// # Errors
    ///
    /// [`Error::OtherClient`] when the item belongs to a client of the user's own: nothing of it may be
    /// sent for this account.
    pub fn refresh_token_alone(&self) -> Result<&SecretString, Error> {
        match self.client {
            None => Ok(&self.refresh_token),
            Some(_) => Err(Error::OtherClient),
        }
    }

    /// The secrets of an account that signed in with `client`, as the account file names it.
    ///
    /// # Errors
    ///
    /// [`Error::OtherClient`] when the item names another client or provider, or none: a crash between
    /// storing a new sign-in and writing the account file. Nothing of it may be sent then; the user
    /// signs in again.
    pub fn of_client(&self, client: OwnClient<'_>) -> Result<ClientSecrets<'_>, Error> {
        match &self.client {
            Some(own) if own.provider == client.provider && own.id == client.id => {
                Ok(ClientSecrets {
                    client_secret: &own.secret,
                    refresh_token: &self.refresh_token,
                })
            }
            _ => Err(Error::OtherClient),
        }
    }

    /// This sign-in after the provider gave `client` a new refresh token: the client and its secret
    /// stay. **Read the item again first**, and store the result, both while nothing else can change
    /// it: the user may have put in a new client secret since the session was made.
    ///
    /// # Errors
    ///
    /// [`Error::OtherClient`] when the item is no longer this client's: the token belongs to an
    /// earlier sign-in and is dropped. [`Error::Unstorable`].
    pub fn with_refresh_token(
        &self,
        client: OwnClient<'_>,
        refresh_token: SecretString,
    ) -> Result<Self, Error> {
        let secret = self.of_client(client)?.client_secret.clone();
        Self::with_client(client, secret, refresh_token)
    }

    /// This sign-in after the user made a new secret for the same `client`: the refresh token stays.
    /// Read, change and store as for [`with_refresh_token`](Self::with_refresh_token).
    ///
    /// # Errors
    ///
    /// [`Error::OtherClient`] when the item is not this client's: a new client needs a new sign-in.
    /// [`Error::Unstorable`].
    pub fn with_client_secret(
        &self,
        client: OwnClient<'_>,
        client_secret: SecretString,
    ) -> Result<Self, Error> {
        let token = self.of_client(client)?.refresh_token.clone();
        Self::with_client(client, client_secret, token)
    }
}

fn is_line(text: &str) -> bool {
    !text.is_empty() && !text.contains(['\n', '\r'])
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const CLIENT: OwnClient<'static> = OwnClient {
        provider: "google",
        id: "1-a.example",
    };

    fn secret(text: &str) -> SecretString {
        SecretString::from(text)
    }

    fn google(client_secret: &str, token: &str) -> SignInSecrets {
        SignInSecrets::with_client(CLIENT, secret(client_secret), secret(token)).unwrap()
    }

    /// The client secret and the token of `CLIENT` as they come back out of the stored text.
    fn read(secrets: &SignInSecrets) -> (String, String) {
        let read = SignInSecrets::parse(secrets.item().clone()).unwrap();
        let own = read.of_client(CLIENT).unwrap();
        (
            own.client_secret.expose_secret().to_owned(),
            own.refresh_token.expose_secret().to_owned(),
        )
    }

    fn pair(client_secret: &str, token: &str) -> (String, String) {
        (client_secret.to_owned(), token.to_owned())
    }

    #[test]
    fn a_token_alone_is_the_item_itself() {
        // Whatever OneDrive's items held before there was another form.
        for text in ["fake-token", "", "line\nbreak"] {
            let secrets = SignInSecrets::token_alone(secret(text)).unwrap();
            assert_eq!(secrets.item().expose_secret(), text);
            let read = SignInSecrets::parse(secrets.item().clone()).unwrap();
            assert_eq!(read.refresh_token_alone().unwrap().expose_secret(), text);
        }
    }

    #[test]
    fn a_new_token_keeps_the_client_secret_and_the_other_way_round() {
        let first = google("secret-1", "token-1");
        assert_eq!(read(&first), pair("secret-1", "token-1"));
        let rotated = first.with_refresh_token(CLIENT, secret("token-2")).unwrap();
        assert_eq!(read(&rotated), pair("secret-1", "token-2"));
        let renewed = rotated
            .with_client_secret(CLIENT, secret("secret-2"))
            .unwrap();
        assert_eq!(read(&renewed), pair("secret-2", "token-2"));
    }

    #[test]
    fn nothing_comes_out_for_another_client_or_provider() {
        let google = google("secret", "token");
        let other = |result: Result<(), Error>| matches!(result, Err(Error::OtherClient));
        assert!(other(google.refresh_token_alone().map(|_| ())));
        for client in [
            OwnClient {
                id: "1-b.example",
                ..CLIENT
            },
            OwnClient {
                provider: "elsewhere",
                ..CLIENT
            },
        ] {
            assert!(other(google.of_client(client).map(|_| ())), "{client:?}");
            let rotated = google.with_refresh_token(client, secret("t"));
            assert!(other(rotated.map(|_| ())), "{client:?}");
            let renewed = google.with_client_secret(client, secret("s"));
            assert!(other(renewed.map(|_| ())), "{client:?}");
        }
        let alone = SignInSecrets::token_alone(secret("token")).unwrap();
        assert!(other(alone.of_client(CLIENT).map(|_| ())));
        assert!(other(
            alone.with_refresh_token(CLIENT, secret("t")).map(|_| ())
        ));
    }

    #[test]
    fn what_cannot_come_back_is_not_stored() {
        for text in [WITH_CLIENT, "asya-drive sign-in 9"] {
            assert!(matches!(
                SignInSecrets::token_alone(secret(text)),
                Err(Error::Unstorable)
            ));
        }
        for bad in ["", "a\nb", "a\r"] {
            let with = |provider, id, client_secret, token| {
                let client = OwnClient { provider, id };
                SignInSecrets::with_client(client, secret(client_secret), secret(token))
            };
            for made in [
                with(bad, "i", "s", "t"),
                with("p", bad, "s", "t"),
                with("p", "i", bad, "t"),
                with("p", "i", "s", bad),
            ] {
                assert!(matches!(made, Err(Error::Unstorable)), "{bad:?}");
            }
        }
    }

    #[test]
    fn an_item_that_is_not_whole_is_never_a_token() {
        for text in [
            MARK.to_owned(),
            WITH_CLIENT.to_owned(),
            format!("{WITH_CLIENT}\np\ni\ns"),
            format!("{WITH_CLIENT}\np\ni\ns\n"),
            format!("{WITH_CLIENT}\np\n\ns\nt"),
            format!("{WITH_CLIENT}\np\ni\ns\nt\nmore"),
            "asya-drive sign-in 2: something\np\ni\ns\nt".to_owned(),
        ] {
            assert!(
                matches!(SignInSecrets::parse(secret(&text)), Err(Error::UnknownForm)),
                "{text}"
            );
        }
    }

    #[test]
    fn nothing_secret_is_printed() {
        let google = google("fake-secret", "fake-token");
        let shown = format!("{google:?} {:?}", google.of_client(CLIENT).unwrap());
        assert!(!shown.contains("fake"), "{shown}");
    }

    proptest! {
        #[test]
        fn every_sign_in_comes_back_as_it_was(
            token in "[!-~]{1,600}",
            client_secret in "[!-~]{1,80}",
        ) {
            prop_assert_eq!(read(&google(&client_secret, &token)), (client_secret, token));
        }

        #[test]
        fn any_item_is_read_or_refused(
            text in "(asya-drive sign-in 1: provider, client ID, client secret, refresh token)?(\n|.){0,40}",
        ) {
            let _ = SignInSecrets::parse(secret(&text));
        }
    }
}
