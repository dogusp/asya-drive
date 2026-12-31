// The square that stands for a SharePoint library where an account has its letter (DESIGN §22.2).
import QtQuick
import io.github.dogusp.AsyaDrive

Rectangle {
    implicitWidth: Theme.libraryIcon
    implicitHeight: Theme.libraryIcon
    radius: Theme.radiusChip
    color: Theme.avatarFill
    // The name beside it says what it is.
    Accessible.ignored: true

    Icon {
        anchors.centerIn: parent
        name: "layout-grid"
        color: Theme.textOnAvatar
    }
}
