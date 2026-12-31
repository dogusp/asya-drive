// One SharePoint library in Settings › Accounts, under its account's card (DESIGN §22.9): its folder, how its files are
// kept, what is in the trash of this computer, and **Stop syncing…**.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

Rectangle {
    id: card

    required property QtObject accounts
    // `Row::card_record` in app/src/accounts/view.rs.
    required property var library
    // The list can lose it a moment before the card goes.
    readonly property var shown: library ?? ({ id: "", name: "", identity: "", folder: "", trash: "", trashed: "",
                                              files: { title: "", line: "", stop: nothing, button: nothing } })
    readonly property var nothing: ({ text: "", action: "", busy: false })
    readonly property string libraryId: shown.id
    property bool told: false

    function tell() {
        if (libraryId !== "")
            accounts.cardShown(libraryId)
    }

    // Tab on its last control; accepted, somebody else places the focus.
    signal passedOn(var event)

    function focusLast(reason) {
        stop.forceActiveFocus(reason)
    }

    implicitHeight: column.implicitHeight
    color: Theme.surface
    radius: Theme.radiusCard
    border.color: Theme.line
    border.width: Theme.lineWidth
    Accessible.role: Accessible.Grouping
    Accessible.name: shown.name

    // What of it isn't known yet is asked for, also when the card is another library's by now.
    Component.onCompleted: {
        told = true
        tell()
    }
    onLibraryIdChanged: if (told) tell()

    component Divider: Rectangle {
        Layout.fillWidth: true
        implicitHeight: Theme.lineWidth
        color: Theme.divider
    }

    ColumnLayout {
        id: column

        width: parent.width
        spacing: 0

        RowLayout {
            Layout.fillWidth: true
            Layout.margins: Theme.space4
            spacing: Theme.space3

            LibraryMark {}

            ColumnLayout {
                Layout.fillWidth: true
                spacing: 0

                Label {
                    objectName: "libraryName"
                    Layout.fillWidth: true
                    text: card.shown.name
                    textStyle: Theme.Heading
                    wrapMode: Text.Wrap
                    Accessible.role: Accessible.Heading
                }

                Label {
                    Layout.fillWidth: true
                    text: card.shown.identity
                    textStyle: Theme.Caption
                    color: Theme.muted
                    elide: Text.ElideRight
                }
            }
        }

        Divider {
            visible: folderRow.visible
        }

        CardRow {
            id: folderRow

            sheetWidth: card.width
            visible: card.shown.folder !== ""
            label: "Folder"

            ColumnLayout {
                Layout.fillWidth: true
                spacing: Theme.space2

                Label {
                    objectName: "libraryFolder"
                    Layout.fillWidth: true
                    text: card.shown.folder
                    wrapMode: Text.WrapAnywhere
                }

                Flow {
                    Layout.fillWidth: true
                    spacing: Theme.space2

                    Button {
                        objectName: "libraryOpenFolder"
                        text: "Open"
                        Accessible.name: "Open the folder of " + card.shown.name
                        onClicked: card.accounts.openFolder(card.shown.id)
                    }

                    Button {
                        objectName: "libraryChooseFolders"
                        text: "Choose folders"
                        Accessible.name: "Choose folders of " + card.shown.name
                        onClicked: card.accounts.chooseFolders(card.shown.id)
                    }
                }
            }
        }

        Divider {
            visible: filesRow.visible
        }

        CardRow {
            id: filesRow

            objectName: "libraryFiles"
            sheetWidth: card.width
            visible: card.shown.files.title !== ""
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
                        Layout.fillWidth: true
                        words: card.shown.files.title
                        wrapMode: Text.Wrap
                    }

                    Label {
                        Layout.fillWidth: true
                        visible: text !== ""
                        words: card.shown.files.line
                        textStyle: Theme.Caption
                        tabular: true
                        color: Theme.muted
                        wrapMode: Text.Wrap
                    }
                }

                ActionButton {
                    id: filesButton

                    objectName: spec.action
                    spec: card.shown.files.button
                    description: card.shown.name + ". " + card.shown.files.title + ". " + card.shown.files.line
                    onWantedChanged: if (!wanted && activeFocus) stop.forceActiveFocus(Qt.OtherFocusReason)
                    onRequested: action => card.accounts.actOnAccount(card.shown.id, action)
                }

                // Beside **Show them**: some files could not come, and the rest can still be ended.
                ActionButton {
                    objectName: "stopBeside"
                    spec: card.shown.files.stop
                    description: filesButton.description
                    onWantedChanged: if (!wanted && activeFocus) stop.forceActiveFocus(Qt.OtherFocusReason)
                    onRequested: action => card.accounts.actOnAccount(card.shown.id, action)
                }
            }
        }

        Divider {
            visible: trashRow.visible
        }

        CardRow {
            id: trashRow

            sheetWidth: card.width
            visible: card.shown.trashed !== ""
            label: "In " + card.shown.trash
            description: "Older versions and removed files Asya Drive put there. Asya Drive never empties "
                         + card.shown.trash + "; emptying it frees the space."

            Label {
                objectName: "libraryTrashed"
                Layout.fillWidth: true
                text: card.shown.trashed
                wrapMode: Text.Wrap
            }
        }

        Divider {}

        // Nothing is deleted anywhere by it, so it isn't red.
        Button {
            id: stop

            objectName: "stopLibrary"
            Layout.margins: Theme.space2
            variant: Button.Quiet
            text: "Stop syncing…"
            Accessible.name: "Stop syncing " + card.shown.name
            Keys.onTabPressed: event => card.passedOn(event)
            onClicked: card.accounts.actOnAccount(card.shown.id, "stopLibrary")
        }
    }
}
