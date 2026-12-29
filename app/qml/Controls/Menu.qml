// A menu (DESIGN §12.20). Up, Down, Tab, Home and End move, a letter goes to the next line that starts
// with it, Enter chooses, Esc closes. What had the focus gets it back.
import QtQuick
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

T.Menu {
    id: control

    required property string name
    // The key that opened it closes it again, besides Esc.
    property int closeKey: 0

    // Opened from the keyboard its first line has the focus; opened with the pointer none has.
    function openFrom(byKeyboard) {
        keyboard = byKeyboard
        returnTo = parent?.Window.window?.activeFocusItem ?? null
        open()
    }

    property bool keyboard: false
    property Item returnTo: null

    // The next line after `from` that can be chosen, round the ends.
    function goTo(from, step) {
        for (let tried = 0, row = from; tried < count; ++tried) {
            row = (row + step + count) % count
            const line = itemAt(row)
            if (line?.enabled && line instanceof T.MenuItem) {
                focusLine(row, line)
                return
            }
        }
    }

    function focusLine(row, line) {
        currentIndex = row
        line.forceActiveFocus(Qt.TabFocusReason)
        // Setting the index gave it the focus already, with another reason and so without its ring.
        line.focusReason = Qt.TabFocusReason
    }

    // False when no line starts with it.
    function jumpTo(letter) {
        const wanted = letter.toLowerCase()
        for (let step = 1; step <= count; ++step) {
            const row = (currentIndex + step + count) % count
            const line = itemAt(row)
            if (line?.enabled && line instanceof T.MenuItem
                    && line.text.toLowerCase().startsWith(wanted)) {
                focusLine(row, line)
                return true
            }
        }
        return false
    }

    function takes(event) {
        const held = event.modifiers & ~(Qt.KeypadModifier | Qt.ShiftModifier)
        if (held)
            return false
        switch (event.key) {
        case Qt.Key_Down:
        case Qt.Key_Tab:
            goTo(currentIndex, 1)
            return true
        case Qt.Key_Up:
        case Qt.Key_Backtab:
            goTo(currentIndex < 0 ? count : currentIndex, -1)
            return true
        case Qt.Key_Home:
            goTo(-1, 1)
            return true
        case Qt.Key_End:
            goTo(count, -1)
            return true
        }
        if (closeKey !== 0 && event.key === closeKey) {
            close()
            return true
        }
        return event.text.trim().length === 1 && jumpTo(event.text)
    }

    onOpened: if (keyboard) goTo(-1, 1)
    // Before a chosen line does what it says, and not only once the menu has faded out.
    onAboutToHide: {
        if (returnTo?.visible && returnTo.enabled)
            returnTo.forceActiveFocus(keyboard ? Qt.TabFocusReason : Qt.MouseFocusReason)
        returnTo = null
    }

    implicitWidth: Math.max(Theme.menuWidth, implicitContentWidth + leftPadding + rightPadding)
    implicitHeight: implicitContentHeight + topPadding + bottomPadding
    margins: Theme.space2
    padding: Theme.menuPadding
    overlap: 0
    focus: true
    // A press on its button is the button's, which closes it.
    closePolicy: T.Popup.CloseOnEscape | T.Popup.CloseOnPressOutsideParent
    delegate: MenuItem {}

    contentItem: ListView {
        implicitWidth: {
            let widest = 0
            for (let row = 0; row < control.count; ++row)
                widest = Math.max(widest, control.itemAt(row)?.implicitWidth ?? 0)
            return widest
        }
        implicitHeight: contentHeight
        model: control.contentModel
        currentIndex: control.currentIndex
        highlightMoveDuration: 0
        keyNavigationEnabled: false
        interactive: contentHeight > height
        clip: true
        focus: true
        // Until a line has the focus.
        Keys.onPressed: event => { event.accepted = control.takes(event) }
    }

    background: Rectangle {
        radius: Theme.radiusCard
        color: Theme.surface
        border.color: Theme.lineStrong
        border.width: Theme.lineWidth

        Shadow {
            targetRadius: Theme.radiusCard
        }
    }

    enter: Transition {
        NumberAnimation {
            property: "opacity"
            from: 0
            to: 1
            duration: Theme.fast
            easing.type: Theme.easeOut
        }
    }
    exit: Transition {
        NumberAnimation {
            property: "opacity"
            from: 1
            to: 0
            duration: Theme.fast
            easing.type: Theme.easeIn
        }
    }

    Component.onCompleted: contentItem.Accessible.name = Qt.binding(() => control.name)
}
