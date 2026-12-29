// Adding an account (DESIGN §7.1, §7.3, §15.3): one step, the sign-in, with **Cancel setup**
// pinned at the bottom.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

FocusScope {
    id: page

    required property QtObject accounts
    readonly property var signIn: accounts.signIn
    // How much of the page a toast covers, above the bar at the bottom.
    property real covered: 0
    readonly property alias bottomBar: bar

    Accessible.role: Accessible.Pane
    Accessible.name: signIn.title

    // Sent with every announcement, as it is made.
    signal announced(string text)

    // The page opening or changing its state is said once: the title, and for an error the body
    // too (DESIGN §15.7).
    readonly property string words: signIn.stage === "error"
        ? signIn.title + ". " + signIn.body : signIn.title
    onWordsChanged: Qt.callLater(page.announce)
    Component.onCompleted: Qt.callLater(page.announce)

    property string said
    function announce() {
        // Asked for by a change that also took the page away.
        if (!page.parent || words === said)
            return
        said = words
        page.Accessible.announce(words)
        page.announced(words)
        takeFocus()
    }

    // A state that came while a dialog was open takes the focus once the dialog has closed.
    property bool landLater: false

    // The controls of the state before may be gone: this state's first one takes over, but never
    // from a field being typed in.
    function takeFocus() {
        landLater = accounts.dialog.kind !== ""
        if (!landLater && !field.input.activeFocus && !bar.cancelButton.activeFocus)
            page.land(Qt.OtherFocusReason)
    }

    // Gives the keyboard focus to the state's first action.
    function land(reason) {
        const candidates = signIn.stage === "waiting" && !signIn.addressFirst
            ? [content.cancelButton]
            : [content.primaryButton, content.cancelButton]
        if (signIn.addressFirst)
            candidates.unshift(content.copyButton)
        for (const item of candidates) {
            if (item.visible && item.enabled) {
                item.forceActiveFocus(reason)
                return true
            }
        }
        bar.cancelButton.forceActiveFocus(reason)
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

        SignInContent {
            id: content

            Layout.fillWidth: true
            accounts: page.accounts
            canStart: !advanced.visible || field.error === ""
        }

        ColumnLayout {
            id: advanced

            Layout.fillWidth: true
            visible: page.signIn.advanced
            spacing: Theme.space2

            Expander {
                id: expander

                objectName: "advanced"
                text: "Advanced"
                opens: ownId
                expanded: page.signIn.advancedOpen

                // It opens by itself on the errors a client ID of one's own can fix.
                Connections {
                    target: page

                    function onSignInChanged() {
                        if (page.signIn.advancedOpen)
                            expander.expanded = true
                    }
                }
            }

            ColumnLayout {
                id: ownId

                Layout.fillWidth: true
                visible: expander.expanded
                spacing: Theme.space2

                Label {
                    text: "Your own client ID"
                    strong: true
                    Accessible.ignored: true
                }

                TextField {
                    id: field

                    objectName: "clientId"
                    Layout.fillWidth: true
                    name: "Your own client ID"
                    placeholder: "00000000-0000-0000-0000-000000000000"
                    help: "Only needed when your organisation blocks the built-in one. Leave it "
                          + "empty to use Asya Drive's. It applies to this account only."
                    onEdited: text => {
                        error = page.accounts.clientIdProblem(text)
                        page.accounts.typeClientId(text)
                    }
                    onAccepted: {
                        if (error === "")
                            page.accounts.act("startSignIn")
                    }
                    Component.onCompleted: {
                        text = page.signIn.clientId
                        error = page.accounts.clientIdProblem(text)
                    }
                }

                LinkButton {
                    objectName: "clientIdHelp"
                    text: "How to create one"
                    onClicked: page.accounts.act("clientIdHelp")
                }
            }
        }
    }

    FlowBar {
        id: bar

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        onRequested: action => page.accounts.act(action)

        // To the choice of the service, where there is one.
        ActionButton {
            objectName: "flowBack"
            spec: page.signIn.back
            onRequested: action => page.accounts.act(action)
        }
    }
}
