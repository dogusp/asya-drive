// Every dialog of M1 (DESIGN §4.5, §5.2, §9.4, §15.7): one is open at a time, and the Rust side
// says which and what it holds.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

Dialog {
    id: dialog

    required property QtObject accounts
    // The window buttons are the system's (a Mac).
    property bool systemButtons: false

    readonly property var wanted: accounts.dialog
    // What is drawn: the last open dialog's words while it fades out.
    property var shown: wanted
    onWantedChanged: if (wanted.kind !== "") shown = wanted

    readonly property string kind: shown.kind
    readonly property var signIn: accounts.signIn
    // "Save diagnostics": the user reads and ticks while it changes.
    readonly property bool reading: kind === "diagnostics"
    // The client ID dialog asks for the ID: before the sign-in, and while it starts.
    readonly property bool form: kind === "clientId"
        && (signIn.stage === "ready" || signIn.stage === "starting")
    // The dialog that changes a Google client asks for it.
    readonly property bool clientForm: kind === "googleClient"
        && shown.primary.action === "saveClient"
    readonly property bool signingIn: !form && !clientForm
        && ["signIn", "clientId", "googleClient", "permission"].includes(kind)

    // Sent with every announcement, as it is made.
    signal announced(string text)

    visible: wanted.kind !== ""
    title: shown.title
    sheetWidth: {
        switch (kind) {
        case "longerWay":
        case "diagnostics": return Theme.dialogWidthLarge
        case "changeFiles":
        case "stayed":
        case "signIn":
        case "clientId":
        case "permission":
        case "clientIdHelp":
        case "googleClient":
        case "googleHelp": return Theme.dialogWidthWide
        default: return Theme.dialogWidth
        }
    }

    // A question about a folder that has just come, perhaps in the place of another: for a moment
    // it takes no answer, which was meant for what stood there before.
    readonly property int question: shown.question
    readonly property bool guarded: guard.running
    onQuestionChanged: if (question > 0) guard.restart()

    Timer {
        id: guard

        interval: Theme.keyGuard
    }

    // The action of the dialog.
    function accept() {
        if (guarded || !primary.visible || !primary.enabled || shown.primary.busy)
            return
        if (form)
            accounts.saveClientId(field.text)
        else if (clientForm)
            saveClient()
        else if (shown.primary.action === "confirmFolder")
            accounts.answerFolder(question)
        else
            accounts.act(shown.primary.action)
    }

    // What was typed last goes first.
    function saveClient() {
        clientFields.item?.send()
        accounts.act("saveClient")
    }

    onCancelRequested: accounts.act("closeDialog")
    // Enter confirms, but nothing that removes something (DESIGN §12.14).
    onAccepting: if (!shown.danger && !shown.careful) accept()

    // Where the focus goes as it opens and when its state changes.
    function land() {
        if (!visible)
            return
        let target = null
        if (form)
            target = field.input
        else if (clientForm)
            target = accounts.google.clientId !== "" ? clientFields.item?.secretInput
                                                     : clientFile.chooseButton
        else if (signingIn && signIn.addressFirst)
            target = body.copyButton
        else if (primary.visible && !shown.danger && !shown.careful && !(shown.blocked ?? false))
            target = primary
        else if (cancel.visible && cancel.enabled)
            target = cancel
        target?.forceActiveFocus(Qt.OtherFocusReason)
    }

    // The words of the state it is in: said when they change, with the focus on its control.
    readonly property string words: signingIn
        ? title + ". " + signIn.title + ". " + signIn.body
        : [title + ".", reading ? shown.diagnostics.spoken : shown.body, shown.trouble]
            .filter(part => part).join(" ")
    // What the dialog says and moves the focus for. The figures in the words of these two change by themselves
    // while the user reads: that is neither said again nor any reason to move the keyboard.
    readonly property bool steady: ["changeFiles", "signOut", "stopLibrary"].includes(kind)
    readonly property string situation: !steady ? words
        : [kind, title, shown.trouble !== "", shown.blocked ?? false, shown.place ?? "",
           kind === "changeFiles" && shown.primary.busy].join("|")
    property string said
    // The dialog the focus was placed in last.
    property string landedIn
    onSituationChanged: Qt.callLater(dialog.follow)
    onVisibleChanged: {
        if (visible) {
            field.text = signIn.clientId
            field.error = accounts.clientIdProblem(field.text)
        } else {
            said = ""
            landedIn = ""
        }
    }
    onOpened: Qt.callLater(dialog.follow)
    onFormChanged: Qt.callLater(dialog.land)
    onClientFormChanged: Qt.callLater(dialog.land)

    function follow() {
        if (!opened || wanted.kind === "" || situation === said)
            return
        said = situation
        const opening = landedIn !== kind
        // Where the user reads, and on every control of a change of files that can still be used, the focus
        // stays: the action must never come under a key that was meant for **Cancel**.
        const stays = reading || (kind === "changeFiles" && holdsFocus())
        if (opening || !stays)
            land()
        landedIn = kind
        // After its question a change of files only has to say what is in the way, and where the files go.
        const text = kind === "changeFiles" && !opening
            ? [shown.trouble, shown.place].filter(part => part).join(" ") : words
        if (text === "")
            return
        heard.Accessible.announce(text)
        announced(text)
    }

    // One of the controls of a change of files has the focus, and can be used.
    function holdsFocus() {
        return [cancel, primary, freeUpNow, link].some(
            control => control.activeFocus && control.visible && control.enabled)
    }

    buttons: [
        ActionButton {
            objectName: "useBuiltIn"
            visible: dialog.form && dialog.shown.builtIn
            variant: Button.Quiet
            keysHeld: dialog.keysHeld
            enabled: !dialog.shown.primary.busy
            spec: ({ text: "Use the built-in ID", action: "useBuiltInId", busy: false })
            onRequested: action => dialog.accounts.act(action)
        },
        ActionButton {
            objectName: "dialogBack"
            variant: Button.Quiet
            keysHeld: dialog.keysHeld
            spec: dialog.shown.back
            onRequested: action => dialog.accounts.act(action)
        },
        Button {
            id: cancel

            objectName: "dialogCancel"
            visible: text !== ""
            enabled: !dialog.shown.cancel.busy
            keysHeld: dialog.keysHeld
            text: dialog.shown.cancel.text
            Accessible.description: note.words
            onClicked: dialog.accounts.act("closeDialog")
        },
        ActionButton {
            objectName: "downloadFirst"
            variant: Button.Quiet
            keysHeld: dialog.keysHeld
            spec: dialog.shown.other ?? null
            onRequested: action => dialog.accounts.act(action)
        },
        ActionButton {
            objectName: "dialogDestructive"
            variant: Button.Quiet
            danger: true
            keysHeld: dialog.keysHeld
            spec: dialog.shown.destructive
            onRequested: action => dialog.accounts.act(action)
        },
        ActionButton {
            id: primary

            objectName: "dialogPrimary"
            variant: dialog.shown.danger ? Button.Secondary : Button.Primary
            danger: dialog.shown.danger
            keysHeld: dialog.keysHeld || dialog.guarded
            enabled: dialog.reading ? !dialog.shown.diagnostics.preparing
                : dialog.shown.blocked ? false : !dialog.form || (field.error === "" && field.text.trim() !== "")
            spec: dialog.shown.primary
            onRequested: dialog.accept()
        }
    ]

    Label {
        id: heard

        objectName: "dialogBody"
        Layout.fillWidth: true
        visible: text !== "" && !dialog.signingIn
        words: dialog.shown.body
        color: Theme.textSoft
        wrapMode: Text.Wrap
    }

    // Where the files go when the system had chosen their folder (DESIGN §20.4).
    Label {
        objectName: "dialogPlace"
        Layout.fillWidth: true
        visible: text !== ""
        words: dialog.shown.place ?? ""
        wrapMode: Text.Wrap
    }

    Spinner {
        visible: !dialog.signingIn && dialog.shown.spinner !== ""
        Accessible.ignored: false
        Accessible.role: Accessible.Indicator
        Accessible.name: dialog.shown.spinner
    }

    CommandBox {
        Layout.fillWidth: true
        visible: command !== ""
        command: dialog.shown.command
        onCopyRequested: dialog.accounts.act(dialog.kind === "changeFiles" ? "copyFilesCommand"
                                                                          : "copyCommand")
    }

    // Freeing the space at once, when files are to download when they are opened (DESIGN §20.4).
    CheckBox {
        id: freeUpNow

        objectName: "freeUpNow"
        Layout.fillWidth: true
        visible: text !== ""
        enabled: !dialog.shown.primary.busy
        text: dialog.shown.tick ?? ""
        description: dialog.shown.tickText ?? ""
        on: dialog.shown.ticked ?? false
        onTurned: on => dialog.accounts.setFreeUp(on)
    }

    // Gone with the dialog, and its place in the list with it.
    Loader {
        objectName: "stayedLoader"
        Layout.fillWidth: true
        active: dialog.kind === "stayed" && dialog.visible
        visible: active
        sourceComponent: StayedList {
            files: dialog.shown.stayed
        }
    }

    EntraSettings {
        Layout.fillWidth: true
        visible: dialog.form || dialog.kind === "clientIdHelp"
        accounts: dialog.accounts
        redirectUri: dialog.shown.redirectUri
    }

    ColumnLayout {
        Layout.fillWidth: true
        visible: dialog.form
        spacing: Theme.space2

        Label {
            text: "Application (client) ID"
            strong: true
            Accessible.ignored: true
        }

        TextField {
            id: field

            objectName: "dialogClientId"
            Layout.fillWidth: true
            name: "Application (client) ID"
            placeholder: "00000000-0000-0000-0000-000000000000"
            onEdited: text => error = dialog.accounts.clientIdProblem(text)
        }
    }

    ClientFile {
        id: clientFile

        Layout.fillWidth: true
        visible: dialog.clientForm
        enabled: !dialog.shown.primary.busy
        accounts: dialog.accounts
        onAnnounced: text => dialog.announced(text)
    }

    // Gone with the form, and the secret with it.
    Loader {
        id: clientFields

        objectName: "clientFields"
        Layout.fillWidth: true
        active: dialog.clientForm && dialog.wanted.kind !== ""
        visible: active
        enabled: !dialog.shown.primary.busy
        sourceComponent: ClientFields {
            accounts: dialog.accounts
            onAccepted: dialog.accept()
        }
    }

    // The report, and whether names go into it. It is gone once the dialog has faded out, and with it
    // which files were open.
    Loader {
        objectName: "diagnostics"
        Layout.fillWidth: true
        active: dialog.reading && dialog.visible
        visible: active
        sourceComponent: DiagnosticsContent {
            accounts: dialog.accounts
            report: dialog.shown.diagnostics
        }
    }

    Label {
        id: trouble

        // It stands under what may be a long text.
        onTextChanged: {
            if (dialog.reading && trouble.text !== "")
                dialog.bringIntoView(trouble)
        }
        objectName: "dialogTrouble"
        Layout.fillWidth: true
        visible: text !== "" && !dialog.signingIn
        words: dialog.shown.trouble
        color: Theme.danger
        wrapMode: Text.Wrap
    }

    LinkButton {
        id: link

        objectName: "dialogLink"
        visible: text !== ""
        text: dialog.shown.link?.text ?? ""
        onClicked: dialog.accounts.act(dialog.shown.link.action)
    }

    // How to make a client, to read (DESIGN §18.7).
    Loader {
        Layout.fillWidth: true
        active: dialog.kind === "googleHelp"
        visible: active
        sourceComponent: ColumnLayout {
            spacing: Theme.space3

            TaskCard {
                objectName: "help1"
                Layout.fillWidth: true
                number: 1
                heading: "Make your client"
                words: "Choose the application type \"Desktop app\", accept the terms and select "
                       + "Continue."

                PageButtons {
                    Layout.fillWidth: true
                    accounts: dialog.accounts
                    page: "NewClient"
                    purpose: "Make your client"
                }
            }

            TaskCard {
                objectName: "help2"
                Layout.fillWidth: true
                number: 2
                heading: "Give it to Asya Drive"
                words: "Google then shows \"OAuth client created\". Select Download JSON there, and "
                       + "choose the file with Change… in Settings. Google shows the secret only "
                       + "this once."
            }

            TaskCard {
                objectName: "help3"
                Layout.fillWidth: true
                number: 3
                heading: "Switch on the Google Drive API"
                words: "Google keeps it off until you do. Check that the page shows the project of "
                       + "the client, then select Enable."

                PageButtons {
                    Layout.fillWidth: true
                    accounts: dialog.accounts
                    page: "EnableApi"
                    purpose: "Switch on the Google Drive API"
                }
            }
        }
    }

    Loader {
        Layout.fillWidth: true
        active: dialog.kind === "longerWay"
        visible: active
        sourceComponent: LongerWayList {
            accounts: dialog.accounts
        }
    }

    Label {
        id: note

        objectName: "dialogNote"
        Layout.fillWidth: true
        visible: text !== ""
        words: dialog.signingIn ? "" : dialog.shown.note
        textStyle: Theme.Caption
        color: Theme.muted
        wrapMode: Text.Wrap
    }

    LinkButton {
        objectName: "dialogConnections"
        visible: dialog.shown.connections
        text: "Google's page of connected apps"
        onClicked: dialog.accounts.act("openGoogleConnections")
    }

    SignInContent {
        id: body

        objectName: "dialogSignIn"
        Layout.fillWidth: true
        visible: dialog.signingIn
        actions: false
        titleStyle: Theme.Heading
        accounts: dialog.accounts
    }

    Loader {
        Layout.fillWidth: true
        active: dialog.kind === "shortcuts"
        visible: active
        sourceComponent: ShortcutList {
            systemButtons: dialog.systemButtons
        }
    }

    DetailsSection {
        Layout.fillWidth: true
        accounts: dialog.accounts
        details: dialog.signingIn || dialog.form ? "" : dialog.shown.details
        report: !dialog.signingIn && dialog.shown.report
    }
}
