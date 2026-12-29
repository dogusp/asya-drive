// A column that scrolls when it is taller than the pane, and follows the keyboard focus so the
// focused control is always in view (large text, a short window).
import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

Flickable {
    id: scroller

    // What scrolls. Its width and place are the page's choice.
    default property alias content: column.data
    readonly property alias column: column
    property real columnWidth: width - 2 * Theme.pagePaddingHorizontal
    property real paddingTop: Theme.pagePaddingVertical
    property real paddingBottom: Theme.pagePaddingVertical
    property alias spacing: column.spacing
    // Centred when it is shorter than the pane.
    property bool centred: false
    // How much of the bottom a toast covers: the page scrolls that much further, so nothing has to
    // stay under it (DESIGN §12.10).
    property real covered: 0

    // The item with keyboard focus, when it is in the column.
    readonly property Item focusedItem: {
        for (let item = Window.activeFocusItem; item; item = item.parent) {
            if (item === column)
                return Window.activeFocusItem
        }
        return null
    }

    // It was in view when the page last scrolled: then it stays there while what is above it grows.
    // One the user has scrolled away from stays where it is.
    property bool following: false

    onFocusedItemChanged: if (focusedItem) Qt.callLater(scroller.showFocused)
    onHeightChanged: Qt.callLater(scroller.showFocused)
    onContentYChanged: following = focusShows()

    function focusShows() {
        if (!focusedItem)
            return false
        const top = focusedItem.mapToItem(scroller, 0, 0).y
        return top >= 0 && top + Math.min(focusedItem.height, height - covered) <= height - covered
    }

    function follow() {
        // What was put off until now may come after the page was taken away.
        if (Window.window && following)
            showFocused()
    }

    function showFocused() {
        if (!Window.window || !focusedItem)
            return
        const box = focusedItem.mapToItem(column, 0, 0, focusedItem.width, focusedItem.height)
        const top = column.y + box.y - Theme.pagePaddingVertical
        const bottom = column.y + box.y + box.height + Theme.pagePaddingVertical
            - (height - covered)
        if (contentY > top)
            contentY = Math.max(0, top)
        // What is taller than the room left shows its top.
        else if (contentY < bottom)
            contentY = Math.min(bottom, top, contentHeight - height)
        following = true
    }

    onCoveredChanged: Qt.callLater(scroller.uncover)

    // A toast came over the control with the focus: it moves out from under it. One the user has
    // scrolled away from stays where it is.
    function uncover() {
        if (!Window.window || covered === 0 || !focusedItem)
            return
        const bottom = focusedItem.mapToItem(scroller, 0, focusedItem.height).y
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
        const bottom = column.y + revealed.mapToItem(column, 0, revealed.height).y
            + Theme.space6 - (height - covered)
        const first = column.y + opener.mapToItem(column, 0, 0).y - Theme.space2
        contentY = Math.max(0, Math.min(contentHeight - height,
                                        Math.max(contentY, Math.min(bottom, first))))
    }

    Timer {
        id: placing

        interval: Theme.slow
        onTriggered: {
            scroller.showRevealed()
            scroller.revealed = null
        }
    }

    // Page Up and Page Down, for what holds no control to walk to.
    function scrollPage(direction) {
        const most = Math.max(0, contentHeight - height)
        contentY = Math.max(0, Math.min(most, contentY + direction * (height - Theme.space8)))
    }

    contentWidth: width
    // From where the column stands: a centred one has room above it that is no use to its end.
    contentHeight: Math.max(height, column.y + column.implicitHeight + paddingBottom + covered)
    boundsBehavior: Flickable.StopAtBounds
    interactive: contentHeight > height
    clip: true

    T.ScrollBar.vertical: ScrollBar {
        edge: Theme.windowBand
    }

    ColumnLayout {
        id: column

        width: Math.min(scroller.columnWidth, scroller.width - 2 * Theme.pagePaddingHorizontal)
        x: (scroller.width - width) / 2
        y: scroller.centred
            ? Math.max(scroller.paddingTop, (scroller.height - implicitHeight) / 2)
            : scroller.paddingTop
        spacing: Theme.space4
        onImplicitHeightChanged: {
            Qt.callLater(scroller.follow)
            if (scroller.revealed)
                Qt.callLater(scroller.showRevealed)
        }
    }
}
