// The window itself: its size, the page it shows for each state of the link, what its buttons
// ask the link, and, on the tests' private bus where no daemon can be started, the real link's
// answer.
import QtQuick
import QtTest
import io.github.dogusp.AsyaDrive

TestCase {
    id: testCase

    name: "Main"
    when: windowShown

    // Stands in for DaemonStatus, so each state can be shown on demand.
    Component {
        id: fakeComponent

        QtObject {
            property int phase: DaemonStatus.Connecting
            property string appVersion: "1.0.0"
            property string daemonVersion: ""
            property string problem: ""
            property string body: ""
            property bool busy: false
            property int startRequests: 0

            function startAgain() {
                startRequests += 1
            }
        }
    }

    Component {
        id: mainComponent

        Main {}
    }

    // Stands in for WindowMemory: the size the window opens with, and what it hears.
    Component {
        id: fakeMemoryComponent

        QtObject {
            property int width: 900
            property int height: 650
            property bool maximized: false
            property var reports: []
            property int screenChanges: 0
            property int shownCalls: 0
            // The desktop draws the title bar.
            property bool desktopBar: false
            // The flags of a window whose frame the system draws, as on a Mac; 0 for none.
            property int systemFrame: 0
            property int titleDoubleClicks: 0

            function titleDoubleClicked() {
                titleDoubleClicks += 1
                return systemFrame !== 0
            }

            function report(width, height, visibility) {
                reports = reports.concat([[width, height, visibility]])
            }

            function screenChanged() {
                screenChanges += 1
            }

            function shown() {
                shownCalls += 1
            }
        }
    }

    // The real one; the test runner gives it a state folder holding 700×500, not maximised.
    Component {
        id: realMemoryComponent

        WindowMemory {}
    }

    // The real link to the daemon, as App.qml gives the window.
    Component {
        id: realStatusComponent

        DaemonStatus {}
    }

    SignalSpy {
        id: phaseChanges

        signalName: "phaseChanged"
    }

    function cleanup() {
        phaseChanges.clear()
    }

    function pageText(window, objectName) {
        return findChild(window.contentItem, objectName)
    }

    function shown(window) {
        tryVerify(() => window.visible)
        waitForRendering(window.contentItem)
        return window
    }

    function test_the_window_has_its_title_and_sizes() {
        const fake = createTemporaryObject(fakeComponent, testCase)
        const window = createTemporaryObject(mainComponent, testCase, { status: fake })
        compare(window.title, "Asya Drive")
        compare(window.width, 820)
        compare(window.height, 640)
        compare(window.minimumWidth, 640)
        compare(window.minimumHeight, 480)
    }

    function test_the_window_opens_with_the_remembered_size() {
        const fake = createTemporaryObject(fakeComponent, testCase)
        const memory = createTemporaryObject(fakeMemoryComponent, testCase)
        const window = shown(createTemporaryObject(mainComponent, testCase,
                                                   { status: fake, memory: memory }))
        compare(window.width, 900)
        compare(window.height, 650)
        compare(window.visibility, Window.Windowed)
        // Every change of size or state is reported, with the window's visibility.
        window.width = 1000
        tryVerify(() => memory.reports.some(r => r[0] === 1000 && r[1] === window.height
                                                 && r[2] === Window.Windowed))
        window.height = 700
        tryVerify(() => memory.reports.some(r => r[0] === 1000 && r[1] === 700))
        const before = memory.reports.length
        window.showMinimized()
        tryVerify(() => memory.reports.length > before
                        && memory.reports[memory.reports.length - 1][2] === Window.Minimized)
    }

    // The memory hears once that the first frame was shown, however many frames follow.
    function test_the_first_frame_is_reported_once() {
        const fake = createTemporaryObject(fakeComponent, testCase)
        const memory = createTemporaryObject(fakeMemoryComponent, testCase)
        const window = shown(createTemporaryObject(mainComponent, testCase,
                                                   { status: fake, memory: memory }))
        tryCompare(memory, "shownCalls", 1)
        window.width = 950
        waitForRendering(window.contentItem)
        window.width = 960
        waitForRendering(window.contentItem)
        compare(memory.shownCalls, 1)
    }

    // A size fitted again for another screen reaches the window.
    function test_a_refitted_size_resizes_the_window() {
        const fake = createTemporaryObject(fakeComponent, testCase)
        const memory = createTemporaryObject(fakeMemoryComponent, testCase)
        const window = shown(createTemporaryObject(mainComponent, testCase,
                                                   { status: fake, memory: memory }))
        memory.width = 760
        memory.height = 560
        tryCompare(window, "width", 760)
        tryCompare(window, "height", 560)
    }

    function test_a_window_remembered_maximised_opens_maximised() {
        const fake = createTemporaryObject(fakeComponent, testCase)
        const memory = createTemporaryObject(fakeMemoryComponent, testCase, { maximized: true })
        const window = shown(createTemporaryObject(mainComponent, testCase,
                                                   { status: fake, memory: memory }))
        tryCompare(window, "visibility", Window.Maximized)
        verify(memory.reports.some(r => r[2] === Window.Maximized))
    }

    function test_the_real_memory_reads_the_state_file() {
        const memory = createTemporaryObject(realMemoryComponent, testCase)
        compare(memory.width, 700)
        // On a Mac Qt adds the height of a title bar as it creates the window: 500 is what it has then.
        if (memory.systemFrame)
            verify(memory.height < 500)
        else
            compare(memory.height, 500)
        const height = memory.height
        compare(memory.maximized, false)
        const fake = createTemporaryObject(fakeComponent, testCase)
        const window = shown(createTemporaryObject(mainComponent, testCase,
                                                   { status: fake, memory: memory }))
        compare(window.width, 700)
        compare(window.height, 500)
        compare(window.visibility, Window.Windowed)
        // The remembered size fits this screen: on it, nothing is refitted.
        memory.screenChanged()
        compare(memory.width, 700)
        compare(memory.height, height)
    }

    function test_each_state_shows_its_page() {
        const fake = createTemporaryObject(fakeComponent, testCase)
        const window = shown(createTemporaryObject(mainComponent, testCase, { status: fake }))
        tryVerify(() => window.page?.Accessible.name === "Connecting to Asya Drive…")

        // Running without its accounts yet: still connecting (tst_accounts.qml has the rest).
        fake.phase = DaemonStatus.Running
        compare(window.page?.Accessible.name, "Connecting to Asya Drive…")

        fake.problem = "It didn't answer in time."
        fake.phase = DaemonStatus.Stopped
        tryVerify(() => pageText(window, "startAgain") !== null)
        const button = pageText(window, "startAgain")
        compare(button.text, "Start again")
        // The page's one action has the focus as soon as the page shows.
        tryVerify(() => button.activeFocus)
        waitForRendering(button)
        mouseClick(button)
        compare(fake.startRequests, 1)

        fake.busy = true
        fake.phase = DaemonStatus.Starting
        tryCompare(pageText(window, "startAgain"), "text", "Starting…")
        verify(pageText(window, "startAgain").busy)
        fake.busy = false

        fake.phase = DaemonStatus.NoBus
        tryVerify(() => pageText(window, "tryAgain") !== null)
        waitForRendering(pageText(window, "tryAgain"))
        mouseClick(pageText(window, "tryAgain"))
        compare(fake.startRequests, 2)

        fake.problem = "It didn't answer in time."
        fake.phase = DaemonStatus.NotAnswering
        tryVerify(() => window.page?.Accessible.name === "Asya Drive isn't answering")
        const retry = pageText(window, "tryAgain")
        compare(retry.text, "Try again")
        tryVerify(() => retry.activeFocus)
        keyClick(Qt.Key_Return)
        compare(fake.startRequests, 3)
        fake.busy = true
        tryCompare(retry, "text", "Trying again…")
        verify(retry.busy)
        fake.busy = false

        // The owner of the daemon's name failed the owner check (DESIGN §4.5): the page shows
        // the body the link gives, and follows it when the reason changes.
        const isnt = "The program answering in its place isn't the Asya Drive service installed "
                     + "on this system, so this window sends it nothing: no sign-in, no settings."
        fake.problem = "It wasn't started by your session's systemd as asya-drived.service."
        fake.body = isnt
        fake.phase = DaemonStatus.NotOurService
        tryVerify(() => window.page?.Accessible.name
                  === "Asya Drive can't trust its background service")
        compare(window.page.body, isnt)
        compare(window.page.Accessible.description, isnt + " "
                + "It wasn't started by your session's systemd as asya-drived.service.")
        const couldNot = "Asya Drive couldn't make sure the program answering in its place is the "
                         + "Asya Drive service installed on this system, so this window sends it "
                         + "nothing: no sign-in, no settings."
        fake.body = couldNot
        fake.problem = "The check didn't finish in time: systemd or the message bus didn't answer."
        compare(window.page.body, couldNot)
        fake.body = isnt
        fake.problem = "It wasn't started by your session's systemd as asya-drived.service."
        const check = pageText(window, "tryAgain")
        compare(check.text, "Try again")
        tryVerify(() => check.activeFocus)
        verify(window.page.announcement.endsWith(
                   "It wasn't started by your session's systemd as asya-drived.service."))
        keyClick(Qt.Key_Space)
        compare(fake.startRequests, 4)
        fake.busy = true
        tryCompare(check, "text", "Trying again…")
    }

    // Tab and Shift+Tab on a page whose one control already has the focus: Qt finds nowhere
    // else to go and would leave the focus as the page set it, with no ring; the window gives it
    // again as Tab would, so the ring shows (DESIGN §4.3; found with tools/desktop-tests on GNOME
    // and Plasma). Each key from a fresh page, whose focus came with it and shows no ring.
    function test_tab_shows_the_focus_ring_on_a_page_with_one_control_data() {
        return [
            { tag: "Tab", key: Qt.Key_Tab, modifiers: Qt.NoModifier },
            { tag: "Shift+Tab", key: Qt.Key_Tab, modifiers: Qt.ShiftModifier },
            { tag: "Backtab", key: Qt.Key_Backtab, modifiers: Qt.ShiftModifier },
        ]
    }

    function test_tab_shows_the_focus_ring_on_a_page_with_one_control(data) {
        const fake = createTemporaryObject(fakeComponent, testCase,
                                           { phase: DaemonStatus.Stopped })
        // With its own title bar the window has more controls.
        const memory = createTemporaryObject(fakeMemoryComponent, testCase, { desktopBar: true })
        const window = shown(createTemporaryObject(mainComponent, testCase,
                                                   { status: fake, memory: memory }))
        tryVerify(() => pageText(window, "startAgain") !== null)
        const button = pageText(window, "startAgain")
        const ring = findChild(button, "focusRing")
        tryVerify(() => button.activeFocus)
        // Opening a page is not a keyboard action: no ring yet.
        verify(!button.visualFocus)
        verify(!ring.visible)

        keyClick(data.key, data.modifiers)
        verify(button.activeFocus)
        verify(button.visualFocus)
        verify(ring.visible)
        // And again: the ring stays, the focus does not wander.
        keyClick(data.key, data.modifiers)
        verify(button.activeFocus)
        verify(ring.visible)

        keyClick(Qt.Key_Space)
        compare(fake.startRequests, 1)
    }

    // From the page's one control Tab goes round through the window buttons.
    function test_tab_reaches_the_window_buttons() {
        const fake = createTemporaryObject(fakeComponent, testCase,
                                           { phase: DaemonStatus.Stopped })
        const window = shown(createTemporaryObject(mainComponent, testCase, { status: fake }))
        tryVerify(() => pageText(window, "startAgain")?.activeFocus)
        for (const name of ["minimise", "maximise", "close", "startAgain"]) {
            keyClick(Qt.Key_Tab)
            const button = pageText(window, name)
            verify(button.activeFocus, name)
            verify(findChild(button, "focusRing").visible, name)
        }
        // There is nothing a menu could do while Asya Drive does not run.
        verify(!pageText(window, "menuButton").visible)
        keyClick(Qt.Key_F10)
        verify(!window.titleBar.menu.visible)
    }

    // ---- The system's part of the frame (DESIGN §4.6, "Windows and macOS") ---------------------

    // Double clicks on the title bar's empty space. Qt Test sets the time stamps of two clicks too far
    // apart for one, so a single click gives the point the handler then reports it with.
    function doubleClickTheBar(window) {
        const taps = window.titleBar.taps
        let point = null
        const tapped = at => point = at
        taps.tapped.connect(tapped)
        const area = pageText(window, "dragArea")
        mouseClick(area, area.width / 2, area.height / 2)
        taps.tapped.disconnect(tapped)
        verify(point !== null)
        taps.doubleTapped(point, Qt.LeftButton)
    }

    // On a Mac: a plain window, so that this runs on every system.
    function test_the_systems_own_buttons_take_the_place_of_ours() {
        const fake = createTemporaryObject(fakeComponent, testCase,
                                           { phase: DaemonStatus.Stopped })
        const memory = createTemporaryObject(fakeMemoryComponent, testCase,
                                             { systemFrame: Qt.Window })
        const window = shown(createTemporaryObject(mainComponent, testCase,
                                                   { status: fake, memory: memory }))
        verify(window.ownBar)
        verify(!(window.flags & Qt.FramelessWindowHint))
        for (const name of ["minimise", "maximise", "close"])
            verify(!pageText(window, name).visible, name)
        // No frame, corners or edges of ours, and nothing see-through.
        verify(!window.floating)
        compare(window.frameWidth, 0)
        compare(window.corner, 0)
        compare(Theme.windowBand, 0)
        compare(window.color.a, 1)

        // Until the buttons are measured the bar is as anywhere else.
        const title = pageText(window, "windowTitle")
        verify(title.visible)
        compare(window.pageTop, Theme.titleArea)
        compare(title.mapToItem(window.contentItem, 0, 0).x, Theme.space4)
        // Then it starts after them and has them in its middle.
        window.systemButtons = 69
        window.systemBar = 38
        tryCompare(window, "pageTop", 38)
        compare(window.titleBar.height, 38)
        tryVerify(() => title.mapToItem(window.contentItem, 0, 0).x === 69 + Theme.space2)
        // Full screen: they are gone.
        window.systemButtons = 0
        tryVerify(() => title.mapToItem(window.contentItem, 0, 0).x === Theme.space4)

        // The one button of the page is the only stop.
        tryVerify(() => pageText(window, "startAgain")?.activeFocus)
        keyClick(Qt.Key_Tab)
        verify(pageText(window, "startAgain").activeFocus)

        // What a double click does is the system's.
        doubleClickTheBar(window)
        compare(memory.titleDoubleClicks, 1)
        wait(50)
        compare(window.visibility, Window.Windowed)
    }

    function test_a_double_click_is_ours_where_the_system_has_nothing_for_it() {
        const fake = createTemporaryObject(fakeComponent, testCase)
        const memory = createTemporaryObject(fakeMemoryComponent, testCase)
        const window = shown(createTemporaryObject(mainComponent, testCase,
                                                   { status: fake, memory: memory }))
        doubleClickTheBar(window)
        compare(memory.titleDoubleClicks, 1)
        tryCompare(window, "visibility", Window.Maximized)
    }

    function test_the_keys_for_the_systems_buttons_data() {
        return [
            { tag: "a Mac's frame", frame: Qt.Window },
            { tag: "our own", frame: 0 },
        ]
    }

    function test_the_keys_for_the_systems_buttons(data) {
        const fake = createTemporaryObject(fakeComponent, testCase)
        const memory = createTemporaryObject(fakeMemoryComponent, testCase,
                                             { systemFrame: data.frame })
        const window = shown(createTemporaryObject(mainComponent, testCase,
                                                   { status: fake, memory: memory }))
        window.requestActivate()
        tryVerify(() => window.active)
        const asked = visibility => memory.reports.some(r => r[2] === visibility)
        keyClick(Qt.Key_F, Qt.ControlModifier | Qt.MetaModifier)
        if (data.frame) {
            tryVerify(() => asked(Window.FullScreen))
            tryCompare(window, "visibility", Window.FullScreen)
            keyClick(Qt.Key_F, Qt.ControlModifier | Qt.MetaModifier)
            tryCompare(window, "visibility", Window.Windowed)
        }
        keyClick(Qt.Key_M, Qt.ControlModifier)
        if (data.frame) {
            tryVerify(() => asked(Window.Minimized))
            return
        }
        // Elsewhere those keys are nobody's.
        wait(50)
        verify(!asked(Window.FullScreen) && !asked(Window.Minimized))
        compare(window.visibility, Window.Windowed)
    }

    // Windows 11 has the pointer over Maximise, and Qt hears nothing of it.
    function test_the_maximise_button_shows_what_windows_does_with_it_data() {
        return [{ tag: "light", choice: Theme.Light }, { tag: "dark", choice: Theme.Dark }]
    }

    function test_the_maximise_button_shows_what_windows_does_with_it(data) {
        const fake = createTemporaryObject(fakeComponent, testCase)
        const window = shown(createTemporaryObject(mainComponent, testCase, { status: fake }))
        Theme.choice = data.choice
        const button = pageText(window, "maximise")
        const circle = findChild(button, "circle")
        const is = colour => tryVerify(() => Qt.colorEqual(circle.color, colour))
        is(Theme.titleButton)
        button.systemOver = true
        is(Theme.titleButtonHover)
        button.systemDown = true
        is(Theme.titleButtonPressed)
        button.systemOver = false
        button.systemDown = false
        is(Theme.titleButton)
        // How `cpp/window_frame_windows.cpp` clicks it.
        button.click()
        tryCompare(window, "visibility", Window.Maximized)
        Theme.choice = Theme.FollowSystem
    }

    // Ctrl+Tab and Alt+Tab are not focus keys (Qt's own rule): the page's focus stays as it
    // came, with no ring.
    function test_ctrl_and_alt_tab_do_not_move_the_focus_data() {
        return [
            { tag: "Ctrl+Tab", modifiers: Qt.ControlModifier },
            { tag: "Alt+Tab", modifiers: Qt.AltModifier },
            { tag: "Ctrl+Shift+Tab", modifiers: Qt.ControlModifier | Qt.ShiftModifier },
        ]
    }

    function test_ctrl_and_alt_tab_do_not_move_the_focus(data) {
        const fake = createTemporaryObject(fakeComponent, testCase,
                                           { phase: DaemonStatus.Stopped })
        const window = shown(createTemporaryObject(mainComponent, testCase, { status: fake }))
        tryVerify(() => pageText(window, "startAgain") !== null)
        const button = pageText(window, "startAgain")
        const ring = findChild(button, "focusRing")
        tryVerify(() => button.activeFocus)
        keyClick(Qt.Key_Tab, data.modifiers)
        verify(button.activeFocus)
        verify(!button.visualFocus)
        verify(!ring.visible)
    }

    // When the window's background thread could not start, Try again on the No session bus
    // page pulses `busy` (DaemonStatus.startAgain); a retry that fails the same way changes no
    // text, and its end is still shown and announced.
    function test_a_retry_that_fails_the_same_way_is_shown_and_announced() {
        const fake = createTemporaryObject(fakeComponent, testCase,
            { phase: DaemonStatus.NoBus,
              problem: "cannot start the window's background thread: Resource temporarily unavailable" })
        const window = shown(createTemporaryObject(mainComponent, testCase, { status: fake }))
        tryVerify(() => pageText(window, "tryAgain") !== null)
        const page = window.page
        const button = pageText(window, "tryAgain")
        announcements.target = page
        announcements.clear()
        fake.busy = true
        compare(button.text, "Trying again…")
        verify(button.busy)
        fake.busy = false
        announcements.wait(1000)
        compare(announcements.count, 1)
        compare(announcements.signalArguments[0][0],
                "Asya Drive can't be reached. cannot start the window's background thread: "
                + "Resource temporarily unavailable")
        compare(button.text, "Try again")
    }

    SignalSpy {
        id: announcements

        signalName: "announced"
    }

    // The real link, on the tests' private bus: nothing can start the daemon there, so the
    // window shows "Asya Drive stopped" and says why, and Start again asks again.
    function test_the_real_link_reports_a_daemon_that_cannot_be_started() {
        const status = createTemporaryObject(realStatusComponent, testCase)
        const window = shown(createTemporaryObject(mainComponent, testCase, { status: status }))
        compare(status.appVersion.length > 0, true)
        tryCompare(status, "phase", DaemonStatus.Stopped, 15000)
        compare(status.problem,
                "It isn't installed for this session, so it can't be started from here.")
        tryVerify(() => pageText(window, "startAgain") !== null)
        // Start again goes through Starting, then back to Stopped: at least two changes.
        phaseChanges.target = status
        phaseChanges.clear()
        mouseClick(pageText(window, "startAgain"))
        tryVerify(() => phaseChanges.count >= 2, 15000)
        compare(status.phase, DaemonStatus.Stopped)
        compare(status.busy, false)
        compare(status.daemonVersion, "")
    }
}
