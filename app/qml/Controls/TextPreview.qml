// A text to read, line by line, at most `detailsLines` tall before it scrolls. Thousands of lines are
// no more work than a few: only those on screen are drawn. It is one stop for the keyboard, on the line
// read last; the arrows, Page Up, Page Down, Home and End move on from there, and a screen reader says
// the line.
import QtQuick
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

Rectangle {
    id: preview

    // What it is the text of.
    required property string name
    required property var lines

    implicitHeight: Math.max(1, Math.min(view.count, Theme.detailsLines))
                    * Theme.lineHeight(Theme.Small) + 2 * Theme.space3
    radius: Theme.radiusControl
    color: Theme.subtle

    ListView {
        id: view

        readonly property bool visualFocus: activeFocus

        objectName: "lines"
        anchors.fill: parent
        anchors.margins: Theme.space3
        model: preview.lines
        boundsBehavior: Flickable.StopAtBounds
        clip: true
        highlightMoveDuration: 0
        highlightResizeDuration: 0
        T.ScrollBar.vertical: ScrollBar {}
        // The next line takes the focus from the one before.
        onCurrentItemChanged: if (view.activeFocus) view.currentItem?.forceActiveFocus(Qt.TabFocusReason)

        // Up and Down are the view's own. At the first and the last line the dialog scrolls on.
        Keys.onPressed: event => {
            const page = Theme.detailsLines - 1
            let line
            switch (event.key) {
            case Qt.Key_Home: line = 0; break
            case Qt.Key_End: line = view.count - 1; break
            case Qt.Key_PageUp: line = view.currentIndex - page; break
            case Qt.Key_PageDown: line = view.currentIndex + page; break
            default: return
            }
            line = Math.max(0, Math.min(view.count - 1, line))
            // There is nothing further that way.
            if (line === view.currentIndex)
                return
            event.accepted = true
            view.currentIndex = line
        }

        Accessible.role: Accessible.List
        Accessible.name: preview.name

        delegate: Rectangle {
            id: line

            required property int index
            required property string modelData

            objectName: "line" + index
            width: ListView.view.width
            implicitHeight: words.implicitHeight
            color: activeFocus ? Theme.selected : Theme.none
            // Qt lets no item give up its stop while it has the keyboard.
            activeFocusOnTab: ListView.isCurrentItem || activeFocus

            Accessible.role: Accessible.ListItem
            Accessible.name: modelData !== "" ? modelData : "Empty line"
            Accessible.focusable: true

            Label {
                id: words

                width: parent.width - Theme.space2
                text: line.modelData
                textStyle: Theme.Small
                wrapMode: Text.Wrap
                Accessible.ignored: true
            }

            TapHandler {
                onTapped: {
                    line.ListView.view.currentIndex = line.index
                    line.forceActiveFocus(Qt.MouseFocusReason)
                }
            }
        }
    }

    FocusRing {
        objectName: "focusRing"
        target: view
    }
}
