// The shadow under what floats: dialogs, toasts and open lists (DESIGN §3.4). Put it in the
// floating rectangle and set `targetRadius` to its radius, unless that is `radiusDialog`.
import QtQuick
import QtQuick.Effects
import io.github.dogusp.AsyaDrive

MultiEffect {
    id: shadow

    property real targetRadius: Theme.radiusDialog

    z: -1
    anchors.fill: parent
    source: shape
    autoPaddingEnabled: true
    shadowEnabled: true
    shadowColor: Theme.shadow
    shadowVerticalOffset: Theme.shadowOffset
    shadowBlur: 1
    blurMax: Theme.shadowBlur
    Accessible.ignored: true

    Rectangle {
        id: shape

        width: parent.width
        height: parent.height
        radius: shadow.targetRadius
        color: Theme.surface
        visible: false
        layer.enabled: true
    }
}
