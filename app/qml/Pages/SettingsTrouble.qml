// In place of settings that could not be read (DESIGN §9.1): why, and the way on. Nothing is shown
// as off that is only not known.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

ColumnLayout {
    id: trouble

    required property QtObject accounts
    readonly property var settings: accounts.settings

    Layout.fillWidth: true
    visible: !settings.known && settings.trouble !== ""
    spacing: Theme.space3

    Label {
        objectName: "settingsTrouble"
        Layout.fillWidth: true
        words: trouble.settings.trouble
        color: Theme.textSoft
        wrapMode: Text.Wrap
    }

    ActionButton {
        objectName: "readSettings"
        Layout.alignment: Qt.AlignLeft
        spec: trouble.settings.retry
        onRequested: action => trouble.accounts.act(action)
    }

    DetailsSection {
        Layout.fillWidth: true
        accounts: trouble.accounts
        details: trouble.settings.details
    }
}
