// Settings (DESIGN §9): its tab row and the tab that is open.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

FocusScope {
    id: page

    required property QtObject accounts
    // How much of the page's bottom a toast covers.
    property real covered: 0
    // The window's memory, for the title bar's switch; null for none.
    property QtObject memory: null

    // Tab went past the last control of the page.
    signal leftForward()
    signal announced(string text)

    Accessible.role: Accessible.Pane
    Accessible.name: "Settings"

    Component.onCompleted: {
        page.Accessible.announce("Settings")
        page.announced("Settings")
    }

    // Gives the keyboard focus to the tab row.
    function land(reason) {
        tabs.forceActiveFocus(reason)
        return true
    }

    function scrollPage(direction) {
        tab.item?.scrollPage(direction)
    }

    // An account left: the card at `row` takes the focus (DESIGN §9.4, "Afterwards").
    function focusCard(row) {
        tab.item?.focusName?.(row)
    }

    // "Change how files are kept" of the account at `row` (DESIGN §20.5).
    function focusFiles(row) {
        tab.item?.focusFiles?.(row)
    }

    ColumnLayout {
        id: header

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.topMargin: Theme.pagePaddingVertical
        anchors.leftMargin: Theme.pagePaddingHorizontal
        anchors.rightMargin: Theme.pagePaddingHorizontal
        spacing: Theme.space3

        Label {
            Layout.fillWidth: true
            text: "Settings"
            textStyle: Theme.Title
            Accessible.role: Accessible.Heading
        }

        TabBar {
            id: tabs

            objectName: "tabs"
            // In the order of `tabs` in app/src/accounts/view.rs.
            tabs: ["General", "Sync", "Accounts", "About"]
            current: page.accounts.tab
            onChosen: index => page.accounts.showTab(index)
        }

        Rectangle {
            Layout.fillWidth: true
            Layout.topMargin: -header.spacing
            implicitHeight: Theme.lineWidth
            color: Theme.line
        }
    }

    Loader {
        id: tab

        objectName: "tabPage"
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: header.bottom
        anchors.bottom: parent.bottom
        sourceComponent: [general, sync, accountCards, about][page.accounts.tab]
        // Ctrl+Page Down from inside a tab: the focus went with it, and goes on at the tab row.
        onLoaded: {
            if (page.activeFocus && !tabs.activeFocus)
                tabs.forceActiveFocus(Qt.TabFocusReason)
        }
    }

    Component {
        id: general

        GeneralTab {
            accounts: page.accounts
            covered: page.covered
            memory: page.memory
        }
    }

    Component {
        id: sync

        SyncTab {
            accounts: page.accounts
            covered: page.covered
        }
    }

    Component {
        id: accountCards

        AccountCards {
            accounts: page.accounts
            covered: page.covered
            onLeftBackward: tabs.forceActiveFocus(Qt.BacktabFocusReason)
            onLeftForward: page.leftForward()
        }
    }

    Component {
        id: about

        AboutTab {
            accounts: page.accounts
            covered: page.covered
        }
    }
}
