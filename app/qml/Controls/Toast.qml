// A short message at the bottom of the main pane (DESIGN §12.10), gone after `undoGrace`, or
// after `toastTurn` when another one waits; the pointer on it holds it, and so does `held`. The
// Rust side keeps it until `finished`. One about a change that waits (`message.stays`) goes when the
// Rust side takes it; the pointer or the focus on it (`wanted`) holds that change too. One with an
// action (`message.button`) holds while that has the keyboard focus, which Tab and F6 bring to it.
import QtQuick
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

Rectangle {
    id: toast

    // What to say: `serial`, another number for every message and 0 for none, `text`, and
    // `waiting`, whether another one follows.
    required property var message
    property string text
    property bool open: false
    // A dialog is over it: its time starts when this ends.
    property bool held: false
    // The window is not the active one. A message that comes meanwhile waits for the user to come
    // back, for `patience` at the longest; the time of one they were there for goes on.
    property bool away: false
    property int patience: Theme.toastUnseen
    // Its time runs.
    readonly property alias counting: life.running
    readonly property alias action: action
    property real paneWidth: parent?.width ?? 0
    readonly property bool stays: message.stays ?? false
    // The pointer or the keyboard focus is on it.
    readonly property bool wanted: open && (hover.hovered || action.activeFocus)
    // The message on screen.
    property int serial: 0
    // The window was the active one while it showed: the user saw it, and a screen reader read it out.
    property bool heard: true
    // Everything it is given is there: until then `away` may not be known.
    property bool ready: false
    // When its time started.
    property double since: 0

    // Sent with the announcement, as it is made.
    signal announced(string text)
    // The user is at the message with this number, or left it.
    signal kept(int serial, bool here)
    // Its action was asked for.
    signal requested(string action)
    // The message with this number was on screen for its time.
    signal finished(int serial)

    onMessageChanged: take()
    onWantedChanged: if (stays) kept(serial, wanted)
    Component.onCompleted: {
        ready = true
        take()
    }

    // `stays` of the message as it is now: the property may still have the one of before.
    function take() {
        if (!ready)
            return
        const stays = message.stays ?? false
        if (message.serial === serial) {
            // One that has had its turn makes room.
            if (message.waiting && counting && !stays) {
                life.interval = Math.max(1, Theme.toastTurn - Math.max(0, Date.now() - since))
                life.restart()
            }
            return
        }
        serial = message.serial
        open = serial !== 0
        life.stop()
        unseen.stop()
        if (!open)
            return
        // It came up under the pointer.
        if (stays && wanted)
            kept(serial, true)
        text = message.text
        heard = !away
        Qt.callLater(toast.announce)
        if (!heard && !stays)
            unseen.restart()
        if (!held)
            count()
    }

    function count() {
        if (!heard || (message.stays ?? false))
            return
        since = Date.now()
        life.interval = message.waiting ? Theme.toastTurn : Theme.undoGrace
        life.restart()
    }

    function announce() {
        Accessible.announce(text)
        announced(text)
    }

    onHeldChanged: {
        if (held) {
            life.stop()
        } else if (open) {
            count()
        }
    }

    onAwayChanged: {
        if (away || !open || heard)
            return
        // Said to nobody the first time: a screen reader follows the active window.
        unseen.stop()
        heard = true
        announce()
        if (!held)
            count()
    }

    function end() {
        open = false
        finished(serial)
    }

    // What the sentence and its action have at most.
    readonly property real room: Math.min(Theme.toastMaxWidth, paneWidth - 2 * Theme.space4)
        - 2 * Theme.space4
    // The action stands under a sentence that would have too little room beside it.
    readonly property bool stacked: action.visible
        && sentence.implicitWidth + Theme.space4 + action.implicitWidth > room

    width: Math.min(room, action.visible && !stacked
                    ? sentence.implicitWidth + Theme.space4 + action.implicitWidth
                    : Math.max(sentence.implicitWidth, action.visible ? action.implicitWidth : 0))
        + 2 * Theme.space4
    height: (stacked ? sentence.height + action.height
                     : Math.max(sentence.height, action.visible ? action.height : 0))
        + 2 * Theme.space3
    radius: Theme.radiusDialog
    color: Theme.text
    visible: opacity > 0
    opacity: open ? 1 : 0

    Behavior on opacity {
        NumberAnimation { duration: Theme.slow; easing.type: toast.open ? Theme.easeOut : Theme.easeIn }
    }

    Shadow {}

    Timer {
        id: life

        onTriggered: {
            if (hover.hovered || action.activeFocus) {
                toast.count()
            } else {
                toast.end()
            }
        }
    }

    Timer {
        id: unseen

        interval: toast.patience
        onTriggered: {
            if (toast.held || hover.hovered)
                restart()
            else
                toast.end()
        }
    }

    HoverHandler {
        id: hover
    }

    Label {
        id: sentence

        objectName: "toastText"
        x: Theme.space4
        y: toast.stacked ? Theme.space3 : (toast.height - height) / 2
        width: Math.min(implicitWidth, toast.room)
        words: toast.text
        color: Theme.surface
        wrapMode: Text.Wrap
        Accessible.ignored: true
    }

    T.AbstractButton {
        id: action

        objectName: "toastAction"
        x: toast.stacked ? Theme.space4 : toast.width - width - Theme.space4
        y: toast.stacked ? sentence.y + sentence.height : (toast.height - height) / 2
        implicitWidth: Math.max(Theme.pointerTarget, implicitContentWidth)
        implicitHeight: Math.max(Theme.pointerTarget, implicitContentHeight)
        visible: toast.open && text !== ""
        text: toast.message.button?.text ?? ""
        hoverEnabled: true
        focusPolicy: Qt.StrongFocus
        Keys.onReturnPressed: event => { if (!event.isAutoRepeat) clicked() }
        Keys.onEnterPressed: event => { if (!event.isAutoRepeat) clicked() }
        onClicked: if (!toast.message.button.busy) toast.requested(toast.message.button.action)

        opacity: toast.message.button?.busy ? Theme.disabledOpacity : 1

        contentItem: Label {
            text: action.text
            strong: true
            underlined: action.hovered || action.visualFocus
            color: Theme.linkInverted
            Accessible.ignored: true
        }

        background: Rectangle {
            color: Theme.none
            radius: Theme.radiusControl
            border.color: Theme.linkInverted
            border.width: action.visualFocus ? Theme.focusRingWidth : 0
        }

        Accessible.role: Accessible.Button
        Accessible.name: text
        Accessible.description: toast.text
    }

    Accessible.role: Accessible.StaticText
    Accessible.name: text
}
