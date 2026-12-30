// One account in Settings (DESIGN §9.4): its name, folder, storage, trash, client ID and **Sign
// out**.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

// The card's place in the list: the list decides its item's x, so the margins beside the card
// are inside it.
Item {
    id: card

    required property QtObject accounts
    required property string accountId
    required property string name
    required property string initial
    required property string identity
    required property var storage
    required property string clientId
    // Its name once everything sent is done.
    required property string givenName
    required property string nameError
    // The path of its folder; empty without one.
    required property string folderPath
    // How much of its files is in the trash; empty where that is little.
    required property string trashed
    // What the trash of this computer is called for it.
    required property string trashName
    // Its client ID can be shown and changed.
    required property bool changesClient
    // It is a client of the user's own at Google.
    required property bool googleClient

    // How its files are kept, `{title, line, button}`; without a title nobody can say.
    required property var files

    // Tab (1) or Shift+Tab (-1) went past the card's last or first control.
    signal passed(int step)

    function focusFirst(reason) {
        nameField.input.forceActiveFocus(reason)
        nameField.selectAll()
    }

    // The row that says how its files are kept (DESIGN §20.5).
    function focusFiles(reason) {
        if (filesButton.visible)
            filesButton.forceActiveFocus(reason)
        else
            focusFirst(reason)
    }

    function focusLast(reason) {
        signOut.forceActiveFocus(reason)
    }

    implicitHeight: column.implicitHeight
    Accessible.role: Accessible.Grouping
    Accessible.name: name

    // Its storage and client ID are asked for when the card is first needed.
    Component.onCompleted: accounts.cardShown(accountId)

    component Divider: Rectangle {
        Layout.fillWidth: true
        implicitHeight: Theme.lineWidth
        color: Theme.divider
    }

    component SettingsRow: GridLayout {
        id: row

        required property string label
        property string description
        readonly property bool narrow: sheet.width < Theme.flowWidth

        Layout.fillWidth: true
        Layout.margins: Theme.space4
        Layout.minimumHeight: Theme.scaled(Theme.settingsRowMin) - 2 * Theme.space4
        columns: narrow ? 1 : 2
        columnSpacing: Theme.space5
        rowSpacing: Theme.space2

        ColumnLayout {
            // At least that much too: a long text beside it would take from it, and the rows would not line up.
            Layout.minimumWidth: row.narrow ? 0 : sheet.width / 3
            Layout.preferredWidth: row.narrow ? -1 : sheet.width / 3
            Layout.maximumWidth: row.narrow ? Infinity : sheet.width / 3
            Layout.alignment: Qt.AlignTop
            spacing: 0

            Label {
                Layout.fillWidth: true
                text: row.label
                strong: true
                wrapMode: Text.Wrap
            }

            Label {
                Layout.fillWidth: true
                visible: text !== ""
                words: row.description
                textStyle: Theme.Caption
                color: Theme.muted
                wrapMode: Text.Wrap
            }
        }
    }

    Rectangle {
        id: sheet

        objectName: "cardSheet"
        x: Theme.pagePaddingHorizontal
        width: card.width - 2 * x
        height: column.implicitHeight
        color: Theme.surface
        radius: Theme.radiusCard
        border.color: Theme.line
        border.width: Theme.lineWidth

        ColumnLayout {
            id: column

            width: parent.width
            spacing: 0

            RowLayout {
                Layout.fillWidth: true
                Layout.margins: Theme.space4
                spacing: Theme.space3

                Avatar {
                    initial: card.initial
                }

                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 0

                    Label {
                        Layout.fillWidth: true
                        text: card.name
                        textStyle: Theme.Heading
                        elide: Text.ElideRight
                        Accessible.role: Accessible.Heading
                    }

                    Label {
                        id: identityLabel

                        Layout.fillWidth: true
                        text: card.identity
                        textStyle: Theme.Caption
                        color: Theme.muted
                        elide: Text.ElideRight

                        HoverHandler {
                            id: identityHover
                        }

                        ToolTip {
                            text: card.identity
                            visible: identityLabel.truncated && identityHover.hovered
                        }
                    }
                }
            }

            Divider {}

            SettingsRow {
                label: "Name"
                description: "Shown in the sidebar."

                TextField {
                    id: nameField

                    // The text is the user's: the account is not called that yet.
                    property bool changed: false

                    // The daemon's name wins, but never over what the user typed.
                    function follow() {
                        const typed = text.trim()
                        if (changed && (typed !== card.name || typed !== card.givenName))
                            return
                        if (text !== card.givenName) {
                            const all = text !== "" && input.selectedText === text
                            text = card.givenName
                            if (all)
                                selectAll()
                        }
                        // Nothing of the user's is left to save.
                        if (changed)
                            card.accounts.typeName(card.accountId, text)
                        changed = false
                    }

                    objectName: "name"
                    Layout.fillWidth: true
                    name: "Name"
                    error: card.nameError
                    Accessible.description: "Shown in the sidebar."
                    onEdited: text => {
                        changed = text !== card.givenName
                        card.accounts.typeName(card.accountId, text)
                    }
                    // Also when the focus only passes by: nothing was typed, nothing is renamed.
                    onCommitted: text => {
                        if (!changed && card.nameError === "")
                            return
                        card.accounts.rename(card.accountId, text)
                        follow()
                    }

                    // Esc gives up the change; without one it goes back, as everywhere.
                    Keys.onShortcutOverride: event => {
                        event.accepted = event.key === Qt.Key_Escape
                            && nameField.text !== card.givenName
                    }
                    Keys.onEscapePressed: event => {
                        event.accepted = nameField.text !== card.givenName
                        if (event.accepted) {
                            nameField.text = card.givenName
                            nameField.changed = false
                            card.accounts.typeName(card.accountId, card.givenName)
                            nameField.selectAll()
                            if (card.nameError !== "")
                                card.accounts.rename(card.accountId, card.givenName)
                        }
                    }
                    Keys.onBacktabPressed: card.passed(-1)

                    Component.onCompleted: text = card.givenName

                    Connections {
                        target: card

                        function onNameChanged() {
                            nameField.follow()
                        }

                        function onGivenNameChanged() {
                            nameField.follow()
                        }
                    }
                }
            }

            Divider {}

            SettingsRow {
                visible: card.folderPath !== ""
                label: "Folder"

                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space2

                    Label {
                        objectName: "cardFolder"
                        Layout.fillWidth: true
                        text: card.folderPath
                        wrapMode: Text.WrapAnywhere
                    }

                    Flow {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        Button {
                            objectName: "cardOpenFolder"
                            text: "Open"
                            Accessible.name: "Open the folder"
                            onClicked: card.accounts.openFolder(card.accountId)
                        }

                        Button {
                            objectName: "cardChooseFolders"
                            text: "Choose folders"
                            onClicked: card.accounts.chooseFolders(card.accountId)
                        }
                    }
                }
            }

            Divider {
                visible: card.folderPath !== ""
            }

            SettingsRow {
                objectName: "cardFiles"
                visible: card.files.title !== ""
                label: "Files"

                GridLayout {
                    Layout.fillWidth: true
                    columns: width < Theme.scaled(Theme.flowWidth) / 2 ? 1 : 3
                    columnSpacing: Theme.space3
                    rowSpacing: Theme.space2

                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 0

                        Label {
                            objectName: "cardFilesTitle"
                            Layout.fillWidth: true
                            words: card.files.title
                            wrapMode: Text.Wrap
                        }

                        Label {
                            objectName: "cardFilesLine"
                            Layout.fillWidth: true
                            visible: text !== ""
                            words: card.files.line
                            textStyle: Theme.Caption
                            tabular: true
                            color: Theme.muted
                            wrapMode: Text.Wrap
                        }
                    }

                    ActionButton {
                        id: filesButton

                        objectName: spec.action
                        onWantedChanged: if (!wanted && activeFocus) card.focusFirst(Qt.OtherFocusReason)
                        spec: card.files.button
                        description: card.files.title + ". " + card.files.line
                        Accessible.name: {
                            switch (spec.action) {
                            case "changeFiles": return "Change how files are kept"
                            case "stopEverything": return "Stop downloading everything"
                            case "showStillOnline": return "Show the files that are still online only"
                            default: return text
                            }
                        }
                        onRequested: action => card.accounts.actOnAccount(card.accountId, action)
                    }

                    // Beside **Show them**: some files could not come, and the rest can still be ended.
                    ActionButton {
                        objectName: "stopBeside"
                        spec: card.files.stop
                        description: filesButton.description
                        Accessible.name: "Stop downloading everything"
                        onWantedChanged: if (!wanted && activeFocus) card.focusFiles(Qt.OtherFocusReason)
                        onRequested: action => card.accounts.actOnAccount(card.accountId, action)
                    }
                }
            }

            Divider {
                visible: card.files.title !== ""
            }

            SettingsRow {
                label: "Storage"

                StorageContent {
                    Layout.fillWidth: true
                    figureStyle: Theme.Body
                    account: card.accountId
                    storage: card.storage
                    onRequested: card.accounts.checkAccount(card.accountId)
                }
            }

            Divider {
                visible: card.trashed !== ""
            }

            SettingsRow {
                visible: card.trashed !== ""
                label: "In " + card.trashName
                description: "Older versions and removed files Asya Drive put there. Asya Drive "
                             + "never empties " + card.trashName + "; emptying it frees the space."

                Label {
                    objectName: "cardTrashed"
                    Layout.fillWidth: true
                    text: card.trashed
                    wrapMode: Text.Wrap
                }
            }

            Divider {}

            Expander {
                id: advanced

                objectName: "cardAdvanced"
                visible: card.changesClient
                Layout.margins: Theme.space2
                text: "Advanced"
                opens: clientRow
            }

            SettingsRow {
                id: clientRow

                visible: card.changesClient && advanced.expanded
                Layout.topMargin: 0
                label: card.googleClient ? "Google client" : "Client ID"

                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space1

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space3

                        Label {
                            id: clientId

                            objectName: "cardClientId"
                            Layout.fillWidth: true
                            text: card.clientId
                            // Google's is long; its start and its end tell which it is.
                            wrapMode: card.googleClient ? Text.NoWrap : Text.WrapAnywhere
                            elide: card.googleClient ? Text.ElideMiddle : Text.ElideNone

                            HoverHandler {
                                id: clientHover
                            }

                            ToolTip {
                                text: card.clientId
                                visible: clientId.truncated && clientHover.hovered
                            }
                        }

                        Button {
                            objectName: "changeClientId"
                            // A client that can't be read is one to give again.
                            enabled: card.clientId !== "" || card.googleClient
                            text: "Change…"
                            Accessible.name: card.googleClient ? "Change the Google client"
                                                               : "Change client ID"
                            onClicked: card.accounts.changeClientId(card.accountId)
                        }
                    }

                    LinkButton {
                        objectName: "clientHelp"
                        visible: card.googleClient
                        text: "How to make one"
                        onClicked: card.accounts.clientHelp(card.accountId)
                    }
                }
            }

            Divider {
                visible: card.changesClient
            }

            Button {
                id: signOut

                objectName: "signOut"
                Layout.margins: Theme.space2
                variant: Button.Quiet
                danger: true
                text: "Sign out"
                Keys.onTabPressed: card.passed(1)
                onClicked: card.accounts.signOut(card.accountId)
            }
        }
    }
}
