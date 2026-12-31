// An account in the sidebar (DESIGN §4.2): its avatar, name, state and mark.
import QtQuick
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

T.AbstractButton {
    id: row

    required property string name
    required property string initial
    required property string stateText
    // A tone's name.
    required property string dot
    // The mark's shape.
    required property string mark
    required property string spoken
    property bool selected: false
    // What stands below it can be hidden, and is; what pressing the chevron does.
    property bool folds: false
    property bool folded: false
    property string foldText
    property string foldName: "chevron"

    signal foldRequested()

    text: name
    implicitHeight: Math.max(Theme.scaled(Theme.rowHeight),
                             lines.implicitHeight + 2 * Theme.space1)
    leftPadding: Theme.space3
    rightPadding: Theme.space3
    hoverEnabled: true

    contentItem: Item {
        Avatar {
            id: avatar

            anchors.verticalCenter: parent.verticalCenter
            initial: row.initial
            selected: row.selected
        }

        Column {
            id: lines

            anchors.left: avatar.right
            anchors.right: chevron.visible ? chevron.left : circle.left
            anchors.leftMargin: Theme.space3
            anchors.rightMargin: Theme.space2
            anchors.verticalCenter: parent.verticalCenter

            Label {
                id: nameLabel

                width: parent.width
                text: row.name
                strong: true
                elide: Text.ElideRight
                Accessible.ignored: true
            }

            Label {
                id: stateLabel

                objectName: "stateLine"
                width: parent.width
                text: row.stateText
                textStyle: Theme.Caption
                color: Theme.muted
                elide: Text.ElideRight
                Accessible.ignored: true
            }
        }

        // For the pointer and a screen reader; the keyboard has Left and Right.
        T.AbstractButton {
            id: chevron

            objectName: row.foldName
            anchors.right: circle.left
            anchors.rightMargin: Theme.space1
            anchors.verticalCenter: parent.verticalCenter
            width: Theme.disclosureTarget
            height: Theme.disclosureTarget
            visible: row.folds
            text: row.foldText
            hoverEnabled: true
            focusPolicy: Qt.NoFocus
            onClicked: row.foldRequested()

            contentItem: Item {
                Icon {
                    anchors.centerIn: parent
                    name: "chevron-right"
                    rotation: row.folded ? 0 : Theme.chevronOpen

                    Behavior on rotation {
                        NumberAnimation { duration: Theme.fast }
                    }
                }
            }

            background: Rectangle {
                radius: Theme.radiusControl
                color: chevron.down ? Theme.pressedOverlay
                    : (chevron.hovered ? Theme.hoverOverlay : Theme.none)
            }

            ToolTip {
                text: chevron.text
                visible: chevron.hovered
            }

            Accessible.role: Accessible.Button
            Accessible.name: text
        }

        StatusMark {
            id: circle

            objectName: "mark"
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            shape: row.mark
            dot: row.dot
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
        text: stateLabel.truncated ? row.name + "\n" + row.stateText : row.name
        visible: (nameLabel.truncated || stateLabel.truncated) && (row.hovered || row.visualFocus)
    }

    Expandable {
        target: row
        expandable: row.folds
        expanded: !row.folded
    }

    Accessible.role: Accessible.ListItem
    Accessible.name: spoken
    Accessible.selectable: true
    Accessible.selected: selected
}
