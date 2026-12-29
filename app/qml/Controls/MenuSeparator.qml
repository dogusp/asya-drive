// The line between two groups of a menu.
import QtQuick
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

T.MenuSeparator {
    implicitHeight: Theme.lineWidth + topPadding + bottomPadding
    topPadding: Theme.space1
    bottomPadding: Theme.space1
    leftPadding: Theme.space2
    rightPadding: Theme.space2

    contentItem: Rectangle {
        implicitHeight: Theme.lineWidth
        color: Theme.divider
    }
    Accessible.role: Accessible.Separator
}
