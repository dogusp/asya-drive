// Minimise, Maximise or Restore, and Close (DESIGN §4.6): three circles in the upper right corner of a
// window that draws its own title bar. No red close: calm.
//
// All of the corner can be pressed: from the top to the bottom of the title bar, half of the gap to the
// neighbour, and for Close everything up to the band a floating window is resized by.
import QtQuick
import io.github.dogusp.AsyaDrive

Row {
    id: buttons

    // The window they act on.
    required property var hostWindow
    // How far the band for resizing reaches in here.
    required property int band

    readonly property bool maximised: hostWindow.visibility === Window.Maximized
    readonly property int halfGap: Math.floor(Theme.titleCircleGap / 2)

    function toggleMaximised() {
        if (maximised)
            hostWindow.showNormal()
        else
            hostWindow.showMaximized()
    }

    component Circle: TitleButton {
        before: Theme.titleCircleGap - buttons.halfGap
        after: buttons.halfGap
        above: Theme.titleCircleInset - buttons.band
        below: Theme.titleCircleInset
    }

    Circle {
        objectName: "minimise"
        before: Theme.titleCircleInset / 2
        text: "Minimise"
        iconName: "window-minimise"
        onClicked: buttons.hostWindow.showMinimized()
    }

    Circle {
        objectName: "maximise"
        text: buttons.maximised ? "Restore" : "Maximise"
        iconName: buttons.maximised ? "window-restore" : "window-maximise"
        onClicked: buttons.toggleMaximised()
    }

    Circle {
        objectName: "close"
        after: Theme.titleCircleInset - buttons.band
        text: "Close"
        iconName: "window-close"
        onClicked: buttons.hostWindow.close()
    }
}
