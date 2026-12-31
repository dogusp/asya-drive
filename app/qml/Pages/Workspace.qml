// What the window shows while the daemon runs (DESIGN §4.2): the sidebar, one page in the main
// pane, the open dialog and the toast; and the keys that work everywhere (§15.7).
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

FocusScope {
    id: workspace

    // `Accounts`, or a stand-in with its shape.
    required property QtObject accounts
    // The window was activated a moment ago: dialogs take no key yet.
    property bool keysHeld: false
    // The user hid the sidebar.
    property bool sidebarHidden: false
    // The window's memory, for Settings; null for none.
    property QtObject memory: null

    // The focus would go to the sidebar, which is hidden.
    signal sidebarMissed(int reason)
    // The libraries of the account shown are wanted, and with them the sidebar.
    signal librariesRequested()

    // The first library of the account that shows, once the sidebar is there.
    function showLibraries() {
        sidebar.enterLibraries(Qt.TabFocusReason)
    }

    readonly property bool dialogOpen: accounts.dialog.kind !== ""
    // The page that shows is a library's, below the account of the current row.
    readonly property bool atLibrary: (accounts.libraries?.shown ?? "") !== ""
    readonly property alias pane: pane
    readonly property alias dialog: dialog
    readonly property alias toast: toast

    // Page Up and Page Down scroll the page from wherever nothing else takes them.
    Keys.onPressed: event => {
        if (event.key !== Qt.Key_PageUp && event.key !== Qt.Key_PageDown)
            return
        if (event.modifiers !== Qt.NoModifier || !pane.item?.scrollPage)
            return
        event.accepted = true
        pane.item.scrollPage(event.key === Qt.Key_PageDown ? 1 : -1)
    }

    component Key: Shortcut {
        enabled: !workspace.dialogOpen
        onActivated: workspace.cameBy = Qt.ShortcutFocusReason
    }

    Key {
        sequences: ["Ctrl+,", "Ctrl+Shift+,"]
        onActivated: workspace.accounts.act("openSettings")
    }
    Key {
        sequences: ["Ctrl+N"]
        onActivated: workspace.accounts.act("addAccount")
    }
    Key {
        sequences: ["F5"]
        onActivated: workspace.accounts.act("checkNow")
    }
    Key {
        sequences: ["Ctrl+O"]
        autoRepeat: false
        onActivated: workspace.accounts.act("openFolder")
    }
    Key {
        sequences: ["Esc", "Alt+Left"]
        // Holding Esc closes a dialog, not the page behind it too.
        autoRepeat: false
        onActivated: workspace.accounts.act("back")
    }
    Key {
        sequences: ["Ctrl+Z"]
        autoRepeat: false
        // A text field takes it first, for what was typed.
        enabled: !workspace.dialogOpen && workspace.accounts.toast.button?.action === "undo"
        onActivated: workspace.accounts.act("undo")
    }
    Key {
        sequences: ["Ctrl+?"]
        onActivated: workspace.accounts.act("shortcuts")
    }
    Key {
        sequences: ["F6", "Shift+F6"]
        onActivated: workspace.changeRegion()
    }
    Key {
        sequences: ["Ctrl+PgDown"]
        enabled: !workspace.dialogOpen && workspace.accounts.screen === "settings"
        onActivated: workspace.accounts.showTab(workspace.accounts.tab + 1)
    }
    Key {
        sequences: ["Ctrl+PgUp"]
        enabled: !workspace.dialogOpen && workspace.accounts.screen === "settings"
        onActivated: workspace.accounts.showTab(workspace.accounts.tab - 1)
    }
    Instantiator {
        model: 9

        Shortcut {
            required property int index

            enabled: !workspace.dialogOpen && workspace.accounts.sidebar
            sequence: "Ctrl+" + (index + 1)
            onActivated: {
                if (index >= sidebar.count)
                    return
                // Into the page that shows, or into the one that comes. The sidebar knows first when
                // another account was asked for a moment ago, whose page still comes in between.
                if (index === workspace.accounts.current && index === sidebar.row && !workspace.atLibrary
                        && workspace.accounts.screen === "account")
                    workspace.land(Qt.OtherFocusReason)
                else
                    workspace.landIn(index)
                workspace.accounts.showAccount(index)
            }
        }
    }

    // ---- Focus (DESIGN §15.7) ---------------------------------------------------------------

    // What the pane shows; another account is another page.
    readonly property string place: {
        switch (accounts.screen) {
        case "account": return "account/" + accounts.account.id
        // The step of adding an account; only that has a way back beside **Cancel setup**.
        case "choose": return accounts.choose.back.text !== "" ? "chooseStep" : "choose"
        default: return accounts.screen
        }
    }
    property string placeBefore
    // What the pane showed before the add-account flow.
    property string beforeFlow
    // The next page takes the focus even from the sidebar's list.
    property bool landing: false
    // The account whose page that is. One that was asked for before may still come in between.
    property int landingRow: -1

    // The page of the account in this row takes the focus as soon as it is there.
    function landIn(row) {
        landingRow = row
        landing = true
    }

    onPlaceChanged: Qt.callLater(workspace.arrive)
    // A question comes before the page, which may not come at all.
    onDialogOpenChanged: if (dialogOpen) landing = false
    Component.onCompleted: Qt.callLater(workspace.arrive)

    // The pages of adding an account.
    function inFlow(place) {
        return ["services", "addAccount", "googleClient", "switchOn", "folder", "chooseStep"].includes(place)
    }

    function arrive() {
        if (place === "loading")
            return
        const between = landing && accounts.screen === "account"
            && (accounts.current !== landingRow || atLibrary)
        if (place === placeBefore) {
            // Another page came and went before anybody saw it, and this one was asked for.
            if (landing && !between && !dialogOpen) {
                landing = false
                workspace.land(Qt.OtherFocusReason)
            }
            return
        }
        waits = null
        const from = placeBefore
        placeBefore = place
        // The Folder step belongs to the flow; opened from an account's page it is no flow.
        if (inFlow(place) && !inFlow(from))
            beforeFlow = place === "folder" || place === "chooseStep" || place === "switchOn" ? "" : from
        const asked = landing && !between
        landing = between
        if (dialogOpen)
            return
        if (inFlow(from) && place === beforeFlow
                && sidebar.visible) {
            // The setup was cancelled: back to where it was started.
            sidebar.focusAdd(Qt.OtherFocusReason)
        } else if (from === "" && accounts.screen === "account" && sidebar.visible) {
            sidebar.focusAccount(Qt.OtherFocusReason)
        } else if (asked || !(accounts.screen === "account" && sidebar.atAccounts)) {
            workspace.land(Qt.OtherFocusReason)
        }
    }

    function focusSidebar(reason) {
        if (accounts.sidebar && sidebarHidden)
            sidebarMissed(reason)
        else
            sidebar.focusAccount(reason)
    }

    // How much of the page's bottom the toast covers.
    readonly property real covered: toast.open ? toast.height + Theme.space4 : 0

    // The page's first control, or the account's row where the page has none.
    function land(reason) {
        // Who comes with the mouse needs no ring around the page's heading.
        if (reason === Qt.OtherFocusReason && cameBy === Qt.MouseFocusReason)
            reason = cameBy
        if (pane.item?.land(reason))
            return
        focusSidebar(reason)
        if (accounts.screen === "account" && !accounts.account.ready)
            waits = place
    }

    // The account of this place is still being read, and with it which buttons its page has. The focus
    // waits in the sidebar (or on its button), and goes on to them unless the user went elsewhere.
    property var waits: null
    readonly property bool accountReady: accounts.account.ready
    onAccountReadyChanged: if (accountReady) Qt.callLater(workspace.landWaiting)

    function landWaiting() {
        const waited = waits
        waits = null
        if (waited === place && !dialogOpen && (sidebar.visible ? sidebar.atAccounts : !pane.activeFocus))
            pane.item?.land(Qt.OtherFocusReason)
    }

    function changeRegion() {
        // A page that came a moment ago takes its place first, or it would do so after the key and take the
        // focus back.
        workspace.arrive()
        // A toast that offers something comes first: it does not stay.
        if (toast.action.visible && !toast.action.activeFocus)
            toast.action.forceActiveFocus(Qt.TabFocusReason)
        else if (sidebar.visible && !sidebar.activeFocus)
            sidebar.land(Qt.TabFocusReason)
        else if (pane.item?.enter)
            pane.item.enter(Qt.TabFocusReason)
        else if (!pane.item?.land(Qt.TabFocusReason) && sidebar.visible)
            sidebar.focusAccount(Qt.TabFocusReason)
    }

    // A control that had the focus is gone (a button of a state that ended): the focus is then
    // on nothing the user can see, and moves to where the page starts.
    readonly property Item focusItem: Window.activeFocusItem
    // How the focus came to the control that had it last.
    property int cameBy: Qt.OtherFocusReason

    onFocusItemChanged: {
        if (focusItem?.focusReason !== undefined)
            cameBy = focusItem.focusReason
    }

    // A click on the control that has the focus already moves no focus, so the press itself counts.
    // It lies above everything, and takes nothing from what is below.
    Item {
        anchors.fill: parent
        z: 1

        PointHandler {
            onActiveChanged: if (active) workspace.cameBy = Qt.MouseFocusReason
        }
    }

    readonly property bool astray: {
        // A dialog gives the focus back itself, once it has faded out.
        if (!Window.active || dialogOpen || dialog.visible)
            return false
        // Hiding an item does not take the focus from it.
        if (focusItem !== null && !focusItem.visible)
            return true
        for (let item = pane; item; item = item.parent) {
            if (item === focusItem)
                return true
        }
        return focusItem === null || focusItem === pane.item || focusItem === sidebar
    }
    onAstrayChanged: if (astray) Qt.callLater(workspace.recover)

    function recover() {
        if (dialogOpen)
            return
        if (astray && place === placeBefore)
            land(Qt.OtherFocusReason)
        else if (pane.item?.landLater)
            pane.item.takeFocus()
    }

    Connections {
        target: workspace.accounts

        function onCardFocused(row) {
            // After the dialog gave the focus back.
            Qt.callLater(() => {
                if (!workspace.dialogOpen)
                    pane.item?.focusCard?.(row)
            })
        }

        function onCardFilesFocused(row) {
            // After Settings took its place, whose tab row has the focus first.
            workspace.arrive()
            Qt.callLater(() => {
                if (!workspace.dialogOpen)
                    pane.item?.focusFiles?.(row)
            })
        }
    }

    // ---- What shows -------------------------------------------------------------------------

    Sidebar {
        id: sidebar

        objectName: "sidebar"
        anchors.left: parent.left
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        visible: workspace.accounts.sidebar && !workspace.sidebarHidden
        accounts: workspace.accounts
        // Whoever goes to another account in the list stays there.
        onChosen: workspace.landing = false
    }

    Loader {
        id: pane

        objectName: "pane"
        anchors.left: sidebar.visible ? sidebar.right : parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        focus: true
        sourceComponent: {
            switch (workspace.accounts.screen) {
            case "welcome": return welcome
            case "services": return services
            case "addAccount": return addAccount
            case "googleClient": return googleClient
            case "addLibrary": return addLibrary
            case "switchOn": return switchOn
            case "folder": return folder
            case "choose": return choose
            case "settings": return settings
            case "account": return account
            case "files": return files
            case "filesHere": return filesHere
            case "conflicts": return conflicts
            case "activity":
            case "stopFiles": return list
            case "stop": return stop
            default: return null
            }
        }
        onLoaded: arrival.restart()

        // A page fades in and slides in from the right (DESIGN §13).
        ParallelAnimation {
            id: arrival

            NumberAnimation {
                target: pane.item
                property: "opacity"
                from: 0
                to: 1
                duration: Theme.slow
                easing.type: Theme.easeOut
            }
            NumberAnimation {
                target: pane.item
                property: "x"
                from: Theme.slideDistance
                to: 0
                duration: Theme.slow
                easing.type: Theme.easeOut
            }
        }
    }

    Toast {
        id: toast

        objectName: "toast"
        paneWidth: pane.width
        held: workspace.dialogOpen
        away: !Window.active
        message: workspace.accounts.toast
        onFinished: serial => workspace.accounts.toastShown(serial)
        onKept: (serial, here) => workspace.accounts.toastHeld(serial, here)
        onRequested: action => workspace.accounts.act(action)
        anchors.horizontalCenter: pane.horizontalCenter
        anchors.bottom: pane.bottom
        // Never over the buttons of a bar at the page's bottom.
        anchors.bottomMargin: Theme.space4 + (pane.item?.bottomBar?.height ?? 0)
    }

    AccountDialog {
        id: dialog

        accounts: workspace.accounts
        systemButtons: (workspace.memory?.systemFrame ?? 0) !== 0
        keysHeld: workspace.keysHeld
        // Its button may have left with the state the dialog changed.
        onClosed: Qt.callLater(workspace.recover)
    }

    Component {
        id: welcome

        WelcomePage {
            accounts: workspace.accounts
            covered: workspace.covered
        }
    }

    Component {
        id: addAccount

        SignInPage {
            accounts: workspace.accounts
            covered: workspace.covered
        }
    }

    Component {
        id: services

        ServicesPage {
            accounts: workspace.accounts
            covered: workspace.covered
        }
    }

    Component {
        id: addLibrary

        AddLibraryPage {
            accounts: workspace.accounts
            covered: workspace.covered
        }
    }

    Component {
        id: googleClient

        GoogleClientPage {
            accounts: workspace.accounts
            covered: workspace.covered
        }
    }

    Component {
        id: switchOn

        SwitchOnPage {
            accounts: workspace.accounts
            covered: workspace.covered
        }
    }

    Component {
        id: folder

        FolderPage {
            accounts: workspace.accounts
            covered: workspace.covered
        }
    }

    Component {
        id: choose

        ChoosePage {
            accounts: workspace.accounts
            covered: workspace.covered
        }
    }

    Component {
        id: account

        AccountPage {
            accounts: workspace.accounts
            covered: workspace.covered
            sidebarHidden: workspace.sidebarHidden
            onLibrariesRequested: workspace.librariesRequested()
        }
    }

    // Its own, so that it opens anew when the list of what was done leads to it.
    Component {
        id: files

        ListPage {
            accounts: workspace.accounts
            covered: workspace.covered
        }
    }

    Component {
        id: filesHere

        FilesHerePage {
            accounts: workspace.accounts
            covered: workspace.covered
        }
    }

    // As well: the list of what was done leads to it, too.
    Component {
        id: conflicts

        ListPage {
            accounts: workspace.accounts
            covered: workspace.covered
        }
    }

    Component {
        id: list

        ListPage {
            accounts: workspace.accounts
            covered: workspace.covered
        }
    }

    Component {
        id: stop

        SafetyPage {
            accounts: workspace.accounts
            covered: workspace.covered
            keysHeld: workspace.keysHeld
        }
    }

    Component {
        id: settings

        SettingsPage {
            accounts: workspace.accounts
            covered: workspace.covered
            memory: workspace.memory
            onLeftForward: workspace.focusSidebar(Qt.TabFocusReason)
        }
    }
}
