// The sidebar (DESIGN §4.2, §15.4, §22.2): the accounts, below each work account its SharePoint libraries and
// **Add a library**, then **Add account** and **Settings**.
//
// Accounts, libraries and the buttons between them are one list and one stop for Tab. The list's rows are the
// accounts, each with what stands below it; `list.at` says where in its account the keyboard is.
import QtQuick
import io.github.dogusp.AsyaDrive

FocusScope {
    id: sidebar

    required property QtObject accounts
    // `LibrariesView` in app/src/accounts/libraries.rs; nothing where no account has libraries.
    readonly property var libraries: accounts.libraries ?? null
    // The library whose page shows; empty for none.
    readonly property string library: libraries?.shown ?? ""
    // The account a library is being added to; empty for none.
    readonly property string finding: accounts.screen === "addLibrary" ? libraries?.adding ?? "" : ""

    implicitWidth: Theme.sidebarWidth
    Accessible.role: Accessible.Pane
    Accessible.name: "Sidebar"

    readonly property alias count: list.count

    // The keyboard is on an account. (A name of the form `onAccounts` would be a signal handler to QML.)
    readonly property bool atAccounts: list.activeFocus
    // The row of the account that shows, or that was asked for last and is about to.
    readonly property int row: list.currentIndex

    // An account was asked for here, with the keyboard or the mouse.
    signal chosen()

    // Gives the keyboard focus to the account's row.
    function focusAccount(reason) {
        if (list.count === 0) {
            focusAdd(reason)
            return
        }
        if (!list.currentItem)
            list.currentIndex = 0
        list.take(reason)
    }

    function focusAdd(reason) {
        add.forceActiveFocus(reason)
    }

    // The steps before there is an account.
    readonly property bool adding:
        ["services", "googleClient", "addAccount"].includes(accounts.screen)

    // F6: the row of what the page shows.
    function land(reason) {
        if (accounts.screen === "settings")
            settings.forceActiveFocus(reason)
        else if (adding)
            add.forceActiveFocus(reason)
        else
            focusAccount(reason)
    }

    Rectangle {
        anchors.fill: parent
        color: Theme.ground
        bottomLeftRadius: Theme.windowCorner

        Rectangle {
            anchors.right: parent.right
            width: Theme.lineWidth
            height: parent.height
            color: Theme.line
        }
    }

    Label {
        id: heading

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.topMargin: Theme.space5
        anchors.leftMargin: Theme.space3 + Theme.space3
        anchors.rightMargin: Theme.space3
        text: "Accounts"
        textStyle: Theme.Label
        color: Theme.muted
        Accessible.role: Accessible.Heading
    }

    ListView {
        id: list

        objectName: "accountList"
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: heading.bottom
        anchors.topMargin: Theme.space2
        anchors.leftMargin: Theme.space3
        anchors.rightMargin: Theme.space3
        // As tall as its rows while they fit; **Add account** follows the last one.
        height: Math.min(contentHeight, settings.y - Theme.space2 - add.height - Theme.space2 - y)
        model: sidebar.accounts
        spacing: Theme.space1
        boundsBehavior: Flickable.StopAtBounds
        interactive: contentHeight > height
        clip: true
        keyNavigationEnabled: false
        // `show` brings the stop into view, which may be far below its account.
        highlightFollowsCurrentItem: false
        activeFocusOnTab: true
        // Shift+Tab from a row would stop at the list itself, which gives it the row again.
        Keys.onBacktabPressed: list.nextItemInFocusChain(false).forceActiveFocus(Qt.BacktabFocusReason)

        Accessible.role: Accessible.List
        Accessible.name: "Accounts"

        // The row the keyboard is on: the account shown, or the one shown last while Settings
        // or the add-account flow fill the pane.
        readonly property int shown: sidebar.accounts.current
        // Where in that account: empty for the account itself, `addKey`, or the id of a library.
        property string at
        readonly property string addKey: "+"
        readonly property string shownAt: sidebar.finding !== "" ? addKey : sidebar.library
        // `at`, unless what was there is gone: then the account.
        readonly property string spot: (currentItem?.keys ?? []).includes(at) ? at : ""
        onShownChanged: follow()
        onShownAtChanged: follow()
        onCountChanged: follow()
        Component.onCompleted: follow()

        // The page that shows is where the list is.
        function follow() {
            if (shown < 0)
                return
            currentIndex = shown
            at = shownAt
            Qt.callLater(list.settle)
            Qt.callLater(list.show)
        }

        // The stop it is at is the one Tab comes to, and has the keyboard when the list has it.
        function settle() {
            const stop = currentItem?.stop()
            if (!stop)
                return
            stop.focus = true
        }

        // Gives the keyboard to the stop it is at.
        function take(reason) {
            const stop = currentItem?.stop()
            if (!stop)
                return
            stop.forceActiveFocus(reason)
            show()
        }

        // Brings that stop into view: with its libraries an account can be taller than the list.
        function show() {
            positionViewAtIndex(currentIndex, ListView.Contain)
            const stop = currentItem?.stop()
            if (!stop)
                return
            const top = stop.mapToItem(contentItem, 0, 0).y
            const over = top + stop.height - (contentY + height)
            if (over > 0)
                contentY += over
            if (top < contentY)
                contentY = top
        }

        // The stop `step` away from this one, as [row, key]; null at the end.
        function beside(step) {
            const keys = currentItem?.keys ?? [""]
            const now = keys.indexOf(spot) + step
            if (now >= 0 && now < keys.length)
                return [currentIndex, keys[now]]
            const row = currentIndex + step
            if (row < 0 || row >= count)
                return null
            // Its row may not be made yet.
            positionViewAtIndex(row, ListView.Contain)
            const others = itemAtIndex(row)?.keys ?? [""]
            return [row, step > 0 ? others[0] : others[others.length - 1]]
        }

        Keys.onPressed: event => {
            if (event.modifiers & (Qt.ControlModifier | Qt.AltModifier | Qt.ShiftModifier))
                return
            let place = [currentIndex, spot]
            switch (event.key) {
            case Qt.Key_Up:
                place = beside(-1) ?? place
                break
            case Qt.Key_Down:
                place = beside(1) ?? place
                break
            case Qt.Key_Home:
                place = [0, ""]
                break
            case Qt.Key_End:
                positionViewAtIndex(count - 1, ListView.End)
                place = [count - 1, itemAtIndex(count - 1)?.keys.slice(-1)[0] ?? ""]
                break
            case Qt.Key_Left:
            case Qt.Key_Right:
                event.accepted = currentItem?.fold(event.key === Qt.Key_Left) ?? false
                return
            case Qt.Key_Return:
            case Qt.Key_Enter:
                break
            default:
                return
            }
            event.accepted = true
            sidebar.choose(place[0], place[1], Qt.TabFocusReason)
        }

        delegate: FocusScope {
            id: entry

            required property int index
            required property string accountId
            required property string name
            required property string initial
            required property string stateText
            required property string dot
            required property string mark
            required property string spoken

            // What stands below the account: `AccountLibraries` in app/src/accounts/libraries.rs.
            readonly property var below: (sidebar.libraries?.of ?? [])
                .find(one => one.account === accountId) ?? null
            readonly property bool folded: below?.folded ?? false
            readonly property var rows: folded ? [] : below?.rows ?? []
            readonly property bool adds: !folded && (below?.add ?? "") !== ""
            // The stops of the keyboard, from the top.
            readonly property var keys: ["", ...rows.map(library => library.id)]
                .concat(adds ? [list.addKey] : [])
            // The pages an account's or a library's page leads to are about it.
            readonly property bool about: index === sidebar.accounts.current
                && ["account", "folder", "switchOn", "choose", "filesHere", "files", "activity",
                    "conflicts", "stop", "stopFiles"].includes(sidebar.accounts.screen)

            // The control at the list's place; the account where that is gone.
            function stop() {
                const row = keys.indexOf(list.at)
                if (row <= 0)
                    return account
                return row <= rows.length ? libraryRows.itemAt(row - 1) : addLibrary
            }

            // Left goes to the account and hides what is below it, Right shows it or goes in. False when
            // there is nothing to do.
            function fold(away) {
                if (keys.length < 2 && !folded)
                    return false
                const folds = below?.folds ?? false
                if (away) {
                    if (list.spot !== "")
                        sidebar.choose(index, "", Qt.TabFocusReason)
                    if (folds && !folded)
                        sidebar.accounts.foldLibraries(accountId, true)
                } else if (folded) {
                    sidebar.accounts.foldLibraries(accountId, false)
                } else if (list.spot === "") {
                    sidebar.choose(index, keys[1], Qt.TabFocusReason)
                }
                return true
            }

            width: ListView.view.width
            implicitHeight: column.implicitHeight

            // The rows are made anew when their number changes, and the one with the keyboard with them.
            onKeysChanged: if (ListView.isCurrentItem) Qt.callLater(list.settle)

            Column {
                id: column

                width: parent.width
                spacing: Theme.space1

                SidebarRow {
                    id: account

                    objectName: "account" + entry.index
                    width: parent.width
                    focus: true
                    name: entry.name
                    initial: entry.initial
                    // Hidden libraries speak through their account, unless that needs something itself.
                    stateText: entry.below?.state || entry.stateText
                    dot: entry.below?.dot || entry.dot
                    mark: entry.below?.mark || entry.mark
                    spoken: [entry.spoken, entry.below?.spoken ?? ""].filter(part => part).join(", ")
                    selected: entry.about && sidebar.library === ""
                    folds: entry.below?.folds ?? false
                    folded: entry.folded
                    foldText: entry.below?.foldText ?? ""
                    foldName: "toggleLibraries" + entry.index
                    onFoldRequested: sidebar.accounts.foldLibraries(entry.accountId, !entry.folded)
                    // The list is the stop for Tab, and gives the focus to its current row.
                    focusPolicy: Qt.ClickFocus
                    onClicked: sidebar.choose(entry.index, "", Qt.MouseFocusReason)
                }

                Repeater {
                    id: libraryRows

                    model: entry.rows.length

                    LibraryRow {
                        required property int index

                        library: entry.rows[index] ?? null
                        objectName: "library" + ((entry.below?.first ?? 0) + index)
                        x: Theme.libraryIndent
                        width: column.width - Theme.libraryIndent
                        selected: entry.about && library !== null && sidebar.library === library.id
                        focusPolicy: Qt.ClickFocus
                        onClicked: sidebar.choose(entry.index, library.id, Qt.MouseFocusReason)
                    }
                }

                SidebarAction {
                    id: addLibrary

                    objectName: "addLibrary" + entry.index
                    x: Theme.libraryIndent
                    width: column.width - Theme.libraryIndent
                    visible: entry.adds
                    iconName: "plus"
                    text: entry.below?.add ?? ""
                    dashed: true
                    selected: sidebar.finding !== "" && sidebar.finding === entry.accountId
                    focusPolicy: Qt.ClickFocus
                    Accessible.name: entry.below?.addSpoken ?? ""
                    // Reached with the arrow keys it only waits: Enter, Space or a click opens its page.
                    onClicked: {
                        list.currentIndex = entry.index
                        list.at = list.addKey
                        sidebar.chosen()
                        sidebar.accounts.addLibrary(entry.accountId)
                    }
                }
            }
        }
    }

    // Goes to the first library of the account shown.
    function enterLibraries(reason) {
        const first = list.currentItem?.rows[0]
        if (first)
            choose(list.currentIndex, first.id, reason)
        else
            focusAccount(reason)
    }

    // Goes to a stop of the list. An account's and a library's page follows; a button waits for its press.
    function choose(row, key, reason) {
        list.currentIndex = row
        list.at = key
        list.take(reason)
        if (key === list.addKey)
            return
        chosen()
        if (key === "")
            accounts.showAccount(row)
        else
            accounts.showLibrary(key)
    }

    SidebarAction {
        id: add

        objectName: "sidebarAdd"
        anchors.left: list.left
        anchors.right: list.right
        anchors.top: list.bottom
        anchors.topMargin: Theme.space2
        iconName: "plus"
        text: "Add account"
        dashed: true
        selected: sidebar.adding
        onClicked: sidebar.accounts.act("addAccount")
    }

    SidebarAction {
        id: settings

        objectName: "sidebarSettings"
        anchors.left: list.left
        anchors.right: list.right
        anchors.bottom: parent.bottom
        anchors.bottomMargin: Theme.space5
        iconName: "settings"
        text: "Settings"
        shortcut: "Ctrl+,"
        selected: sidebar.accounts.screen === "settings"
        onClicked: sidebar.accounts.act("openSettings")
    }
}
