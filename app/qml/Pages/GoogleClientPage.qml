// Adding a Google account (DESIGN §18.3): the user makes a client at Google once and gives it to
// Asya Drive. Three tasks in any order; none is locked and none reads "Done", as nobody here can know
// what happened in the browser. Only the second has a result.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

FocusScope {
    id: page

    required property QtObject accounts
    readonly property var signIn: accounts.signIn
    // `GoogleView` in app/src/accounts/view.rs.
    readonly property var google: accounts.google
    // How much of the page a toast covers, above the bar at the bottom.
    property real covered: 0
    readonly property alias bottomBar: bar
    // The sign-in was asked for: nothing is to be changed now.
    readonly property bool held: signIn.primary.busy
    readonly property string firstChoose: "First choose the client file."

    Accessible.role: Accessible.Pane
    Accessible.name: signIn.title

    // Sent with every announcement, as it is made.
    signal announced(string text)

    Component.onCompleted: Qt.callLater(page.open)

    function open() {
        if (!page.parent)
            return
        const text = signIn.title + ". " + signIn.body
        page.Accessible.announce(text)
        page.announced(text)
    }

    // Gives the keyboard focus to the task that comes next.
    function land(reason) {
        const next = google.focus === "start" && google.ready ? start
            : (google.focus === "give" ? file.chooseButton : make.openButton)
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

        Label {
            objectName: "signInStep"
            Layout.fillWidth: true
            visible: text !== ""
            text: page.signIn.step
            textStyle: Theme.Caption
            color: Theme.muted
        }

        Label {
            objectName: "signInTitle"
            Layout.fillWidth: true
            text: page.signIn.title
            textStyle: Theme.Title
            wrapMode: Text.Wrap
            Accessible.role: Accessible.Heading
        }

        Label {
            objectName: "signInBody"
            Layout.fillWidth: true
            words: page.signIn.body
            color: Theme.textSoft
            wrapMode: Text.Wrap
        }

        ColumnLayout {
            Layout.fillWidth: true
            spacing: Theme.space2

            Expander {
                id: why

                objectName: "why"
                text: "Why, and what does Google learn?"
                opens: reasons
            }

            ColumnLayout {
                id: reasons

                objectName: "reasons"
                Layout.fillWidth: true
                visible: why.expanded
                spacing: Theme.space2

                Repeater {
                    model: [
                        "Google sees that a client you made reads and changes your Drive, and that "
                        + "the program is called Asya Drive. It sees which of your Drive's files are "
                        + "read and changed, as with any app you allow. It learns nothing about "
                        + "other files on this computer.",
                        "The people who make Asya Drive learn nothing. The app talks to Google "
                        + "directly from this computer.",
                        "The client is yours: it is in your Google Account, and its secret is kept "
                        + "in this computer's password store. If you delete it at Google, syncing "
                        + "stops and your files stay.",
                        "You can take the access back at any time:"
                    ]

                    Label {
                        required property string modelData

                        Layout.fillWidth: true
                        words: modelData
                        textStyle: Theme.Small
                        color: Theme.textSoft
                        wrapMode: Text.Wrap
                    }
                }

                LinkButton {
                    objectName: "connections"
                    text: "Google's page of connected apps"
                    onClicked: page.accounts.act("openGoogleConnections")
                }
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            TaskCard {
                objectName: "task1"
                Layout.fillWidth: true
                number: 1
                heading: "Make your client"
                words: "In Google's page, use the account whose Drive you want. Choose the "
                       + "application type \"Desktop app\", accept the terms and select Continue."
                opened: page.google.made

                // Another account's client may do here too.
                ColumnLayout {
                    Layout.fillWidth: true
                    visible: page.google.owners.length > 0
                    spacing: Theme.space1

                    Button {
                        objectName: "useClientOf"
                        visible: page.google.owners.length === 1
                        enabled: !page.held
                        variant: Button.Quiet
                        text: "Use the client of " + (page.google.owners[0]?.name ?? "")
                        Layout.maximumWidth: parent.width
                        onClicked: page.accounts.useClientOf(page.google.owners[0].id)
                    }

                    ComboBox {
                        objectName: "clientOwners"
                        visible: page.google.owners.length > 1
                        enabled: !page.held
                        name: "Use a client you already gave"
                        placeholder: "Use a client you already gave"
                        model: page.google.owners.map(owner => owner.name)
                        Layout.maximumWidth: parent.width
                        onChosen: index => page.accounts.useClientOf(page.google.owners[index].id)
                    }

                    Label {
                        Layout.fillWidth: true
                        text: "A client made the way described here works only for the account that "
                              + "made it."
                        textStyle: Theme.Caption
                        color: Theme.muted
                        wrapMode: Text.Wrap
                    }
                }

                PageButtons {
                    id: make

                    Layout.fillWidth: true
                    accounts: page.accounts
                    page: "NewClient"
                    purpose: "Make your client"
                }
            }

            TaskCard {
                objectName: "task2"
                Layout.fillWidth: true
                number: 2
                heading: "Give it to Asya Drive"
                words: "Google then shows \"OAuth client created\". Select Download JSON there and "
                       + "choose the file here. Google shows the secret only this once."

                ClientFile {
                    id: file

                    Layout.fillWidth: true
                    enabled: !page.held
                    accounts: page.accounts
                    onAnnounced: text => page.announced(text)
                }

                Expander {
                    id: byHand

                    objectName: "byHand"
                    enabled: !page.held
                    text: "Enter the ID and secret instead"
                    opens: typed
                    // What was typed before is there again.
                    Component.onCompleted: expanded = page.google.clientId !== ""
                }

                // Gone when it is closed, and the secret with it.
                Loader {
                    id: typed

                    objectName: "typed"
                    Layout.fillWidth: true
                    enabled: !page.held
                    active: byHand.expanded
                    visible: active
                    sourceComponent: ClientFields {
                        accounts: page.accounts
                        onAccepted: page.accounts.act("startSignIn")
                    }
                }
            }

            TaskCard {
                objectName: "task3"
                Layout.fillWidth: true
                number: 3
                heading: "Switch on the Google Drive API"
                words: page.google.switchOn
                opened: page.google.switched

                PageButtons {
                    Layout.fillWidth: true
                    accounts: page.accounts
                    page: "EnableApi"
                    purpose: "Switch on the Google Drive API"
                }
            }
        }

        LinkButton {
            objectName: "longerWay"
            text: "For several accounts or an organisation"
            onClicked: page.accounts.act("longerWay")
        }
    }

    // The file may be dropped anywhere on the page.
    DropArea {
        id: drop

        objectName: "drop"
        anchors.fill: parent
        enabled: !page.held
        onEntered: drag => drag.accepted = drag.hasUrls
        onDropped: drop => {
            if (!drop.hasUrls || drop.urls.length === 0)
                return
            // The file stays where it is.
            drop.accept(Qt.CopyAction)
            page.accounts.dropClientFile(drop.urls[0].toString())
        }

        Rectangle {
            anchors.fill: parent
            anchors.margins: Theme.space2
            visible: drop.containsDrag
            radius: Theme.radiusCard
            color: Theme.none
            border.color: Theme.accent
            border.width: Theme.focusRingWidth
            Accessible.ignored: true
        }
    }

    FlowBar {
        id: bar

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        onRequested: action => page.accounts.act(action)

        Label {
            objectName: "firstChoose"
            height: Theme.controlHeight
            visible: !page.google.ready && page.width >= Theme.wideLayout
            text: page.firstChoose
            textStyle: Theme.Caption
            color: Theme.muted
            Accessible.ignored: true
        }

        ActionButton {
            objectName: "flowBack"
            spec: page.signIn.back
            onRequested: action => page.accounts.act(action)
        }

        ActionButton {
            id: start

            objectName: "signInPrimary"
            variant: Button.Primary
            enabled: page.google.ready || busy
            description: enabled ? "" : page.firstChoose
            spec: page.signIn.primary
            onRequested: action => page.accounts.act(action)
        }
    }
}
