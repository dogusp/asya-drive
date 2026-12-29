//! Reading the claims of an ID token.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::de::DeserializeOwned;
use zeroize::Zeroizing;

use crate::error::Error;

/// The longest ID token read.
const ID_TOKEN_CAP: usize = 16 * 1024;

/// Reads the claims `C` from the ID token of a token endpoint answer.
///
/// The signature is not checked: the token came straight from the provider's token endpoint over
/// TLS in answer to this client's own request, which OpenID Connect Core §3.1.3.7 accepts in
/// place of the signature for the code flow. **What the claims say is the provider crate's to
/// check:** the audience is this client id, the issuer is the provider, and the user is the
/// expected one. The `nonce` is only to be read ([`IdClaims`](crate::IdClaims)): a sign-in whose ID
/// token is missing or has another one is refused by this crate. At a refresh the ID token may be
/// missing, and [`Provider::is_this_account`](crate::Provider::is_this_account) decides.
///
/// # Errors
///
/// [`Error::InvalidResponse`] when the token is not a JWT or its claims are not `C`.
pub fn id_token_claims<C: DeserializeOwned>(token: &str) -> Result<C, Error> {
    let invalid = |reason| Error::InvalidResponse { reason };
    if token.len() > ID_TOKEN_CAP {
        return Err(invalid("the ID token is too large"));
    }
    let mut parts = token.split('.');
    let (Some(_header), Some(payload), Some(_signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid("the ID token is not a JWT"));
    };
    let payload = Zeroizing::new(
        URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_| invalid("the ID token is not a JWT"))?,
    );
    serde_json::from_slice(&payload).map_err(|_| invalid("the ID token's claims are not valid"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize)]
    struct Claims {
        aud: String,
    }

    fn reason(token: &str) -> &'static str {
        match id_token_claims::<Claims>(token) {
            Err(Error::InvalidResponse { reason }) => reason,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn claims_are_read_from_the_middle_part() {
        let payload = URL_SAFE_NO_PAD.encode(br#"{"aud":"app","more":1}"#);
        let claims: Claims = id_token_claims(&format!("e30.{payload}.c2ln")).unwrap();
        assert_eq!(claims.aud, "app");
    }

    #[test]
    fn what_is_no_token_says_why() {
        assert_eq!(
            reason(&"a".repeat(ID_TOKEN_CAP + 1)),
            "the ID token is too large"
        );
        for token in ["", "onlyone", "a.b", "not.a.jwt.at-all", "a.!!!.c"] {
            assert_eq!(reason(token), "the ID token is not a JWT", "{token}");
        }
        for payload in ["{}", "[]", r#"{"aud":1}"#, "no json"] {
            let token = format!("e30.{}.c2ln", URL_SAFE_NO_PAD.encode(payload));
            assert_eq!(reason(&token), "the ID token's claims are not valid");
        }
    }

    proptest! {
        #[test]
        fn reading_never_panics(token in "[A-Za-z0-9_.-]{0,300}") {
            let _ = id_token_claims::<Claims>(&token);
        }
    }
}
