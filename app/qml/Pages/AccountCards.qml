// Settings › Accounts (DESIGN §9.4, §15.6): a card for each account. Only the cards in and near
// the view exist, so Tab from one card to the next is handed over here.
import QtQuick
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

ListView {
    id: list

    required property QtObject accounts

    // How much of the bottom a toast covers: the list scrolls that much further.
    property real covered: 0

    // Tab went past the last card, or Shift+Tab before the first.
    signal leftForward()
    signal leftBackward()

    objectName: "cards"
    model: accounts
    boundsBehavior: Flickable.StopAtBounds
    clip: true
    spacing: Theme.space4
    topMargin: Theme.space5
    bottomMargin: Theme.pagePaddingVertical + covered
    // One card more above and below, so a neighbour is there when Tab reaches it.
    cacheBuffer: Math.max(height, Theme.windowMinHeight)
    // No current item: the focus is the cards' own business.
    currentIndex: -1
    keyNavigationEnabled: false
    activeFocusOnTab: false
    onMovementStarted: follows = false
    T.ScrollBar.vertical: ScrollBar {
        edge: Theme.windowBand
        onPressedChanged: if (pressed) list.follows = false
    }

    Accessible.role: Accessible.List
    Accessible.name: "Accounts"

    function scrollPage(direction) {
        follows = false
        const top = originY - topMargin
        const bottom = Math.max(top, originY + contentHeight + bottomMargin - height)
        contentY = Math.max(top, Math.min(bottom, contentY + direction * (height - Theme.space8)))
    }

    function cardAt(row, mode) {
        if (row < 0 || row >= count)
            return null
        positionViewAtIndex(row, mode)
        return itemAtIndex(row)
    }

    // The Name field of the card at `row`.
    function focusName(row) {
        cardAt(row, ListView.Contain)?.focusFirst(Qt.OtherFocusReason)
    }

    // Its row about how files are kept.
    function focusFiles(row) {
        cardAt(row, ListView.Contain)?.focusFiles(Qt.OtherFocusReason)
    }

    // Tab from the last control of a card, Shift+Tab from its first.
    function hand(row, step) {
        if (row + step >= count) {
            leftForward()
        } else if (row + step < 0) {
            leftBackward()
        } else {
            const card = cardAt(row + step, ListView.Contain)
            if (step > 0)
                card?.focusFirst(Qt.TabFocusReason)
            else
                card?.focusLast(Qt.BacktabFocusReason)
        }
    }

    // Keeps the control with the focus in view.
    readonly property Item focusedItem: {
        for (let item = Window.activeFocusItem; item; item = item.parent) {
            if (item === contentItem)
                return Window.activeFocusItem
        }
        return null
    }
    // The keyboard came to a control, and the user has not scrolled since.
    property bool follows: false

    onFocusedItemChanged: {
        follows = focusedItem !== null
        if (follows)
            Qt.callLater(list.showFocused)
    }
    onHeightChanged: Qt.callLater(list.showFocused)

    function showFocused() {
        if (!focusedItem)
            return
        const box = focusedItem.mapToItem(contentItem, 0, 0, focusedItem.width, focusedItem.height)
        const top = Math.max(originY - topMargin, box.y - Theme.space8)
        const bottom = box.y + box.height + Theme.space6 - (height - covered)
        if (contentY > top)
            contentY = top
        // What is taller than the room left shows its top.
        else if (contentY < bottom)
            contentY = Math.min(bottom, top)
    }

    onCoveredChanged: Qt.callLater(list.uncover)

    // A toast came over the control with the focus: it moves out from under it. When the toast is
    // gone the list ends where it did.
    function uncover() {
        if (covered === 0) {
            returnToBounds()
            return
        }
        if (!focusedItem)
            return
        const bottom = focusedItem.mapToItem(list, 0, focusedItem.height).y
        if (bottom > height - covered && bottom <= height)
            showFocused()
    }

    // What an Expander opens, and the expander, until the layout has placed it.
    property Item opener: null
    property Item revealed: null

    // Brings `item`, which `from` opens now, into view, as far as `from` can stay there too.
    function reveal(from, item) {
        opener = from
        revealed = item
        placing.restart()
    }

    function showRevealed() {
        if (!revealed?.visible)
            return
        const bottom = revealed.mapToItem(contentItem, 0, revealed.height).y
            + Theme.space6 - (height - covered)
        const first = opener.mapToItem(contentItem, 0, 0).y - Theme.space2
        contentY = Math.max(contentY, Math.min(bottom, first))
    }

    onContentHeightChanged: settle()
    onOriginYChanged: settle()

    // Cards beside the view came or went, or one has another height: what was in view may have moved.
    function settle() {
        if (revealed)
            Qt.callLater(list.showRevealed)
        else if (follows)
            Qt.callLater(list.followFocus)
    }

    // Only what is out of view is brought back: nothing else moves by itself.
    function followFocus() {
        if (!follows || !focusedItem)
            return
        const top = focusedItem.mapToItem(list, 0, 0).y
        if (top < 0 || top + focusedItem.height > height - covered)
            showFocused()
    }

    Timer {
        id: placing

        interval: Theme.slow
        onTriggered: {
            list.showRevealed()
            list.revealed = null
        }
    }

    delegate: AccountCard {
        required property int index

        width: list.width
        accounts: list.accounts
        onPassed: step => list.hand(index, step)
    }
}
