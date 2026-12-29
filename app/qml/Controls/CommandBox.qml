// A command for the user to run in a terminal (DESIGN §7.4), to read, select and copy. Asya Drive
// never runs it.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

Rectangle {
    id: box

    required property string command

    signal copyRequested()

    implicitHeight: row.implicitHeight + 2 * Theme.space2
    color: Theme.subtle
    radius: Theme.radiusControl

    RowLayout {
        id: row

        anchors.fill: parent
        anchors.margins: Theme.space2
        anchors.leftMargin: Theme.space3
        spacing: Theme.space2

        TextEdit {
            objectName: "command"
            Layout.fillWidth: true
            text: box.command
            textFormat: TextEdit.PlainText
            readOnly: true
            selectByMouse: true
            activeFocusOnTab: false
            wrapMode: TextEdit.WrapAnywhere
            font: Theme.font(Theme.Small, false, false)
            color: Theme.text
            selectionColor: Theme.accent
            selectedTextColor: Theme.textOnAccent
            Accessible.role: Accessible.StaticText
            Accessible.name: "Command: " + text
        }

        IconButton {
            objectName: "copyCommand"
            iconName: "copy"
            text: "Copy the command"
            onClicked: box.copyRequested()
        }
    }
}
