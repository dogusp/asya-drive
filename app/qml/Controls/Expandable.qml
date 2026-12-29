// Says to a screen reader that `target` opens and closes something, and whether it is open. Qt 6.8, the
// oldest the app runs with, has no words for it: there the state is not said.
import QtQuick

QtObject {
    id: state

    required property Item target
    property bool expandable: true
    property bool expanded: false

    Component.onCompleted: {
        const said = target.Accessible
        if (said.expandable === undefined || said.expanded === undefined)
            return
        said.expandable = Qt.binding(() => state.expandable)
        said.expanded = Qt.binding(() => state.expanded)
    }
}
