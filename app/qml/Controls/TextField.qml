// A line of text the user types (DESIGN §12.7). What is wrong with the text is the Rust side's
// decision: `error` shows it under the field.
import QtQuick
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

FocusScope {
    id: field

    property alias text: input.text
    property string placeholder
    // Under the field, always.
    property string help
    // What is wrong with the text; shown instead of `help`.
    property string error
    // The text cannot be taken, for a reason the view shows itself: `description`.
    property bool invalid: false
    // What a screen reader says of the field when the view draws the lines under it.
    property string description
    // What the field is called: a screen reader says it, the view draws it.
    required property string name
    property alias maximumLength: input.maximumLength
    // What is typed is hidden, and kept out of the clipboard and a screen reader (`SecretField`).
    property bool secret: false
    // An icon before the text; none without a name. A spinner takes its place while `busy`.
    property string iconName
    property bool busy: false
    // What the button that empties the field is called; it is there while the field holds something, and
    // only with a name.
    property string clearText
    property string clearName: "clear"
    readonly property alias input: input
    // The focus came by the keyboard; for text fields the ring is the border itself.
    readonly property bool visualFocus: input.activeFocus

    // The user changed the text.
    signal edited(string text)
    // Enter, or the focus left, also without an edit (Qt says so of every loss of focus): the view
    // asks itself whether there is anything to take.
    signal committed(string text)
    // Enter.
    signal accepted()
    // The button that empties it: nothing is in it any more, and the focus is in it.
    signal cleared()

    function selectAll() {
        input.selectAll()
    }

    // Takes the text away with everything Qt keeps to undo it: another greatest length makes the
    // input forget its steps.
    function wipe() {
        const length = input.maximumLength
        input.clear()
        input.maximumLength = length - 1
        input.maximumLength = length
    }

    implicitWidth: input.implicitWidth
    implicitHeight: column.implicitHeight

    Column {
        id: column

        width: parent.width
        spacing: Theme.space1

        T.TextField {
            id: input

            objectName: "input"
            width: parent.width
            focus: true
            implicitWidth: Theme.dialogWidth / 2
            implicitHeight: Math.max(Theme.controlHeight,
                                     contentHeight + topPadding + bottomPadding)
            leftPadding: Theme.space3
                + (field.iconName !== "" ? Theme.iconSmall + Theme.space2 : 0)
            rightPadding: clear.visible ? clear.width + 2 * Theme.space1 : Theme.space3
            topPadding: Theme.space2
            bottomPadding: Theme.space2
            verticalAlignment: TextInput.AlignVCenter
            font: Theme.font(Theme.Body, false, false)
            color: Theme.text
            selectionColor: Theme.accent
            selectedTextColor: Theme.textOnAccent
            selectByMouse: true
            echoMode: field.secret ? TextInput.Password : TextInput.Normal
            // Not even the character typed last.
            passwordMaskDelay: 0
            inputMethodHints: field.secret
                ? Qt.ImhHiddenText | Qt.ImhSensitiveData | Qt.ImhNoPredictiveText
                  | Qt.ImhNoAutoUppercase
                : Qt.ImhNone
            activeFocusOnTab: true
            opacity: enabled ? 1 : Theme.disabledOpacity
            // Tab stops at the input itself before a key handler of the field would see it.
            Keys.forwardTo: [field]
            // Reached with Tab, typing replaces the text, as in every desktop's fields. The
            // reason is known only after the focus is.
            onActiveFocusChanged: if (activeFocus) Qt.callLater(input.selectOnTab)

            function selectOnTab() {
                if (activeFocus && (focusReason === Qt.TabFocusReason
                                    || focusReason === Qt.BacktabFocusReason))
                    selectAll()
            }

            onTextEdited: field.edited(text)
            onEditingFinished: field.committed(text)
            onAccepted: field.accepted()

            Label {
                x: input.leftPadding
                width: input.width - input.leftPadding - input.rightPadding
                height: input.height
                text: field.placeholder
                color: Theme.muted
                elide: Text.ElideRight
                visible: input.text === "" && input.preeditText === ""
                Accessible.ignored: true
            }

            Icon {
                x: Theme.space3
                anchors.verticalCenter: parent.verticalCenter
                visible: field.iconName !== "" && !field.busy
                name: field.iconName
                color: Theme.muted
            }

            Spinner {
                x: Theme.space3
                anchors.verticalCenter: parent.verticalCenter
                visible: field.iconName !== "" && field.busy
                size: Theme.spinnerSmall
            }

            background: Rectangle {
                radius: Theme.radiusControl
                color: Theme.field
                border.color: field.error !== "" || field.invalid ? Theme.danger
                    : (input.activeFocus ? Theme.accent : Theme.control)
                border.width: input.activeFocus ? Theme.focusRingWidth : Theme.lineWidth
            }

            Accessible.role: Accessible.EditableText
            Accessible.passwordEdit: field.secret
            Accessible.name: field.name
            Accessible.description: field.error !== "" ? field.error
                : (field.description !== "" ? field.description : field.help)
        }

        Label {
            objectName: "message"
            width: parent.width
            visible: text !== ""
            words: field.error !== "" ? field.error : field.help
            textStyle: Theme.Caption
            color: field.error !== "" ? Theme.danger : Theme.muted
            wrapMode: Text.Wrap
        }
    }

    // Beside the input and not in it, which would take the keys pressed on the button.
    IconButton {
        id: clear

        objectName: field.clearName
        x: field.width - width - Theme.space1
        y: (input.height - height) / 2
        visible: field.clearText !== "" && input.text !== ""
        enabled: input.enabled
        iconName: "x"
        text: field.clearText
        onClicked: {
            input.clear()
            input.forceActiveFocus(focusReason)
            field.cleared()
        }
    }

    onErrorChanged: if (error !== "" && input.activeFocus) input.Accessible.announce(error)
}
