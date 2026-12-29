// **Choose file…** for a Google client, and what was found in it (DESIGN §18.3, §18.7).
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

ColumnLayout {
    id: file

    required property QtObject accounts
    // `GoogleView` in app/src/accounts/view.rs.
    readonly property var google: accounts.google
    readonly property alias chooseButton: choose
    // Sent with every announcement, as it is made.
    signal announced(string text)

    // What was found, but not that it is being looked at.
    readonly property string found: google.result.look === "checking" ? ""
        : [google.result.text, google.note].filter(part => part).join(" ")
    property string said

    onFoundChanged: Qt.callLater(file.announce)
    // What is there as the page opens is read with the page.
    Component.onCompleted: said = found

    function announce() {
        if (!file.parent || found === said)
            return
        said = found
        if (found === "")
            return
        file.Accessible.announce(found)
        file.announced(found)
    }

    spacing: Theme.space2

    ActionButton {
        id: choose

        objectName: "chooseClientFile"
        spec: file.google.choose
        description: file.found
        Accessible.name: text === "Change" ? "Change the client's file" : text
        onRequested: action => file.accounts.act(action)
    }

    RowLayout {
        objectName: "clientResult"
        Layout.fillWidth: true
        visible: file.google.result.text !== ""
        spacing: Theme.space2

        Spinner {
            Layout.alignment: Qt.AlignTop
            size: Theme.spinnerSmall
            visible: file.google.result.look === "checking"
        }

        Icon {
            Layout.alignment: Qt.AlignTop
            visible: name !== ""
            name: file.google.result.look === "good" ? "cloud-check"
                : (file.google.result.look === "error" ? "circle-exclamation-point" : "")
            color: file.google.result.look === "good" ? Theme.success : Theme.danger
        }

        Label {
            objectName: "clientResultWords"
            Layout.fillWidth: true
            words: file.google.result.text
            textStyle: Theme.Small
            color: file.google.result.look === "error" ? Theme.danger
                : (file.google.result.look === "good" ? Theme.text : Theme.muted)
            wrapMode: Text.Wrap
        }
    }

    Label {
        objectName: "clientNote"
        Layout.fillWidth: true
        visible: text !== ""
        words: file.google.note
        textStyle: Theme.Caption
        color: Theme.muted
        wrapMode: Text.Wrap
    }

    DetailsSection {
        Layout.fillWidth: true
        accounts: file.accounts
        details: file.google.details
    }
}
