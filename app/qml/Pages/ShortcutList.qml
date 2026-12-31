// The keyboard shortcuts this version has (DESIGN §15.7), for the dialog Ctrl+? opens.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

ColumnLayout {
    id: list

    // Where the window buttons are the system's, which Tab does not reach (a Mac).
    property bool systemButtons: false

    readonly property var groups: [
        { name: "General", shortcuts: [
            ["Settings", "Ctrl+,"],
            ["Keyboard shortcuts", "Ctrl+?"],
            ["Main menu", "F10"],
            ["Show or hide the sidebar", "F9"],
            ["Move between the sidebar and the page", "F6"],
            ["Back", "Esc"],
            ["Undo, while a message offers it", "Ctrl+Z"],
            ["Close the window", "Ctrl+W"],
        ].concat(systemButtons ? [
            ["Minimise the window", "Ctrl+M"],
            ["Full screen, and back", "Meta+Ctrl+F"],
        ] : []) },
        { name: "Accounts", shortcuts: [
            ["Add account", "Ctrl+N"],
            ["Show account 1 to 9", "Ctrl+1 … Ctrl+9"],
            ["Check again", "F5"],
            ["Open the account's folder", "Ctrl+O"],
        ] },
        { name: "Long lists", shortcuts: [
            ["Next row, previous row", "Down, Up"],
            ["Further down, further up", "Page Down, Page Up"],
            ["First row, last row", "Home, End"],
        ] },
        { name: "Choose folders", shortcuts: [
            ["Check or uncheck the folder", "Space"],
            ["Open or close it", "Enter"],
            ["Open it, or go into it", "Right"],
            ["Close it, or go to the folder it is in", "Left"],
            ["Open all the folders beside it", "*"],
            ["Go to a folder", "its first letters"],
            ["Apply, or start syncing", "Ctrl+Enter"],
        ] },
        { name: "Settings", shortcuts: [
            ["Next tab, previous tab", "Ctrl+Page Down, Ctrl+Page Up"],
        ] },
    ]

    spacing: Theme.space3

    Repeater {
        model: list.groups

        ColumnLayout {
            id: group

            required property var modelData

            Layout.fillWidth: true
            spacing: 0

            Label {
                text: group.modelData.name
                textStyle: Theme.Heading
                Accessible.role: Accessible.Heading
            }

            Repeater {
                model: group.modelData.shortcuts

                RowLayout {
                    id: line

                    required property var modelData

                    Layout.fillWidth: true
                    Layout.minimumHeight: Theme.scaled(Theme.rowHeightCompact)
                    spacing: Theme.space4
                    Accessible.role: Accessible.StaticText
                    Accessible.name: modelData[0] + ": " + Theme.keys(modelData[1])

                    Label {
                        Layout.fillWidth: true
                        text: line.modelData[0]
                        wrapMode: Text.Wrap
                        Accessible.ignored: true
                    }

                    Label {
                        Layout.maximumWidth: Theme.dialogWidth / 2
                        text: Theme.keys(line.modelData[1])
                        textStyle: Theme.Small
                        tabular: true
                        color: Theme.textSoft
                        wrapMode: Text.Wrap
                        horizontalAlignment: Text.AlignRight
                        Accessible.ignored: true
                    }
                }
            }
        }
    }
}
