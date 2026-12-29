// A row of **What does Google's page say?** (DESIGN §18.4): what stands on Google's page. It leads to
// what that means, or opens a note in place.
import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

ColumnLayout {
    id: row

    // `GoogleAnswer` in app/src/accounts/view.rs.
    required property var answer
    readonly property string note: answer?.note ?? ""
    property bool expanded: false

    // The code was chosen that stands on Google's page.
    signal asked(string code)

    spacing: 0

    T.AbstractButton {
        id: button

        objectName: "answerButton"
        Layout.fillWidth: true
        implicitHeight: Math.max(Theme.scaled(Theme.rowHeightCompact),
                                 implicitContentHeight + topPadding + bottomPadding)
        leftPadding: Theme.space3
        rightPadding: Theme.space3
        topPadding: Theme.space2
        bottomPadding: Theme.space2
        text: row.answer?.name ?? ""
        hoverEnabled: true
        focusPolicy: Qt.StrongFocus
        onClicked: {
            if (row.note === "")
                row.asked(row.answer.key)
            else
                row.expanded = !row.expanded
        }

        Keys.onReturnPressed: event => { if (!event.isAutoRepeat) clicked() }
        Keys.onEnterPressed: event => { if (!event.isAutoRepeat) clicked() }

        contentItem: RowLayout {
            spacing: Theme.space2

            Label {
                Layout.fillWidth: true
                text: button.text
                textStyle: Theme.Small
                wrapMode: Text.Wrap
                Accessible.ignored: true
            }

            Icon {
                name: "chevron-right"
                color: Theme.muted
                rotation: row.expanded ? Theme.chevronOpen : 0
            }
        }

        background: Rectangle {
            radius: Theme.radiusControl
            color: button.down ? Theme.pressedOverlay
                : (button.hovered ? Theme.hoverOverlay : Theme.none)

            FocusRing {
                objectName: "focusRing"
                target: button
                inside: true
            }
        }

        Accessible.role: Accessible.Button
        Accessible.name: text

        Expandable {
            target: button
            expandable: row.note !== ""
            expanded: row.expanded
        }
    }

    Label {
        objectName: "answerNote"
        Layout.fillWidth: true
        Layout.leftMargin: Theme.space3
        Layout.rightMargin: Theme.space3
        Layout.bottomMargin: Theme.space2
        visible: row.expanded && row.note !== ""
        words: row.note
        textStyle: Theme.Small
        color: Theme.textSoft
        wrapMode: Text.Wrap
    }
}
