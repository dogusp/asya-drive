// The page of a long list: the files that can't sync (DESIGN §10.6), those that changed in two places
// (§10.1), everything that was done (§5.1), and all the files of a safety stop (§6). The Rust side holds
// only the rows around the reader; this page tells it which are on screen, and takes the new rows without
// moving the others.
//
// The list has one current row, where Tab comes to. The arrow keys, Home, End, Page Up and Page Down
// walk from row to row from anywhere on the page but its top bar.
import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

FocusScope {
    id: page

    required property QtObject accounts
    // The rows: a list model with `refresh` and `step` (app/src/bridge/row_list.rs).
    property QtObject rows: RowList {}
    // `ListView` in app/src/accounts/view.rs.
    readonly property var list: accounts.list
    // How much of the page's bottom a toast covers.
    property real covered: 0
    readonly property bool compact: width - 2 * Theme.pagePaddingHorizontal
                                    < Theme.scaled(Theme.flowWidth)
    readonly property alias view: view
    // The keyboard went to the row the page was opened for.
    property bool started: false
    // Rows on screen have just moved: for a moment a click may be meant for another one. In a list that
    // never rests it is not so for good.
    readonly property bool guarded: moving.running && most.running
    // The rows have not come to rest since the last of those moves.
    readonly property bool unsettled: moving.running
    // How long the list has to rest, and how long clicks wait for that at most.
    property int resting: Theme.keyGuard
    property int longest: Theme.guardMost
    // What a click may never do to the wrong file, however long the list is restless: the drive's document
    // goes to the trash without a question, and a version of a file does too.
    readonly property var decisive: ["binDocument", "keepDriveVersion", "keepHereVersion"]
    // The keyboard is on a row or one of its buttons.
    readonly property bool inRows: view.currentItem?.activeFocus ?? false

    Accessible.role: Accessible.Pane
    Accessible.name: list.caption + ": " + list.title

    // Sent with every announcement, as it is made.
    signal announced(string text)

    function say(text) {
        page.Accessible.announce(text)
        page.announced(text)
    }

    // The page by its name as it opens, then what a list that is empty or can't be read says, and
    // the Rust side's news, once each.
    property int newsHeard: 0
    property string said

    Component.onCompleted: {
        newsHeard = list.newsSerial
        settle()
        Qt.callLater(page.open)
    }
    onListChanged: Qt.callLater(page.announce)

    function open() {
        if (!page.parent)
            return
        page.say([page.Accessible.name, list.body].filter(part => part).join(". "))
        announce()
        reporting.start()
    }

    function announce() {
        if (!page.parent)
            return
        if (list.newsSerial !== newsHeard) {
            newsHeard = list.newsSerial
            if (list.news !== "")
                page.say(list.news)
        }
        if (list.emptyTitle !== said) {
            said = list.emptyTitle
            if (said !== "")
                page.say(said + ". " + list.emptyText)
        }
    }

    // ---- Focus and the keyboard -------------------------------------------------------------

    // Gives the keyboard focus to the row it was on, else to the page's heading.
    function land(reason) {
        if (inRows)
            view.currentItem.take(Qt.TabFocusReason)
        else
            toHeading(reason)
        toStart()
        return true
    }

    // Opened for one row, the page starts there, once. Who has gone elsewhere meanwhile stays there.
    function toStart() {
        if (started || list.start < 0 || list.start >= view.count
                || !(view.headerItem?.heading.activeFocus ?? false))
            return
        started = true
        go(list.start)
    }

    function enter(reason) {
        land(reason)
    }

    // The page stands at its beginning, until the reader or the keyboard goes on from there.
    property bool begins: true

    function toBeginning() {
        if (!page.parent || !begins)
            return
        view.forceLayout()
        view.positionViewAtBeginning()
    }

    function toHeading(reason) {
        begins = true
        view.positionViewAtBeginning()
        const heading = view.headerItem?.heading
        if (!heading)
            return
        heading.byMouse = reason === Qt.MouseFocusReason
        heading.forceActiveFocus(reason)
    }

    function go(row) {
        view.currentIndex = row
        view.currentItem?.take(Qt.TabFocusReason)
        page.show(row)
    }

    // Brings the row into view, clear of a toast.
    function show(row) {
        begins = false
        view.positionViewAtIndex(row, ListView.Contain)
        page.reveal(view.itemAtIndex(row))
        following = true
    }

    // Scrolls until `item`, a row or something in one, is in view and clear of a toast. Of what is taller
    // than that the top shows.
    function reveal(item) {
        if (!item)
            return
        const top = item.mapToItem(view.contentItem, 0, 0).y
        const under = top + item.height - (view.contentY + view.height - page.covered)
        if (under > 0 || top < view.contentY)
            begins = false
        if (under > 0)
            view.contentY += under
        if (top < view.contentY)
            view.contentY = top
    }

    // The button of a row that has the keyboard: a row can be taller than the page.
    readonly property Item focusedItem: inRows ? Window.activeFocusItem : null

    onFocusedItemChanged: Qt.callLater(page.showFocused)
    onCoveredChanged: Qt.callLater(page.uncover)
    onHeightChanged: Qt.callLater(page.resized)

    // The height the list had until now.
    property real roomBefore: 0

    // The button with the keyboard stays in view. One the user has scrolled away from stays there.
    function resized() {
        const room = roomBefore
        roomBefore = view.height
        if (!page.parent || !focusedItem)
            return
        const top = focusedItem.mapToItem(view, 0, 0).y
        if (top >= -1 && top + focusedItem.height <= room + 1)
            showFocused()
    }

    // What was clicked stays under the pointer, and a row itself is shown as the keyboard comes to it.
    function showFocused() {
        if (page.parent && focusedItem && focusedItem !== view.currentItem?.stop
                && focusedItem.focusReason !== Qt.MouseFocusReason) {
            reveal(focusedItem)
            following = true
        }
    }

    // What has the keyboard was in view when the page last scrolled: then it stays there while rows grow,
    // by a line that appears over a button for one, or as those above it get their real heights. One the
    // user has scrolled away from does not.
    property bool following: false

    function focusShows() {
        if (!focusedItem)
            return false
        const top = focusedItem.mapToItem(view, 0, 0).y
        return top >= -1 && top + focusedItem.height <= view.height - page.covered + 1
    }

    function follow() {
        // What was put off until now may come after the page was taken away.
        if (page.Window.window && following && focusedItem
                && focusedItem.focusReason !== Qt.MouseFocusReason)
            reveal(focusedItem)
    }

    // A toast came over the button with the keyboard. One the user has scrolled away from stays there.
    function uncover() {
        if (!page.Window.window || page.covered === 0 || !focusedItem)
            return
        const bottom = focusedItem.mapToItem(view, 0, focusedItem.height).y
        if (following || (bottom > view.height - page.covered && bottom <= view.height))
            showFocused()
    }

    // Page Up and Page Down from the top bar, where no row takes them.
    function scrollPage(direction) {
        begins = false
        const least = view.originY
        const most = Math.max(least, least + view.contentHeight - view.height)
        view.contentY = Math.max(least, Math.min(most, view.contentY
            + direction * (view.height - Theme.space8)))
    }

    // The row a key leads to, -1 for none. From the heading, Down comes to the current row.
    function target(key) {
        const at = view.currentIndex
        const fitting = Math.floor((view.height - page.covered)
                                    / Math.max(Theme.rowHeight, view.currentItem?.height ?? 0))
        const some = Math.max(1, fitting - 1)
        switch (key) {
        case Qt.Key_Up: return inRows ? rows.step(at, -1) : -1
        case Qt.Key_PageUp: return inRows ? rows.step(at, -some) : -1
        case Qt.Key_Down: return inRows ? rows.step(at, 1) : at
        case Qt.Key_PageDown: return inRows ? rows.step(at, some) : at
        case Qt.Key_Home: return rows.step(-1, 1)
        default: return rows.step(view.count, -1)
        }
    }

    // ---- Rows -------------------------------------------------------------------------------

    Connections {
        target: page.accounts

        function onRowsChanged() {
            page.takeRows()
        }
    }

    // Where the rows on screen are, by their keys.
    function places() {
        const at = {}
        const [first, last] = onScreen()
        for (let row = Math.max(0, first); row <= last; ++row) {
            const item = view.itemAtIndex(row)
            if (item)
                at[item.entry.key] = item.y - view.contentY
        }
        return at
    }

    // A row that was on screen has left its place, and another one may have it.
    function moved() {
        if (!moving.running)
            most.restart()
        moving.restart()
    }

    // Since the last move.
    Timer {
        id: moving

        interval: page.resting
    }

    // Since the first one without a rest.
    Timer {
        id: most

        interval: page.longest
    }

    // Does what a button of a row asks, unless another row was there a moment ago. A key is always meant
    // for the button that has the keyboard, and the page never gives it to one that decides something.
    // `action` is empty for a row's first button, which can be taken back.
    function unlessMoved(action, act) {
        const decides = decisive.includes(action)
        if ((Window.activeFocusItem?.keyed ?? false) || !(decides ? page.unsettled : page.guarded))
            act()
        else if (decides)
            page.accounts.act("listMoved")
        else
            page.say("The list has just changed. Look at it again.")
    }

    function takeRows() {
        const walked = page.inRows
        // A ListView gives the keyboard to its current item as that comes, also when it was on the
        // heading or on a button above the rows.
        const above = !walked && view.activeFocus ? Window.activeFocusItem : null
        const began = begins
        const before = places()
        rows.refresh()
        // The view takes the new rows at its next layout. Until then its current row is the one of
        // before, which says nothing about them.
        view.forceLayout()
        const after = places()
        // A row that left keeps no place; one that is only a pixel off has not moved.
        if (Object.keys(before).some(key => !(Math.abs(after[key] - before[key]) <= 1)))
            page.moved()
        settle()
        if (walked) {
            // The row with the focus may have left with it.
            if (view.currentIndex < 0)
                toHeading(Qt.OtherFocusReason)
            else if (!page.inRows)
                view.currentItem?.take(Qt.TabFocusReason)
        } else if (above && Window.activeFocusItem !== above) {
            // The page went to that row with it.
            begins = began
            Qt.callLater(page.toBeginning)
            if (above.visible)
                above.forceActiveFocus(Qt.OtherFocusReason)
            else
                toHeading(Qt.OtherFocusReason)
        }
        toStart()
        reporting.start()
    }

    // The current row is one the keyboard can stop at.
    function settle() {
        const at = view.currentIndex
        if (at >= 0 && rows.step(at - 1, 1) === at)
            return
        const next = rows.step(Math.max(at, 0) - 1, 1)
        view.currentIndex = next >= 0 ? next : rows.step(view.count, -1)
    }

    // The Rust side reads on from what is on screen. Not at every step of a scroll.
    Timer {
        id: reporting

        interval: Theme.fast
        onTriggered: page.report()
    }

    // The first and the last row on screen, -1 for none.
    function onScreen() {
        const x = view.width / 2
        const step = Theme.pointerTarget / 2
        let first = -1
        let last = -1
        for (let y = 0; y < view.height && first < 0; y += step)
            first = view.indexAt(x, view.contentY + y)
        for (let y = view.height - 1; y >= 0 && last < 0; y -= step)
            last = view.indexAt(x, view.contentY + y)
        return [first, last]
    }

    function report() {
        const [first, last] = onScreen()
        if (first >= 0 && last >= 0)
            page.accounts.seen(first, last)
    }

    // ---- What shows -------------------------------------------------------------------------

    PageHead {
        id: head

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        caption: page.list.caption
        raised: !view.atYBeginning
        onBackRequested: page.accounts.act("back")
    }

    ListView {
        id: view

        objectName: "rows"
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: head.bottom
        anchors.bottom: parent.bottom
        model: page.rows
        currentIndex: -1
        boundsBehavior: Flickable.StopAtBounds
        clip: true
        keyNavigationEnabled: false
        // The page scrolls to a row when the keyboard goes there, not when rows come and go.
        highlightFollowsCurrentItem: false
        onContentYChanged: {
            page.following = page.focusShows()
            reporting.start()
        }
        onHeightChanged: reporting.start()
        onMovementStarted: page.begins = false
        onContentHeightChanged: Qt.callLater(page.follow)
        T.ScrollBar.vertical: ScrollBar {
            edge: Theme.windowBand
            onPressedChanged: if (pressed) page.begins = false
        }

        Accessible.role: Accessible.List
        Accessible.name: page.list.title

        Keys.onPressed: event => {
            if (event.modifiers & (Qt.ControlModifier | Qt.AltModifier | Qt.ShiftModifier
                                   | Qt.MetaModifier))
                return
            if (![Qt.Key_Up, Qt.Key_Down, Qt.Key_Home, Qt.Key_End, Qt.Key_PageUp,
                  Qt.Key_PageDown].includes(event.key))
                return
            event.accepted = true
            const row = page.target(event.key)
            if (row >= 0)
                page.go(row)
            else if (event.key === Qt.Key_Up || event.key === Qt.Key_PageUp)
                page.toHeading(Qt.TabFocusReason)
            // The title is above the first row.
            if (event.key === Qt.Key_Home)
                view.positionViewAtBeginning()
        }

        delegate: ListEntry {
            objectName: "row" + index
            width: ListView.view.width
            current: ListView.isCurrentItem
            compact: page.compact
            onChosen: view.currentIndex = index
            onReached: page.show(index)
            onOpened: page.accounts.openRow(entry.key)
            onPressed: page.unlessMoved("", () => page.accounts.pressRow(entry.key))
            onAsked: action =>
                page.unlessMoved(action, () => page.accounts.actOnRow(entry.key, action))
            onDecided: (action, seen) => page.unlessMoved(action, () =>
                page.accounts.actOnConflict(entry.key, seen, action))
            onShown: page.accounts.showRow(entry.key)
            onCopied: page.accounts.copyRow(entry.key)
            onDetailsCopied: page.accounts.copyRowDetails(entry.key)
        }

        header: Item {
            readonly property alias heading: heading

            // A ListView keeps its header's lower edge in place, and with it whatever is above that out of
            // view.
            onHeightChanged: Qt.callLater(page.toBeginning)

            width: view.width
            implicitHeight: column.implicitHeight + Theme.space2 + Theme.space4

            ColumnLayout {
                id: column

                x: Theme.pagePaddingHorizontal
                y: Theme.space2
                width: parent.width - 2 * x
                spacing: Theme.space4

                GridLayout {
                    Layout.fillWidth: true
                    columns: page.compact ? 1 : 2
                    columnSpacing: Theme.space4
                    rowSpacing: Theme.space3

                    Item {
                        id: heading

                        // Where the page starts; it does nothing but say what the page is.
                        property bool byMouse: false
                        readonly property bool visualFocus: activeFocus && !byMouse

                        objectName: "heading"
                        Layout.fillWidth: true
                        implicitHeight: words.implicitHeight
                        Accessible.role: Accessible.Heading
                        Accessible.name: page.list.title
                        Accessible.description: page.list.body
                        Accessible.focusable: true

                        // Tab doesn't stop here, and Qt would go on from the start of the window instead of from this place.
                        Keys.onTabPressed: heading.nextItemInFocusChain(true).forceActiveFocus(Qt.TabFocusReason)
                        Keys.onBacktabPressed: heading.nextItemInFocusChain(false).forceActiveFocus(Qt.BacktabFocusReason)

                        FocusRing {
                            objectName: "headingRing"
                            target: heading
                        }

                        ColumnLayout {
                            id: words

                            width: parent.width
                            spacing: Theme.space1

                            Label {
                                objectName: "listTitle"
                                Layout.fillWidth: true
                                text: page.list.title
                                textStyle: Theme.Title
                                wrapMode: Text.Wrap
                                Accessible.ignored: true
                            }

                            Label {
                                objectName: "listBody"
                                Layout.fillWidth: true
                                visible: text !== ""
                                words: page.list.body
                                color: Theme.textSoft
                                wrapMode: Text.Wrap
                                Accessible.ignored: true
                            }
                        }
                    }

                    // For all of them, as far as the newest one that is here now.
                    ActionButton {
                        objectName: "all"
                        Layout.alignment: Qt.AlignTop
                        spec: page.list.all
                        Accessible.description: busy ? "Working" : page.list.title
                        onVisibleChanged: {
                            if (!wanted && activeFocus)
                                page.toHeading(Qt.OtherFocusReason)
                        }
                        onRequested: action =>
                            page.accounts.actOnConflict(page.list.newest, "", action)
                    }
                }

                Flow {
                    objectName: "sorts"
                    Layout.fillWidth: true
                    visible: page.list.sorts.length > 0 && page.list.emptyTitle === ""
                    spacing: Theme.space2
                    Accessible.role: Accessible.Grouping
                    Accessible.name: "Sort by"

                    Label {
                        height: Theme.controlHeight
                        text: "Sort by"
                        textStyle: Theme.Small
                        color: Theme.muted
                        Accessible.ignored: true
                    }

                    Repeater {
                        // The ways stay, so the one that was pressed keeps the focus.
                        model: page.list.sorts.length

                        ActionButton {
                            required property int index
                            readonly property bool holds: index === page.list.sorted

                            objectName: "sort" + index
                            variant: holds ? Button.Secondary : Button.Quiet
                            spec: page.list.sorts[index] ?? null
                            // The template's own state is what a screen reader is told.
                            checkable: true
                            checked: holds
                            onToggled: checked = Qt.binding(() => holds)
                            Accessible.role: Accessible.RadioButton
                            Accessible.checkable: true
                            Accessible.checked: holds
                            onRequested: action => page.accounts.act(action)
                        }
                    }
                }

                RowLayout {
                    objectName: "loading"
                    Layout.fillWidth: true
                    Layout.topMargin: Theme.space5
                    visible: page.list.loading
                    spacing: Theme.space3

                    Spinner {
                        size: Theme.spinnerLarge
                        color: Theme.muted
                    }

                    Label {
                        Layout.fillWidth: true
                        text: "Loading…"
                        color: Theme.muted
                    }
                }

                ColumnLayout {
                    objectName: "empty"
                    Layout.fillWidth: true
                    Layout.topMargin: Theme.space8
                    visible: page.list.emptyTitle !== ""
                    spacing: Theme.space3

                    StatusCircle {
                        Layout.alignment: Qt.AlignHCenter
                        iconName: page.list.emptyIcon
                        tone: page.list.emptyButton.text !== "" ? Theme.Warning : Theme.Muted
                    }

                    Label {
                        objectName: "emptyTitle"
                        Layout.fillWidth: true
                        text: page.list.emptyTitle
                        textStyle: Theme.Heading
                        wrapMode: Text.Wrap
                        horizontalAlignment: Text.AlignHCenter
                    }

                    Label {
                        objectName: "emptyText"
                        Layout.fillWidth: true
                        words: page.list.emptyText
                        color: Theme.muted
                        wrapMode: Text.Wrap
                        horizontalAlignment: Text.AlignHCenter
                    }

                    ActionButton {
                        objectName: "emptyButton"
                        Layout.alignment: Qt.AlignHCenter
                        variant: Button.Primary
                        spec: page.list.emptyButton
                        onRequested: action => page.accounts.act(action)
                    }
                }
            }
        }

        // A toast covers no row for good.
        footer: Item {
            width: view.width
            implicitHeight: Theme.pagePaddingVertical + page.covered
        }
    }
}
