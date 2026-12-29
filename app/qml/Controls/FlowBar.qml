// The bar at the bottom of the add-account pages (DESIGN §7.1): **Cancel setup** at the left, what
// goes on or back at the right. Without room for both in one row, **Cancel setup** stands under them.
import QtQuick
import io.github.dogusp.AsyaDrive

Rectangle {
    id: bar

    // The buttons at the right, in order.
    default property alias forward: row.data
    // The button at the left, as the Rust side describes one.
    property var cancel: ({ text: "Cancel setup", action: "cancelSetup", busy: false })
    readonly property alias cancelButton: cancelSetup

    // The line at its top; a page that has something over the buttons draws its own.
    property bool lined: true

    signal requested(string action)

    readonly property real room: width - 2 * Theme.space6
    readonly property bool filled: row.oneRow > 0
    readonly property bool stacked: filled
        && cancelSetup.implicitWidth + Theme.space4 + row.oneRow > room

    height: (stacked ? row.height + Theme.space2 + cancelSetup.height
                     : Math.max(filled ? row.height : 0, cancelSetup.height)) + 2 * Theme.space4
    color: Theme.surface
    bottomLeftRadius: Theme.windowCorner
    bottomRightRadius: Theme.windowCorner

    Rectangle {
        width: parent.width
        height: Theme.lineWidth
        color: Theme.line
        visible: bar.lined
    }

    ActionButton {
        id: cancelSetup

        objectName: "cancelSetup"
        x: Theme.space6
        y: bar.stacked ? row.y + row.height + Theme.space2 : (bar.height - height) / 2
        variant: Button.Quiet
        spec: bar.cancel
        onRequested: action => bar.requested(action)
    }

    Flow {
        id: row

        readonly property real oneRow: {
            let sum = 0
            let count = 0
            for (const child of children) {
                if (child.visible) {
                    sum += child.implicitWidth
                    count += 1
                }
            }
            return Math.ceil(sum + Math.max(0, count - 1) * spacing)
        }

        x: bar.width - width - Theme.space6
        y: bar.stacked ? Theme.space4 : (bar.height - height) / 2
        width: Math.min(oneRow, bar.room)
        spacing: Theme.space2
    }
}
