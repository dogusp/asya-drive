//! The rows of a list model: which of them a new list removes, inserts and changes, so the views
//! keep the delegates (and the field the user is typing in, or the row the keyboard is on) of
//! everything that stays.

use std::collections::{HashSet, VecDeque};

use super::view::{ListRow, Row};

/// A row that can be told from the others.
pub trait Keyed: Clone + PartialEq {
    /// What names it.
    fn key(&self) -> &str;
}

impl Keyed for Row {
    fn key(&self) -> &str {
        &self.id
    }
}

impl Keyed for ListRow {
    fn key(&self) -> &str {
        &self.key
    }
}

/// One change of the rows, in the order they are made.
#[derive(Debug, Clone, PartialEq)]
pub enum RowChange<R> {
    /// The row at this index leaves.
    Remove(usize),
    /// This row comes in at the index.
    Insert(usize, R),
    /// The row at this index, the same one, now reads so.
    Change(usize, R),
}

/// What turns `old` into `new`. Rows are matched by their key; one that moved leaves and comes in
/// again.
#[must_use]
pub fn changes<R: Keyed>(old: &[R], new: &[R]) -> Vec<RowChange<R>> {
    let mut changes = Vec::new();
    let stays: HashSet<&str> = new.iter().map(Keyed::key).collect();
    for (index, row) in old.iter().enumerate().rev() {
        if !stays.contains(row.key()) {
            changes.push(RowChange::Remove(index));
        }
    }
    // The old rows that come after those done already.
    let mut rest: VecDeque<&R> = old.iter().filter(|row| stays.contains(row.key())).collect();
    let known: HashSet<&str> = rest.iter().map(|row| row.key()).collect();
    for (index, row) in new.iter().enumerate() {
        if let Some(now) = rest.front()
            && now.key() == row.key()
        {
            if *now != row {
                changes.push(RowChange::Change(index, row.clone()));
            }
            rest.pop_front();
            continue;
        }
        let later = known
            .contains(row.key())
            .then(|| rest.iter().position(|now| now.key() == row.key()))
            .flatten();
        if let Some(later) = later {
            rest.remove(later);
            changes.push(RowChange::Remove(index + later));
        }
        changes.push(RowChange::Insert(index, row.clone()));
    }
    // Only keys seen twice in `new` can leave rows behind; the machine never sends them.
    for index in (new.len()..new.len() + rest.len()).rev() {
        changes.push(RowChange::Remove(index));
    }
    changes
}

/// Changes of rows beside each other, made in one go.
#[derive(Debug, Clone, PartialEq)]
pub enum RowRun<R> {
    /// So many rows from this index on leave.
    Remove(usize, usize),
    /// These rows come in at the index.
    Insert(usize, Vec<R>),
    /// The rows from this index on, the same ones, now read so.
    Change(usize, Vec<R>),
}

/// The changes that turn `old` into `new`, with those beside each other taken together: a folder with
/// thousands of rows opens in one step.
#[must_use]
pub fn runs<R: Keyed>(old: &[R], new: &[R]) -> Vec<RowRun<R>> {
    let mut runs: Vec<RowRun<R>> = Vec::new();
    for change in changes(old, new) {
        match (change, runs.last_mut()) {
            // They come from the last to the first.
            (RowChange::Remove(index), Some(RowRun::Remove(first, count)))
                if index + 1 == *first =>
            {
                *first = index;
                *count += 1;
            }
            (RowChange::Insert(index, row), Some(RowRun::Insert(first, rows)))
                if index == *first + rows.len() =>
            {
                rows.push(row);
            }
            (RowChange::Change(index, row), Some(RowRun::Change(first, rows)))
                if index == *first + rows.len() =>
            {
                rows.push(row);
            }
            (RowChange::Remove(index), _) => runs.push(RowRun::Remove(index, 1)),
            (RowChange::Insert(index, row), _) => runs.push(RowRun::Insert(index, vec![row])),
            (RowChange::Change(index, row), _) => runs.push(RowRun::Change(index, vec![row])),
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn row(id: u8, name: u8) -> Row {
        Row {
            id: id.to_string(),
            name: name.to_string(),
            ..Row::default()
        }
    }

    fn rows() -> impl Strategy<Value = Vec<Row>> {
        prop::collection::hash_map(0u8..8, 0u8..3, 0..8)
            .prop_map(|map| map.into_iter().map(|(id, name)| row(id, name)).collect())
    }

    #[test]
    fn only_what_differs_changes() {
        let old = [row(1, 0), row(2, 0), row(3, 0)];
        assert_eq!(changes(&old, &old), []);
        assert_eq!(
            changes(&old, &[row(1, 0), row(3, 1), row(4, 0)]),
            [
                RowChange::Remove(1),
                RowChange::Change(1, row(3, 1)),
                RowChange::Insert(2, row(4, 0)),
            ]
        );
    }

    #[test]
    fn rows_beside_each_other_change_in_one_go() {
        let old: Vec<Row> = (0..200).map(|id| row(id, 0)).collect();
        assert_eq!(
            runs(&old[..2], &old),
            [RowRun::Insert(2, old[2..].to_vec())]
        );
        assert_eq!(runs(&old, &old[..2]), [RowRun::Remove(2, 198)]);
        assert_eq!(
            runs(&old[..3], &[row(0, 1), row(1, 1), row(2, 0)]),
            [RowRun::Change(0, vec![row(0, 1), row(1, 1)])]
        );
    }

    proptest! {
        #[test]
        fn the_runs_turn_the_old_rows_into_the_new(old in rows(), new in rows()) {
            let mut rows = old.clone();
            for run in runs(&old, &new) {
                match run {
                    RowRun::Remove(first, count) => {
                        rows.drain(first..first + count);
                    }
                    RowRun::Insert(first, more) => {
                        rows.splice(first..first, more);
                    }
                    RowRun::Change(first, others) => {
                        let end = first + others.len();
                        rows.splice(first..end, others);
                    }
                }
            }
            prop_assert_eq!(rows, new);
        }

        #[test]
        fn the_changes_turn_the_old_rows_into_the_new(old in rows(), new in rows()) {
            let mut rows = old.clone();
            for change in changes(&old, &new) {
                match change {
                    RowChange::Remove(index) => {
                        rows.remove(index);
                    }
                    RowChange::Insert(index, row) => rows.insert(index, row),
                    RowChange::Change(index, row) => {
                        prop_assert_eq!(&rows[index].id, &row.id);
                        rows[index] = row;
                    }
                }
            }
            prop_assert_eq!(rows, new);
        }
    }
}
