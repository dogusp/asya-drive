// The edges a window that draws its own title bar is resized by (DESIGN §4.6): a band along each edge,
// inside the window, and at each corner two strips for both directions at once.
pragma ComponentBehavior: Bound

import QtQuick
import io.github.dogusp.AsyaDrive

Item {
    id: band

    required property var hostWindow

    Repeater {
        // The edge each lies along and, for a corner, the other one.
        model: [
            [Qt.TopEdge, 0], [Qt.BottomEdge, 0], [Qt.LeftEdge, 0], [Qt.RightEdge, 0],
            [Qt.TopEdge, Qt.LeftEdge], [Qt.TopEdge, Qt.RightEdge],
            [Qt.BottomEdge, Qt.LeftEdge], [Qt.BottomEdge, Qt.RightEdge],
            [Qt.LeftEdge, Qt.TopEdge], [Qt.RightEdge, Qt.TopEdge],
            [Qt.LeftEdge, Qt.BottomEdge], [Qt.RightEdge, Qt.BottomEdge]
        ]

        delegate: Item {
            id: grip

            required property var modelData
            readonly property int along: modelData[0]
            readonly property int corner: modelData[1]
            readonly property int edges: along | corner
            readonly property bool level: along === Qt.TopEdge || along === Qt.BottomEdge
            readonly property int length: corner ? Theme.resizeCorner
                : (level ? band.width : band.height) - 2 * Theme.resizeCorner

            objectName: "grip" + edges
            width: level ? length : Theme.resizeBand
            height: level ? Theme.resizeBand : length
            x: edges & Qt.RightEdge ? band.width - width
                : (edges & Qt.LeftEdge ? 0 : Theme.resizeCorner)
            y: edges & Qt.BottomEdge ? band.height - height
                : (edges & Qt.TopEdge ? 0 : Theme.resizeCorner)

            HoverHandler {
                cursorShape: {
                    if (!grip.corner)
                        return grip.level ? Qt.SizeVerCursor : Qt.SizeHorCursor
                    return grip.edges === (Qt.TopEdge | Qt.LeftEdge)
                        || grip.edges === (Qt.BottomEdge | Qt.RightEdge)
                        ? Qt.SizeFDiagCursor : Qt.SizeBDiagCursor
                }
            }

            DragHandler {
                target: null
                onActiveChanged: if (active) band.hostWindow.startSystemResize(grip.edges)
            }
        }
    }
}
