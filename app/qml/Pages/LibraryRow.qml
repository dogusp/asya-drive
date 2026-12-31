// A SharePoint library in the sidebar, below its account (DESIGN §22.2): its site over its own name.
import QtQuick
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

T.AbstractButton {
    id: row

    // `LibraryRow` in app/src/accounts/libraries.rs; null while the row leaves.
    required property var library
    property bool selected: false

    text: library?.site ?? ""
    implicitHeight: Math.max(Theme.scaled(Theme.libraryRow),
                             lines.implicitHeight + 2 * Theme.space1)
    leftPadding: Theme.space2
    rightPadding: Theme.space3
    hoverEnabled: true

    contentItem: Item {
        Rectangle {
            id: square

            anchors.verticalCenter: parent.verticalCenter
            width: Theme.libraryIcon
            height: Theme.libraryIcon
            radius: Theme.radiusChip
            color: row.selected ? Theme.accent : Theme.avatarFill

            Icon {
                anchors.centerIn: parent
                name: "layout-grid"
                color: row.selected ? Theme.textOnAccent : Theme.textOnAvatar
            }
        }

        Column {
            id: lines

            anchors.left: square.right
            anchors.right: mark.left
            anchors.leftMargin: Theme.space2
            anchors.rightMargin: Theme.space2
            anchors.verticalCenter: parent.verticalCenter

            Label {
                id: site

                objectName: "librarySite"
                width: parent.width
                text: row.text
                textStyle: Theme.Small
                strong: true
                elide: Text.ElideRight
                Accessible.ignored: true
            }

            Label {
                id: second

                // The library's name, after a state that stays.
                objectName: "libraryLine"
                width: parent.width
                text: row.library?.line ?? ""
                textStyle: Theme.Caption
                color: Theme.muted
                elide: Text.ElideRight
                Accessible.ignored: true
            }
        }

        StatusMark {
            id: mark

            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            shape: row.library?.mark ?? ""
            dot: row.library?.dot ?? ""
        }
    }

    background: Rectangle {
        radius: Theme.radiusControl
        color: row.selected ? Theme.selected : Theme.none

        Rectangle {
            anchors.fill: parent
            radius: parent.radius
            color: row.down ? Theme.pressedOverlay
                : (row.hovered ? Theme.hoverOverlay : Theme.none)
        }

        FocusRing {
            objectName: "focusRing"
            target: row
            inside: true
        }
    }

    ToolTip {
        text: row.library?.tip ?? ""
        visible: text !== "" && (row.hovered || row.visualFocus)
    }

    Accessible.role: Accessible.ListItem
    Accessible.name: library?.spoken ?? ""
    Accessible.selectable: true
    Accessible.selected: selected
}
