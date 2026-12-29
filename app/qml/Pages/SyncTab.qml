// Settings › Sync (DESIGN §9.3): so far, the network.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

ScrollArea {
    id: tab

    required property QtObject accounts

    objectName: "sync"
    paddingTop: Theme.space5
    spacing: Theme.space3

    SettingsTrouble {
        accounts: tab.accounts
    }

    Label {
        Layout.fillWidth: true
        visible: tab.accounts.settings.known
        text: "Network"
        textStyle: Theme.Heading
        Accessible.role: Accessible.Heading
    }

    Card {
        Layout.fillWidth: true
        visible: tab.accounts.settings.known

        SwitchRow {
            accounts: tab.accounts
            label: "Pause large transfers on metered networks"
            description: "Files over 10 MB wait for an unmetered network. Small changes still sync."
            setting: tab.accounts.settings.metered
            setsSwitch: "metered"
        }
    }
}
