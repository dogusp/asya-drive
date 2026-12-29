// A thin scroll bar that shows while there is more to scroll.
import QtQuick
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

T.ScrollBar {
    id: control

    // How far it keeps from the edge: at the window's own edge, clear of the band that resizes it.
    property int edge: 0

    padding: Theme.focusRingGap
    rightPadding: padding + edge
    implicitWidth: Theme.scrollBarWidth + leftPadding + rightPadding
    visible: size < 1
    minimumSize: Theme.pointerTarget / Math.max(Theme.pointerTarget, height)

    contentItem: Rectangle {
        implicitWidth: Theme.scrollBarWidth
        radius: width / 2
        color: control.hovered || control.pressed ? Theme.muted : Theme.control
    }

    Accessible.ignored: true
}
