//! What the file managers show of each file and folder with files on demand: put together after every plan, so that
//! [`Supply::state`](crate::Supply::state) answers from memory.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use asya_drive_sync::{Action, Identity, LocalKind, LocalRef, Plan, RemoteId};

use crate::{
    convert,
    drive::Drive,
    issues::{Group, Issue},
    scan::Here,
    supply::{Kept, Standing, Standings, Where},
    there::There,
    worker::Worker,
};

/// What is in a folder, at any depth.
#[derive(Debug, Clone, Copy, Default)]
struct Holds {
    online: bool,
    here: bool,
    coming: bool,
}

impl Holds {
    fn takes(&mut self, place: Where) {
        match place {
            Where::Online => self.online = true,
            Where::Downloading => self.coming = true,
            Where::Here => self.here = true,
            // What does not sync says nothing of the rest.
            Where::Partly | Where::NotSynced => {}
        }
    }

    fn place(self) -> Where {
        match self {
            Self { coming: true, .. } => Where::Downloading,
            Self {
                online: true,
                here: true,
                ..
            } => Where::Partly,
            Self { online: true, .. } => Where::Online,
            _ => Where::Here,
        }
    }
}

/// Whether what `issue` is about does not sync until somebody does something. What only waits for its time, or for a
/// program, does.
fn keeps_out(issue: &Issue) -> bool {
    let waits = matches!(
        issue.group,
        Group::TryLater | Group::InUse | Group::StillHere | Group::OnlineUnknown
    );
    !waits && !issue.group.is_synced() && !issue.group.is_notice()
}

/// Whether `entry` is always kept: by itself, or by a folder above.
fn kept(
    here: &Here,
    entry: LocalRef,
    is_chosen: &HashSet<LocalRef>,
    (top, known): (Kept, &mut HashMap<LocalRef, Kept>),
) -> Kept {
    let mut way = Vec::new();
    let mut at = entry;
    let mut above = loop {
        if let Some(kept) = known.get(&at) {
            break *kept;
        }
        way.push(at);
        match here.places.get(&at) {
            Some(place) => at = place.folder,
            None => break top,
        }
    };
    for at in way.into_iter().rev() {
        above = if at == LocalRef::ROOT {
            top
        } else if is_chosen.contains(&at) {
            Kept::Chosen
        } else if above == Kept::No {
            Kept::No
        } else {
            Kept::ByFolder
        };
        known.insert(at, above);
    }
    above
}

/// The state of everything `here`.
fn standings(
    (there, here): (&There, &Here),
    plan: &Plan,
    keep: &HashSet<RemoteId>,
    issues: &[Issue],
) -> Standings {
    let out: HashSet<&Path> = issues
        .iter()
        .filter(|issue| keeps_out(issue))
        .map(|issue| issue.path.as_path())
        .collect();
    let coming: HashSet<PathBuf> = plan
        .steps
        .iter()
        .filter_map(|step| match &step.action {
            Action::Fetch { at, .. } => Some(at.path()),
            _ => None,
        })
        .collect();
    let chosen: HashSet<Identity> = there
        .base
        .items()
        .iter()
        .filter(|item| keep.contains(&item.id))
        .map(|item| item.local.identity)
        .collect();
    let is_chosen: HashSet<LocalRef> = here
        .places
        .keys()
        .copied()
        .filter(|entry| chosen.contains(&here.tree.get(*entry).facts.identity))
        .collect();
    let top = if keep.contains(&convert::remote_id(&there.root)) {
        Kept::Chosen
    } else {
        Kept::No
    };
    let mut known = HashMap::new();
    let mut standings = Standings::default();
    let mut holds: HashMap<LocalRef, Holds> = HashMap::new();
    let mut folders = vec![(LocalRef::ROOT, PathBuf::new(), false)];
    for entry in here.places.keys().copied() {
        let item = here.tree.get(entry);
        let path = here.path(entry);
        let is_out = item.skipped || out.contains(path.as_path());
        if item.kind == LocalKind::Folder {
            folders.push((entry, path, is_out));
            continue;
        }
        // Links and what else is neither a file nor a folder.
        let is_out = is_out || item.kind != LocalKind::File;
        let place = if is_out {
            Where::NotSynced
        } else if coming.contains(&path) {
            Where::Downloading
        } else if item.online.is_some() {
            Where::Online
        } else {
            Where::Here
        };
        let mut above = here.places.get(&entry).map(|place| place.folder);
        while let Some(folder) = above {
            holds.entry(folder).or_default().takes(place);
            above = here.places.get(&folder).map(|place| place.folder);
        }
        let kept = kept(here, entry, &is_chosen, (top, &mut known));
        // The folder says the same of all the others.
        if place != Where::Here || kept == Kept::Chosen {
            standings.files.insert(path, Standing { place, kept });
        }
    }
    for (entry, path, is_out) in folders {
        let place = if is_out {
            Where::NotSynced
        } else {
            holds.get(&entry).copied().unwrap_or_default().place()
        };
        let kept = kept(here, entry, &is_chosen, (top, &mut known));
        standings.folders.insert(path, Standing { place, kept });
    }
    standings
}

impl<D: Drive> Worker<D> {
    /// Lets the file managers know what the `plan` was made from, and what is about to come.
    pub(crate) fn tell_standings(&self, (there, here): (&There, &Here), plan: &Plan) {
        if let Some(supply) = &self.supply {
            let issues = self.issues.list();
            supply.stands(standings((there, here), plan, &self.keep, &issues));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_says_what_is_in_it() {
        use Where::{Downloading, Here, NotSynced, Online, Partly};

        let of = |places: &[Where]| {
            let mut holds = Holds::default();
            for place in places {
                holds.takes(*place);
            }
            holds.place()
        };
        for (places, says) in [
            (&[][..], Here),
            (&[Here, Here], Here),
            (&[Online], Online),
            (&[Online, NotSynced], Online),
            (&[Online, Here], Partly),
            (&[Here, Downloading, Online], Downloading),
            (&[NotSynced], Here),
        ] {
            assert_eq!(of(places), says, "{places:?}");
        }
    }
}
