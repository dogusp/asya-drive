// Adding a SharePoint library to a work account (DESIGN §22.3): one field for a site's name or an address, and the
// sites and libraries that were found. What is typed and pressed goes to the Rust side, which says what shows.
//
// The list is one stop for Tab, with Up and Down inside; Down goes into it from the field, and Up from its first
// row back.
import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

FocusScope {
    id: page

    required property QtObject accounts
    // `FindView` in app/src/accounts/libraries.rs.
    readonly property var find: accounts.sites
    // The rows: a list model whose role `entry` is a `SiteEntry`, which keeps the rows that stay.
    property var rows: RowList {}
    // How much of the page a toast covers, above the bar at the bottom.
    property real covered: 0
    readonly property alias bottomBar: bar
    readonly property alias view: view
    readonly property bool compact: card.width < Theme.scaled(Theme.flowWidth)
    // The keyboard is in the list.
    readonly property bool inRows: view.currentItem?.activeFocus ?? false

    Accessible.role: Accessible.Pane
    Accessible.name: find.title

    // Sent with every announcement, as it is made.
    signal announced(string text)

    function say(text) {
        page.Accessible.announce(text)
        page.announced(text)
    }

    // The page by its name as it opens, then the Rust side's news, once each: how many sites there are once a
    // search has rested, what an address leads to, the permission.
    property int newsHeard: 0

    Component.onCompleted: {
        newsHeard = find.newsSerial
        field.text = find.typed
        settle()
        Qt.callLater(page.open)
    }
    onFindChanged: Qt.callLater(page.announce)

    function open() {
        if (page.parent)
            page.say(find.title + ". " + find.body)
    }

    function announce() {
        if (!page.parent || find.newsSerial === newsHeard)
            return
        newsHeard = find.newsSerial
        if (find.news !== "")
            page.say(find.news)
    }

    // ---- Focus and the keyboard -------------------------------------------------------------

    // The field, also after the permission; without it what helps, or the way out.
    function land(reason) {
        const stop = field.input.enabled ? field.input
            : (stateButton.visible ? stateButton : bar.cancelButton)
        stop.forceActiveFocus(reason)
        return true
    }

    function scrollPage(direction) {
        if (inRows)
            go(target(view.currentIndex, direction * Theme.treeMinRows))
        else
            scroller.scrollPage(direction)
    }

    // The row `by` rows further that the keyboard can come to, the last such row on the way when there are
    // fewer; -1 for none.
    function target(from, by) {
        const step = by > 0 ? 1 : -1
        let found = -1
        let left = Math.abs(by)
        for (let row = from + step; row >= 0 && row < view.count && left > 0; row += step) {
            if (entryAt(row)?.kind === "heading")
                continue
            found = row
            left -= 1
        }
        return found
    }

    // A row's entry, whether or not the row is made.
    function entryAt(row) {
        const made = view.itemAtIndex(row)
        if (made)
            return made.entry
        view.positionViewAtIndex(row, ListView.Contain)
        return view.itemAtIndex(row)?.entry ?? null
    }

    function go(row) {
        if (row < 0)
            return
        view.currentIndex = row
        view.positionViewAtIndex(row, ListView.Contain)
        view.currentItem?.take(Qt.TabFocusReason)
    }

    // There is a current row, where Tab comes to, while there are any.
    function settle() {
        if (view.count === 0)
            view.currentIndex = -1
        else if (view.currentIndex < 0 || view.currentItem?.entry.kind === "heading")
            view.currentIndex = target(-1, 1)
    }

    function walk(event) {
        const at = view.currentIndex
        const entry = view.currentItem?.entry ?? null
        switch (event.key) {
        case Qt.Key_Up: {
            const to = target(at, -1)
            if (to < 0)
                field.input.forceActiveFocus(Qt.TabFocusReason)
            else
                go(to)
            return true
        }
        case Qt.Key_Down:
            go(target(at, 1))
            return true
        case Qt.Key_Home:
            go(target(-1, 1))
            return true
        case Qt.Key_End:
            go(target(view.count, -1))
            return true
        case Qt.Key_Right:
            if (entry?.opens && !entry.opened)
                accounts.pressRow(entry.key)
            return true
        case Qt.Key_Left: {
            // From one of its libraries to the site, which it closes.
            let row = at
            while (row > 0 && entryAt(row)?.child)
                row -= 1
            const site = entryAt(row)
            if (row !== at)
                go(row)
            if (site?.opens && site.opened)
                accounts.pressRow(site.key)
            return true
        }
        }
        return false
    }

    // The rows changed: those that stay keep their place, and the keyboard with them.
    Connections {
        target: page.accounts
        ignoreUnknownSignals: true

        function onRowsChanged() {
            page.rows.refresh()
        }
    }

    // ---- What is typed ----------------------------------------------------------------------

    // The words are sent once the typing rests, an address and Enter at once.
    Timer {
        id: rest

        interval: Theme.searchDelay
        onTriggered: page.send(false)
    }

    function send(sure) {
        rest.stop()
        accounts.typeSite(field.text, sure)
    }

    // ---- What shows -------------------------------------------------------------------------

    ScrollArea {
        id: scroller

        objectName: "scroller"
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.bottom: bar.top
        columnWidth: Theme.dialogWidthLarge
        paddingBottom: Theme.space4
        covered: page.covered

        ColumnLayout {
            id: above

            Layout.fillWidth: true
            spacing: Theme.space4

            ColumnLayout {
                Layout.fillWidth: true
                spacing: Theme.space1

                Label {
                    objectName: "findTitle"
                    Layout.fillWidth: true
                    text: page.find.title
                    textStyle: Theme.Title
                    wrapMode: Text.Wrap
                    Accessible.role: Accessible.Heading
                }

                Label {
                    objectName: "findBody"
                    Layout.fillWidth: true
                    words: page.find.body
                    color: Theme.textSoft
                    wrapMode: Text.Wrap
                }
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: Theme.space2

                Label {
                    text: "Find a site"
                    strong: true
                    Accessible.ignored: true
                }

                TextField {
                    id: field

                    objectName: "librarySearch"
                    Layout.fillWidth: true
                    focus: true
                    name: "Find a site"
                    placeholder: "Site name, or paste its address"
                    iconName: "search"
                    busy: page.find.searching
                    clearText: "Clear"
                    clearName: "librarySearchClear"
                    enabled: page.find.usable
                    description: page.find.line
                    onEdited: text => {
                        if (page.accounts.isSiteAddress(text) || text === "")
                            page.send(false)
                        else
                            rest.restart()
                    }
                    onAccepted: page.send(true)
                    onCleared: page.send(false)
                    // Esc empties the field first; without anything in it, it leaves the page.
                    Keys.onShortcutOverride: event => {
                        event.accepted = event.key === Qt.Key_Escape && field.text !== ""
                    }
                    Keys.onEscapePressed: event => {
                        event.accepted = field.text !== ""
                        if (event.accepted) {
                            field.input.clear()
                            page.send(false)
                        }
                    }
                    Keys.onDownPressed: {
                        // Down comes to the row Tab comes to.
                        if (view.count > 0)
                            page.go(view.currentIndex)
                    }
                }

                // What an address leads to, when that is no row.
                Label {
                    objectName: "libraryAddressLine"
                    Layout.fillWidth: true
                    visible: text !== ""
                    words: page.find.line
                    textStyle: Theme.Small
                    color: Theme.textSoft
                    wrapMode: Text.Wrap
                    // The field has it as its description.
                    Accessible.ignored: true
                }
            }

            PermissionCard {
                objectName: "sitesPermission"
                Layout.fillWidth: true
                accounts: page.accounts
                permission: page.find.permission
            }
        }

        Rectangle {
            id: card

            readonly property real room: scroller.height - scroller.paddingTop - scroller.paddingBottom
                - scroller.covered - above.implicitHeight - scroller.spacing
                - (inPlace.visible ? inPlace.implicitHeight + scroller.spacing : 0)

            objectName: "sitesCard"
            Layout.fillWidth: true
            // As tall as its rows, or what the rest of the page leaves. Where that is too little, the page scrolls.
            // Never without height, in which no row would be made to tell how tall they are.
            Layout.preferredHeight: Math.min(
                Math.max(view.contentHeight, Theme.scaled(Theme.siteRow)) + 2 * Theme.lineWidth,
                Math.max(room, Theme.treeMinRows * Theme.scaled(Theme.siteRow)))
            visible: view.count > 0
            radius: Theme.radiusCard
            color: Theme.surface
            border.color: Theme.line
            border.width: Theme.lineWidth

            ListView {
                id: view

                objectName: "siteList"
                anchors.fill: parent
                anchors.margins: Theme.lineWidth
                model: page.rows
                currentIndex: -1
                activeFocusOnTab: false
                boundsBehavior: Flickable.StopAtBounds
                interactive: contentHeight > height
                clip: true
                keyNavigationEnabled: false
                highlightFollowsCurrentItem: false
                onCountChanged: {
                    Qt.callLater(page.settle)
                    reporting.start()
                }
                onContentYChanged: reporting.start()
                onHeightChanged: reporting.start()
                T.ScrollBar.vertical: ScrollBar {}

                Accessible.role: Accessible.List
                Accessible.name: "Sites"

                Keys.onPressed: event => {
                    if (!(event.modifiers & (Qt.ControlModifier | Qt.AltModifier | Qt.ShiftModifier
                                             | Qt.MetaModifier)))
                        event.accepted = page.walk(event)
                }

                delegate: SiteRow {
                    objectName: (entry.child ? "siteLibrary" : "site") + index
                    width: ListView.view.width
                    current: ListView.isCurrentItem
                    compact: page.compact
                    dimmed: page.find.dimmed
                    onChosen: view.currentIndex = index
                    onPressed: page.accounts.pressRow(entry.key)
                }
            }

            // The second lines are read for the rows in sight, and more rows as the end comes near.
            Timer {
                id: reporting

                interval: Theme.fast
                onTriggered: {
                    if (view.count === 0)
                        return
                    const x = view.width / 2
                    const first = view.indexAt(x, view.contentY + 1)
                    const last = view.indexAt(x, view.contentY + view.height - 1)
                    page.accounts.seen(Math.max(0, first), last >= 0 ? last : view.count - 1)
                }
            }
        }

        // What stands in the place of the rows, or under them while more are read.
        ColumnLayout {
            id: inPlace

            objectName: "sitesState"
            Layout.fillWidth: true
            visible: page.find.state.text !== ""
            spacing: Theme.space2

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space3

                Spinner {
                    visible: page.find.state.spinner
                    size: Theme.spinnerSmall
                }

                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space1

                    Label {
                        objectName: "stateTitle"
                        Layout.fillWidth: true
                        visible: text !== ""
                        text: page.find.state.title
                        textStyle: Theme.Heading
                        wrapMode: Text.Wrap
                    }

                    Label {
                        objectName: "stateText"
                        Layout.fillWidth: true
                        words: page.find.state.text
                        color: Theme.muted
                        wrapMode: Text.Wrap
                    }
                }
            }

            ActionButton {
                id: stateButton

                objectName: "sitesRetry"
                Layout.alignment: Qt.AlignLeft
                spec: page.find.state.button
                onRequested: action => page.accounts.act(action)
            }

            DetailsSection {
                Layout.fillWidth: true
                accounts: page.accounts
                details: page.find.state.details
            }
        }
    }

    FlowBar {
        id: bar

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        // No setup exists yet.
        cancel: ({ text: "Cancel", action: "back", busy: false })
        onRequested: action => page.accounts.act(action)
    }
}
