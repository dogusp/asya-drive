// Which folders sync (DESIGN §7.5, §8, §19): the last step of adding an account, and **Choose
// folders** afterwards. The Rust side holds the tree, what is chosen and what that would do; this
// page draws the rows in sight and reports what is done to them.
//
// The tree is one stop for Tab, with the keys of §8.6 inside it.
import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

FocusScope {
    id: page

    required property QtObject accounts
    // The rows: a list model with `refresh`, `find`, `parentOf` and `jump`
    // (app/src/bridge/row_list.rs).
    property QtObject rows: RowList {}
    // `ChooseView` in app/src/accounts/view.rs.
    readonly property var choose: accounts.choose
    // How much of the page a toast covers, above the bar at the bottom.
    property real covered: 0
    readonly property alias bottomBar: foot
    readonly property alias view: view
    // The keyboard is on a row.
    readonly property bool inRows: view.currentItem?.activeFocus ?? false
    // It is a step of adding an account: only there is a way back beside **Cancel setup**.
    readonly property bool step: choose.back.text !== ""

    Accessible.role: Accessible.Pane
    Accessible.name: [choose.step, choose.caption, choose.title].filter(part => part).join(": ")

    // Sent with every announcement, as it is made.
    signal announced(string text)

    function say(text) {
        page.Accessible.announce(text)
        page.announced(text)
    }

    // ---- What is read out -------------------------------------------------------------------

    property int newsHeard: 0
    property string saidPlace
    property string saidSummary
    property string saidNote
    readonly property string placeWords:
        [choose.placeTitle, choose.placeText].filter(part => part).join(" ")
    readonly property string summaryWords: choose.summary.look === "checking" ? ""
        : [choose.summary.text, ...choose.more.map(line => line.text)].filter(part => part).join(" ")

    Component.onCompleted: {
        newsHeard = choose.newsSerial
        settle()
        Qt.callLater(page.open)
    }
    onChooseChanged: {
        Qt.callLater(page.announce)
        Qt.callLater(page.reach)
    }
    // Clicks come one after the other, and each changes it.
    onSummaryWordsChanged: hearing.restart()

    function open() {
        if (!page.parent)
            return
        page.say(page.Accessible.name + ". " + choose.body)
        announce()
        hearing.restart()
        reporting.start()
        reach()
    }

    function announce() {
        if (!page.parent)
            return
        if (choose.newsSerial !== newsHeard) {
            newsHeard = choose.newsSerial
            if (choose.news !== "")
                page.say(choose.news)
        }
        // A countdown is not read out second by second.
        const place = choose.placeWaits ? choose.placeTitle : placeWords
        if (place !== saidPlace) {
            saidPlace = place
            if (place !== "")
                page.say(place)
        }
        if (choose.note.text !== saidNote) {
            saidNote = choose.note.text
            if (saidNote !== "")
                page.say(saidNote)
        }
    }

    Timer {
        id: hearing

        interval: Theme.announceDelay
        onTriggered: {
            if (!page.parent || page.summaryWords === "" || page.summaryWords === page.saidSummary)
                return
            page.saidSummary = page.summaryWords
            page.say(page.summaryWords)
        }
    }

    // ---- Focus ------------------------------------------------------------------------------

    // Gives the keyboard focus to the tree, or to what stands in its place.
    function land(reason) {
        if (view.count > 0)
            go(view.currentIndex, reason)
        else if (placeButton.visible && placeButton.enabled)
            placeButton.forceActiveFocus(reason)
        else
            view.forceActiveFocus(reason)
        return true
    }

    function go(row, reason) {
        view.currentIndex = row
        page.show(row)
        view.currentItem?.take(reason)
    }

    property int reachedHeard: 0

    // The folder the page was opened for gets the keyboard once its row is there.
    function reach() {
        // Another account's folders may be on the page by now, and count from the start.
        if (choose.reachedSerial === 0)
            reachedHeard = 0
        if (!page.parent || choose.reachedSerial === reachedHeard)
            return
        const row = rows.find(choose.reached)
        if (row < 0)
            return
        reachedHeard = choose.reachedSerial
        go(row, Qt.OtherFocusReason)
    }

    // Brings the row into view in the tree; the page around it follows the focus.
    function show(row) {
        view.positionViewAtIndex(row, ListView.Contain)
    }

    // Page Up and Page Down from outside the tree.
    function scrollPage(direction) {
        scroller.scrollPage(direction)
    }

    // ---- The keys of the tree ---------------------------------------------------------------

    // The letters typed so far.
    property string typed

    Timer {
        id: typing

        interval: Theme.typeAhead
        onTriggered: page.typed = ""
    }

    function type(letter) {
        typed += letter
        typing.restart()
        // The same letter again goes on to the next name with it.
        const same = [...typed].every(one => one === typed[0])
        const row = same ? rows.jump(view.currentIndex, typed[0], false)
                         : rows.jump(view.currentIndex, typed, true)
        if (row >= 0)
            go(row, Qt.TabFocusReason)
    }

    // True when the key was one of the tree's.
    function walk(event) {
        const at = view.currentIndex
        const entry = view.currentItem?.entry
        if (!entry)
            return false
        const some = Math.max(1, Math.floor(view.height / view.currentItem.height) - 1)
        let to = -1
        switch (event.key) {
        case Qt.Key_Up: to = at - 1; break
        case Qt.Key_Down: to = at + 1; break
        case Qt.Key_PageUp: to = Math.max(0, at - some); break
        case Qt.Key_PageDown: to = Math.min(view.count - 1, at + some); break
        case Qt.Key_Home: to = 0; break
        case Qt.Key_End: to = view.count - 1; break
        case Qt.Key_Left:
            if (!entry.opened)
                to = rows.parentOf(at)
            else if (!event.isAutoRepeat)
                accounts.openRow(entry.key)
            break
        case Qt.Key_Right:
            if (entry.opened)
                to = at + 1
            else if (entry.opens && !event.isAutoRepeat)
                accounts.openRow(entry.key)
            break
        case Qt.Key_Return:
        case Qt.Key_Enter:
            if (!event.isAutoRepeat)
                view.currentItem.press()
            break
        case Qt.Key_Space:
            if (event.isAutoRepeat)
                break
            if (view.currentItem.turns)
                accounts.turnRow(entry.key)
            else
                page.say(entry.reason !== "" ? entry.reason : entry.text)
            break
        default: {
            if (event.text === "*") {
                accounts.openBeside(entry.key)
                break
            }
            // What can be typed; a control character is a key of its own.
            if (event.text.length === 0 || event.text.charCodeAt(0) <= 32
                    || event.text.charCodeAt(0) === 127)
                return false
            type(event.text)
            return true
        }
        }
        typed = ""
        if (to >= 0 && to < view.count)
            go(to, Qt.TabFocusReason)
        return true
    }

    // **Apply**, from anywhere on the page.
    Shortcut {
        sequences: ["Ctrl+Return", "Ctrl+Enter"]
        autoRepeat: false
        enabled: page.accounts.dialog.kind === ""
        onActivated: {
            if (page.choose.canApply && !page.choose.primary.busy)
                page.accounts.act(page.choose.primary.action)
            else
                page.say(page.choose.note.text !== "" ? page.choose.note.text : page.summaryWords)
        }
    }

    // ---- Rows -------------------------------------------------------------------------------

    Connections {
        target: page.accounts

        function onRowsChanged() {
            page.takeRows()
        }
    }

    // The row the reader goes by: the current one while it is in sight, else the first in sight.
    function anchor() {
        const item = view.currentItem
        if (item && item.y + item.height > view.contentY && item.y < view.contentY + view.height)
            return item
        return view.itemAt(view.width / 2, view.contentY + 1)
    }

    function takeRows() {
        // Before the first rows the tree itself has the focus.
        const walked = view.activeFocus || page.inRows
        const current = view.currentItem?.entry.key ?? ""
        const fixed = anchor()
        const key = fixed?.entry.key ?? ""
        const place = fixed ? fixed.y - view.contentY : 0
        rows.refresh()
        // The view takes the new rows at its next layout.
        view.forceLayout()
        // By its name: a folder that moved is still the one the reader is at.
        const at = current !== "" ? rows.find(current) : -1
        if (at >= 0)
            view.currentIndex = at
        settle()
        const stays = key !== "" ? rows.find(key) : -1
        if (stays >= 0) {
            if (!view.itemAtIndex(stays))
                view.positionViewAtIndex(stays, ListView.Beginning)
            const item = view.itemAtIndex(stays)
            if (item)
                scrollTo(item.y - place)
        }
        if (walked && !inRows)
            land(Qt.TabFocusReason)
        reporting.start()
        Qt.callLater(page.reach)
    }

    function scrollTo(y) {
        const least = view.originY
        const most = Math.max(least, least + view.contentHeight - view.height)
        view.contentY = Math.max(least, Math.min(most, y))
    }

    // There is a current row while there are any; the first time it is the first folder.
    property bool settled: false

    function settle() {
        if (view.count === 0) {
            view.currentIndex = -1
            return
        }
        // Where the folders will be there is one row while they are read slowly: they come yet.
        if (view.count === 1 && view.itemAtIndex(0)?.entry.kind === "wait") {
            view.currentIndex = 0
            return
        }
        if (!settled) {
            settled = true
            // The files outside folders come first, and can't be chosen (`folders::FILES`).
            const first = rows.find("files") === 0 ? 1 : 0
            view.currentIndex = Math.min(first, view.count - 1)
        } else if (view.currentIndex < 0) {
            view.currentIndex = 0
        }
    }

    // The Rust side reads on from what is on screen. Not at every step of a scroll.
    Timer {
        id: reporting

        interval: Theme.fast
        onTriggered: page.report()
    }

    function report() {
        if (view.count === 0)
            return
        const x = view.width / 2
        const first = view.indexAt(x, view.contentY + 1)
        const last = view.indexAt(x, view.contentY + view.height - 1)
        if (first >= 0)
            accounts.seen(first, last >= 0 ? last : view.count - 1)
    }

    // ---- What shows -------------------------------------------------------------------------

    PageHead {
        id: head

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        visible: !page.step
        height: visible ? implicitHeight : 0
        caption: page.choose.caption
        raised: !scroller.atYBeginning
        onBackRequested: page.accounts.act("back")
    }

    ScrollArea {
        id: scroller

        objectName: "scroller"
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: head.bottom
        anchors.bottom: foot.top
        paddingTop: page.step ? Theme.space6 : Theme.space2
        paddingBottom: Theme.space3
        spacing: Theme.space3
        covered: page.covered

        ColumnLayout {
            id: above

            Layout.fillWidth: true
            spacing: Theme.space1

            Label {
                objectName: "step"
                Layout.fillWidth: true
                visible: text !== ""
                text: page.choose.step
                textStyle: Theme.Caption
                color: Theme.muted
            }

            Label {
                objectName: "title"
                Layout.fillWidth: true
                text: page.choose.title
                textStyle: Theme.Title
                wrapMode: Text.Wrap
                Accessible.role: Accessible.Heading
            }

            Label {
                objectName: "body"
                Layout.fillWidth: true
                words: page.choose.body
                color: Theme.textSoft
                wrapMode: Text.Wrap
            }

            Flow {
                Layout.alignment: Qt.AlignRight
                Layout.preferredWidth: Math.min(above.width, Math.ceil(selectAll.implicitWidth
                    + spacing + clearAll.implicitWidth))
                spacing: Theme.space2

                Button {
                    id: selectAll

                    objectName: "selectAll"
                    variant: Button.Quiet
                    enabled: page.choose.canSelect
                    text: "Select all"
                    description: "Checks every folder"
                    onClicked: page.accounts.act("selectAll")
                }

                Button {
                    id: clearAll

                    objectName: "clearAll"
                    variant: Button.Quiet
                    enabled: page.choose.canClear
                    text: "Clear"
                    description: "Unchecks every folder"
                    onClicked: page.accounts.act("clearAll")
                }
            }
        }

        Rectangle {
            id: card

            readonly property real least: header.height + progress.height + 2 * Theme.lineWidth
                + Theme.treeMinRows * Theme.scaled(Theme.treeRowHeight)

            objectName: "treeCard"
            Layout.fillWidth: true
            // What the rest of the page leaves. Where that is too little, the page scrolls.
            Layout.preferredHeight: Math.max(least, scroller.height - scroller.paddingTop
                - scroller.paddingBottom - scroller.covered - above.implicitHeight
                - below.implicitHeight - 2 * scroller.spacing)
            radius: Theme.radiusCard
            color: Theme.surface
            border.color: Theme.line
            border.width: Theme.lineWidth

            Rectangle {
                id: header

                x: Theme.lineWidth
                y: Theme.lineWidth
                width: parent.width - 2 * Theme.lineWidth
                height: Theme.scaled(Theme.tableHeaderHeight)
                topLeftRadius: Theme.radiusCard
                topRightRadius: Theme.radiusCard
                color: Theme.subtle
                Accessible.ignored: true

                Label {
                    anchors.left: parent.left
                    anchors.leftMargin: Theme.space4
                    anchors.verticalCenter: parent.verticalCenter
                    text: "Folder"
                    textStyle: Theme.Caption
                    strong: true
                    color: Theme.muted
                    Accessible.ignored: true
                }

                Label {
                    anchors.right: parent.right
                    anchors.rightMargin: Theme.space4
                    anchors.verticalCenter: parent.verticalCenter
                    text: "Size"
                    textStyle: Theme.Caption
                    strong: true
                    color: Theme.muted
                    Accessible.ignored: true
                }
            }

            // How sure the tree is.
            Item {
                id: progress

                readonly property bool shown: page.choose.progress.text !== ""

                anchors.left: header.left
                anchors.right: header.right
                anchors.top: header.bottom
                height: shown ? progressLine.implicitHeight + 2 * Theme.space2 : 0
                visible: shown

                FoundLine {
                    id: progressLine

                    objectName: "progress"
                    x: Theme.space4
                    y: Theme.space2
                    width: parent.width - 2 * x
                    height: implicitHeight
                    textStyle: Theme.Caption
                    what: page.choose.progress
                }
            }

            ListView {
                id: view

                objectName: "tree"
                anchors.left: header.left
                anchors.right: header.right
                anchors.top: progress.bottom
                anchors.bottom: parent.bottom
                anchors.bottomMargin: Theme.radiusCard / 2
                model: page.rows
                currentIndex: -1
                // Without rows the tree itself is the stop.
                activeFocusOnTab: (count === 0 && !placeButton.visible)
                                  || Window.activeFocusItem === view
                boundsBehavior: Flickable.StopAtBounds
                clip: true
                keyNavigationEnabled: false
                // The page scrolls to a row when the keyboard goes there, not when rows come and go.
                highlightFollowsCurrentItem: false
                onContentYChanged: reporting.start()
                onHeightChanged: {
                    if (page.inRows)
                        page.show(currentIndex)
                    reporting.start()
                }
                T.ScrollBar.vertical: ScrollBar {}

                Accessible.role: Accessible.Tree
                Accessible.name: "Folders"
                Accessible.description: page.placeWords

                Keys.onPressed: event => {
                    if (event.modifiers & (Qt.ControlModifier | Qt.AltModifier | Qt.MetaModifier))
                        return
                    event.accepted = page.walk(event)
                }

                delegate: FolderRow {
                    objectName: "row" + index
                    width: ListView.view.width
                    current: ListView.isCurrentItem
                    onChosen: view.currentIndex = index
                    onReached: page.show(index)
                    onOpened: page.accounts.openRow(entry.key)
                    onTurned: page.accounts.turnRow(entry.key)
                    onPressed: page.accounts.pressRow(entry.key)
                }
            }

            Rectangle {
                readonly property bool visualFocus: view.activeFocus && view.count === 0

                anchors.fill: view
                color: Theme.none
                visible: visualFocus

                FocusRing {
                    objectName: "treeRing"
                    target: parent
                    inside: true
                }
            }

            // What stands in place of the rows.
            ColumnLayout {
                objectName: "place"
                anchors.centerIn: view
                width: view.width - 2 * Theme.space4
                visible: page.choose.placeTitle !== ""
                spacing: Theme.space2

                Spinner {
                    Layout.alignment: Qt.AlignHCenter
                    size: Theme.spinnerLarge
                    color: Theme.muted
                    visible: page.choose.loading
                }

                Label {
                    objectName: "placeTitle"
                    Layout.fillWidth: true
                    words: page.choose.placeTitle
                    wrapMode: Text.Wrap
                    horizontalAlignment: Text.AlignHCenter
                }

                Label {
                    objectName: "placeText"
                    Layout.fillWidth: true
                    visible: text !== ""
                    words: page.choose.placeText
                    textStyle: Theme.Caption
                    color: Theme.muted
                    wrapMode: Text.Wrap
                    horizontalAlignment: Text.AlignHCenter
                }

                ActionButton {
                    id: placeButton

                    objectName: "placeButton"
                    Layout.alignment: Qt.AlignHCenter
                    enabled: !page.choose.placeWaits
                    spec: page.choose.placeButton
                    onRequested: action => page.accounts.act(action)
                }
            }
        }

        ColumnLayout {
            id: below

            Layout.fillWidth: true
            spacing: Theme.space1

            Label {
                objectName: "foot"
                Layout.fillWidth: true
                visible: text !== ""
                text: page.choose.foot
                textStyle: Theme.Caption
                color: Theme.muted
                wrapMode: Text.Wrap
            }

            FoundLine {
                objectName: "summary"
                what: page.choose.summary
            }

            Repeater {
                model: page.choose.more

                FoundLine {
                    required property int index
                    required property var modelData

                    objectName: "more" + index
                    textStyle: Theme.Caption
                    what: modelData
                }
            }

            DetailsSection {
                Layout.fillWidth: true
                accounts: page.accounts
                details: page.choose.details
                report: page.choose.details !== ""
            }
        }
    }

    // The bar, with what stands in the way over its buttons.
    Rectangle {
        id: foot

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: bar.height + (noteRow.visible ? noteRow.height + Theme.space3 : 0)
        color: Theme.surface
        bottomLeftRadius: Theme.windowCorner
        bottomRightRadius: Theme.windowCorner

        Rectangle {
            width: parent.width
            height: Theme.lineWidth
            color: Theme.line
        }

        GridLayout {
            id: noteRow

            x: Theme.space6
            y: Theme.space3
            width: parent.width - 2 * x
            visible: page.choose.note.text !== ""
            // Large text or a narrow pane: the button stands under the words.
            columns: width < Theme.scaled(Theme.flowWidth) ? 1 : 2
            columnSpacing: Theme.space3
            rowSpacing: Theme.space1

            FoundLine {
                objectName: "note"
                what: page.choose.note
            }

            ActionButton {
                objectName: "noteButton"
                Layout.maximumWidth: noteRow.width
                variant: Button.Quiet
                spec: page.choose.noteButton
                onRequested: action => page.accounts.act(action)
            }
        }

        FlowBar {
            id: bar

            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            lined: !noteRow.visible
            cancel: page.choose.cancel
            onRequested: action => page.accounts.act(action)

            ActionButton {
                objectName: "flowBack"
                spec: page.choose.back
                enabled: !page.choose.held
                onRequested: action => page.accounts.act(action)
            }

            ActionButton {
                objectName: "applyFolders"
                variant: Button.Primary
                // Off, not gone, while there is nothing to apply; busy while it is sent.
                enabled: page.choose.canApply || page.choose.primary.busy
                spec: page.choose.primary
                description: page.choose.note.text
                onRequested: action => page.accounts.act(action)
            }
        }
    }
}
