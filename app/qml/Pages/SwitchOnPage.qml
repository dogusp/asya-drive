// The sign-in worked and Google waits for a switch in the user's project (DESIGN §18.5). It stands
// before the Folder step, which opens by itself once Google lets Asya Drive in.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

FocusScope {
    id: page

    required property QtObject accounts
    // `SwitchOnView` in app/src/accounts/view.rs.
    readonly property var view: accounts.switchOn
    readonly property string title: "Switch on the Google Drive API"
    // How much of the page a toast covers, above the bar at the bottom.
    property real covered: 0
    readonly property alias bottomBar: bar

    Accessible.role: Accessible.Pane
    Accessible.name: title

    // Sent with every announcement, as it is made.
    signal announced(string text)

    Component.onCompleted: Qt.callLater(page.open)

    function open() {
        if (!page.parent)
            return
        const text = title + ". " + view.body
        page.Accessible.announce(text)
        page.announced(text)
    }

    // Gives the keyboard focus to what comes next.
    function land(reason) {
        const next = view.opened ? check : openPage
        next.forceActiveFocus(reason)
        return true
    }

    function scrollPage(direction) {
        scroller.scrollPage(direction)
    }

    ScrollArea {
        id: scroller

        objectName: "scroller"
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.bottom: bar.top
        columnWidth: Theme.flowWidth
        paddingTop: Theme.flowTopOffset
        covered: page.covered

        StatusCircle {
            iconName: "triangle-exclamation-point"
            tone: Theme.Warning
        }

        Label {
            objectName: "switchTitle"
            Layout.fillWidth: true
            text: page.title
            textStyle: Theme.Title
            wrapMode: Text.Wrap
            Accessible.role: Accessible.Heading
        }

        Label {
            objectName: "switchBody"
            Layout.fillWidth: true
            words: page.view.body
            color: Theme.textSoft
            wrapMode: Text.Wrap
        }

        // The two stay where they are; which one is the next step changes, and the focus holds.
        Flow {
            Layout.fillWidth: true
            spacing: Theme.space2

            ActionButton {
                id: openPage

                objectName: "switchOpen"
                variant: page.view.opened ? Button.Secondary : Button.Primary
                spec: page.view.open
                onRequested: action => page.accounts.act(action)
            }

            ActionButton {
                id: check

                objectName: "switchCheck"
                variant: page.view.opened ? Button.Primary : Button.Secondary
                spec: page.view.check
                onRequested: action => page.accounts.act(action)
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space2

            Spinner {
                size: Theme.spinnerSmall
            }

            Label {
                objectName: "switchWaits"
                Layout.fillWidth: true
                words: "Asya Drive also checks by itself."
                textStyle: Theme.Caption
                color: Theme.muted
                wrapMode: Text.Wrap
            }
        }

        DetailsSection {
            Layout.fillWidth: true
            accounts: page.accounts
            details: page.view.details
        }
    }

    FlowBar {
        id: bar

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        cancel: page.accounts.setup.cancel
        onRequested: action => page.accounts.act(action)
    }
}
