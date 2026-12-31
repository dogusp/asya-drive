// The main menu (DESIGN §4.6): what belongs to the whole program.
import QtQuick
import io.github.dogusp.AsyaDrive

Menu {
    id: menu

    // `Accounts`, or a stand-in with its shape; null while there are none to act on.
    required property QtObject accounts
    // Without an account there is nothing to set.
    readonly property bool hasAccounts: accounts?.sidebar ?? false

    objectName: "mainMenu"
    name: "Main menu"
    closeKey: Qt.Key_F10

    MenuItem {
        objectName: "menuCheck"
        iconName: "refresh-cw"
        text: "Check again"
        shortcut: "F5"
        // It is the account's page that has something to check.
        enabled: menu.accounts?.screen === "account"
        onTriggered: menu.accounts.act("checkNow")
    }
    MenuSeparator {}
    MenuItem {
        objectName: "menuAdd"
        iconName: "plus"
        text: "Add account"
        shortcut: "Ctrl+N"
        onTriggered: menu.accounts.act("addAccount")
    }
    MenuItem {
        // The work account whose page, or whose library's page, shows; empty for none.
        readonly property string account: menu.accounts?.libraries?.menu ?? ""

        objectName: "menuAddLibrary"
        iconName: "layout-grid"
        text: "Add a library"
        visible: account !== ""
        enabled: visible
        height: visible ? implicitHeight : 0
        onTriggered: menu.accounts.addLibrary(account)
    }
    MenuSeparator {}
    MenuItem {
        objectName: "menuSettings"
        iconName: "settings"
        text: "Settings"
        shortcut: "Ctrl+,"
        enabled: menu.hasAccounts
        onTriggered: menu.accounts.act("openSettings")
    }
    MenuItem {
        objectName: "menuShortcuts"
        iconName: "keyboard"
        text: "Keyboard shortcuts"
        shortcut: "Ctrl+?"
        onTriggered: menu.accounts.act("shortcuts")
    }
    MenuSeparator {}
    MenuItem {
        objectName: "menuAbout"
        iconName: "info"
        text: "About Asya Drive"
        enabled: menu.hasAccounts
        onTriggered: menu.accounts.act("openAbout")
    }
}
