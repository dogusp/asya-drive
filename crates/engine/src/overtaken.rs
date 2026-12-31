//! Whether a new version from here overtook one that somebody saved on the drive in the same moment.
//!
//! Some drives have no request that says "only if nobody changed it" ([`Drive::can_overtake`]). There
//! the file is looked at directly before the upload ends, and whoever saves it between that look and
//! the end is overtaken: their version is in the file's history alone. So after each new version the
//! drive's history is asked, and the user is told. What has to be asked is written down before the base
//! learns of the upload, among the records of uploads, and stays until there is an answer.

use std::{path::PathBuf, sync::Arc};

use asya_drive_local::SyncRoot;
use asya_drive_state::ItemId;
use serde::{Deserialize, Serialize};

use crate::{
    drive::{Drive, Overtaken},
    issues::Group,
    under_way::short,
    worker::{Halt, Worker},
};

/// What the name of such a record begins with.
pub(crate) const RECORD: char = 'o';
/// The most versions of one file that are asked about: far more than there are without an answer. Of the
/// others the user is told that nobody knows.
const MOST: usize = 30;
/// How long the history may lack a version before it counts as not saying, in seconds.
const LISTED_WITHIN: i64 = 5 * 60;
/// How long the question may fail before the user is told that nobody knows, in seconds.
const ANSWERED_WITHIN: i64 = 24 * 60 * 60;

/// One new version from here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Doubt {
    id: String,
    /// The version it was made from.
    known: String,
    ours: String,
    /// When it was sent, seconds since 1970.
    at: i64,
    /// There were too many: nobody asks about it any more, and the user is to be told that.
    #[serde(default)]
    is_lost: bool,
}

/// Adds `new` to the `doubts` of a file. When there are too many, the oldest is lost; one that is lost
/// says for all of the same file that nobody knows.
fn add(doubts: &mut Vec<Doubt>, new: Doubt) {
    let asked = doubts.iter().filter(|doubt| !doubt.is_lost).count();
    if asked >= MOST
        && let Some(oldest) = doubts.iter().position(|doubt| !doubt.is_lost)
    {
        let id = doubts[oldest].id.clone();
        tracing::warn!(id, "too many versions wait to be asked about");
        if doubts.iter().any(|doubt| doubt.is_lost && doubt.id == id) {
            doubts.remove(oldest);
        } else {
            doubts[oldest].is_lost = true;
        }
    }
    doubts.push(new);
}

fn record_name(id: &str) -> String {
    format!("{RECORD}{}", short(id))
}

impl<D: Drive> Worker<D> {
    fn doubts(&self, name: &str) -> Result<Vec<Doubt>, Halt> {
        let text = self.database.store().upload(self.root, name)?;
        Ok(text
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default())
    }

    fn keep_doubts(&self, name: &str, doubts: &[Doubt]) -> Result<(), Halt> {
        let mut store = self.database.store();
        if doubts.is_empty() {
            store.forget_upload(self.root, name)?;
            return Ok(());
        }
        let text =
            serde_json::to_string(doubts).map_err(|error| Halt::Database(error.to_string()))?;
        store.keep_upload(self.root, name, &text)?;
        Ok(())
    }

    /// Writes down that `ours` of the file `id` was made from `known`, and may have overtaken another.
    /// Both are the tags of the content.
    pub(crate) fn may_have_overtaken(
        &self,
        id: &ItemId,
        known: Option<&String>,
        ours: Option<&String>,
    ) -> Result<(), Halt> {
        let (Some(known), Some(ours)) = (known, ours) else {
            return Ok(());
        };
        if !self.drive.can_overtake() || known == ours {
            return Ok(());
        }
        let name = record_name(id.as_str());
        let mut doubts = self.doubts(&name)?;
        let is_new = !doubts.iter().any(|doubt| {
            (doubt.id.as_str(), &doubt.known, &doubt.ours) == (id.as_str(), known, ours)
        });
        if !is_new {
            return Ok(());
        }
        let new = Doubt {
            id: id.as_str().to_owned(),
            known: known.clone(),
            ours: ours.clone(),
            at: self.now(),
            is_lost: false,
        };
        add(&mut doubts, new);
        crate::step("write down what may be overtaken").map_err(Halt::Database)?;
        self.keep_doubts(&name, &doubts)
    }

