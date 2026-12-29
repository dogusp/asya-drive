//! `RowList`, the list model behind the pages with a long list (DESIGN §10.6, §5.1, §6). It holds
//! the rows [`crate::accounts`] gives, which are those around the reader and never the whole list.
//!
//! `Accounts` publishes the rows here, on the Qt thread, and says `rowsChanged`; the page's
//! `RowList` then takes the differences, so the rows on screen stay where they are. A page that
//! opens finds them there.

use std::{cell::RefCell, pin::Pin, sync::Arc};

use cxx_qt::CxxQtType as _;
use cxx_qt_lib::{
    QByteArray, QHash, QHashPair_i32_QByteArray, QList, QModelIndex, QString, QVariant,
};

use super::accounts::map;
use crate::accounts::{
    rows::{RowRun, runs},
    view::{ListRow, RowKind},
};

#[cxx_qt::bridge]
pub(crate) mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        /// Qt's string.
        type QString = cxx_qt_lib::QString;
        include!("cxx-qt-lib/qvariant.h");
        /// Qt's variant.
        type QVariant = cxx_qt_lib::QVariant;
        include!("cxx-qt-lib/qmodelindex.h");
        /// A row's index.
        type QModelIndex = cxx_qt_lib::QModelIndex;
        include!("cxx-qt-lib/qhash.h");
        /// The names of the roles.
        type QHash_i32_QByteArray = cxx_qt_lib::QHash<cxx_qt_lib::QHashPair_i32_QByteArray>;
        include!("cxx-qt-lib/qlist.h");
        /// Role numbers.
        type QList_i32 = cxx_qt_lib::QList<i32>;
    }

    unsafe extern "C++" {
        include!(<QtCore/QAbstractListModel>);
        /// Qt's base of list models.
        type QAbstractListModel;
    }

    extern "RustQt" {
        /// The rows of the long list. One per page that shows it; its role is `entry`, a
        /// [`ListRow`](crate::accounts::view::ListRow)'s record.
        #[qobject]
        #[base = QAbstractListModel]
        #[qml_element]
        type RowList = super::RowListRust;

        /// Takes in the rows published last.
        #[qinvokable]
        fn refresh(self: Pin<&mut RowList>);

        /// The row the keyboard comes to from row `from` after `by` rows it can stop at, backwards
        /// for a negative number; the last such row on the way when there are fewer, and -1 when
        /// there is none. From -1 it counts from before the first row.
        #[qinvokable]
        fn step(self: &RowList, from: i32, by: i32) -> i32;

        /// The row that `key` names, -1 for none.
        #[qinvokable]
        fn find(self: &RowList, key: &QString) -> i32;

        /// In a tree, the row of the folder that `row` is in, -1 for none.
        #[qinvokable]
        #[cxx_name = "parentOf"]
        fn parent_of(self: &RowList, row: i32) -> i32;

        /// In a tree, the next folder after `row`, or from the top again, whose name begins with
        /// `letters`, whatever their case; `row` itself counts first when `here` is true. -1 for none.
        #[qinvokable]
        fn jump(self: &RowList, row: i32, letters: &QString, here: bool) -> i32;
    }

    extern "RustQt" {
        #[qinvokable]
        #[cxx_override]
        fn data(self: &RowList, index: &QModelIndex, role: i32) -> QVariant;

        #[qinvokable]
        #[cxx_override]
        #[cxx_name = "rowCount"]
        fn row_count(self: &RowList, parent: &QModelIndex) -> i32;

        #[qinvokable]
        #[cxx_override]
        #[cxx_name = "roleNames"]
        fn role_names(self: &RowList) -> QHash_i32_QByteArray;
    }

    unsafe extern "RustQt" {
        /// `QAbstractItemModel::beginInsertRows`.
        #[inherit]
        #[cxx_name = "beginInsertRows"]
        fn begin_insert_rows(self: Pin<&mut RowList>, parent: &QModelIndex, first: i32, last: i32);

        /// `QAbstractItemModel::endInsertRows`.
        #[inherit]
        #[cxx_name = "endInsertRows"]
        fn end_insert_rows(self: Pin<&mut RowList>);

        /// `QAbstractItemModel::beginRemoveRows`.
        #[inherit]
        #[cxx_name = "beginRemoveRows"]
        fn begin_remove_rows(self: Pin<&mut RowList>, parent: &QModelIndex, first: i32, last: i32);

        /// `QAbstractItemModel::endRemoveRows`.
        #[inherit]
        #[cxx_name = "endRemoveRows"]
        fn end_remove_rows(self: Pin<&mut RowList>);

        /// `QAbstractListModel::index`.
        #[inherit]
        fn index(self: &RowList, row: i32, column: i32, parent: &QModelIndex) -> QModelIndex;

        /// `QAbstractItemModel::dataChanged`.
        #[inherit]
        #[qsignal]
        #[cxx_name = "dataChanged"]
        fn data_changed(
            self: Pin<&mut RowList>,
            top_left: &QModelIndex,
            bottom_right: &QModelIndex,
            roles: &QList_i32,
        );
    }

    impl cxx_qt::Initialize for RowList {}
}

