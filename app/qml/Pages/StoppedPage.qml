// The daemon is not running (DESIGN §4.5): it stopped, was quit, or could not be started. The
// window never starts it again by itself; **Start again** is the one way from here.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

StatusPage {
    id: page

    // **Start again** was pressed and the daemon is starting.
    property bool starting: false

    // What it means for files that download when they are opened; empty for none.
    property string note

    signal startRequested()

    busy: starting
    iconName: "cloud-off"
    tone: Theme.Warning
    title: "Asya Drive stopped"
    body: ["The part of Asya Drive that syncs in the background isn't running, so nothing is syncing.", note]
        .filter(part => part).join(" ")

    Button {
        id: startAgain

        objectName: "startAgain"
        Layout.alignment: Qt.AlignHCenter
        variant: Button.Primary
        text: page.starting ? "Starting…" : "Start again"
        busy: page.starting
        focus: true
        onClicked: page.startRequested()
    }
}