    /// Asks the drive about each new version from here whether it overtook another.
    pub(crate) fn ask_who_was_overtaken(&mut self, root: &SyncRoot) -> Result<(), Halt> {
        if !self.drive.can_overtake() {
            return Ok(());
        }
        let names = self.database.store().uploads(self.root)?;
        for name in names.iter().filter(|name| name.starts_with(RECORD)) {
            let mut left = Vec::new();
            for doubt in self.doubts(name)? {
                // Also when the clock was put back.
                let age = self.now().abs_diff(doubt.at);
                let Ok(id) = ItemId::new(&doubt.id) else {
                    continue;
                };
                let drive = Arc::clone(&self.drive);
                let said = if doubt.is_lost {
                    Some(Overtaken::NotKnown)
                } else {
                    self.wait_for(drive.overtaken(&id, &doubt.known, &doubt.ours))?
                };
                let group = match said {
                    _ if doubt.is_lost => Group::MaybeOvertaken,
                    Some(Overtaken::Nobody) => continue,
                    Some(Overtaken::Somebody) => Group::Overtaken,
                    Some(Overtaken::NotKnown) if age >= LISTED_WITHIN.unsigned_abs() => {
                        Group::MaybeOvertaken
                    }
                    None if age >= ANSWERED_WITHIN.unsigned_abs() => Group::MaybeOvertaken,
                    _ => {
                        left.push(doubt);
                        continue;
                    }
                };
                let path = self.known_path(&id)?;
                let now = self.now();
                let journal = (&mut self.journal, root.record().id);
                self.issues
                    .happened(journal, group, id.as_str(), &path, now)?;
            }
            crate::step("end what may be overtaken").map_err(Halt::Database)?;
            self.keep_doubts(name, &left)?;
        }
        Ok(())
    }

    /// Where the drive's tree has the item `id`.
    pub(crate) fn known_path(&self, id: &ItemId) -> Result<PathBuf, Halt> {
        let item = self.database.store().tree(self.key.0).item(id)?;
        match item {
            Some(item) => self.path_in_tree(id, item.parent.as_ref(), item.name.as_deref()),
            None => Ok(PathBuf::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doubt(id: &str, at: i64) -> Doubt {
        Doubt {
            id: id.to_owned(),
            known: format!("v{at}"),
            ours: format!("v{}", at + 1),
            at,
            is_lost: false,
        }
    }

    #[test]
    fn a_version_nobody_asks_about_any_more_is_not_forgotten() {
        let mut doubts = Vec::new();
        let most = i64::try_from(MOST).unwrap();
        for at in 0..most {
            add(&mut doubts, doubt("a", at));
        }
        assert!(doubts.iter().all(|doubt| !doubt.is_lost));
        for at in most..most + 5 {
            add(&mut doubts, doubt("a", at));
        }
        // One stands for all that nobody asks about, and the newest are asked about.
        assert_eq!(doubts.len(), MOST + 1);
        let lost: Vec<i64> = doubts
            .iter()
            .filter(|doubt| doubt.is_lost)
            .map(|doubt| doubt.at)
            .collect();
        assert_eq!(lost, [0]);
        assert_eq!(doubts.last().unwrap().at, most + 4);
        assert_eq!(doubts[1].at, 5);
    }

    #[test]
    fn a_record_of_before_is_read() {
        let text = r#"[{"id":"a","known":"1","ours":"2","at":3}]"#;
        let doubts: Vec<Doubt> = serde_json::from_str(text).unwrap();
        assert!(!doubts[0].is_lost);
    }
}