/// `Qt::UserRole`: the one role, `entry`.
const ENTRY: i32 = 0x0100;

thread_local! {
    /// The rows published last. Only the Qt thread has any.
    static PUBLISHED: RefCell<Arc<Vec<ListRow>>> = RefCell::default();
}

/// Gives every `RowList` these rows at its next `refresh`. On the Qt thread.
pub(crate) fn publish(rows: Arc<Vec<ListRow>>) {
    PUBLISHED.replace(rows);
}

/// The Rust side of `RowList`.
#[derive(Default)]
pub struct RowListRust {
    rows: Vec<ListRow>,
}

impl cxx_qt::Initialize for qobject::RowList {
    fn initialize(self: Pin<&mut Self>) {
        self.refresh();
    }
}

/// A row as Qt counts them, -1 for none.
fn number(row: Option<usize>) -> i32 {
    row.and_then(|row| i32::try_from(row).ok()).unwrap_or(-1)
}

/// See `RowList::step`.
fn step(rows: &[ListRow], from: i32, by: i32) -> i32 {
    let stops = |row: &usize| rows.get(*row).is_some_and(|row| row.kind.stops());
    let count = usize::try_from(by.unsigned_abs()).unwrap_or(usize::MAX);
    let found = if by >= 0 {
        let first = usize::try_from(from.saturating_add(1)).unwrap_or(0);
        (first..rows.len()).filter(stops).take(count).last()
    } else {
        let end = usize::try_from(from).unwrap_or(0).min(rows.len());
        (0..end).rev().filter(stops).take(count).last()
    };
    number(found)
}

/// See `RowList::parentOf`.
fn parent_of(rows: &[ListRow], row: i32) -> i32 {
    let Ok(row) = usize::try_from(row) else {
        return -1;
    };
    let Some(level) = rows.get(row).map(|row| row.tree.level) else {
        return -1;
    };
    number(
        rows[..row]
            .iter()
            .rposition(|above| above.kind == RowKind::Folder && above.tree.level < level),
    )
}

/// See `RowList::jump`.
fn jump(rows: &[ListRow], row: i32, letters: &str, here: bool) -> i32 {
    let letters = letters.to_lowercase();
    if letters.is_empty() {
        return -1;
    }
    let first = usize::try_from(row)
        .map_or(0, |row| if here { row } else { row + 1 })
        .min(rows.len());
    let found = (first..rows.len()).chain(0..first).find(|row| {
        rows.get(*row).is_some_and(|row| {
            row.kind == RowKind::Folder && row.title.to_lowercase().starts_with(&letters)
        })
    });
    number(found)
}

impl qobject::RowList {
    fn refresh(mut self: Pin<&mut Self>) {
        let rows = PUBLISHED.with_borrow(Arc::clone);
        let parent = QModelIndex::default();
        for run in runs(&self.rows, &rows) {
            match run {
                RowRun::Remove(first, count) => {
                    let end = first + count;
                    self.as_mut().begin_remove_rows(
                        &parent,
                        number(Some(first)),
                        number(Some(end - 1)),
                    );
                    self.as_mut().rust_mut().rows.drain(first..end);
                    self.as_mut().end_remove_rows();
                }
                RowRun::Insert(first, values) => {
                    let last = first + values.len() - 1;
                    self.as_mut().begin_insert_rows(
                        &parent,
                        number(Some(first)),
                        number(Some(last)),
                    );
                    self.as_mut().rust_mut().rows.splice(first..first, values);
                    self.as_mut().end_insert_rows();
                }
                RowRun::Change(first, values) => {
                    let end = first + values.len();
                    self.as_mut().rust_mut().rows.splice(first..end, values);
                    let top = self.index(number(Some(first)), 0, &parent);
                    let bottom = self.index(number(Some(end - 1)), 0, &parent);
                    self.as_mut()
                        .data_changed(&top, &bottom, &QList::<i32>::default());
                }
            }
        }
    }

    fn step(&self, from: i32, by: i32) -> i32 {
        step(&self.rows, from, by)
    }

    fn find(&self, key: &QString) -> i32 {
        let key = key.to_string();
        number(self.rows.iter().position(|row| row.key == key))
    }

    fn parent_of(&self, row: i32) -> i32 {
        parent_of(&self.rows, row)
    }

    fn jump(&self, row: i32, letters: &QString, here: bool) -> i32 {
        jump(&self.rows, row, &letters.to_string(), here)
    }

