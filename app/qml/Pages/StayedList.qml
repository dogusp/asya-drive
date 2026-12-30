// The files that stayed on this computer when space was freed, each with its reason (DESIGN §20.5). There may be
// hundreds: only the rows in view exist. The list is one stop for Tab, and Up and Down walk through it.
import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

ListView {
    id: list

    // `StayedRow`s of app/src/accounts/view.rs.
    required property var files

    objectName: "stayedList"
    implicitHeight: Math.min(contentHeight, Theme.scaled(Theme.rowHeight) * 6)
    model: files
    clip: true
    boundsBehavior: Flickable.StopAtBounds
    activeFocusOnTab: true
    keyNavigationEnabled: true
    currentIndex: 0
    T.ScrollBar.vertical: ScrollBar {}

    Accessible.role: Accessible.List
    Accessible.name: "Files that stayed on this computer"

    delegate: Item {
        id: row

        required property int index
        required property var modelData
        readonly property bool visualFocus: list.activeFocus && ListView.isCurrentItem

        objectName: "stayed" + index
        width: list.width
        implicitHeight: words.implicitHeight + 2 * Theme.space2
        Accessible.role: Accessible.ListItem
        Accessible.name: modelData.spoken
        Accessible.focusable: true
        Accessible.focused: visualFocus

        ColumnLayout {
            id: words

            x: Theme.space2
            width: parent.width - 2 * x
            anchors.verticalCenter: parent.verticalCenter
            spacing: 0

            Label {
                id: name

                Layout.fillWidth: true
                text: row.modelData.name
                elide: Text.ElideMiddle
                Accessible.ignored: true

                HoverHandler {
                    id: hover
                }

                ToolTip {
                    text: row.modelData.name
                    visible: name.truncated && hover.hovered
                }
            }

            Label {
                Layout.fillWidth: true
                words: row.modelData.why
                textStyle: Theme.Caption
                color: Theme.muted
                wrapMode: Text.Wrap
                Accessible.ignored: true
            }
        }

        FocusRing {
            objectName: "focusRing"
            target: row
            inside: true
        }
    }
}
