// A line of a menu (DESIGN §12.20): an icon, the words and, at the right, the keys that do the same.
import QtQuick
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

T.MenuItem {
    id: control

    property string iconName
    property string shortcut

    implicitWidth: implicitContentWidth + leftPadding + rightPadding
    implicitHeight: Math.max(Theme.scaled(Theme.menuRowHeight), implicitContentHeight)
    leftPadding: Theme.space3
    rightPadding: Theme.space3
    hoverEnabled: enabled
    opacity: enabled ? 1 : Theme.disabledOpacity

    Keys.onPressed: event => { event.accepted = (menu as Menu)?.takes(event) ?? false }

    contentItem: Item {
        implicitWidth: icon.width + Theme.space2 + words.implicitWidth
                       + (keys.text !== "" ? Theme.space6 + keys.implicitWidth : 0)
        implicitHeight: words.implicitHeight

        Icon {
            id: icon

            anchors.verticalCenter: parent.verticalCenter
            name: control.iconName
            color: Theme.muted
        }

        Label {
            id: words

            anchors.left: icon.right
            anchors.leftMargin: Theme.space2
            anchors.right: keys.left
            anchors.verticalCenter: parent.verticalCenter
            text: control.text
            elide: Text.ElideRight
            Accessible.ignored: true
        }

        Label {
            id: keys

            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            text: Theme.keys(control.shortcut)
            textStyle: Theme.Caption
            color: Theme.muted
            Accessible.ignored: true
        }
    }

    background: Rectangle {
        radius: Theme.radiusChip
        color: control.down ? Theme.pressedOverlay
            : (control.highlighted ? Theme.hoverOverlay : Theme.none)

        FocusRing {
            objectName: "focusRing"
            target: control
            targetRadius: Theme.radiusChip
            inside: true
        }
    }

    Accessible.role: Accessible.MenuItem
    Accessible.name: text
    Accessible.description: Theme.keys(shortcut)
}