    fn data(&self, index: &QModelIndex, role: i32) -> QVariant {
        let row = usize::try_from(index.row())
            .ok()
            .and_then(|row| self.rows.get(row));
        match row {
            Some(row) if role == ENTRY => QVariant::from(&map(row.record())),
            _ => QVariant::default(),
        }
    }

    pub(super) fn row_count(&self, parent: &QModelIndex) -> i32 {
        // A list's rows have no rows of their own.
        if parent.is_valid() {
            return 0;
        }
        i32::try_from(self.rows.len()).unwrap_or(i32::MAX)
    }

    #[allow(
        clippy::unused_self,
        reason = "Qt asks the model; the role is the same for every one"
    )]
    fn role_names(&self) -> QHash<QHashPair_i32_QByteArray> {
        let mut names = QHash::<QHashPair_i32_QByteArray>::default();
        names.insert(ENTRY, QByteArray::from("entry"));
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        accounts::view::TreeCell,
        bridge::test_objects::{ffi::new_row_list, on_qt_thread},
    };

    fn row(key: &str, kind: RowKind) -> ListRow {
        ListRow {
            key: key.to_owned(),
            title: key.to_owned(),
            kind,
            ..ListRow::default()
        }
    }

    fn title(object: &qobject::RowList, row: i32) -> Option<String> {
        let index = object.index(row, 0, &QModelIndex::default());
        object
            .data(&index, ENTRY)
            .value::<cxx_qt_lib::QMap<cxx_qt_lib::QMapPair_QString_QVariant>>()?
            .get(&QString::from("title"))?
            .value::<QString>()
            .map(|title| title.to_string())
    }

    #[test]
    fn the_keyboard_stops_only_where_there_is_something_to_do() {
        let rows = [
            row("a", RowKind::Section),
            row("b", RowKind::Group),
            row("c", RowKind::File),
            row("d", RowKind::Section),
            row("e", RowKind::Group),
            row("f", RowKind::Reading),
        ];
        assert_eq!(step(&rows, -1, 1), 1);
        assert_eq!(step(&rows, 2, 1), 4);
        assert_eq!(step(&rows, 4, 1), -1);
        assert_eq!(step(&rows, 1, 10), 4, "as far as there is");
        assert_eq!(step(&rows, 4, -1), 2);
        assert_eq!(step(&rows, 1, -1), -1);
        assert_eq!(step(&rows, 6, -1), 4, "from after the last row");
        assert_eq!(step(&rows, i32::MAX, 1), -1);
        assert_eq!(step(&[], -1, 1), -1);
    }

    #[test]
    fn a_tree_knows_its_parents_and_jumps_to_names() {
        let at = |key: &str, level| ListRow {
            tree: TreeCell {
                level,
                ..TreeCell::default()
            },
            ..row(key, RowKind::Folder)
        };
        let rows = [
            row("Files outside folders", RowKind::Always),
            at("Photos", 0),
            at("Family", 1),
            at("2025", 2),
            at("Finland", 1),
            at("fotos", 0),
        ];
        assert_eq!(parent_of(&rows, 3), 2);
        assert_eq!(parent_of(&rows, 4), 1);
        assert_eq!(parent_of(&rows, 1), -1, "the first row is no folder");
        assert_eq!(parent_of(&rows, -1), -1);
        assert_eq!(parent_of(&rows, 9), -1);

        assert_eq!(jump(&rows, 1, "f", false), 2, "the first row is no folder");
        assert_eq!(jump(&rows, 2, "f", false), 4);
        assert_eq!(jump(&rows, 2, "fa", true), 2);
        assert_eq!(jump(&rows, 5, "PH", false), 1, "from the top again");
        assert_eq!(jump(&rows, -1, "x", false), -1);
        assert_eq!(jump(&rows, 1, "", false), -1);
    }

    #[test]
    fn a_model_takes_what_was_published_before_and_after_it_was_made() {
        on_qt_thread(|| {
            publish(Arc::new(vec![
                row("a", RowKind::File),
                row("b", RowKind::File),
            ]));
            let mut object = new_row_list();
            let mut object = object.pin_mut();
            assert_eq!(object.row_count(&QModelIndex::default()), 2);
            assert_eq!(title(&object, 1).as_deref(), Some("b"));

            publish(Arc::new(vec![
                row("b", RowKind::File),
                row("c", RowKind::File),
            ]));
            assert_eq!(
                title(&object, 0).as_deref(),
                Some("a"),
                "not before refresh"
            );
            object.as_mut().refresh();
            assert_eq!(title(&object, 0).as_deref(), Some("b"));
            assert_eq!(title(&object, 1).as_deref(), Some("c"));
            assert_eq!(title(&object, 2), None);
            assert_eq!(object.find(&QString::from("c")), 1);
            assert_eq!(object.find(&QString::from("a")), -1);
            publish(Arc::default());
        });
    }
}
