//! The menu as `com.canonical.dbusmenu` has it, the interface every such tray reads menus from. The desktop draws it.

use std::collections::HashMap;

use zbus::{OwnedVariant, Variant};

use crate::tray::menu::{Item, Kind, Menu};

/// The menu itself; its items have other numbers.
pub(super) const ROOT: i32 = 0;

/// An item's properties, as the interface names them.
pub(super) type Properties = HashMap<String, OwnedVariant>;
/// An item: its number, its properties and the items below it.
pub(super) type Layout = (i32, Properties, Vec<OwnedVariant>);

/// The item `id` with what is below it, `depth` levels of it or, below zero, all; `None` when
/// there is no such item. Only the properties in `wanted` are given, or all when it is empty.
pub(super) fn layout(menu: &Menu, id: i32, depth: i32, wanted: &[String]) -> Option<Layout> {
    let properties = properties(menu, id, wanted)?;
    let below = if id == ROOT && depth != 0 {
        menu.items
            .iter()
            .filter_map(|item| {
                let nothing_below: Vec<OwnedVariant> = Vec::new();
                let layout = (item.id, of(item, wanted), nothing_below);
                Variant::from(layout).try_into_owned().ok()
            })
            .collect()
    } else {
        Vec::new()
    };
    Some((id, properties, below))
}

/// The properties of the item `id`; `None` when there is no such item.
pub(super) fn properties(menu: &Menu, id: i32, wanted: &[String]) -> Option<Properties> {
    if id == ROOT {
        let submenu = ("children-display", Variant::from("submenu"));
        return Some(chosen(vec![submenu], wanted));
    }
    let item = menu.items.iter().find(|item| item.id == id);
    item.map(|item| of(item, wanted))
}

/// The properties of the items `ids`, or of all when it is empty; unknown ones are left out.
pub(super) fn group(menu: &Menu, ids: &[i32], wanted: &[String]) -> Vec<(i32, Properties)> {
    let with = |id: i32| Some((id, properties(menu, id, wanted)?));
    if ids.is_empty() {
        let every = menu.items.iter().map(|item| item.id);
        std::iter::once(ROOT)
            .chain(every)
            .filter_map(with)
            .collect()
    } else {
        ids.iter().copied().filter_map(with).collect()
    }
}

fn of(item: &Item, wanted: &[String]) -> Properties {
    let label = |label: &str| ("label", Variant::from(escaped(label)));
    let all = match &item.kind {
        Kind::Separator => vec![("type", Variant::from("separator"))],
        Kind::Heading(words) => vec![label(words), ("enabled", Variant::from(false))],
        Kind::Command(words, _) => vec![label(words)],
    };
    chosen(all, wanted)
}

/// One underscore marks a shortcut's letter there, so each is written twice.
fn escaped(label: &str) -> String {
    label.replace('_', "__")
}

fn chosen(all: Vec<(&str, Variant<'_>)>, wanted: &[String]) -> Properties {
    all.into_iter()
        .filter(|(name, _)| wanted.is_empty() || wanted.iter().any(|wanted| wanted == name))
        .filter_map(|(name, value)| Some((name.to_owned(), value.try_into_owned().ok()?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tray::{TrayFolder, TrayIcon, TrayState, menu::QUIT};

    #[test]
    fn a_tray_gets_the_depth_and_the_properties_it_asks_for() {
        let mut menu = Menu::default();
        menu.set(&TrayState {
            icon: TrayIcon::Idle,
            summary: "Up to date".into(),
            paused: false,
            folders: vec![TrayFolder {
                account: "a".to_owned(),
                name: "Drive_a".to_owned(),
            }],
        });
        assert_eq!(layout(&menu, ROOT, 0, &[]).unwrap().2.len(), 0);
        assert_eq!(layout(&menu, ROOT, -1, &[]).unwrap().2.len(), 8);
        assert_eq!(layout(&menu, QUIT, -1, &[]).unwrap().0, QUIT);
        assert!(layout(&menu, 77, -1, &[]).is_none());
        let every = group(&menu, &[], &[]);
        assert_eq!(every.len(), 9);
        let folder = |(_, properties): &(i32, Properties)| {
            let label = properties.get("label");
            label.is_some_and(|label| {
                **label == Variant::from("Open \u{2068}Drive__a\u{2069} folder")
            })
        };
        assert!(every.iter().any(folder), "{every:?}");
        assert_eq!(group(&menu, &[QUIT, 77], &[]).len(), 1);
        let header = menu.items[0].id;
        let only = properties(&menu, header, &["enabled".to_owned()]).unwrap();
        assert_eq!(only.keys().collect::<Vec<_>>(), ["enabled"]);
    }
}
