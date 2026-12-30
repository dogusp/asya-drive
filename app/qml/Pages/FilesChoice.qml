// How files are to be kept (DESIGN §20.2): the choice on the Folder step. Up and Down go from one way to the
// other and choose it, as in every radio group; Tab leaves the group.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

ColumnLayout {
    id: group

    required property QtObject accounts
    // `ChoiceView` in app/src/accounts/view.rs.
    required property var files

    spacing: Theme.space2

    // Gives the keyboard to the way that holds.
    function land(reason) {
        (whenOpened.on ? whenOpened : everything).forceActiveFocus(reason)
    }

    // The keyboard comes to `row`, and chooses it where that is possible.
    function go(row) {
        row.forceActiveFocus(Qt.TabFocusReason)
        row.choose()
    }

    Label {
        id: heading

        words: "How should files be kept?"
        strong: true
        Accessible.ignored: true
    }

    ColumnLayout {
        objectName: "filesChoice"
        Layout.fillWidth: true
        spacing: Theme.space2
        enabled: !group.files.held
        Accessible.role: Accessible.Grouping
        Accessible.name: heading.words

        ChoiceRow {
            id: whenOpened

            objectName: "filesWhenOpened"
            Layout.fillWidth: true
            text: group.files.whenOpened.title
            description: group.files.whenOpened.text
            descriptionName: possible ? "filesMeaning" : "filesReason"
            on: group.files.whenOpened.selected
            possible: group.files.whenOpened.enabled
            onChosen: group.accounts.act("downloadWhenOpened")
            Keys.onDownPressed: group.go(everything)
            Keys.onUpPressed: group.go(everything)
        }

        ChoiceRow {
            id: everything

            objectName: "filesEverything"
            Layout.fillWidth: true
            text: group.files.everything.title
            description: group.files.everything.text
            on: group.files.everything.selected
            // From the one that can't be had, Tab leaves the group as well.
            stops: on && !whenOpened.activeFocus
            possible: group.files.everything.enabled
            onChosen: group.accounts.act("keepEverything")
            Keys.onDownPressed: group.go(whenOpened)
            Keys.onUpPressed: group.go(whenOpened)
        }
    }

    CommandBox {
        objectName: "filesCommand"
        Layout.fillWidth: true
        visible: command !== ""
        command: group.files.command
        onCopyRequested: group.accounts.act("copyFilesCommand")
    }

    ActionButton {
        objectName: "filesRetry"
        // It goes with its press, as the folder is looked at again: the way that holds takes the keyboard.
        onWantedChanged: if (!wanted && activeFocus) Qt.callLater(group.land, Qt.OtherFocusReason)
        Layout.alignment: Qt.AlignLeft
        enabled: !group.files.held
        spec: group.files.retry
        onRequested: action => group.accounts.act(action)
    }

    DetailsSection {
        Layout.fillWidth: true
        accounts: group.accounts
        details: group.files.details
    }
}
