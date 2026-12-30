// The controls: plain text, keyboard, focus ring, accessibility, light and dark, reduced motion.
import QtQuick
import QtTest
import io.github.dogusp.AsyaDrive
import io.github.dogusp.AsyaDrive.Testing

TestCase {
    id: testCase

    name: "Controls"
    width: 400
    height: 300
    visible: true
    when: windowShown

    Component {
        id: buttonComponent

        Button {
            text: "Start again"
            variant: Button.Primary
        }
    }

    Component {
        id: dialogComponent

        FocusScope {
            property alias first: firstButton
            property alias second: secondButton
            property alias dialog: theDialog
            property alias tip: theTip

            width: 400
            height: 300

            Button {
                id: firstButton
                text: "First"

                ToolTip {
                    id: theTip
                    delay: 0
                    text: "A tip"
                }
            }

            Button {
                id: secondButton
                y: 100
                text: "Second"
            }

            Dialog {
                id: theDialog
                title: "A question"
                buttons: Button {
                    text: "Cancel"
                    focus: true
                }
            }
        }
    }

    Component {
        id: labelComponent

        Label {}
    }

    Component {
        id: scrollComponent

        ScrollArea {
            property alias first: firstItem
            property alias second: secondItem

            width: 300
            height: 200

            Item {
                id: firstItem

                implicitWidth: 100
                implicitHeight: 40
            }

            Item {
                id: secondItem

                implicitWidth: 100
                implicitHeight: 10
            }
        }
    }

    Component {
        id: spinnerComponent

        Spinner {}
    }

    Component {
        id: iconComponent

        Icon {
            name: "cloud-off"
        }
    }

    // A switch and a box as the Rust side keeps them: they show what it says.
    Component {
        id: switchComponent

        Switch {
            property int asked: 0

            name: "Show in the system tray"
            description: "Where your desktop has a tray."
            onTurned: wanted => {
                asked += 1
                on = wanted
                known = true
            }
        }
    }

    Component {
        id: comboComponent

        ComboBox {
            property var asked: []

            name: "Appearance"
            model: ["Follow system", "Light", "Dark"]
            placeholder: "Not known"
            onChosen: index => {
                asked = [...asked, index]
                current = index
            }
        }
    }

    // Two ways, of which the first holds; what is asked for is counted, and nothing moves by itself.
    Component {
        id: choiceComponent

        ChoiceRow {
            property int asked: 0

            width: 300
            text: "Keep everything on this computer"
            description: "Every file is downloaded now."
            onChosen: ++asked
        }
    }

    Component {
        id: checkBoxComponent

        CheckBox {
            property int asked: 0

            width: 300
            text: "Include names"
            description: "Whoever gets the archive can read them."
            onTurned: wanted => {
                asked += 1
                on = wanted
            }
        }
    }

    Component {
        id: previewComponent

        TextPreview {
            width: 300
            height: implicitHeight
            name: "log.txt"
            lines: []
        }
    }

    SignalSpy {
        id: clicks

        signalName: "clicked"
    }

    function cleanup() {
        Theme.choice = Theme.FollowSystem
        Theme.reducedMotion = false
        clicks.clear()
        TestSupport.setAccessibility(false)
    }

    // Without a screen reader and with one: while one runs, Qt's templates write their own state over
    // what `Accessible` was given.
    function readers() {
        return [
            { tag: "alone", reader: false },
            { tag: "with a screen reader", reader: true }
        ]
    }

    function read(data) {
        if (data.reader && !TestSupport.setAccessibility(true))
            skip("this version of Qt writes its states only for a screen reader that runs")
    }

    function test_labels_are_plain_text() {
        const label = createTemporaryObject(labelComponent, testCase, { text: "<b>bold</b>" })
        compare(label.textFormat, Text.PlainText)
        compare(label.Accessible.role, Accessible.StaticText)
        compare(label.Accessible.name, "<b>bold</b>")
        compare(label.font.family, "Inter")
    }

    // DESIGN §14: a line never ends in "Asya" with "Drive" on the next one; what a screen reader
    // gets has an ordinary space.
    function test_the_name_of_the_app_stays_on_one_line() {
        const part = createTemporaryObject(labelComponent, testCase, { text: "Welcome to Asya" })
        const label = createTemporaryObject(labelComponent, testCase, {
            words: "Welcome to Asya Drive", wrapMode: Text.Wrap
        })
        compare(label.text, "Welcome to Asya\u00a0Drive")
        compare(label.Accessible.name, "Welcome to Asya Drive")
        compare(label.lineCount, 1)
        // Room for the first of the name's words, not for both.
        label.width = part.implicitWidth + 2
        compare(label.lineCount, 2)
        verify(label.contentWidth < part.implicitWidth, "the name was broken")
        label.words = "Asya Drive stopped. Start Asya Drive again."
        compare(label.text, "Asya\u00a0Drive stopped. Start Asya\u00a0Drive again.")
    }

    // A control taller than the room there is shows its top, not its end.
    function test_a_control_too_tall_for_the_page_shows_its_top() {
        const area = createTemporaryObject(scrollComponent, testCase)
        area.first.implicitHeight = 150
        area.second.implicitHeight = 400
        waitForPolish(area)
        area.second.forceActiveFocus()
        // Where it stands is known once the layout has placed it.
        tryVerify(() => area.contentY > 0 && Math.abs(
                      area.contentY - (area.column.y + area.second.y - Theme.pagePaddingVertical)) <= 1)
        // One that fits is shown whole.
        area.first.forceActiveFocus()
        area.second.implicitHeight = 60
        waitForPolish(area)
        area.contentY = 0
        area.second.forceActiveFocus()
        tryVerify(() => area.second.mapToItem(area, 0, area.second.height).y <= area.height)
    }

    // A column in the middle has room above it that does not help its end out from under a toast.
    function test_a_centred_page_scrolls_out_from_under_a_toast() {
        const area = createTemporaryObject(scrollComponent, testCase, { centred: true })
        waitForPolish(area)
        compare(area.contentHeight, area.height)
        verify(area.column.y > area.paddingTop)
        area.covered = 120
        const end = area.column.y + area.column.height - (area.contentHeight - area.height)
        verify(end <= area.height - area.covered, "the end stays covered")
        area.covered = 0
        compare(area.contentHeight, area.height)
    }

    function test_a_button_is_pressed_by_mouse_space_and_enter() {
        const button = createTemporaryObject(buttonComponent, testCase)
        clicks.target = button
        mouseClick(button)
        compare(clicks.count, 1)
        button.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        compare(clicks.count, 2)
        keyClick(Qt.Key_Return)
        compare(clicks.count, 3)
        keyClick(Qt.Key_Enter)
        compare(clicks.count, 4)
    }

    function test_a_disabled_button_does_nothing() {
        const button = createTemporaryObject(buttonComponent, testCase, { enabled: false })
        clicks.target = button
        mouseClick(button)
        compare(clicks.count, 0)
        fuzzyCompare(button.opacity, Theme.disabledOpacity, 0.001)
    }

    function test_keyboard_focus_shows_the_ring() {
        const button = createTemporaryObject(buttonComponent, testCase)
        const ring = findChild(button, "focusRing")
        verify(ring)
        verify(!ring.visible)
        button.forceActiveFocus(Qt.TabFocusReason)
        verify(button.visualFocus)
        verify(ring.visible)
        verify(Qt.colorEqual(ring.border.color, Theme.accent))
        // A mouse press focuses without the ring, as everywhere on the desktop.
        button.focus = false
        mouseClick(button)
        verify(!ring.visible)
    }

    function test_buttons_are_accessible() {
        const button = createTemporaryObject(buttonComponent, testCase)
        compare(button.Accessible.role, Accessible.Button)
        compare(button.Accessible.name, "Start again")
        verify(button.width >= Theme.pointerTarget)
        verify(button.height >= Theme.controlHeight)
        button.busy = true
        compare(button.Accessible.description, "Working")
        button.description = "Both ways."
        compare(button.Accessible.description, "Working. Both ways.")
        button.busy = false
        compare(button.Accessible.description, "Both ways.")
    }

    function test_button_colours_follow_the_theme_data() {
        return [
            { tag: "light", choice: Theme.Light },
            { tag: "dark", choice: Theme.Dark }
        ]
    }

    function test_button_colours_follow_the_theme(data) {
        Theme.choice = data.choice
        const button = createTemporaryObject(buttonComponent, testCase)
        verify(Qt.colorEqual(button.background.color, Theme.accent))
        verify(Qt.colorEqual(button.textColour, Theme.textOnAccent))
        button.variant = Button.Secondary
        // The fill changes colour over `Theme.fast`.
        tryVerify(() => Qt.colorEqual(button.background.color, Theme.field))
        verify(Qt.colorEqual(button.textColour, Theme.text))
        button.variant = Button.Quiet
        verify(Qt.colorEqual(button.textColour, Theme.textSoft))
    }

    function test_a_switch_is_turned_by_mouse_and_space() {
        const toggle = createTemporaryObject(switchComponent, testCase)
        compare(toggle.Accessible.role, Accessible.CheckBox)
        compare(toggle.Accessible.name, "Show in the system tray")
        compare(toggle.Accessible.description, "Where your desktop has a tray.")
        verify(toggle.Accessible.checkable && !toggle.Accessible.checked)
        verify(toggle.height >= Theme.pointerTarget)
        mouseClick(toggle)
        verify(toggle.on && toggle.Accessible.checked)
        // The click gave it the focus already; the keyboard comes from elsewhere.
        toggle.focus = false
        toggle.forceActiveFocus(Qt.TabFocusReason)
        verify(findChild(toggle, "focusRing").visible)
        keyClick(Qt.Key_Space)
        verify(!toggle.on)
        compare(toggle.asked, 2)

        // Busy or held, it takes nothing.
        toggle.busy = true
        keyClick(Qt.Key_Space)
        mouseClick(toggle)
        verify(findChild(toggle, "switchSpinner").visible)
        compare(toggle.Accessible.description, "Working. Where your desktop has a tray.")
        toggle.busy = false
        toggle.enabled = false
        mouseClick(toggle)
        compare(toggle.asked, 2)
    }

    function test_a_switch_and_its_template_say_the_same_data() {
        return readers()
    }

    // While a screen reader runs, Qt tells it the template's own state, whatever `Accessible` was
    // given; so the two are the same, before a press, after it, and when nobody takes the press.
    function test_a_switch_and_its_template_say_the_same(data) {
        read(data)
        const toggle = createTemporaryObject(switchComponent, testCase, { on: true })
        const same = on => {
            verify(toggle.checkable && toggle.Accessible.checkable)
            compare(toggle.checked, on)
            compare(toggle.Accessible.checked, on)
            compare(toggle.Accessible.role, Accessible.CheckBox)
            compare(toggle.Accessible.name, "Show in the system tray")
        }
        same(true)
        mouseClick(toggle)
        same(false)
        toggle.on = true
        same(true)
        toggle.busy = true
        mouseClick(toggle)
        same(true)
        toggle.busy = false
        toggle.known = false
        same(false)
    }

    function test_a_switch_nobody_can_speak_for_is_neither_on_nor_off() {
        Theme.reducedMotion = true
        const toggle = createTemporaryObject(switchComponent, testCase, { known: false })
        const thumb = findChild(toggle, "thumb")
        const track = findChild(toggle, "track")
        const middle = () => thumb.x + thumb.width / 2
        tryVerify(() => Math.abs(middle() - track.width / 2) < 1)
        verify(track.border.width > 0)
        verify(toggle.Accessible.checkStateMixed)
        verify(!toggle.Accessible.checked)
        // The first press turns it on, whatever it was.
        mouseClick(toggle)
        verify(toggle.known && toggle.on)
        tryVerify(() => middle() > track.width / 2)
        verify(!toggle.Accessible.checkStateMixed)
    }

    function test_switch_colours_follow_the_theme(data) {
        Theme.choice = data.choice
        const toggle = createTemporaryObject(switchComponent, testCase)
        const track = findChild(toggle, "track")
        const thumb = findChild(toggle, "thumb")
        tryVerify(() => Qt.colorEqual(track.color, Theme.control))
        verify(Qt.colorEqual(thumb.color, Theme.surface))
        toggle.on = true
        tryVerify(() => Qt.colorEqual(track.color, Theme.accent))
        verify(Qt.colorEqual(thumb.color, Theme.textOnAccent))
    }

    function test_switch_colours_follow_the_theme_data() {
        return test_button_colours_follow_the_theme_data()
    }

    // One that is there when the screen reader starts.
    function test_a_screen_reader_that_starts_later_hears_the_same() {
        const toggle = createTemporaryObject(switchComponent, testCase, { on: true })
        const box = createTemporaryObject(checkBoxComponent, testCase, { on: true })
        read({ reader: true })
        for (const control of [toggle, box]) {
            verify(control.Accessible.checkable)
            verify(control.Accessible.checked)
        }
    }

    function test_a_check_box_is_turned_by_mouse_and_space_data() {
        return readers()
    }

    function test_a_check_box_is_turned_by_mouse_and_space(data) {
        read(data)
        const box = createTemporaryObject(checkBoxComponent, testCase)
        const mark = findChild(box, "checkMark")
        const same = on => {
            verify(box.checkable && box.Accessible.checkable)
            compare(box.checked, on)
            compare(box.Accessible.checked, on)
            compare(mark.visible, on)
        }
        compare(box.Accessible.role, Accessible.CheckBox)
        compare(box.Accessible.name, "Include names")
        compare(box.Accessible.description, "Whoever gets the archive can read them.")
        verify(box.height >= Theme.pointerTarget)
        same(false)
        // The words are part of the target.
        mouseClick(box, box.width - 2, box.height - 2)
        same(true)
        verify(!findChild(box, "focusRing").visible)
        box.focus = false
        box.forceActiveFocus(Qt.TabFocusReason)
        verify(findChild(box, "focusRing").visible)
        keyClick(Qt.Key_Space)
        same(false)
        compare(box.asked, 2)
        // It shows what is so, whoever changed it.
        box.on = true
        same(true)
        box.enabled = false
        mouseClick(box)
        compare(box.asked, 2)
        same(true)
    }

    // The answer comes from the Rust side: until then, and when it is no, nothing moves.
    function test_a_check_box_does_not_turn_by_itself_data() {
        return readers()
    }

    function test_a_check_box_does_not_turn_by_itself(data) {
        read(data)
        const box = createTemporaryObject(plainCheckBox, testCase)
        mouseClick(box)
        verify(!box.on && !box.checked && !box.Accessible.checked)
        box.on = true
        verify(box.checked && box.Accessible.checked)
    }

    // Partly is a state of its own, to the eye and to a screen reader; a press asks for all of it.
    function test_a_check_box_can_be_partly_checked_data() {
        return readers()
    }

    function test_a_check_box_can_be_partly_checked(data) {
        read(data)
        const box = createTemporaryObject(plainCheckBox, testCase, { partly: true })
        verify(box.Accessible.checkStateMixed && !box.Accessible.checked && !box.checked)
        compare(findChild(box, "checkMark").visible, true)
        const asked = createTemporaryObject(spyComponent, testCase,
                                            { target: box, signalName: "turned" })
        mouseClick(box)
        compare(asked.signalArguments[0][0], true)
        // It moves when the Rust side says so.
        verify(box.Accessible.checkStateMixed && !box.checked)
        box.on = true
        verify(!box.checked, "partly comes before on")
        box.partly = false
        verify(box.checked && !box.Accessible.checkStateMixed)
    }

    Component {
        id: spyComponent

        SignalSpy {}
    }

    Component {
        id: toastComponent

        Toast {
            x: 20
            y: 100
            paneWidth: 400
        }
    }

    // A message about a change that waits stays until it is taken away, and says when it is wanted.
    function test_a_toast_about_a_change_that_waits_stays() {
        const says = (serial, stays) => ({ serial: serial, text: "Removing 2 folders", waiting: true,
                                           stays: stays, button: { text: "Undo", action: "undo" } })
        mouseMove(testCase, 1, 1)
        const toast = createTemporaryObject(toastComponent, testCase, { message: says(3, true) })
        const kept = createTemporaryObject(spyComponent, testCase,
                                           { target: toast, signalName: "kept" })
        verify(toast.open && !toast.counting)
        toast.action.forceActiveFocus(Qt.TabFocusReason)
        tryCompare(kept, "count", 1)
        compare(kept.signalArguments[0][0], 3)
        compare(kept.signalArguments[0][1], true)
        testCase.forceActiveFocus()
        tryCompare(kept, "count", 2)
        compare(kept.signalArguments[1][1], false)
        // An ordinary one counts.
        toast.message = says(4, false)
        verify(toast.open && toast.counting)
        toast.action.forceActiveFocus(Qt.TabFocusReason)
        compare(kept.count, 2)
        testCase.forceActiveFocus()
        toast.message = { serial: 0, text: "", waiting: false }
        verify(!toast.open)
    }

    // The time of a message the user was there for goes on when they turn to another window.
    function test_a_toast_that_was_seen_goes_without_the_window() {
        mouseMove(testCase, 1, 1)
        const says = { serial: 5, text: "Address copied", waiting: true }
        const toast = createTemporaryObject(toastComponent, testCase, { message: says })
        verify(toast.open && toast.counting)
        toast.away = true
        verify(toast.open && toast.counting)
        tryVerify(() => !toast.open, Theme.toastTurn + 2000)
    }

    // One that comes while the user is elsewhere waits for them, and not for ever.
    function test_a_toast_that_nobody_sees_goes_in_the_end() {
        mouseMove(testCase, 1, 1)
        const says = { serial: 6, text: "Signed in", waiting: false }
        const toast = createTemporaryObject(toastComponent, testCase,
                                            { message: says, away: true, patience: 400 })
        const finished = createTemporaryObject(spyComponent, testCase,
                                               { target: toast, signalName: "finished" })
        verify(toast.open && !toast.counting)
        tryVerify(() => !toast.open)
        compare(finished.count, 1)
        compare(finished.signalArguments[0][0], 6)
        // One whose reader comes back in time has its whole time from then on.
        toast.message = { serial: 7, text: "Signed in", waiting: false }
        verify(toast.open && !toast.counting)
        toast.away = false
        verify(toast.open && toast.counting)
        wait(600)
        verify(toast.open)
    }

    Component {
        id: plainCheckBox

        CheckBox {
            text: "Include names"
        }
    }

    function test_check_box_colours_follow_the_theme_data() {
        return test_button_colours_follow_the_theme_data()
    }

    function test_check_box_colours_follow_the_theme(data) {
        Theme.choice = data.choice
        const control = createTemporaryObject(checkBoxComponent, testCase)
        const box = findChild(control, "box")
        tryVerify(() => Qt.colorEqual(box.color, Theme.field))
        verify(Qt.colorEqual(box.border.color, Theme.control))
        verify(box.border.width > 0)
        control.on = true
        tryVerify(() => Qt.colorEqual(box.color, Theme.accent))
        verify(Qt.colorEqual(findChild(control, "checkMark").color, Theme.textOnAccent))
    }

    function test_a_long_text_is_read_line_by_line() {
        const lines = Array.from({ length: 3000 }, (_, line) => "line number " + line)
        lines[1] = ""
        const preview = createTemporaryObject(previewComponent, testCase, { lines: lines })
        const view = findChild(preview, "lines")
        waitForRendering(preview)
        compare(view.count, 3000)
        compare(preview.height, Theme.detailsLines * Theme.lineHeight(Theme.Small)
                                + 2 * Theme.space3)
        // Only what is on screen is there.
        verify(view.contentItem.children.length < 100, view.contentItem.children.length)
        compare(view.Accessible.role, Accessible.List)
        compare(view.Accessible.name, "log.txt")

        view.currentItem.forceActiveFocus(Qt.TabFocusReason)
        verify(findChild(preview, "focusRing").visible)
        const at = line => {
            tryCompare(view, "currentIndex", line)
            tryVerify(() => view.currentItem.activeFocus)
        }
        at(0)
        compare(view.currentItem.Accessible.role, Accessible.ListItem)
        compare(view.currentItem.Accessible.name, "line number 0")
        keyClick(Qt.Key_Down)
        at(1)
        compare(view.currentItem.Accessible.name, "Empty line")
        keyClick(Qt.Key_PageDown)
        at(Theme.detailsLines)
        keyClick(Qt.Key_End)
        at(2999)
        compare(view.currentItem.Accessible.name, "line number 2999")
        // The view follows with its next frame.
        tryVerify(() => view.currentItem.mapToItem(view, 0, view.currentItem.height).y
                        <= view.height + 1, 2000, "the last line is not in view")
        keyClick(Qt.Key_PageUp)
        at(2999 - (Theme.detailsLines - 1))
        keyClick(Qt.Key_Home)
        at(0)
        verify(view.contentItem.children.length < 200, view.contentItem.children.length)
    }

    function test_a_short_text_takes_no_more_room_than_it_needs() {
        const preview = createTemporaryObject(previewComponent, testCase, { lines: ["a", "b"] })
        compare(preview.height, 2 * Theme.lineHeight(Theme.Small) + 2 * Theme.space3)
        preview.lines = []
        compare(preview.height, Theme.lineHeight(Theme.Small) + 2 * Theme.space3)
    }

    function test_a_combo_box_with_the_keyboard() {
        const box = createTemporaryObject(comboComponent, testCase, { current: 1 })
        compare(box.displayText, "Light")
        compare(box.Accessible.role, Accessible.ComboBox)
        compare(box.Accessible.name, "Appearance, Light")
        // Wide enough for every choice, so it keeps its width.
        const width = box.implicitWidth
        box.forceActiveFocus(Qt.TabFocusReason)
        verify(findChild(box, "focusRing").visible)
        keyClick(Qt.Key_Down)
        compare(box.asked.length, 1)
        compare(box.displayText, "Dark")
        compare(box.implicitWidth, width)
        // Past the end nothing is asked for.
        keyClick(Qt.Key_Down)
        compare(box.asked.length, 1)

        keyClick(Qt.Key_Down, Qt.AltModifier)
        tryVerify(() => box.popup.opened)
        keyClick(Qt.Key_Up)
        keyClick(Qt.Key_Up)
        compare(box.asked.length, 1, "only looked at")
        keyClick(Qt.Key_Escape)
        tryVerify(() => !box.popup.visible)
        compare(box.displayText, "Dark")
        keyClick(Qt.Key_Space)
        tryVerify(() => box.popup.opened)
        keyClick(Qt.Key_Up)
        keyClick(Qt.Key_Return)
        tryVerify(() => !box.popup.visible)
        compare(box.current, 1)
    }

    function test_a_combo_box_shows_what_is_kept() {
        const box = createTemporaryObject(comboComponent, testCase, { current: -1 })
        compare(box.displayText, "Not known")
        box.current = 0
        compare(box.displayText, "Follow system")
        box.current = 2
        compare(box.displayText, "Dark")
        compare(box.asked.length, 0, "that is no choice of the user")
        mouseClick(box)
        tryVerify(() => box.popup.opened)
        // Its rows come with its first layout.
        tryVerify(() => findChild(box.popup.contentItem, "choice1") !== null)
        const row = findChild(box.popup.contentItem, "choice1")
        compare(row.Accessible.name, "Light")
        verify(!row.Accessible.selected)
        waitForRendering(row)
        mouseClick(row)
        compare(box.asked[0], 1)
        compare(box.displayText, "Light")
        tryVerify(() => !box.popup.visible)
    }

    function test_the_spinner_stands_still_with_reduced_motion() {
        const spinner = createTemporaryObject(spinnerComponent, testCase)
        verify(spinner.turning)
        compare(spinner.sweep, 270)
        Theme.reducedMotion = true
        verify(!spinner.turning)
        // A still, full ring.
        compare(spinner.sweep, 360)
        compare(spinner.Accessible.ignored, true)
    }

    function test_icons_draw_the_bundled_outline() {
        verify(IconSet.path("cloud-off").length > 0)
        verify(IconSet.path("cloud-check").length > 0)
        verify(IconSet.path("unplug").length > 0)
        verify(IconSet.path("cloud-exclamation-point").length > 0)
        compare(IconSet.path("no-such-icon"), "")
        const icon = createTemporaryObject(iconComponent, testCase, { size: Theme.iconStatus })
        compare(icon.width, Theme.iconStatus)
        compare(icon.Accessible.ignored, true)
    }

    // A tip that shows meanwhile makes Qt remember what had the focus when the tip came.
    function test_a_dialog_gives_the_focus_back_to_what_opened_it_data() {
        return [{ tag: "alone", tip: false }, { tag: "with a tip", tip: true }]
    }

    function test_a_dialog_gives_the_focus_back_to_what_opened_it(data) {
        const page = createTemporaryObject(dialogComponent, testCase)
        page.first.forceActiveFocus(Qt.TabFocusReason)
        if (data.tip) {
            page.tip.open()
            tryVerify(() => page.tip.opened)
        }
        page.second.forceActiveFocus(Qt.TabFocusReason)
        page.dialog.open()
        tryVerify(() => page.dialog.opened)
        verify(!page.second.activeFocus)
        page.dialog.close()
        tryVerify(() => !page.dialog.visible)
        verify(page.second.activeFocus)
        page.tip.close()
        tryVerify(() => !page.tip.visible)
        verify(page.second.activeFocus)
    }

    // Who took the focus while it closed wanted it.
    function test_a_dialog_leaves_the_focus_where_it_was_put_meanwhile() {
        const page = createTemporaryObject(dialogComponent, testCase)
        page.second.forceActiveFocus(Qt.TabFocusReason)
        page.dialog.open()
        tryVerify(() => page.dialog.opened)
        page.dialog.close()
        page.first.forceActiveFocus(Qt.TabFocusReason)
        tryVerify(() => !page.dialog.visible)
        verify(page.first.activeFocus)
    }

    // ---- One of a few ways (DESIGN §20.10) ---------------------------------------------------

    function test_a_way_is_asked_for_and_never_turns_by_itself() {
        const row = createTemporaryObject(choiceComponent, testCase)
        const dot = findChild(row, "dot")
        const same = on => {
            verify(row.checkable && row.Accessible.checkable)
            compare(row.checked, on)
            compare(row.Accessible.checked, on)
            compare(dot.visible, on)
        }
        compare(row.Accessible.role, Accessible.RadioButton)
        compare(row.Accessible.name, "Keep everything on this computer")
        compare(row.Accessible.description, "Every file is downloaded now.")
        same(false)
        mouseClick(row)
        compare(row.asked, 1)
        same(false)
        // The click gave it the focus: it comes again, by the keyboard.
        row.focus = false
        row.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        compare(row.asked, 2)
        same(false)
        verify(findChild(row, "focusRing").visible)

        // The one that holds is not asked for again, and stays.
        row.on = true
        same(true)
        mouseClick(row)
        keyClick(Qt.Key_Space)
        compare(row.asked, 2)
        same(true)
        row.on = false
        same(false)
    }

    function test_a_way_that_cannot_be_had_says_why() {
        const row = createTemporaryObject(choiceComponent, testCase, {
            possible: false, description: "Needs the package fuse3."
        })
        compare(row.Accessible.description, "Not available. Needs the package fuse3.")
        mouseClick(row)
        // The keyboard comes to it, so that the reason is heard.
        row.forceActiveFocus(Qt.TabFocusReason)
        verify(row.activeFocus)
        keyClick(Qt.Key_Space)
        compare(row.asked, 0)
        verify(!row.checked && !row.Accessible.checked)
    }

    function test_the_words_of_a_way_can_be_read_data() {
        return [{tag: "light", choice: Theme.Light}, {tag: "dark", choice: Theme.Dark}]
    }

    function test_the_words_of_a_way_can_be_read(data) {
        Theme.choice = data.choice
        const can = createTemporaryObject(choiceComponent, testCase)
        const not = createTemporaryObject(choiceComponent, testCase, { possible: false })
        tryVerify(() => Qt.colorEqual(can.background.color, Theme.surface))
        verify(Qt.colorEqual(findChild(can, "choiceText").color, Theme.muted))
        // A reason is as easy to read as any other text.
        verify(Qt.colorEqual(findChild(not, "choiceText").color, Theme.text))
        verify(Qt.colorEqual(findChild(can, "mark").border.color, Theme.control))
        can.on = true
        verify(Qt.colorEqual(findChild(can, "mark").border.color, Theme.accent))
        Theme.choice = Theme.FollowSystem
    }
}
