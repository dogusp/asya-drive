// A field for a secret (DESIGN §18.3): what is typed is hidden, and **Show** draws it in a line
// under the field.
//
// The field itself never leaves the hidden mode, so Qt copies nothing of it to the clipboard or the
// selection, and tells a screen reader only that it is a password field. The line under it is not
// there for a screen reader at all, and has the text only while it shows. The text is never set from
// outside, and `wipe` takes it away. Qt keeps undo steps of a hidden text too: they go as soon as the
// field is empty, so a secret that was deleted does not come back.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

ColumnLayout {
    id: secret

    required property string name
    property string error
    // The secret is drawn.
    property bool shown: false
    readonly property alias input: field.input
    readonly property bool empty: field.text === ""

    // The user changed it.
    signal edited()
    // Enter, or the focus left.
    signal committed()
    // Enter.
    signal accepted()

    function wipe() {
        shown = false
        field.wipe()
    }

    spacing: Theme.space1

    RowLayout {
        Layout.fillWidth: true
        spacing: Theme.space2

        TextField {
            id: field

            objectName: "secret"
            Layout.fillWidth: true
            name: secret.name
            secret: true
            error: secret.error
            onEdited: {
                // Asked of the field itself: `empty` follows only after this.
                if (field.text === "")
                    secret.wipe()
                secret.edited()
            }
            onCommitted: secret.committed()
            onAccepted: secret.accepted()
        }

        IconButton {
            objectName: "showSecret"
            Layout.alignment: Qt.AlignTop
            Layout.topMargin: Math.max(0, (field.input.height - height) / 2)
            enabled: !secret.empty || secret.shown
            iconName: secret.shown ? "eye-off" : "eye"
            text: secret.shown ? "Hide the secret" : "Show the secret"
            onClicked: secret.shown = !secret.shown
        }
    }

    Label {
        objectName: "shownSecret"
        Layout.fillWidth: true
        visible: secret.shown && !secret.empty
        text: secret.shown ? field.text : ""
        textStyle: Theme.Small
        color: Theme.textSoft
        wrapMode: Text.WrapAnywhere
        Accessible.ignored: true
        Accessible.name: ""
    }
}
