//! Whether a library asks for something with every file: its required columns (ARCHITECTURE §5,
//! "SharePoint libraries").

use serde::Deserialize;

use crate::endpoints::Endpoints;
use crate::error::Error;
use crate::graph::{Answer, Graph};
use crate::items::{DriveId, Lenient};
use crate::listing::{GraphLink, checked_link, drive_address, link_url, provider};
use crate::sites::{ANSWER_CAP, SitesProblem, ends, shown};

const FIELDS: &str = "$select=id,name,displayName,required,readOnly";

/// The most pages of one library's columns read. Graph gives all of them in one; `SharePoint` allows a
/// list a few hundred.
const MAX_PAGES: usize = 20;

/// The column of a file's own name. `SharePoint` marks it as required in every library, and no file is
/// without one.
const FILE_NAME: &str = "FileLeafRef";

/// What a library asks to be filled in for every file ([`Graph::required_columns`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequiredColumns {
    /// No column of the library has to be filled in.
    NoneRequired,
    /// These have to be, by the names people see. A column without a name is not among them, so
    /// the list may be empty.
    Required(Vec<String>),
    /// Asya Drive may not ask: the permission to look for sites is missing, for this reason. It says
    /// nothing about the library.
    NotKnown(SitesProblem),
}

#[derive(Deserialize)]
struct RawColumns {
    value: Vec<RawColumn>,
    #[serde(default, rename = "@odata.nextLink")]
    next_link: Option<String>,
}

/// `required` and `readOnly` strictly: a column that was not understood must not read as "nothing is
/// required".
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawColumn {
    #[serde(default)]
    name: Lenient<String>,
    #[serde(default)]
    display_name: Lenient<String>,
    #[serde(default)]
    required: Option<bool>,
    #[serde(default)]
    read_only: Option<bool>,
}

/// One page of a library's columns.
pub(crate) struct ColumnsPage {
    /// The names of the required ones.
    required: Vec<Option<String>>,
    next: Option<GraphLink>,
}

pub(crate) fn parse_columns(body: &[u8], endpoints: &Endpoints) -> Result<ColumnsPage, Error> {
    let raw: RawColumns = serde_json::from_slice(body).map_err(|_| Error::InvalidResponse {
        reason: "a page of a library's columns is not valid",
    })?;
    if !raw.value.is_empty() && raw.value.iter().all(|column| column.required.is_none()) {
        return Err(Error::InvalidResponse {
            reason: "Graph does not say which columns are required",
        });
    }
    let next = raw
        .next_link
        .map(|next| checked_link(&next, endpoints))
        .transpose()?;
    let required = raw
        .value
        .into_iter()
        // What nobody can fill in is not asked of anybody.
        .filter(|column| column.required == Some(true) && column.read_only != Some(true))
        .filter(|column| column.name.0.as_deref() != Some(FILE_NAME))
        .map(|column| shown(column.display_name.0).or_else(|| shown(column.name.0)))
        .collect();
    Ok(ColumnsPage { required, next })
}

impl Graph {
    /// Whether the library `drive` has columns that must be filled in
    /// (`GET /drives/{drive-id}/list/columns`), with the permission to look for sites, as an account has
    /// no other one for it. In such a library a new file stays checked out to who uploaded it until
    /// somebody fills them in.
    ///
    /// Two things are not seen: a column that is required only by a content type of the library, and
    /// that a required one has a default value, with which nothing is missing. What happened to a file is
    /// told by [`publication`](Self::publication).
    ///
    /// # Errors
    ///
    /// [`Error::Provider`] with `403` or `404` for a library the user cannot open;
    /// [`Error::InvalidResponse`] when the answer does not say it; and the errors of every Graph
    /// call. A missing permission is no error but [`RequiredColumns::NotKnown`].
    pub async fn required_columns(&self, drive: &DriveId) -> Result<RequiredColumns, Error> {
        let endpoints = self.endpoints();
        let mut required = Vec::new();
        let mut link: Option<GraphLink> = None;
        for _ in 0..MAX_PAGES {
            let url = match &link {
                Some(link) => link_url(link, endpoints)?,
                None => drive_address(endpoints, drive, &["list", "columns"], Some(FIELDS))?,
            };
            let page = match self.get_url_for_sites(url, ANSWER_CAP).await {
                Ok(Answer::Ok(body)) => parse_columns(&body, endpoints)?,
                Ok(Answer::Failed { details, .. }) => return Err(provider(details)),
                Err(Error::SitesPermission { problem, .. }) => {
                    return Ok(RequiredColumns::NotKnown(problem));
                }
                Err(error) => return Err(error),
            };
            ends(link.as_ref(), page.next.as_ref())?;
            required.extend(page.required);
            link = page.next;
            if link.is_none() {
                tracing::debug!(required = required.len(), "read a library's columns");
                return Ok(if required.is_empty() {
                    RequiredColumns::NoneRequired
                } else {
                    RequiredColumns::Required(required.into_iter().flatten().collect())
                });
            }
        }
        Err(Error::InvalidResponse {
            reason: "a library's columns never end",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn required(columns: &str) -> Result<Vec<Option<String>>, Error> {
        let endpoints = Endpoints::microsoft().unwrap();
        let body = format!(r#"{{"value":[{columns}]}}"#);
        parse_columns(body.as_bytes(), &endpoints).map(|page| page.required)
    }

    #[test]
    fn only_what_somebody_has_to_fill_in_is_required() {
        let name = |text: &str| Some(text.to_owned());
        for (columns, expected) in [
            ("", vec![]),
            (r#"{"name":"A","required":false}"#, vec![]),
            (
                r#"{"name":"A","displayName":"Project\u0007 no.","required":true}"#,
                vec![name("Project no.")],
            ),
            (r#"{"name":"A","required":true}"#, vec![name("A")]),
            (r#"{"displayName":7,"required":true}"#, vec![None]),
            (r#"{"name":"A","required":true,"readOnly":true}"#, vec![]),
            (
                r#"{"name":"FileLeafRef","displayName":"Name","required":true,"readOnly":false}"#,
                vec![],
            ),
            // One that says nothing among others that do.
            (r#"{"name":"A"},{"name":"B","required":false}"#, vec![]),
        ] {
            assert_eq!(required(columns).unwrap(), expected, "{columns}");
        }
    }

    #[test]
    fn what_is_not_understood_is_never_nothing_required() {
        for columns in [
            r#"{"name":"A"}"#,
            r#"{"name":"A","required":"true"}"#,
            r#"{"name":"A","required":false},{"name":"B","required":1}"#,
            r#"{"name":"A","required":false},7"#,
            r#"{"name":"A","required":true,"readOnly":"no"}"#,
        ] {
            assert!(
                matches!(required(columns), Err(Error::InvalidResponse { .. })),
                "{columns}"
            );
        }
        let endpoints = Endpoints::microsoft().unwrap();
        for body in [
            "",
            "{}",
            r#"{"value":null}"#,
            r#"{"value":[],"@odata.nextLink":"https://evil.example/v1.0/x"}"#,
        ] {
            assert!(
                parse_columns(body.as_bytes(), &endpoints).is_err(),
                "{body}"
            );
        }
    }
}
