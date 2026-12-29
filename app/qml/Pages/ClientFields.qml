// The ID and the secret of a Google client, typed or pasted (DESIGN §18.3, §18.7). The Rust side
// checks them once they rest, and hands the secret on; nothing here keeps it. What it says is to be
// emptied is emptied at once: both fields when one held a whole client file, the ID's when what it
// held is no ID and may be a secret.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

ColumnLayout {
    id: fields

    required property QtObject accounts
    readonly property var google: accounts.google
    readonly property alias idInput: clientId.input
    readonly property alias secretInput: secret.input

    // Enter, after what is in the fields was handed on.
    signal accepted()

    // Something was typed that nobody has looked at.
    property bool pending: false

    function changed() {
        accounts.act("editClient")
        pending = true
        rest.restart()
    }

    function send() {
        rest.stop()
        if (!pending)
            return
        pending = false
        const empty = accounts.typeClient(clientId.text, secret.input.text)
        if (empty === "file")
            wipe()
        else if (empty === "id")
            clientId.wipe()
    }

    function wipe() {
        rest.stop()
        pending = false
        clientId.wipe()
        secret.wipe()
    }

    // A file took their place, or what they held is lost: they start anew.
    readonly property int wiped: google.wiped
    onWipedChanged: {
        wipe()
        clientId.text = google.clientId
    }

    spacing: Theme.space2

    Timer {
        id: rest

        interval: Theme.checkDelay
        onTriggered: fields.send()
    }

    Label {
        text: "Client ID"
        strong: true
        Accessible.ignored: true
    }

    TextField {
        id: clientId

        objectName: "googleClientId"
        Layout.fillWidth: true
        name: "Client ID"
        placeholder: "….apps.googleusercontent.com"
        error: fields.google.idError
        onEdited: fields.changed()
        onCommitted: fields.send()
        onAccepted: {
            fields.send()
            fields.accepted()
        }
        Component.onCompleted: text = fields.google.clientId
    }

    Label {
        text: "Client secret"
        strong: true
        Accessible.ignored: true
    }

    SecretField {
        id: secret

        objectName: "googleSecret"
        Layout.fillWidth: true
        name: "Client secret"
        error: fields.google.secretError
        onEdited: fields.changed()
        onCommitted: fields.send()
        onAccepted: {
            fields.send()
            fields.accepted()
        }
    }
}
