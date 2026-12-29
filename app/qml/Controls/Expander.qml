// A quiet button that opens and closes what stands under it (DESIGN §12.16): its chevron turns
// when it is open. What it opens is the view's: bind it to `expanded`, and name it in `opens`, so
// that the page brings it into view when the user opens it.
import QtQuick
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

T.AbstractButton {
    id: control

    property bool expanded: false
    property Item opens: null

    implicitWidth: implicitContentWidth + leftPadding + rightPadding
    implicitHeight: Math.max(Theme.controlHeight,
                             implicitContentHeight + topPadding + bottomPadding)
    leftPadding: Theme.space2
    rightPadding: Theme.space3
    topPadding: Theme.space2
    bottomPadding: Theme.space2
    hoverEnabled: true
    focusPolicy: Qt.StrongFocus
    onClicked: {
        // Asked first: the layout changes with `expanded`.
        if (!expanded && opens)
            reveal()
        expanded = !expanded
    }

    // What scrolls around it (ScrollArea, Dialog, the cards of Settings) follows.
    function reveal() {
        for (let item = parent; item; item = item.parent) {
            if (item.reveal) {
                item.reveal(control, opens)
                return
            }
        }
    }

    Keys.onReturnPressed: event => { if (!event.isAutoRepeat) clicked() }
    Keys.onEnterPressed: event => { if (!event.isAutoRepeat) clicked() }

    contentItem: Row {
        spacing: Theme.space1

        Icon {
            anchors.verticalCenter: parent.verticalCenter
            name: "chevron-right"
            rotation: control.expanded ? Theme.chevronOpen : 0

            Behavior on rotation {
                enabled: !Theme.reducedMotion
                NumberAnimation { duration: Theme.base; easing.type: Theme.easeOut }
            }
        }

        Label {
            anchors.verticalCenter: parent.verticalCenter
            text: control.text
            strong: true
            color: Theme.textSoft
            Accessible.ignored: true
        }
    }

    background: Rectangle {
        radius: Theme.radiusControl
        color: control.down ? Theme.pressedOverlay
            : (control.hovered ? Theme.hoverOverlay : Theme.none)

        FocusRing {
            objectName: "focusRing"
            target: control
        }
    }

    Accessible.role: Accessible.Button
    Accessible.name: text

    Expandable {
        target: control
        expanded: control.expanded
    }
}
