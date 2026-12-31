// Settings › General (DESIGN §9.2).
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

ScrollArea {
    id: tab

    required property QtObject accounts
    readonly property var settings: accounts.settings
    // The window's memory; null for none.
    property QtObject memory: null
    // macOS has no tray; its icons are in the menu bar.
    property bool hasMenuBar: Qt.platform.os === "osx"

    objectName: "general"
    paddingTop: Theme.space5
    spacing: Theme.space5

    component Divider: Rectangle {
        Layout.fillWidth: true
        implicitHeight: Theme.lineWidth
        color: Theme.divider
    }

    SettingsTrouble {
        accounts: tab.accounts
    }

    Card {
        Layout.fillWidth: true
        visible: tab.settings.known

        SwitchRow {
            accounts: tab.accounts
            label: "Start Asya Drive when you log in"
            description: "Keeps your files in step after you close this window."
            setting: tab.settings.login
            setsSwitch: "login"
        }

        // What it means for files that download when they are opened (DESIGN §20.2).
        Label {
            objectName: "loginFiles"
            Layout.fillWidth: true
            Layout.bottomMargin: Theme.space2
            visible: text !== ""
            words: tab.settings.loginFiles ?? ""
            textStyle: Theme.Caption
            color: Theme.muted
            wrapMode: Text.Wrap
        }

        Divider {}

        SwitchRow {
            accounts: tab.accounts
            label: tab.hasMenuBar ? "Show in the menu bar" : "Show in the system tray"
            description: (tab.hasMenuBar ? "" : "Where your desktop has a tray. ") + "The window and notifications always work."
            setting: tab.settings.tray
            setsSwitch: "tray"
        }

        Divider {}

        SettingRow {
            id: appearanceRow

            accounts: tab.accounts
            label: "Appearance"
            onWordsClicked: appearance.forceActiveFocus(Qt.MouseFocusReason)

            ComboBox {
                id: appearance

                objectName: "appearance"
                name: appearanceRow.label
                // In the order of `Theme.Choice`.
                model: ["Follow system", "Light", "Dark"]
                current: tab.settings.appearance
                placeholder: "Not known"
                onChosen: index => tab.accounts.chooseAppearance(index)
            }
        }

        Divider {
            visible: titleBarRow.visible
        }

        // The window's own setting; the desktop may have no title bar to offer (GNOME on Wayland).
        SettingRow {
            id: titleBarRow

            objectName: "titleBarRow"
            accounts: tab.accounts
            visible: tab.memory?.desktopBarOffered ?? false
            label: "Use the desktop's title bar"
            description: "Its frame and buttons in place of Asya Drive's own."
            onWordsClicked: titleBar.flip()

            Switch {
                id: titleBar

                objectName: "desktopBar"
                name: titleBarRow.label
                description: titleBarRow.spoken
                on: tab.memory?.desktopBar ?? false
                onTurned: on => tab.memory.useDesktopBar(on)
            }
        }
    }

    Card {
        Layout.fillWidth: true
        visible: tab.settings.known || tab.settings.trouble !== ""

        SettingRow {
            id: quitRow

            accounts: tab.accounts
            label: "Quit Asya Drive"
            description: ["Stops syncing and closes this window until you open Asya Drive or log in again.",
                          tab.settings.quitFiles ?? ""].filter(part => part).join(" ")

            Button {
                objectName: "quit"
                text: tab.settings.quit.text
                busy: tab.settings.quit.busy
                Accessible.name: quitRow.label
                description: quitRow.spoken
                onClicked: tab.accounts.act(tab.settings.quit.action)
            }
        }
    }
}
