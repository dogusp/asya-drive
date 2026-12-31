// The account screens in the real window (DESIGN §15): App with its real Rust side, on the
// tests' private bus, against a fake daemon whose accounts and answers each test sets
// (TestSupport.tell). What each page says and does, where the focus is, and the keys.
import QtQuick
import QtTest
import io.github.dogusp.AsyaDrive
import io.github.dogusp.AsyaDrive.Testing

TestCase {
    id: testCase

    name: "Accounts"
    when: windowShown

    Component {
        id: appComponent

        App {}
    }

    // Pastes what the window put on the clipboard.
    TextEdit {
        id: clipboard
    }

    // Another program's window: without a parent, or the app's window would count as active with
    // it.
    Window {
        id: other

        transientParent: null
        width: 100
        height: 100
    }

    property var app: null

    // Where the focus went last, and how: a failure that comes on another computer alone says it.
    readonly property Item focusItem: app?.activeFocusItem ?? null
    property var trail: []
    onFocusItemChanged: {
        const name = focusItem ? focusItem.objectName || String(focusItem).split("(")[0] : "nothing"
        const at = app?.contentItem.children.length && work() ? work().place + (work().dialogOpen ? " dialog" : "")
                                                                : ""
        trail = trail.concat([name + " (" + at + (app?.active ? "" : ", not active") + ")"]).slice(-20)
    }

    function init() {
        compare(TestSupport.runDaemon(true), "")
    }

    function cleanup() {
        if (app)
            app.destroy()
        app = null
        TestSupport.runDaemon(false)
        TestSupport.setAccessibility(false)
        Theme.textScale = 1
        Theme.choice = Theme.FollowSystem
        wait(0)
    }

    function tell(line) {
        compare(TestSupport.tell(line), "", line)
    }

    // Opens the window with these accounts, once its first page shows.
    function open(accounts) {
        if (accounts)
            tell("accounts " + accounts)
        app = appComponent.createObject(testCase)
        verify(app)
        tryVerify(() => app.visible)
        app.requestActivate()
        tryVerify(() => app.active)
        tryVerify(() => work() !== null, 10000, "the daemon's accounts never showed")
        // Past the moment in which dialogs take no key.
        wait(Theme.keyGuard + 50)
        return app
    }

    // The Workspace.
    function work() {
        const item = app.page
        return item && item.pane !== undefined ? item : null
    }

    function find(name) {
        return item(name, app.contentItem) ?? item(name, work()?.dialog.contentItem)
    }

    // What a screen reader is told of something that opens and closes. Qt 6.8 has no words for it.
    function saysOpen(item, open) {
        if (item.Accessible.expanded === undefined)
            return
        verify(item.Accessible.expandable)
        compare(item.Accessible.expanded, open)
    }

    // The visible item of this name.
    function item(name, root) {
        if (!root || !root.visible)
            return null
        if (root.objectName === name)
            return root
        const children = root.contentItem && root.contentItem !== root && root.children.length === 0
            ? [root.contentItem] : root.children
        for (let i = 0; i < children.length; ++i) {
            const found = item(name, children[i])
            if (found)
                return found
        }
        return null
    }

    function shows(name) {
        tryVerify(() => find(name) !== null, 5000, "no " + name)
        return find(name)
    }

    // Where the lower edge of `target` is in the window.
    function bottomOf(target) {
        return target.mapToItem(app.contentItem, 0, target.height).y
    }

    // Waits until `view` has stopped moving.
    function still(view) {
        let last = NaN
        let same = 0
        for (let i = 0; i < 200 && same < 5; ++i) {
            same = view.contentY === last ? same + 1 : 0
            last = view.contentY
            wait(20)
        }
        verify(same >= 5, "it never came to rest")
    }

    // Waits for the toast's end. The pointer resting on it would hold it, and so would another
    // window in front: on a real screen, leave the mouse alone while this runs.
    function toastGone(toast) {
        mouseMove(app.contentItem, 1, 1)
        tryCompare(toast, "open", false, Theme.undoGrace + 4000,
                   "the toast stays: the pointer is on it, or the window is not the active one")
    }

    // What `opener` opened is in view, or, being too tall for that, starts at the top with it.
    function revealedIn(scroller, opener, opened) {
        const top = opener.mapToItem(scroller, 0, 0).y
        const bottom = opened.mapToItem(scroller, 0, opened.height).y
        return top >= 0 && (bottom <= scroller.height || top <= Theme.space2 + 1)
    }

    // Clicks `target` where it is once the layout has settled: one that has just appeared is
    // still moved by it, and a list whose rows have moved takes no click for a moment.
    function click(target) {
        waitForPolish(app)
        tryVerify(() => !(work()?.pane.item?.guarded ?? false))
        bringIntoView(target)
        mouseClick(target)
    }

    // Scrolls to `target` as someone with the wheel does before a click: what is out of view can't
    // be clicked.
    function bringIntoView(target) {
        const middle = item => target.mapToItem(item, target.width / 2, target.height / 2).y
        for (let item = target.parent; item; item = item.parent) {
            if (!(item instanceof Flickable))
                continue
            const room = item.height - (item.covered ?? 0)
            const over = target.mapToItem(item, 0, target.height).y - room
            const under = target.mapToItem(item, 0, 0).y
            if (over > 0)
                item.contentY += Math.min(over, Math.max(under, 0))
            else if (under < 0)
                item.contentY += under
            waitForPolish(app)
            verify(middle(item) >= 0 && middle(item) <= item.height,
                   target.objectName + " can't be scrolled into view")
        }
        const at = middle(app.contentItem)
        verify(at >= 0 && at <= app.height, target.objectName + " is outside the window")
    }

    // Without the isolates around names and with ordinary spaces (DESIGN §14): nobody sees either.
    function plain(text) {
        return (text ?? "").replace(/[\u2068\u2069]/g, "").replace(/\u00a0/g, " ")
    }

    // Waits for `done`, and says what `seen` gives when it never comes.
    function until(done, seen) {
        for (let i = 0; i < 100 && !done(); ++i)
            wait(50)
        // Who asked, as the place of the failure is always this line.
        verify(done(), done() ? "" : seen() + "\n" + new Error().stack.split("\n").slice(1, 4).join("\n"))
    }

    // Waits until the rows of a list stand still, and gives the middle of `button` in the window: a click
    // that decides something is refused while they move.
    function restingPlace(button) {
        const place = () => button.mapToItem(app.contentItem, button.width / 2, button.height / 2)
        let before = place()
        let still = 0
        // Seen at the same place several times, as `until` looks: two looks in one frame say nothing, for
        // no animation goes on between them.
        until(() => {
            waitForPolish(app)
            const now = place()
            const same = now.x === before.x && now.y === before.y && !work().pane.item.unsettled
            still = same ? still + 1 : 0
            before = now
            return still > 3
        }, () => "the rows still move")
        return before
    }

    function says(name, text) {
        until(() => plain(find(name)?.text) === text,
              () => name + " reads: " + plain(find(name)?.text) + "\nwanted: " + text)
    }

    function focused(name) {
        // Rows have parts of the same name: the one with the focus counts.
        until(() => (find(name)?.activeFocus ?? false)
                    || (app.activeFocusItem?.objectName === name && app.activeFocusItem.visible),
              () => name + " has no focus; it is on " + app.activeFocusItem + " "
                    + app.activeFocusItem?.objectName + "; before: " + trail.join(", "))
    }

    function dialogIs(title) {
        until(() => work().dialog.opened && plain(work().dialog.title) === title,
              () => "the dialog is: " + plain(work().dialog.title) + "\nwanted: " + title)
        // It has said its words and put the focus on the control of its state.
        tryVerify(() => work().dialog.said === work().dialog.situation)
        // A new question takes no answer for a moment.
        tryCompare(work().dialog, "guarded", false)
    }

    function noDialog() {
        tryVerify(() => !work().dialog.visible, 5000)
    }

    // The title bar's last stops. A Mac has buttons of its own in place of ours.
    function barsEnd() {
        return app.systemFrame ? ["menuButton"] : ["menuButton", "minimise", "maximise", "close"]
    }

    // The name of each control Tab stops at, from the one with the focus back to it.
    function stops() {
        const names = []
        const first = app.activeFocusItem
        do {
            const now = app.activeFocusItem
            names.push(now.objectName === "input" ? now.parent.parent.objectName : now.objectName)
            keyClick(Qt.Key_Tab)
        } while (app.activeFocusItem !== first && names.length < 40)
        // A dialog keeps the focus inside.
        if (work()?.dialogOpen) {
            verify(!names.includes("menuButton") && !names.includes("close"))
            return names
        }
        // The title bar's are the same on every page, one after the other.
        const bar = (find("sidebarToggle") ? ["sidebarToggle"] : [])
            .concat(barsEnd())
        const at = names.indexOf(bar[0])
        compare(names.splice(at, bar.length), bar)
        return names
    }

    // No text under `root` ends right of `edge`.
    function nothingLeaves(root, edge) {
        waitForPolish(app)
        for (const label of texts(root, [])) {
            const right = label.mapToItem(edge, label.width, 0).x
            verify(right <= edge.width + 1, label.text + " reaches " + right)
        }
    }

    // Everything is set in our font, and nothing on screen is an empty box: every text has the room its shortest line needs, and
    // one that does not wrap or end in "…" has all of its width.
    function nothingIsCut() {
        waitForRendering(app.contentItem)
        // A window that was made smaller is laid out in more than one step.
        const hasRoom = root => texts(root, []).every(label => label.width > 0 && label.height > 0)
        for (const root of [work() ?? app.contentItem, work()?.dialog.contentItem]) {
            for (let tries = 0; tries < 50 && !hasRoom(root); tries++)
                wait(20)
            for (const label of texts(root, [])) {
                // Ours, whatever the desktop's font is.
                compare(label.font.family, Theme.font(Theme.Body, false, false).family,
                        label.text)
                verify(label.width > 0 && label.height > 0, "no room for: " + label.text)
                if (label.wrapMode === Text.NoWrap && label.elide === Text.ElideNone)
                    verify(label.width >= label.implicitWidth - 1, "cut: " + label.text)
                verify(label.lineCount === undefined || label.text.includes(" ")
                       || label.lineCount === 1 || label.contentWidth > label.width / 2,
                       "broken up: " + label.text)
                // Our own sentences keep the app's name on one line. Details, which can be
                // selected and copied, are left as they are; they have no `words`.
                verify(label.words === undefined || label.wrapMode === Text.NoWrap
                       || !label.text.includes("Asya Drive"), "can break: " + label.text)
            }
        }
    }

    function calls(start) {
        return TestSupport.calls().split("\n").filter(call => call.startsWith(start)).length
    }

    // Every text on screen, to look for what must not be there or would be cut.
    function texts(root, found) {
        if (!root || !root.visible)
            return found
        if (root.textFormat !== undefined && root.text !== undefined && root.text !== "")
            found.push(root)
        for (const child of root.children)
            texts(child, found)
        return found
    }

    // ---- Adding an account ------------------------------------------------------------------

    function test_the_first_run() {
        open("")
        compare(find("sidebar"), null)
        compare(work().pane.item.Accessible.name, "Welcome to Asya Drive")
        const all = texts(work(), []).map(label => label.text)
        verify(!all.some(text => text.includes("early version")), all)
        focused("addAccount")
        nothingIsCut()
        // Settings has nothing to set yet.
        keyClick(Qt.Key_Comma, Qt.ControlModifier)
        keyClick(Qt.Key_Escape)
        verify(find("addAccount") !== null)

        keyClick(Qt.Key_Return)
        says("signInTitle", "Sign in to OneDrive")
        focused("signInPrimary")
        compare(stops(), ["signInPrimary", "advanced", "cancelSetup"])
        // Esc is Cancel setup here, and the focus is back where it was.
        keyClick(Qt.Key_Escape)
        focused("addAccount")

        keyClick(Qt.Key_N, Qt.ControlModifier)
        focused("signInPrimary")
        keyClick(Qt.Key_Return)
        says("signInTitle", "Continue in your browser")
        says("signInBody", "A sign-in page from login.microsoftonline.com opened in your browser. "
                           + "Come back here when you're done.")
        focused("signInCancel")
        compare(work().pane.item.Accessible.name, "Continue in your browser")
        compare(shows("signInSpinner").Accessible.name, "Waiting for sign-in")
        compare(stops(), ["signInCancel", "cancelSetup", "copyAddress", "openAddress"])
        // Esc stops this attempt only.
        keyClick(Qt.Key_Escape)
        says("signInTitle", "Sign in to OneDrive")
        focused("signInPrimary")

        keyClick(Qt.Key_Space)
        says("signInTitle", "Continue in your browser")
        tell("sign-in ok")
        // Straight on to the folder, with whose files they are; the account's row is selected.
        says("folderTitle", "Where should your files go?")
        says("step", "Step 2 of 3")
        says("who", "Signed in as alex@example.com")
        compare(work().pane.item.Accessible.name, "Step 2 of 3: Where should your files go?")
        fieldFocused()
        verify(find("account0").selected)
        verify(!work().toast.open)
    }

    function test_the_address_is_copied_and_the_keyring_pages_wait() {
        open("")
        tell("sign-in no_browser")
        click(shows("addAccount"))
        focused("signInPrimary")
        keyClick(Qt.Key_Return)
        says("signInBody", "Asya Drive couldn't open a browser. Copy the sign-in address and paste "
                           + "it into one.")
        focused("copyAddress")
        compare(find("copyAddress").variant, Button.Primary)
        keyClick(Qt.Key_Return)
        tryCompare(work().toast, "text", "Address copied")
        // Above the bar at the bottom, whose button stays in reach.
        verify(bottomOf(work().toast) <= work().pane.item.bottomBar.mapToItem(app.contentItem,
                                                                              0, 0).y)
        clipboard.clear()
        clipboard.paste()
        verify(clipboard.text.startsWith("https://login.microsoftonline.com/common/oauth2/"))

        for (const [plan, title] of [["keyring", "Unlock your keyring"],
                                     ["creating", "Set up your keyring"]]) {
            tell("sign-in " + plan)
            says("signInTitle", title)
            focused("signInCancel")
            says("signInNote", "If you cancel, your desktop's window stays open; close it there.")
            compare(find("signInCancel").Accessible.description, find("signInNote").text)
            compare(find("copyAddress"), null)
        }
        click(find("signInCancel"))
        says("signInTitle", "Sign in to OneDrive")
        tryVerify(() => calls("CancelSignIn(") === 1)
    }

    function test_every_error_has_its_page_data() {
        const again = ["Try again"]
        return [
            ["no_secret_store not_running", "Asya Drive needs a password store"],
            ["no_secret_store not_answering", "Asya Drive couldn't use your password store"],
            ["no_secret_store no_encryption", "Your password store can't take your sign-in safely"],
            ["no_default_keyring", "Choose a default keyring"],
            ["keyring_still_locked", "The keyring is still locked"],
            ["no_keyring_open", "No keyring is open"],
            ["admin_consent_required", "Your organisation has to approve Asya Drive"],
            ["blocked_by_policy", "Your organisation blocked this sign-in"],
            ["cancelled_by_user", "Sign-in was cancelled"],
            ["timed_out", "Sign-in took too long"],
            ["offline", "Can't reach Microsoft"],
            ["throttled", "Microsoft asked Asya Drive to wait"],
            ["permissions_not_granted", "Asya Drive didn't get the permissions it needs"],
            ["no_drive", "This account has no OneDrive yet"],
            ["invalid_response", "Sign-in didn't work"],
            ["local_failure", "Sign-in couldn't start"],
            ["provider_error", "Sign-in didn't work"],
            ["something_new", "Sign-in didn't work"],
            ["too_many_accounts", "Asya Drive can't add more accounts"],
            ["too_many_sign_ins", "Too many sign-ins at once"],
        ].map(row => ({ tag: row[0], title: row[1] }))
    }

    function test_every_error_has_its_page(data) {
        open("")
        tell("sign-in " + data.tag)
        keyClick(Qt.Key_Return)
        focused("signInPrimary")
        keyClick(Qt.Key_Return)
        says("signInTitle", data.title)
        // The page has said the error and put the focus on its first control.
        tryVerify(() => work().pane.item.said.startsWith(data.title))
        focused("signInPrimary")
        verify(find("signInBody").text.length > 0)
        // The details are behind Show details, and copied as they are shown.
        const expander = shows("showDetails")
        compare(find("detailsBox"), null)
        expander.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        const box = shows("detailsBox")
        const code = data.tag.split(" ")[0]
        verify(box.text.startsWith("Asya Drive error: " + code), box.text)
        saysOpen(expander, true)
        const copy = item("copyDetails", box)
        copy.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        tryCompare(work().toast, "text", "Details copied")
        clipboard.clear()
        clipboard.paste()
        compare(clipboard.text, box.text)
        nothingIsCut()
        const organisation = ["admin_consent_required", "blocked_by_policy"].includes(code)
        compare(find("clientId") !== null, organisation, "Advanced is open")
        const blames = ["invalid_response", "local_failure"].includes(code)
        compare(find("reportProblem") !== null, blames)
    }

    function test_already_added_shows_the_account() {
        open("Personal Work")
        keyClick(Qt.Key_N, Qt.ControlModifier)
        focused("signInPrimary")
        // The sidebar stays, with Add account drawn selected.
        verify(find("sidebarAdd").selected)
        verify(!find("account0").selected)
        tell("folder 1 /srv/example/OneDrive")
        // What the outcome offers depends on the folder, so the window has to know of it first.
        tryCompare(find("account0"), "stateText", "Up to date")
        tell("sign-in already_added")
        keyClick(Qt.Key_Return)
        says("signInTitle", "This account is already added")
        compare(find("signInPrimary").text, "Show account")
        keyClick(Qt.Key_Return)
        tryVerify(() => find("account0")?.selected ?? false)
        says("statusTitle", "Up to date")
    }

    function test_a_client_id_of_ones_own() {
        open("")
        keyClick(Qt.Key_Return)
        focused("signInPrimary")
        keyClick(Qt.Key_Tab)
        focused("advanced")
        keyClick(Qt.Key_Return)
        keyClick(Qt.Key_Tab)
        const field = shows("clientId")
        verify(field.input.activeFocus)
        for (const letter of "1a2b")
            keyClick(letter)
        compare(field.error, "That isn't a client ID. It looks like "
                             + "1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e6f.")
        compare(field.input.Accessible.description, field.error)
        verify(!find("signInPrimary").enabled)
        // Enter does not start a sign-in with it either.
        keyClick(Qt.Key_Return)
        compare(calls("BeginSignIn("), 0)
        field.input.selectAll()
        for (const letter of "9f8e7d6c-9f8e-9f8e-9f8e-9f8e7d6c5b4a")
            keyClick(letter)
        compare(field.error, "")
        verify(find("signInPrimary").enabled)

        keyClick(Qt.Key_Tab)
        focused("clientIdHelp")
        keyClick(Qt.Key_Return)
        dialogIs("Use your own client ID")
        focused("dialogPrimary")
        compare(find("dialogPrimary").text, "Close")
        compare(find("dialogClientId"), null)
        click(shows("copyRedirectUri"))
        tryVerify(() => {
            clipboard.clear()
            clipboard.paste()
            return clipboard.text === "http://localhost"
        })
        keyClick(Qt.Key_Escape)
        noDialog()
        focused("clientIdHelp")

        field.input.forceActiveFocus()
        keyClick(Qt.Key_Return)
        tryVerify(() => TestSupport.calls().includes(
                      "BeginSignIn(onedrive, 9f8e7d6c-9f8e-9f8e-9f8e-9f8e7d6c5b4a)"))
    }

    function test_cancelling_the_setup_goes_back_to_add_account() {
        open("Personal")
        focused("account0")
        click(find("sidebarAdd"))
        focused("signInPrimary")
        keyClick(Qt.Key_Escape)
        says("statusTitle", "Finish setting up")
        focused("sidebarAdd")
    }

    // ---- The Folder step --------------------------------------------------------------------

    // Opens the Folder step of an account whose setup was not finished.
    function choosing() {
        open("Personal")
        says("statusTitle", "Finish setting up")
        click(find("primary"))
        fieldFocused()
        tryVerify(() => app.accounts.setup.canStart)
    }

    // Through the Folder step and past the folders, all of them checked.
    function startSyncing() {
        tryVerify(() => find("continue")?.enabled ?? false)
        find("continue").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("step", "Step 3 of 3")
        tryVerify(() => find("applyFolders").enabled)
        find("applyFolders").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
    }

    function fieldFocused() {
        until(() => find("folder")?.input.activeFocus ?? false,
              () => "the folder field has no focus; it is on " + app.activeFocusItem)
    }

    function typeFolder(path) {
        const field = find("folder")
        // The keyboard selects what is there only as it comes in, and it may be there already.
        field.input.focus = false
        field.input.forceActiveFocus(Qt.TabFocusReason)
        tryVerify(() => field.input.selectedText === field.text)
        for (const letter of path)
            keyClick(letter)
        compare(field.text, path)
    }

    function test_a_folder_is_chosen_with_the_keyboard_alone() {
        choosing()
        const field = find("folder")
        compare(field.text, "/srv/example/OneDrive")
        compare(field.input.Accessible.name, "Folder")
        says("folderNote", "Syncing goes both ways. What you change or delete in this folder is changed "
                           + "or deleted on OneDrive too, and the other way round. What is deleted "
                           + "here goes to the OneDrive recycle bin; what is deleted there goes "
                           + "to the trash on this computer.")
        says("folderAbout", "Asya Drive keeps a copy of your OneDrive in this folder.")
        compare(stops(), ["folder", "chooseFolder", "cancelSetup", "anotherAccount",
                          "continue", "account0", "sidebarAdd", "sidebarSettings"])
        nothingIsCut()

        const spoken = []
        work().pane.item.announced.connect(text => spoken.push(plain(text)))
        tell("check holds")
        typeFolder("/srv/mine")
        // One look for all the letters.
        tryVerify(() => calls("CheckSyncRoot(") === 2)
        const words = "This folder already holds 1,204 files. They stay as they are: files that "
            + "differ are both kept, and nothing is overwritten. What is only here is "
            + "uploaded to OneDrive."
        const line = () => item("words", find("result"))
        until(() => plain(line()?.text) === words, () => plain(line()?.text))
        tryVerify(() => spoken.length > 0 && spoken[spoken.length - 1].startsWith(words))
        verify(plain(field.input.Accessible.description).startsWith(words))
        compare(field.text, "/srv/mine", "what is typed stays")

        // Enter leads to the button, which says once more what is agreed to. Held down, as it may
        // still be when the look ends, it starts nothing.
        keyClick(Qt.Key_Return)
        focused("continue")
        compare(find("continue").Accessible.description, find("folderNote").text)
        keyClick(Qt.Key_Return)
        says("step", "Step 3 of 3")
        focused("row1")
        compare(calls("FinishSetup("), 0)
        tryVerify(() => find("applyFolders").enabled)
        compare(find("applyFolders").text, "Start syncing")
        keyClick(Qt.Key_Return, Qt.ControlModifier)
        says("statusTitle", "Up to date")
        compare(calls("FinishSetup("), 1)
        until(() => plain(work().toast.text)
                    === "Personal is ready. Your files are downloading to /srv/mine.",
              () => work().toast.text)
        compare(find("folderPath").text, "/srv/example/OneDrive")
        focused("primary")
    }

    function test_every_result_of_a_check_has_its_look_data() {
        return [
            {tag: "new", look: "plain", starts: true},
            {tag: "empty", look: "good", starts: true},
            {tag: "holds", look: "warning", starts: true},
            {tag: "holds_folders", look: "plain", starts: true},
            {tag: "link", look: "good", starts: true},
            {tag: "tight", look: "plain", starts: true},
            // Folders can be left out in the next step.
            {tag: "too_small", look: "plain", starts: true},
            {tag: "failed", look: "error", starts: false},
            {tag: "home", look: "error", starts: false},
            {tag: "already_synced", look: "error", starts: false},
            {tag: "remote_file_system", look: "error", starts: false},
            {tag: "no_trash", look: "error", starts: false},
        ]
    }

    // In the smallest window and with large text: all of it can be reached, and nothing is cut.
    function test_every_result_of_a_check_has_its_look(data) {
        open("Personal")
        app.width = 640
        app.height = 480
        Theme.textScale = 1.5
        tell("check " + data.tag)
        click(find("primary"))
        tryVerify(() => app.accounts.setup.result.text !== ""
                        && app.accounts.setup.result.look === data.look, 5000,
                  app.accounts.setup.result.text)
        for (const choice of [Theme.Light, Theme.Dark]) {
            Theme.choice = choice
            nothingIsCut()
            nothingLeaves(work().pane.item, work().pane.item)
        }
        Theme.choice = Theme.FollowSystem
        // What starting means comes before the folder, right under what the page is about.
        const y = name => find(name).mapToItem(app.contentItem, 0, 0).y
        verify(y("folderTitle") < y("folderAbout") && y("folderAbout") < y("folderNote"))
        verify(y("folderNote") < y("folder"))
        compare(find("continue").enabled, data.starts)
        compare(find("folder").invalid, data.look === "error")
        compare(find("commandBox") !== null, data.tag === "no_trash")
        compare(find("checkFolder") !== null, ["no_trash", "failed"].includes(data.tag))
        compare(find("showDetails") !== null, data.tag === "failed")
        // The buttons stand apart, inside the bar.
        const bar = work().pane.item.bottomBar
        const boxes = ["cancelSetup", "anotherAccount", "continue"].map(name => {
            const button = find(name)
            return button.mapToItem(bar, 0, 0, button.width, button.height)
        })
        for (const box of boxes) {
            verify(box.x >= 0 && box.x + box.width <= bar.width + 1)
            verify(box.y >= 0 && box.y + box.height <= bar.height + 1)
        }
        for (let i = 0; i < boxes.length; ++i) {
            for (let j = i + 1; j < boxes.length; ++j) {
                const [a, b] = [boxes[i], boxes[j]]
                verify(a.x + a.width <= b.x || b.x + b.width <= a.x
                       || a.y + a.height <= b.y || b.y + b.height <= a.y, "buttons overlap")
            }
        }
    }

    function test_a_command_can_be_copied_and_the_folder_tried_again() {
        open("Personal")
        tell("check no_trash")
        click(find("primary"))
        const copy = shows("copyCommand")
        copy.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        tryCompare(work().toast, "text", "Command copied")
        clipboard.clear()
        clipboard.paste()
        verify(clipboard.text.startsWith("sudo install -d "), clipboard.text)
        tell("check empty")
        click(find("checkFolder"))
        tryVerify(() => find("continue").enabled)
        compare(find("copyCommand"), null)
    }

    function test_a_setup_that_fails_stays_and_can_be_tried_again() {
        choosing()
        tell("setup failed")
        startSyncing()
        tryVerify(() => find("note") !== null)
        shows("showDetails")
        shows("reportProblem")
        tryVerify(() => find("applyFolders").enabled)
        tell("setup ok")
        click(find("applyFolders"))
        says("statusTitle", "Up to date")
    }

    function test_starting_says_that_it_is_working() {
        choosing()
        tell("hang FinishSetup")
        startSyncing()
        const start = find("applyFolders")
        tryCompare(start, "busy", true)
        compare(start.Accessible.description, "Working")
        // Nothing can be changed any more.
        verify(!find("selectAll").enabled && !find("flowBack").enabled)
        tell("answer FinishSetup")
        says("statusTitle", "Up to date")
    }

    function test_leaving_the_folder_step() {
        choosing()
        // Esc keeps the sign-in, and so does going elsewhere.
        keyClick(Qt.Key_Escape)
        wait(50)
        verify(find("folder") !== null)
        keyClick(Qt.Key_1, Qt.ControlModifier)
        says("statusTitle", "Finish setting up")
        compare(calls("SignOut("), 0)
        // **Use another account** removes it and asks for the next.
        click(find("primary"))
        tryVerify(() => find("anotherAccount") !== null)
        click(find("anotherAccount"))
        says("signInTitle", "Sign in to OneDrive")
        compare(calls("SignOut("), 1)
        compare(find("sidebar"), null)
    }

    function test_cancelling_after_the_sign_in_removes_the_account() {
        open("")
        keyClick(Qt.Key_Return)
        focused("signInPrimary")
        tell("sign-in ok")
        keyClick(Qt.Key_Return)
        says("folderTitle", "Where should your files go?")
        click(find("cancelSetup"))
        focused("addAccount")
        tryCompare(work().toast, "text", "Setup cancelled")
        compare(calls("SignOut("), 1)
    }

    // ---- An account that syncs --------------------------------------------------------------

    // Opens the window with an account that has a folder.
    function syncing() {
        tell("accounts Personal")
        tell("folder 1 /srv/example/OneDrive")
        open()
        says("statusTitle", "Up to date")
    }

    function test_the_states_of_syncing_data() {
        return [
            ["getting_ready listing", "Getting ready", "Pause", "Open folder", "Getting ready"],
            ["getting_ready comparing", "Getting ready", "Pause", "Open folder", "Getting ready"],
            ["syncing", "Syncing", "Pause", "Open folder", "Syncing"],
            ["paused", "Paused", "Open folder", "Resume", "Paused"],
            ["metered", "Waiting for an unmetered network", "Sync anyway", "Open folder",
             "Large files wait"],
            ["offline", "Offline", "", "Open folder", "Offline"],
            ["disk_full", "Not enough disk space", "Choose folders…", "Check again",
             "Needs attention"],
            ["safety_stop", "Syncing stopped to keep your files safe", "Open folder", "Review",
             "Needs attention"],
            ["files_unavailable no_fuse", "Your files can't be shown", "", "Try again",
             "Needs attention"],
            ["files_unavailable place_taken", "Something is in the place of your folder",
             "Open folder", "Try again", "Needs attention"],
            ["database_newer", "This account needs a newer Asya Drive", "", "Open folder",
             "Needs attention"],
            ["database", "Asya Drive can't use its record of your files", "Open folder",
             "Try again", "Needs attention"],
            ["setup_again lost", "Check your folder to go on", "", "Continue setup",
             "Needs attention"],
            ["folder_problem missing", "Your OneDrive folder is missing", "Download again",
             "Locate folder…", "Needs attention"],
            ["folder_problem disk_not_connected",
             "The disk with your OneDrive folder isn't connected", "Locate folder…",
             "Check again", "Disk not connected"],
            ["folder_problem replaced", "Another folder is in its place", "Use this folder…",
             "Locate folder…", "Needs attention"],
        ].map(row => ({ tag: row[0], title: row[1], secondary: row[2], primary: row[3],
                        state: row[4] }))
    }

    function test_the_states_of_syncing(data) {
        syncing()
        const spoken = []
        work().pane.item.announced.connect(text => spoken.push(text))
        tell("state 1 " + data.tag)
        says("statusTitle", data.title)
        compare(find("primary").text, data.primary)
        compare(find("secondary")?.text ?? "", data.secondary)
        tryCompare(find("account0"), "stateText", data.state)
        // What comes and goes as files change is not read out; what is wrong is.
        wait(50)
        const quiet = ["getting_ready", "syncing", "metered"].includes(data.tag.split(" ")[0])
        compare(spoken.length, quiet ? 0 : 1, spoken.join(" | "))
        compare(find("circleSpinner") !== null, data.tag.startsWith("getting_ready"))
        nothingIsCut()

        app.width = 640
        app.height = 480
        Theme.textScale = 1.5
        for (const choice of [Theme.Light, Theme.Dark]) {
            Theme.choice = choice
            nothingIsCut()
            nothingLeaves(work(), app.contentItem)
        }
        Theme.choice = Theme.FollowSystem
    }

    function test_a_first_state_that_is_quiet_is_said_after_a_problem() {
        syncing()
        tell("state 1 offline")
        says("statusTitle", "Offline")
        const page = work().pane.item
        tryVerify(() => page.saidStatus.startsWith("Offline"))
        const spoken = []
        page.announced.connect(text => spoken.push(text))
        tell("state 1 up_to_date")
        tryVerify(() => spoken.length === 1)
        compare(spoken[0], "Up to date")
    }

    function test_pausing_and_resuming() {
        syncing()
        find("secondary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("statusTitle", "Paused")
        compare(find("primary").text, "Resume")
        click(find("primary"))
        says("statusTitle", "Up to date")
        compare(calls("Pause("), 1)
        compare(calls("Resume("), 1)
    }

    function test_large_files_go_on_when_the_user_says_so() {
        syncing()
        tell("state 1 metered")
        says("statusTitle", "Waiting for an unmetered network")
        find("secondary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("statusTitle", "Syncing")
        compare(calls("SyncAnyway("), 1)
    }

    // Many files at once: the card has three rows whatever happens, and they stay the same items.
    function test_transfers_take_the_place_of_the_cards() {
        syncing()
        shows("folderCard")
        compare(find("transfers"), null)
        tell("progress 1 250000 90000")
        tell("state 1 syncing")
        shows("transfers")
        compare(find("folderCard"), null)
        says("moreTransfers", "and 249,997 more")
        const row = find("transfer0")
        compare(find("transfer3"), null)
        compare(plain(item("figure", row).text), "12 MB of 48 MB")
        compare(plain(item("figure", find("transfer2")).text), "queued")
        nothingIsCut()
        tell("progress 1 1 20")
        tryVerify(() => find("transfer1") === null)
        compare(find("transfer0"), row)
        compare(find("moreTransfers"), null)
        tell("state 1 up_to_date")
        shows("folderCard")
        compare(find("transfers"), null)
    }

    function test_the_recent_activity() {
        syncing()
        says("noActivity", "Nothing yet. Changes appear here as they sync.")
        tell("activity 1 5000")
        tryVerify(() => find("activity5") !== null)
        compare(find("activity6"), null)
        compare(find("noActivity"), null)
        const row = find("activity0")
        says("entryName", "Notes 5000.txt")
        verify(plain(row.Accessible.name).startsWith("Downloaded: Notes 5000.txt, "),
               row.Accessible.name)
        nothingIsCut()

        // The rows are stops, but for what went to the trash; Enter shows the file.
        focused("account0")
        const names = stops()
        verify(names.includes("activity0"), names)
        verify(!names.includes("activity3"), names)
        row.forceActiveFocus(Qt.TabFocusReason)
        verify(item("focusRing", row) !== null)
        keyClick(Qt.Key_Return)
        tryVerify(() => TestSupport.calls().includes(", Documents/Projects/Notes 5000.txt)"))
        find("activity3").clicked()
        wait(50)
        compare(calls("ShowInFolder("), 1)
        // News do not take the focus away.
        row.forceActiveFocus(Qt.TabFocusReason)
        tell("activity 1 5001")
        says("entryName", "Notes 5001.txt")
        verify(row.activeFocus)

        // Without room for the columns.
        app.width = 640
        app.height = 480
        Theme.textScale = 1.5
        shows("entryUnder")
        compare(find("entryTime"), null)
        nothingLeaves(work(), app.contentItem)
        nothingIsCut()
    }

    function test_opening_the_folder() {
        syncing()
        keyClick(Qt.Key_O, Qt.ControlModifier)
        tryVerify(() => calls("OpenSyncRoot(") === 1)
        tell("shows failed")
        tryVerify(() => !find("primary").busy)
        click(find("primary"))
        const toast = work().toast
        until(() => plain(toast.text) === "Asya Drive couldn't open a file manager. The folder is "
                                          + "/srv/example/OneDrive.", () => toast.text)
        // F6 goes to what the toast offers first, and it waits while it has the focus.
        keyClick(Qt.Key_F6)
        focused("toastAction")
        compare(toast.action.Accessible.name, "Copy path")
        verify(toast.action.x + toast.action.width <= toast.width)
        keyClick(Qt.Key_Return)
        tryCompare(toast, "text", "Path copied")
        clipboard.clear()
        clipboard.paste()
        compare(clipboard.text, "/srv/example/OneDrive")
        // The button is gone, and the focus is on the page.
        focused("primary")

        tell("shows shown")
        toCards()
        click(shows("cardOpenFolder"))
        tryVerify(() => calls("OpenSyncRoot(") === 3)
        says("cardFolder", "/srv/example/OneDrive")
        click(shows("cardChooseFolders"))
        says("title", "Choose folders")
        focused("row1")
    }

    // ---- Choosing folders (DESIGN §8, §19) --------------------------------------------------

    // The page of an account that syncs, with the keyboard on the first folder.
    function onFolders() {
        syncing()
        find("chooseFolders").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("title", "Choose folders")
        focused("row1")
    }

    // The row of the folder with this name.
    function folderRow(name) {
        const view = find("tree")
        for (let i = 0; view && i < view.count; ++i) {
            const row = view.itemAtIndex(i)
            if (row && plain(row.entry.title) === name)
                return row
        }
        return null
    }

    function marked(name, mark) {
        until(() => folderRow(name)?.entry.mark === mark,
              () => name + " is " + folderRow(name)?.entry.mark + ", not " + mark)
    }

    // The keyboard is on the row of this folder.
    function onRow(name) {
        until(() => folderRow(name)?.activeFocus ?? false,
              () => "not on " + name + " but on " + plain(app.activeFocusItem?.entry?.title))
    }

    function summaryIs(text) {
        until(() => plain(item("words", find("summary"))?.text) === text,
              () => plain(item("words", find("summary"))?.text))
    }

    // A folder is left out in the setup, and the way back keeps it.
    function test_the_last_step_of_the_setup() {
        choosing()
        find("continue").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        focused("row1")
        compare(work().pane.item.Accessible.name, "Step 3 of 3: Choose what to download")
        compare(find("back"), null, "the bar has the way back")
        tryVerify(() => plain(item("words", find("summary"))?.text).startsWith("Downloads "))
        compare(stops(), ["row1", "cancelSetup", "flowBack", "applyFolders", "account0",
                          "sidebarAdd", "sidebarSettings", "selectAll", "clearAll"])
        fitsEverywhere()
        find("tree").itemAtIndex(1).take(Qt.TabFocusReason)
        keyClick(Qt.Key_P)
        onRow("Photos")
        keyClick(Qt.Key_Space)
        marked("Photos", "unchecked")
        find("flowBack").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("folderTitle", "Where should your files go?")
        find("continue").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        marked("Photos", "unchecked")
        tryVerify(() => find("applyFolders").enabled)
        keyClick(Qt.Key_Return, Qt.ControlModifier)
        says("statusTitle", "Up to date")
        verify(/FinishSetup\(.*, photos\)/.test(TestSupport.calls()), TestSupport.calls())
    }

    // The keys of a tree, and Undo.
    function test_folders_are_chosen_with_the_keyboard_alone() {
        TestSupport.setAccessibility(true)
        onFolders()
        summaryIs("No changes")
        verify(!find("applyFolders").enabled)
        compare(stops(), ["row1", "cancelSetup", "account0", "sidebarAdd", "sidebarSettings",
                          "back", "selectAll", "clearAll"])
        const spoken = []
        work().pane.item.announced.connect(text => spoken.push(plain(text)))

        // Right opens, and goes into it; Left goes out, and closes.
        const documents = folderRow("Documents")
        compare(documents.Accessible.role, Accessible.TreeItem)
        saysOpen(documents, false)
        keyClick(Qt.Key_Right)
        tryVerify(() => folderRow("Letters") !== null)
        saysOpen(documents, true)
        onRow("Documents")
        keyClick(Qt.Key_Right)
        onRow("Letters")
        keyClick(Qt.Key_Space)
        marked("Letters", "unchecked")
        marked("Documents", "partly")
        verify(documents.Accessible.checkStateMixed && !documents.Accessible.checked)
        verify(plain(documents.Accessible.description).includes("partly checked"))
        tryVerify(() => spoken.includes("Letters, not checked"), 5000, spoken.join(" | "))
        tryVerify(() => plain(app.accounts.choose.summary.text).startsWith("Removes 1 folder ("))
        tryVerify(() => spoken.some(text => text.startsWith("Removes 1 folder (")), 5000,
                  spoken.join(" | "))
        keyClick(Qt.Key_Left)
        onRow("Documents")
        keyClick(Qt.Key_Left)
        tryVerify(() => folderRow("Letters") === null)
        onRow("Documents")

        // A folder partly checked is checked whole first.
        keyClick(Qt.Key_Space)
        marked("Documents", "checked")
        keyClick(Qt.Key_Space)
        marked("Documents", "unchecked")
        // The files outside folders can't be; Space says why.
        keyClick(Qt.Key_Home)
        focused("row0")
        keyClick(Qt.Key_Space)
        marked("Files outside folders", "checked")
        tryVerify(() => spoken[spoken.length - 1]
                        === "Files that aren't in a folder always sync.")

        tryVerify(() => plain(app.accounts.choose.summary.text).startsWith("Removes 1 folder ("))
        keyClick(Qt.Key_Return, Qt.ControlModifier)
        says("statusTitle", "Up to date")
        const toast = work().toast
        until(() => plain(toast.text) === "Removing 1 folder from this computer", () => toast.text)
        compare(toast.action.Accessible.name, "Undo")
        verify(/ApplySelection\(.*, documents, , 8\)/.test(TestSupport.calls()),
               TestSupport.calls())
        // It is the daemon that ends it: the toast does not go by itself.
        wait(Theme.undoGrace + 500)
        verify(toast.open)
        keyClick(Qt.Key_Z, Qt.ControlModifier)
        tryCompare(toast, "text", "Nothing was changed.")
        compare(calls("CancelPendingChange("), 1)
    }

    // With the keyboard or the pointer on it the 8 seconds stand still.
    function test_the_toast_with_undo_is_held() {
        onFolders()
        keyClick(Qt.Key_Space)
        tryVerify(() => find("applyFolders").enabled)
        mouseMove(app.contentItem, 1, 1)
        keyClick(Qt.Key_Return, Qt.ControlModifier)
        const toast = work().toast
        tryVerify(() => toast.open && toast.stays)
        verify(!toast.counting, "the background service keeps the time")
        compare(calls("HoldPendingChange("), 0)
        // Nobody is at it, and nothing was heard of the change: it is still there.
        wait(Theme.undoGrace + 1000)
        verify(toast.open && !toast.counting)
        keyClick(Qt.Key_F6)
        focused("toastAction")
        tryVerify(() => calls("HoldPendingChange(") === 1)
        keyClick(Qt.Key_F6)
        tryVerify(() => !toast.action.activeFocus)
        tryVerify(() => calls("ReleasePendingChange(") === 1)
        mouseMove(toast, toast.width / 2, toast.height / 2)
        tryVerify(() => calls("HoldPendingChange(") === 2)
        mouseMove(app.contentItem, 1, 1)
        tryVerify(() => calls("ReleasePendingChange(") === 2)
        app.width = 640
        app.height = 480
        Theme.textScale = 1.5
        nothingIsCut()
        nothingLeaves(work(), app.contentItem)
        tell("change applied")
        tryCompare(toast, "open", false)
    }

    // The mouse on the box, on the triangle, and beside them.
    function test_folders_are_chosen_with_the_mouse() {
        onFolders()
        const documents = folderRow("Documents")
        click(item("disclosure", documents))
        tryVerify(() => folderRow("Letters") !== null)
        onRow("Documents")
        compare(documents.entry.mark, "checked")
        click(item("boxArea", folderRow("Taxes")))
        marked("Taxes", "unchecked")
        onRow("Taxes")
        // Beside them a click only goes there.
        click(item("rowTitle", folderRow("Letters")))
        onRow("Letters")
        compare(folderRow("Letters").entry.mark, "checked")
        mouseDoubleClickSequence(item("rowTitle", documents))
        tryVerify(() => folderRow("Letters") === null)
        click(find("clearAll"))
        marked("Work", "unchecked")
        click(find("selectAll"))
        for (const name of ["Documents", "Photos", "Work"])
            marked(name, "checked")
        summaryIs("No changes")
    }

    function test_leaving_with_a_choice_asks_first() {
        onFolders()
        keyClick(Qt.Key_Escape)
        says("statusTitle", "Up to date")
        focused("primary")
        find("chooseFolders").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        focused("row1")
        keyClick(Qt.Key_Space)
        marked("Documents", "unchecked")
        keyClick(Qt.Key_Escape)
        dialogIs("Discard your folder changes?")
        focused("dialogCancel")
        fitsEverywhere()
        keyClick(Qt.Key_Escape)
        noDialog()
        marked("Documents", "unchecked")
        onRow("Documents")
        keyClick(Qt.Key_Comma, Qt.ControlModifier)
        dialogIs("Discard your folder changes?")
        find("dialogPrimary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        focused("tab0")
        compare(calls("ApplySelection("), 0)
    }

    function test_what_cannot_be_chosen_says_why() {
        tell("tree other root shared-1 shared Team_plans")
        tell("tree other root book-1 notebook Meeting_notes_of_a_very_long_year_with_many_meetings")
        tell("tree leaves work")
        tell("tree selected work")
        onFolders()
        tryVerify(() => folderRow("Team plans") !== null)
        const shared = folderRow("Team plans")
        compare(item("box", shared), null)
        verify(!shared.Accessible.checkable)
        compare(plain(item("rowText", shared).text),
                "Shared folder · Asya Drive doesn't sync these yet")
        compare(plain(item("rowText", folderRow("Work")).text), "Waiting to be removed")
        const spoken = []
        work().pane.item.announced.connect(text => spoken.push(plain(text)))
        keyClick(Qt.Key_T)
        onRow("Team plans")
        keyClick(Qt.Key_Space)
        tryVerify(() => spoken.some(text => text.startsWith("Shared folder")))
        compare(calls("PreviewSelection("), 0)
        fitsEverywhere()
    }

    function test_the_page_of_folders_fits_with_all_it_can_say() {
        tell("preview unuploaded Documents 3")
        tell("preview local Documents 2")
        onFolders()
        keyClick(Qt.Key_Space)
        until(() => plain(item("words", find("more0"))?.text)
                    === "Documents has 3 new or changed files that aren't uploaded yet. Asya Drive "
                      + "uploads them first, then removes the folder.",
              () => plain(item("words", find("more0"))?.text))
        until(() => plain(item("words", find("more1"))?.text)
                    === "2 files in Documents stay on this computer: Asya Drive can't upload them "
                      + "to OneDrive as they are.",
              () => plain(item("words", find("more1"))?.text))
        tell("applies safety_stop")
        keyClick(Qt.Key_Return, Qt.ControlModifier)
        tryVerify(() => find("noteButton")?.text === "Review")
        fitsEverywhere()
        // In the smallest window the row with the keyboard is in sight, over the bar.
        app.width = 640
        app.height = 480
        Theme.textScale = 1.5
        find("tree").currentItem.take(Qt.TabFocusReason)
        const page = work().pane.item
        tryVerify(() => bottomOf(find("tree").currentItem)
                        <= page.bottomBar.mapToItem(app.contentItem, 0, 0).y + 1)
    }

    // An account that is set up again: what isn't on this computer starts unchecked, one further down too.
    function test_setting_up_again_unchecks_what_is_not_here() {
        syncing()
        tell("check holds without photos taxes more")
        tell("state 1 setup_again lost")
        says("statusTitle", "Check your folder to go on")
        find("primary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        tryVerify(() => find("continue")?.enabled ?? false)
        find("continue").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("title", "Choose what to download")
        marked("Photos", "unchecked")
        marked("Documents", "partly")
        marked("Work", "checked")
        until(() => plain(item("words", find("more0"))?.text)
                    === "Folders that aren't on this computer are unchecked. One you renamed, moved or "
                      + "added on OneDrive lately can be among them. Check the ones you want.",
              () => plain(item("words", find("more0"))?.text))
        verify(plain(item("words", find("more1")).text).startsWith("Asya Drive couldn't find all"))
        fitsEverywhere()
        tryVerify(() => find("applyFolders").enabled)
        find("applyFolders").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        tryVerify(() => calls("FinishSetup(") === 1)
    }

    // Folders that cannot be shown: the page says what starting without them does.
    function test_a_setup_without_its_folders_says_what_it_does() {
        tell("fail ListRemoteFolders")
        choosing()
        find("continue").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("placeTitle", "Couldn't load your folders")
        compare(find("placeButton").text, "Try again")
        until(() => plain(item("words", find("note"))?.text)
                    === "If you start syncing now, everything in your OneDrive is downloaded. You can "
                      + "choose folders later.",
              () => plain(item("words", find("note"))?.text))
        tryVerify(() => find("applyFolders").enabled)
        fitsEverywhere()
        tell("mend ListRemoteFolders")
        find("placeButton").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        tryVerify(() => folderRow("Documents") !== null)
        verify(!find("note")?.visible)
    }

    // A folder with thousands in it: only the rows in sight are made, and the end can be reached.
    function test_thousands_of_folders() {
        tell("tree many work 6000")
        onFolders()
        keyClick(Qt.Key_W)
        onRow("Work")
        keyClick(Qt.Key_Right)
        const view = find("tree")
        tryVerify(() => view.count > 5000, 20000)
        verify(view.contentItem.children.length < 200, view.contentItem.children.length)
        // The end of what is there reads on.
        tryVerify(() => {
            keyClick(Qt.Key_End)
            return folderRow("Folder 05999") !== null
        }, 20000)
        keyClick(Qt.Key_End)
        onRow("Folder 05999")
        keyClick(Qt.Key_Space)
        marked("Folder 05999", "unchecked")
        keyClick(Qt.Key_Left)
        onRow("Work")
        compare(folderRow("Work").entry.mark, "partly")
        verify(view.contentItem.children.length < 200, view.contentItem.children.length)
    }

    // Far down the indent ends, and the row says where it is.
    // What is read slowly has a row of its own first. The keyboard goes on to the first folder, not to
    // the row that takes that one's place.
    function test_the_keyboard_waits_for_folders_that_are_read_slowly() {
        syncing()
        tell("hang ListRemoteFolders")
        find("chooseFolders").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("title", "Choose folders")
        shows("placeTitle")
        tell("answer ListRemoteFolders")
        onRow("Documents")
        focused("row1")
    }

    function test_a_deep_tree_keeps_its_names() {
        tell("tree deep work 14")
        onFolders()
        keyClick(Qt.Key_W)
        onRow("Work")
        for (let level = 1; level <= 14; ++level) {
            keyClick(Qt.Key_Right)
            tryVerify(() => folderRow("Level " + level) !== null)
            keyClick(Qt.Key_Right)
            onRow("Level " + level)
        }
        const last = folderRow("Level 14")
        compare(last.leftPadding, folderRow("Level 13").leftPadding)
        verify(plain(last.entry.reason).startsWith("Work/Level 1/Level 2/"), last.entry.reason)
        verify(plain(last.Accessible.description).includes("in Level 13"))
        fitsEverywhere()
    }

    // Folders come, go and get other names while somebody reads: the row they are on stays.
    function test_the_tree_changes_under_the_reader() {
        tell("tree sizes unknown")
        onFolders()
        compare(item("rowSize", folderRow("Photos")).text, "…")
        verify(!everythingSaid(find("tree"), []).some(text => /\b0 bytes|empty/i.test(text)))
        keyClick(Qt.Key_P)
        onRow("Photos")
        tell("tree sizes known")
        tryVerify(() => plain(item("rowSize", folderRow("Photos")).text) !== "…")
        onRow("Photos")
        tell("tree folder root early Aardvark 5")
        tryVerify(() => folderRow("Aardvark") !== null)
        onRow("Photos")
        tell("tree rename photos Zoo_pictures")
        tryVerify(() => folderRow("Zoo pictures") !== null)
        onRow("Zoo pictures")
        tell("tree gone photos")
        tryVerify(() => folderRow("Zoo pictures") === null)
        // Not lost: another row has the keyboard.
        tryVerify(() => work().pane.item.inRows)

        // Somebody else chose.
        keyClick(Qt.Key_Home)
        keyClick(Qt.Key_Down)
        keyClick(Qt.Key_Space)
        marked("Aardvark", "unchecked")
        tell("tree selected work")
        tryVerify(() => find("noteButton")?.text === "Show them")
        find("noteButton").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        marked("Aardvark", "checked")
        marked("Work", "unchecked")
    }

    function test_what_stands_in_place_of_the_tree_data() {
        return [
            {tag: "empty", lines: ["tree empty"], title: "Your OneDrive has no folders yet"},
            {tag: "failed", lines: ["fail ListRemoteFolders"], title: "Couldn't load your folders",
             button: "Try again"},
            {tag: "offline", lines: ["fail ListRemoteFolders", "tree problem offline"],
             title: "Couldn't load your folders", button: "Try again"},
            {tag: "database", lines: ["tree problem database"],
             title: "Asya Drive can't use its record of your files", button: "Try again"},
        ]
    }

    function test_what_stands_in_place_of_the_tree(data) {
        syncing()
        for (const line of data.lines)
            tell(line)
        click(find("chooseFolders"))
        says("placeTitle", data.title)
        compare(folderRow("Documents"), null)
        compare(find("placeButton")?.text ?? "", data.button ?? "")
        fitsEverywhere()
        if (data.button) {
            tell("mend ListRemoteFolders")
            if (data.tag === "failed")
                click(find("placeButton"))
            else
                tell("tree well")
            tryVerify(() => folderRow("Documents") !== null)
            compare(find("placeTitle"), null)
        } else {
            tryVerify(() => find("tree").activeFocus)
            verify(item("treeRing", find("treeCard")) !== null)
        }
    }

    // What the account's page says of folders, and the way there when the disk is full.
    function test_the_ways_to_the_folders() {
        syncing()
        tell("state 1 disk_full")
        says("statusTitle", "Not enough disk space")
        find("secondary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("title", "Choose folders")
        keyClick(Qt.Key_Escape)
        tell("state 1 up_to_date")
        says("statusTitle", "Up to date")
        tell("leaving 1 2 quota")
        says("folderLeaving", "2 folders are waiting to be removed from this computer until there is "
                              + "space on OneDrive.")
        fitsEverywhere()
    }

    // ---- What a service is called (DESIGN §18.9) ---------------------------------------------

    // Everything on screen and everything a screen reader is told, with where it is.
    function everythingSaid(root, found) {
        if (!root || !root.visible)
            return found
        for (const text of [root.text, root.title, root.Accessible.name,
                            root.Accessible.description]) {
            if (typeof text === "string" && text !== "")
                found.push(plain(text))
        }
        for (const child of root.children)
            everythingSaid(child, found)
        return found
    }

    // Nothing the window says now is about Microsoft's service.
    function namesNoOneDrive(where) {
        waitForPolish(app)
        const said = everythingSaid(app.contentItem, [])
            .concat(everythingSaid(work().dialog.contentItem, []), [plain(work().dialog.title),
                                                                    plain(work().toast.text)])
        verify(said.length > 3, where + ": nothing was looked at")
        for (const text of said) {
            for (const wrong of ["OneDrive", "Microsoft", "recycle bin"])
                verify(!text.includes(wrong), where + ": " + text)
        }
    }

    function copied() {
        clipboard.clear()
        clipboard.paste()
        return clipboard.text
    }

    function test_an_account_of_another_service_data() {
        return [
            {tag: "google", name: "Google_work", own: "Google Drive", drive: "Google Drive",
             company: "Google", folder: "/srv/example/Google Drive",
             row: "Google work, Google Drive, Up to date",
             bin: "Move to trash on Google Drive",
             full: "Your Google storage is full"},
            {tag: "one this version does not know", name: "Other_work", own: "cloud drive",
             drive: "your cloud drive", company: "The service", folder: "/srv/example/Cloud",
             row: "Other work, Up to date", bin: "Move to its trash",
             full: "Your cloud drive is full"},
        ]
    }

    // Every page, with everything on it that names a service.
    function test_an_account_of_another_service(data) {
        tell("accounts " + data.name)
        open()

        // The Folder step.
        says("statusTitle", "Finish setting up")
        namesNoOneDrive("setup")
        click(find("primary"))
        says("folderAbout", "Asya Drive keeps a copy of your " + data.own + " in this folder.")
        compare(find("folder").text, data.folder)
        namesNoOneDrive("folder step")
        tell("check holds")
        typeFolder("/srv/mine")
        until(() => plain(item("words", find("result"))?.text)
                        .endsWith("uploaded to " + data.drive + "."),
              () => plain(item("words", find("result"))?.text))
        namesNoOneDrive("folder step, with files")
        fitsEverywhere()
        find("continue").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("step", "Step 3 of 3")
        namesNoOneDrive("the folders")
        fitsEverywhere()
        tryVerify(() => find("applyFolders").enabled)
        find("applyFolders").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("statusTitle", "Up to date")
        tryCompare(find("account0").Accessible, "name", data.row)
        namesNoOneDrive("just started")

        // Each state, with its details.
        for (const [state, title] of [
            ["getting_ready listing", "Getting ready"],
            ["getting_ready comparing", "Getting ready"],
            ["paused", "Paused"],
            ["offline", "Offline"],
            ["disk_full", "Not enough disk space"],
            ["database", "Asya Drive can't use its record of your files"],
            ["setup_again lost", "Check your folder to go on"],
            ["folder_problem missing", "Your " + data.own + " folder is missing"],
            ["folder_problem disk_not_connected",
             "The disk with your " + data.own + " folder isn't connected"],
            ["folder_problem replaced", "Another folder is in its place"],
            ["drive_replaced", "Your " + data.own + " was replaced"],
            ["signed_out ended", "Sign in to keep syncing"],
        ]) {
            tell("state 1 " + state)
            says("statusTitle", title)
            if (find("showDetails")) {
                find("showDetails").forceActiveFocus(Qt.TabFocusReason)
                keyClick(Qt.Key_Space)
                tryVerify(() => find("copyDetails") !== null)
                click(find("copyDetails"))
                // Of this state, not of the one before.
                tryVerify(() => copied() === find("detailsBox").text)
                verify(!/OneDrive|Microsoft|recycle bin/.test(copied()), copied())
            }
            namesNoOneDrive(state)
        }

        // Signing in again fails.
        tell("sign-in offline")
        click(find("primary"))
        const company = data.company.replace("The s", "the s")
        dialogIs("Sign in to " + data.name.replace("_", " "))
        says("signInTitle", "Can't reach " + company)
        namesNoOneDrive("sign-in failed")
        keyClick(Qt.Key_Escape)
        noDialog()

        // A new drive, and a folder that is gone.
        tell("state 1 drive_replaced")
        says("statusTitle", "Your " + data.own + " was replaced")
        click(find("primary"))
        dialogIs("Sync with the new " + data.own + "?")
        namesNoOneDrive("new drive")
        keyClick(Qt.Key_Escape)
        noDialog()
        tell("state 1 folder_problem missing")
        says("statusTitle", "Your " + data.own + " folder is missing")
        click(find("secondary"))
        dialogIs("Download again into " + data.folder + "?")
        namesNoOneDrive("download again")
        keyClick(Qt.Key_Escape)
        noDialog()

        // Only downloads, and what a yes to both ways means.
        tell("state 1 up_to_date")
        says("statusTitle", "Up to date")
        tell("both-ways 1 off")
        tryVerify(() => find("bothWays") !== null)
        click(find("bothWays"))
        dialogIs("Sync both ways?")
        namesNoOneDrive("both ways")
        keyClick(Qt.Key_Escape)
        noDialog()
        tell("both-ways 1 on")

        // What does not sync, on the page and in its list.
        tell("trash 1 3")
        tell("issues 1 quota waiting 12")
        tell("issues 1 rename_there fix 2")
        tryVerify(() => find("banner1") !== null)
        namesNoOneDrive("banners")
        tell("trash 1 works")
        tell("issues 1 changed_in_trash fix 1")
        tell("activity 1 12")
        tryVerify(() => find("activity5") !== null)
        namesNoOneDrive("activity")
        click(find("folderFiles"))
        says("listTitle", "Files that can't sync")
        tryVerify(() => find("row2") !== null)
        namesNoOneDrive("files")
        fitsEverywhere()
        keyClick(Qt.Key_Escape)
        tell("conflicts 1 2 1")
        tell("page conflicts 1")
        says("listTitle", "Conflicts")
        tryVerify(() => find("row1") !== null)
        namesNoOneDrive("conflicts")
        keyClick(Qt.Key_Escape)
        shows("showAll")
        click(find("showAll"))
        tryVerify(() => find("row5") !== null)
        namesNoOneDrive("all activity")
        keyClick(Qt.Key_Escape)

        // The safety stop, for either side.
        for (const [side, button] of [["local", data.bin],
                                      ["remote", "Move to trash on this computer"]]) {
            tell("stop 1 " + side + " limit 1204")
            says("statusTitle", "Syncing stopped to keep your files safe")
            click(find("primary"))
            until(() => item("answer", find("card1"))?.text === button,
                  () => item("answer", find("card1"))?.text)
            namesNoOneDrive("stop, " + side)
            fitsEverywhere()
            keyClick(Qt.Key_Escape)
            says("statusTitle", "Syncing stopped to keep your files safe")
        }
        tell("stop 1 none")
        says("statusTitle", "Up to date")

        // Settings, and signing out.
        tell("trashed 1 340")
        for (const what of ["throttled", "no_limit", "nearly_full", "over", "full"]) {
            tell("storage 1 " + what)
            wait(50)
            namesNoOneDrive("storage " + what)
        }
        keyClick(Qt.Key_Comma, Qt.ControlModifier)
        toCards()
        says("cardTrashed", "About 340 MB")
        if (data.tag === "google") {
            verify(find("cardAdvanced") !== null, "its client can be changed")
        } else {
            compare(find("cardAdvanced"), null, "there is no client ID to change")
            compare(find("cardClientId"), null)
        }
        namesNoOneDrive("settings")
        fitsEverywhere()
        askToSignOut(0)
        until(() => plain(find("dialogBody")?.text).endsWith(
                  "The files stay on this computer and on " + data.drive
                  + "; nothing is deleted."),
              () => plain(find("dialogBody")?.text))
        namesNoOneDrive("sign out")
        keyClick(Qt.Key_Escape)
        noDialog()
    }

    // The words of a full storage name what is full.
    function test_a_full_storage_of_another_service(data) {
        tell("accounts " + data.name)
        tell("storage 1 full")
        open()
        until(() => plain(find("storageState")?.text).startsWith(data.full + ". "),
              () => plain(find("storageState")?.text))
        namesNoOneDrive("full")
    }

    function test_a_full_storage_of_another_service_data() {
        return test_an_account_of_another_service_data()
    }

    // ---- What does not sync, what was done, and the safety stop ------------------------------

    // Every row whose face has the focus, by its number; -1 when none has.
    function rowWithFocus() {
        const view = work().pane.item.view
        const row = view.currentItem
        return row && (item("conflictCard", row) ?? item("face", row))?.activeFocus
            ? view.currentIndex : -1
    }

    // The page fits the smallest window at every text size, light and dark.
    function fitsEverywhere() {
        const before = [app.width, app.height]
        app.width = 640
        app.height = 480
        for (const scale of [1.25, 1.5]) {
            Theme.textScale = scale
            for (const choice of [Theme.Light, Theme.Dark]) {
                Theme.choice = choice
                nothingIsCut()
                nothingLeaves(work(), app.contentItem)
            }
        }
        Theme.textScale = 1
        Theme.choice = Theme.FollowSystem
        app.width = before[0]
        app.height = before[1]
        waitForPolish(app)
    }

    function test_the_banners() {
        syncing()
        compare(find("banners"), null)
        const spoken = []
        work().pane.item.announced.connect(text => spoken.push(plain(text)))
        tell("trash 1 3")
        until(() => plain(find("bannerWords")?.text).startsWith(
                  "Asya Drive can't use the trash on this disk, so 3 changes from OneDrive"),
              () => plain(find("bannerWords")?.text))
        tryVerify(() => spoken.some(text => text.includes("can't use the trash")))
        click(item("copyCommand", find("banner0")))
        tryVerify(() => work().toast.open)
        clipboard.clear()
        clipboard.paste()
        verify(clipboard.text.startsWith("sudo install "), clipboard.text)

        // What matters most is first, and what has no room is named under the two.
        tell("space 1 low")
        tell("issues 1 unreadable fix 2")
        tell("issues 1 quota waiting 12")
        until(() => plain(item("bannerWords", find("banner0"))?.text).startsWith(
                  "There is no space left on OneDrive, so 12 files wait to be uploaded."),
              () => plain(item("bannerWords", find("banner0"))?.text))
        tryCompare(find("banner1"), "iconName", "trash")
        tryVerify(() => find("also1") !== null)
        compare(find("also0").text, "Little space on this disk")
        compare(find("also1").text, "2 files can't sync")
        fitsEverywhere()
        find("also1").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("listTitle", "Files that can't sync")

        keyClick(Qt.Key_Escape)
        says("statusTitle", "Up to date")
        tell("trash 1 works")
        tell("space 1 enough")
        tell("issues 1 unreadable fix 0")
        tell("issues 1 quota waiting 0")
        tryVerify(() => find("banners") === null)
        compare(find("folderFiles"), null)
    }

    function test_the_files_that_cannot_sync_with_the_keyboard_alone() {
        syncing()
        tell("issues 1 rename_here fix 3")
        tell("issues 1 in_use waiting 2")
        const review = () => item("bannerButton", find("banner0"))
        tryVerify(() => review() !== null)
        review().forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("listTitle", "Files that can't sync")
        focused("heading")
        verify(item("headingRing", find("heading")) !== null)
        tryCompare(find("account0"), "selected", true)

        // The only group to fix is open.
        tryVerify(() => find("row4") !== null)
        compare(find("row0").kind, "section")
        compare(plain(item("title", find("row1")).text), "3 names to change on this computer")
        keyClick(Qt.Key_Down)
        tryVerify(() => rowWithFocus() === 1)
        const face = item("face", find("row1"))
        saysOpen(face, true)
        fitsEverywhere()

        // Tab does not walk through every row.
        const names = stops()
        compare(names.filter(name => name === "face").length, 1, names)
        verify(names.includes("back"), names)

        // Enter closes and opens it, and shows a file in its folder.
        tryVerify(() => rowWithFocus() === 1)
        keyClick(Qt.Key_Return)
        tryVerify(() => find("row2")?.kind === "section")
        keyClick(Qt.Key_Space)
        tryVerify(() => find("row2")?.kind === "file")
        keyClick(Qt.Key_Down)
        tryVerify(() => rowWithFocus() === 2)
        keyClick(Qt.Key_Return)
        tryVerify(() => TestSupport.calls().includes(", Documents/Letters/Letter 0.txt)"))

        // Up from the first row comes back to the heading; Home and End to the ends.
        keyClick(Qt.Key_End)
        tryVerify(() => find("row" + rowWithFocus())?.group ?? false)
        keyClick(Qt.Key_Home)
        tryVerify(() => rowWithFocus() === 1)
        keyClick(Qt.Key_Up)
        focused("heading")

        // The files are gone while the page is open.
        const spoken = []
        work().pane.item.announced.connect(text => spoken.push(plain(text)))
        keyClick(Qt.Key_Down)
        tell("issues 1 rename_here fix 0")
        tryVerify(() => spoken.includes("names to change on this computer: done"))
        tryVerify(() => rowWithFocus() === 1)
        tell("issues 1 in_use waiting 0")
        says("emptyTitle", "Everything syncs")
        focused("heading")
        keyClick(Qt.Key_Escape)
        says("statusTitle", "Up to date")
    }

    // The reader is in one group when the one above it, with its files, is done.
    function test_the_reader_stays_when_the_rows_above_leave() {
        syncing()
        tell("issues 1 rename_here fix 3")
        tell("issues 1 in_use waiting 2")
        tell("issues 1 links info 1")
        tell("issues 1 special info 1")
        tryVerify(() => find("banner0") !== null)
        click(item("bannerButton", find("banner0")))
        says("listTitle", "Files that can't sync")
        const view = work().pane.item.view
        tryCompare(view, "count", 10)
        keyClick(Qt.Key_End)
        tryVerify(() => rowWithFocus() === 9)
        keyClick(Qt.Key_Up)
        keyClick(Qt.Key_Up)
        tryVerify(() => rowWithFocus() === 6)
        const title = view.currentItem.entry.title
        compare(find("row5").kind, "section")
        tell("issues 1 rename_here fix 0")
        tryCompare(view, "count", 5)
        compare(view.currentItem.entry.title, title)
        tryVerify(() => rowWithFocus() === 1)
        keyClick(Qt.Key_Down)
        tryVerify(() => rowWithFocus() === 3)
    }

    // Thousands of files are neither held nor asked for at once, and the reader stays where they are.
    function test_a_list_of_thousands() {
        syncing()
        tell("issues 1 refused fix 5000")
        tryVerify(() => find("banner0") !== null)
        click(item("bannerButton", find("banner0")))
        says("listTitle", "Files that can't sync")
        const view = work().pane.item.view
        tryVerify(() => view.count > 20)
        verify(calls("SyncIssueItems(") <= 3)
        keyClick(Qt.Key_Down)
        // End comes to the last file held so far, and those after it are read.
        for (let i = 0; i < 8; ++i) {
            const last = view.currentItem.entry.key
            until(() => { keyClick(Qt.Key_End); return view.currentItem.entry.key !== last },
                  () => "nothing follows " + last)
        }
        tryVerify(() => rowWithFocus() > 0)
        verify(view.count < 1000, view.count + " rows are held")
        const name = view.currentItem.entry.title
        verify(name !== "Letter 0.txt")
        // The row of the reader is on screen, and stays through news of the list.
        const place = () => view.currentItem.mapToItem(view, 0, 0).y
        // All of it, once those above it have their real heights.
        until(() => inView(view.currentItem), () => place() + " and " + view.currentItem.height + " of "
              + view.height)
        restingPlace(view.currentItem)
        const before = place()
        const last = () => view.model.data(view.model.index(view.count - 1, 0), Qt.UserRole)?.kind
        verify(last() !== "group")
        const read = calls("SyncIssueItems(")
        tell("issues 1 in_use waiting 4")
        tryVerify(() => last() === "group")
        tryVerify(() => calls("SyncIssueItems(") > read)
        compare(view.currentItem.entry.title, name)
        verify(Math.abs(place() - before) <= 1, "from " + before + " to " + place())
        verify(rowWithFocus() > 0)

        // Its details open under it.
        keyClick(Qt.Key_Return)
        tryVerify(() => item("detailsText", view.currentItem) !== null)
        verify(item("detailsText", view.currentItem).text.includes("made up for file"))
        verify(item("showFile", view.currentItem) !== null)
        nothingIsCut()

        // Another try is one for the whole group.
        // Home comes to the group, and the files after it are read back.
        until(() => { keyClick(Qt.Key_Home)
                      return find("row2")?.entry.title === "Letter 0.txt" },
              () => "row 2 is " + find("row2")?.entry.title)
        tryVerify(() => item("rowButton", view.currentItem) !== null)
        click(item("rowButton", view.currentItem))
        tryVerify(() => calls("RetrySyncIssues(") === 1)
    }

    function test_what_went_to_the_trash_as_it_was_changed() {
        syncing()
        tell("issues 1 changed_in_trash fix 2")
        tryVerify(() => find("banner0") !== null)
        click(item("bannerButton", find("banner0")))
        tryVerify(() => find("row2") !== null)
        tryVerify(() => item("path", find("row2")) !== null)
        compare(plain(item("title", find("row1")).text),
                "2 files were changed as they went to the trash")
        compare(plain(item("path", find("row2")).text),
                "/srv/example/.Trash-1000/files/Letter 0.txt")
        fitsEverywhere()
        click(item("copyPath", find("row2")))
        tryVerify(() => work().toast.open)
        clipboard.clear()
        clipboard.paste()
        compare(clipboard.text, "/srv/example/.Trash-1000/files/Letter 0.txt")
        // Its details have a button of their own, which copies them and not the path.
        click(item("face", find("row2")))
        tryVerify(() => item("copyDetails", find("row2")) !== null)
        const details = item("detailsText", find("row2")).text
        verify(details.includes("made up for file 0"), details)
        click(item("copyDetails", find("row2")))
        until(() => { clipboard.clear()
                      clipboard.paste()
                      return clipboard.text === details }, () => "copied: " + clipboard.text)
        const button = item("rowButton", find("row1"))
        compare(button.text, "Got it")
        click(button)
        says("emptyTitle", "Everything syncs")
        compare(calls("DismissNotices("), 1)
    }

    // A Google account that syncs both ways, on the page of what does not sync.
    function reviewing(group, count) {
        tell("accounts Google_Drive")
        tell("folder 1 /srv/example/Google")
        tell("both-ways 1 on")
        tell("issues 1 " + group + " fix " + count)
        open()
        tryVerify(() => find("banner0") !== null)
        click(item("bannerButton", find("banner0")))
        says("listTitle", "Files that can't sync")
        tryVerify(() => find("row2") !== null)
        tryCompare(work().pane.item, "guarded", false)
    }

    function test_files_that_are_not_known_yet() {
        reviewing("unreadable", 1)
        tell("issues-known 1 no")
        tryVerify(() => plain(find("listBody").text).startsWith("There may be more."))
        tell("issues 1 unreadable fix 0")
        says("emptyTitle", "Not known yet")
        says("emptyText", "Asya Drive doesn't know yet which files can't sync. It shows them here once "
                          + "this account syncs again.")
        fitsEverywhere()
        tell("issues-known 1 yes")
        says("emptyTitle", "Everything syncs")
    }

    function test_only_files_to_review_are_said_as_such() {
        syncing()
        tell("issues 1 left_drive fix 2")
        tryVerify(() => plain(find("account0").Accessible.name).endsWith("2 files to review"))
        tell("issues 1 unreadable fix 1")
        tryVerify(() => plain(find("account0").Accessible.name).endsWith("1 file can't sync"))
    }

    // The next row comes under the pointer as one leaves: a second click there is not for it.
    function test_a_second_click_is_not_for_the_row_that_moved_up() {
        reviewing("link_deleted", 3)
        // All the rows are in view, so nothing scrolls.
        app.width = 1000
        app.height = 900
        const page = work().pane.item
        const button = item("rowButton", find("row2"))
        waitForPolish(app)
        const at = restingPlace(button)
        // However slow this computer is.
        page.resting = 1000000
        page.longest = 1000000
        mouseClick(app.contentItem, at.x, at.y)
        tryCompare(page.view, "count", 4)
        verify(page.guarded)
        const next = item("rowButton", find("row2"))
        tryVerify(() => next.contains(next.mapFromItem(app.contentItem, at.x, at.y)))
        mouseClick(app.contentItem, at.x, at.y)
        wait(200)
        compare(calls("AnswerDeletedLinks("), 1)
        // A moment later it is.
        page.resting = 1
        page.longest = 1
        tryCompare(page, "guarded", false)
        mouseClick(app.contentItem, at.x, at.y)
        tryVerify(() => calls("AnswerDeletedLinks(") === 2)
    }

    function test_a_paused_account_says_so_instead_of_failing() {
        reviewing("link_deleted", 2)
        tell("state 1 paused")
        tryVerify(() => plain(find("account0").Accessible.name).endsWith("Paused"))
        click(item("rowButton", find("row2")))
        until(() => plain(work().toast.text)
                    === "Asya Drive can't do this while syncing is paused. Resume syncing, then try "
                      + "again.",
              () => plain(work().toast.text))
        compare(calls("AnswerDeletedLinks("), 0)
    }

    // On the page of an account with so many files that changed in two places.
    function inTwoPlaces(name, count) {
        tell("accounts " + name)
        tell("folder 1 /srv/example/Cloud")
        tell("both-ways 1 on")
        tell("conflicts 1 " + count)
        open()
        tryVerify(() => find("banner0") !== null)
        click(item("bannerButton", find("banner0")))
        says("listTitle", "Conflicts")
        tryVerify(() => find("row0") !== null)
        tryCompare(work().pane.item, "guarded", false)
    }

    // The part `name` of the card in row `row`.
    function ofCard(row, name) {
        return item(name, find("row" + row))
    }

    function lineIs(row, text) {
        until(() => plain(item("words", ofCard(row, "cardLine"))?.text) === text,
              () => plain(item("words", ofCard(row, "cardLine"))?.text))
    }

    function test_both_versions_are_shown_data() {
        return [
            {tag: "onedrive", name: "Personal", drive: "OneDrive version", on: "OneDrive"},
            {tag: "google", name: "Google_Drive", drive: "Google Drive version",
             on: "Google Drive"},
            {tag: "one this version does not know", name: "Other_work",
             drive: "The version on your cloud drive", on: "your cloud drive"},
        ]
    }

    function test_both_versions_are_shown(data) {
        inTwoPlaces(data.name, 3)
        compare(plain(ofCard(0, "cardTitle").text), "Recipes 3.md")
        compare(plain(ofCard(0, "cardPlace").text), "at the top level")
        compare(plain(ofCard(1, "cardPlace").text), "in Notes/Kitchen")
        const drive = ofCard(1, "version0")
        const here = ofCard(1, "version1")
        compare(plain(item("versionLabel", drive).text), data.drive)
        compare(plain(item("versionLabel", here).text), "This computer's version")
        verify(plain(item("versionChanged", drive).text).endsWith(" on " + data.on))
        verify(plain(item("versionChanged", here).text).endsWith(" on this computer"))
        compare(ofCard(1, "conflictCard").Accessible.role, Accessible.Grouping)
        compare(plain(ofCard(1, "conflictCard").Accessible.name),
                "Conflict: Recipes 2.md in Notes/Kitchen")
        for (const name of ["show0", "keep0", "show1", "keep1"]) {
            const said = plain(ofCard(1, name).Accessible.name)
            verify(said.includes("version"), said)
        }
        if (data.tag !== "onedrive")
            namesNoOneDrive("conflicts")

        // Side by side where there is room, else under each other.
        const place = side => side.mapToItem(app.contentItem, 0, 0)
        app.width = 1000
        app.height = 700
        tryVerify(() => place(here).x > place(drive).x && place(here).y === place(drive).y)
        app.width = 640
        tryVerify(() => place(here).x === place(drive).x && place(here).y > place(drive).y)
        fitsEverywhere()

        click(ofCard(0, "show1"))
        tryVerify(() => TestSupport.calls().split("\n").some(
                      call => call.startsWith("ShowInFolder(")
                              && call.includes("Recipes 3 (conflict, laptop, 2026-12-15).md")))
    }

    function test_conflicts_are_decided_with_the_keyboard_alone() {
        inTwoPlaces("Google_Drive", 3)
        // Without a pointer that rests on the toast.
        mouseMove(app.contentItem, 1, 1)
        focused("heading")
        keyClick(Qt.Key_Down)
        tryVerify(() => rowWithFocus() === 0)
        verify(ofCard(0, "cardRing").visible)
        keyClick(Qt.Key_Down)
        tryVerify(() => rowWithFocus() === 1)

        // The card, then its buttons in their order, and no other card's.
        const names = stops()
        compare(names.slice(0, 6),
                ["conflictCard", "show0", "keep0", "show1", "keep1", "keepBoth"])
        compare(names.filter(name => name === "keepBoth").length, 1)
        verify(names.includes("all"), names)

        // Only one version, and back.
        keyClick(Qt.Key_Tab)
        keyClick(Qt.Key_Tab)
        focused("keep0")
        keyClick(Qt.Key_Return)
        tryVerify(() => TestSupport.calls().split("\n").some(
                      call => call.startsWith("KeepConflictVersion(")
                              && call.endsWith(", 2, g2, Remote, 8)")))
        lineIs(1, "Keeping only the Google Drive version.")
        until(() => plain(work().toast.text)
                    === "Kept the Google Drive version. The other copy is going to the trash on this "
                      + "computer and the trash on Google Drive.",
              () => plain(work().toast.text))
        namesNoOneDrive("the toast")
        compare(ofCard(1, "keep0"), null)
        compare(ofCard(1, "keepBoth"), null)
        // The card has the keyboard that its button had.
        tryVerify(() => ofCard(1, "conflictCard").activeFocus)
        keyClick(Qt.Key_Z, Qt.ControlModifier)
        tryVerify(() => calls("CancelPendingChange(") === 1)
        tryVerify(() => ofCard(1, "keep0") !== null)
        verify(!find("row1").entry.conflict.line.text)

        // Both: the card leaves, and the reader stays in the list.
        for (let i = 0; i < 5; ++i)
            keyClick(Qt.Key_Tab)
        focused("keepBoth")
        keyClick(Qt.Key_Return)
        tryCompare(work().pane.item.view, "count", 2)
        tryVerify(() => work().pane.item.inRows)
        tell("change applied")
        compare(work().pane.item.view.count, 2)
    }

    function test_a_second_click_is_not_for_the_conflict_that_moved_up() {
        inTwoPlaces("Personal", 4)
        const page = work().pane.item
        app.width = 1000
        app.height = 700
        waitForPolish(app)
        const button = ofCard(0, "keepBoth")
        const at = restingPlace(button)
        // However slow this computer is.
        page.resting = 1000000
        page.longest = 1000000
        mouseClick(app.contentItem, at.x, at.y)
        tryCompare(page.view, "count", 3)
        verify(page.guarded)
        mouseClick(app.contentItem, at.x, at.y)
        wait(200)
        compare(calls("ReviewConflict("), 1)
        compare(page.view.count, 3)
    }

    // The card was read again just before the click: the choice is about what the user has seen, and the
    // background service refuses it.
    function test_a_choice_is_about_the_versions_that_were_seen() {
        inTwoPlaces("Personal", 2)
        app.width = 1000
        app.height = 700
        waitForPolish(app)
        const card = ofCard(0, "conflictCard")
        compare(card.seen, "g2")
        // However slow this computer is.
        card.settling = 1000000
        const button = ofCard(0, "keep0")
        const at = restingPlace(button)
        tell("conflict 1 2 newer")
        tryVerify(() => card.stamp === "g2n")
        mouseClick(app.contentItem, at.x, at.y)
        tryVerify(() => TestSupport.calls().split("\n").some(
                      call => call.startsWith("KeepConflictVersion(")
                              && call.endsWith(", 2, g2, Remote, 8)")))
        lineIs(0, "This file changed since it was listed. Look at it again.")
        compare(find("row0").entry.conflict.versions.length, 2)

        // Once there was the time to look at them, it is about the new ones.
        card.settling = 1
        tryCompare(card, "seen", "g2n")
        click(ofCard(0, "keep0"))
        tryVerify(() => TestSupport.calls().split("\n").some(
                      call => call.endsWith(", 2, g2n, Remote, 8)")))
        lineIs(0, "Keeping only the OneDrive version.")
    }

    function test_no_card_takes_a_choice_while_all_are_marked() {
        inTwoPlaces("Personal", 2)
        tell("hang Conflicts")
        click(find("all"))
        tryVerify(() => ofCard(0, "keep0").held)
        for (const name of ["keep0", "keep1", "keepBoth"]) {
            const button = ofCard(0, name)
            compare(button.opacity, Theme.disabledOpacity)
            compare(button.Accessible.description, "Waits until both are kept for all")
            click(button)
        }
        compare(ofCard(0, "show0").opacity, 1)
        wait(200)
        compare(calls("KeepConflictVersion(") + calls("ReviewConflict("), 0)
        // Leaving gives it up, and that is said.
        keyClick(Qt.Key_Escape)
        tell("answer Conflicts")
        until(() => plain(work().toast.text)
                    === "Keep both for all wasn't finished, so nothing was marked as reviewed. Both "
                      + "copies of every file are kept.",
              () => plain(work().toast.text))
        compare(calls("ReviewConflicts("), 0)
    }

    // Whether all of `target` is in the list's view, and clear of the toast.
    function inView(target) {
        const page = work().pane.item
        const top = target.mapToItem(page.view, 0, 0).y
        return top >= -1 && top + target.height <= page.view.height - page.covered + 1
    }

    // A card that grows while one of its buttons has the keyboard does not push it off the page.
    function test_a_button_stays_in_view_while_its_card_grows() {
        inTwoPlaces("Google_Drive", 3)
        app.width = 640
        app.height = 480
        waitForPolish(app)
        keyClick(Qt.Key_Down)
        tryVerify(() => rowWithFocus() === 0)
        for (const name of ["show0", "keep0", "show1", "keep1", "keepBoth"]) {
            keyClick(Qt.Key_Tab)
            tryVerify(() => ofCard(0, name)?.activeFocus)
        }
        const button = ofCard(0, "keepBoth")
        tryVerify(() => inView(button))
        const height = button.mapToItem(work().pane.item.view.contentItem, 0, 0).y
        Theme.textScale = 1.5
        tryVerify(() => button.mapToItem(work().pane.item.view.contentItem, 0, 0).y > height + 40)
        tryVerify(() => inView(button))
        // The user looks at something else: then nothing pulls the page back.
        work().pane.item.view.contentY = 0
        verify(!inView(button))
        Theme.textScale = 1.3
        waitForPolish(app)
        wait(50)
        compare(work().pane.item.view.contentY, 0)
    }

    // Where a card is taller than the page, the page follows the keyboard inside it.
    function test_the_button_with_the_keyboard_is_in_view_data() {
        return [{tag: "1", scale: 1}, {tag: "1.5", scale: 1.5}]
    }

    function test_the_button_with_the_keyboard_is_in_view(data) {
        inTwoPlaces("Google_Drive", 3)
        mouseMove(app.contentItem, 1, 1)
        app.width = 640
        app.height = 480
        Theme.textScale = data.scale
        waitForPolish(app)
        keyClick(Qt.Key_Down)
        tryVerify(() => rowWithFocus() === 0)
        for (const name of ["show0", "keep0", "show1", "keep1", "keepBoth"]) {
            keyClick(Qt.Key_Tab)
            until(() => ofCard(0, name)?.activeFocus && inView(ofCard(0, name)),
                  () => name + " is out of view")
        }
        for (const name of ["keep1", "show1", "keep0", "show0"]) {
            keyClick(Qt.Key_Backtab, Qt.ShiftModifier)
            until(() => ofCard(0, name)?.activeFocus && inView(ofCard(0, name)),
                  () => name + " is out of view on the way back")
        }
        // The next card starts at its top.
        keyClick(Qt.Key_Down)
        tryVerify(() => rowWithFocus() === 1)
        tryVerify(() => ofCard(1, "cardTitle").mapToItem(work().pane.item.view, 0, 0).y >= 0)

        // A toast comes over the button.
        for (let i = 0; i < 5; ++i)
            keyClick(Qt.Key_Tab)
        focused("keepBoth")
        tell("fail ReviewConflict")
        keyClick(Qt.Key_Return)
        tryVerify(() => work().toast.open && work().pane.item.covered > 0)
        until(() => inView(ofCard(1, "keepBoth")), () => {
            const page = work().pane.item
            const button = ofCard(1, "keepBoth")
            return "the button is at " + button.mapToItem(page.view, 0, 0).y + " to "
                + button.mapToItem(page.view, 0, button.height).y + " of " + page.view.height + ", "
                + page.covered + " covered, focus " + button.activeFocus
        })
    }

    // The guard is for the pointer: a key is for the button that has the keyboard, wherever it is.
    function test_the_guard_holds_no_key_and_no_list_for_good() {
        reviewing("link_deleted", 3)
        const page = work().pane.item
        const spoken = []
        page.announced.connect(text => spoken.push(plain(text)))
        const button = item("rowButton", find("row2"))
        waitForPolish(app)
        // However slow this computer is.
        page.resting = 1000000
        page.longest = 1000000
        page.moved()
        verify(page.guarded)
        mouseClick(button)
        compare(calls("AnswerDeletedLinks("), 0)
        verify(spoken.includes("The list has just changed. Look at it again."), spoken)
        verify(page.guarded)
        verify(button.activeFocus)
        keyClick(Qt.Key_Return)
        tryVerify(() => calls("AnswerDeletedLinks(") === 1)
        tryCompare(page.view, "count", 4)

        // Space as well.
        const next = item("rowButton", find("row2"))
        next.forceActiveFocus(Qt.TabFocusReason)
        verify(page.guarded)
        keyClick(Qt.Key_Space)
        tryVerify(() => calls("AnswerDeletedLinks(") === 2)
        tryCompare(page.view, "count", 3)

        // Rows that never rest: after a while clicks count again, but none that moves a document to the
        // trash, and that is said where everybody sees it.
        page.longest = 1
        tryCompare(page, "guarded", false)
        page.moved()
        verify(!page.guarded)
        waitForPolish(app)
        const bin = item("more0", find("row2"))
        compare(bin.text, "Move document to trash")
        mouseClick(bin)
        // After what is said of the links that come back.
        tryVerify(() => plain(work().toast.text) === "The list has just changed. Look at it again.",
                  3 * Theme.toastTurn)
        compare(calls("AnswerDeletedLinks("), 2)
        mouseClick(item("more1", find("row2")))
        tryVerify(() => calls("WebPage(") === 1)

        // Once it has rested, all of them count, and the next move is guarded.
        page.resting = 1
        tryCompare(page, "guarded", false)
        wait(50)
        page.resting = 1000000
        page.longest = 1000000
        page.moved()
        verify(page.guarded)
    }

    // A button that was scrolled away stays there when the window gets another height.
    function test_a_window_of_another_height_keeps_the_place() {
        inTwoPlaces("Personal", 30)
        mouseMove(app.contentItem, 1, 1)
        app.width = 1000
        app.height = 700
        waitForPolish(app)
        keyClick(Qt.Key_Down)
        for (let i = 0; i < 5; ++i)
            keyClick(Qt.Key_Tab)
        focused("keepBoth")
        app.height = 480
        tryVerify(() => inView(ofCard(0, "keepBoth")))
        const view = work().pane.item.view
        const button = ofCard(0, "keepBoth")
        view.contentY += button.mapToItem(view, 0, button.height).y + Theme.space4
        waitForPolish(app)
        verify(!inView(button))
        const at = view.contentY
        app.height = 520
        waitForPolish(app)
        wait(100)
        compare(view.contentY, at)
    }

    // All that were shown: one that came since stays.
    function test_both_are_kept_for_all() {
        inTwoPlaces("Personal", 250)
        click(find("all"))
        tryVerify(() => TestSupport.calls().split("\n").some(
                      call => call.startsWith("ReviewConflicts(") && call.endsWith(", 250, 8)")))
        until(() => plain(work().toast.text) === "Marked 250 conflicts as reviewed.",
              () => plain(work().toast.text))
        says("emptyTitle", "No conflicts")
        compare(find("all"), null)
        focused("heading")
        fitsEverywhere()
        tell("change cancelled")
        tryVerify(() => find("row0") !== null)
        verify(find("all") !== null)
    }

    function test_a_conflict_says_what_became_of_the_choice() {
        inTwoPlaces("Google_Drive", 3)
        // It is another file by the time the choice arrives.
        tell("decides changed")
        click(ofCard(0, "keep1"))
        lineIs(0, "This file changed since it was listed. Look at it again.")
        tell("decides well")
        tell("conflict 1 3 going")
        lineIs(0, "Keeping only the Google Drive version. The other copy is going to the trash on "
                  + "this computer and the trash on Google Drive.")
        compare(ofCard(0, "keep0"), null)
        verify(ofCard(0, "keepBoth") !== null)
        tell("conflict 1 2 trash_refused")
        lineIs(1, "The other copy couldn't be moved to the trash, so both are still here.")
        tell("conflict 1 2 only-remote")
        tryVerify(() => find("row1").entry.conflict.versions[1].keep.text === "")
        tell("conflicts-wait 1 paused")
        until(() => plain(find("listBody").text).endsWith("What you choose is done once you resume."),
              () => plain(find("listBody").text))
        fitsEverywhere()
        namesNoOneDrive("conflicts under way")

        // Too late for another one.
        tell("decides under_way")
        click(ofCard(0, "keepBoth"))
        until(() => plain(work().toast.text)
                    === "The version you chose before is already being kept, so this can't be "
                      + "changed any more.",
              () => plain(work().toast.text))
    }

    function test_conflicts_that_cannot_be_listed_are_counted() {
        inTwoPlaces("Personal", 1)
        tell("conflicts 1 1 2")
        tryVerify(() => find("row1") !== null)
        verify(plain(item("title", find("row1")).text)
               .startsWith("2 more files changed in two places and can't be listed now"))
        fitsEverywhere()
        tell("conflicts 1 0 1")
        says("emptyTitle", "No conflicts to show")
        fitsEverywhere()
        tell("fail Conflicts")
        keyClick(Qt.Key_Escape)
        tell("page conflicts 1")
        says("emptyTitle", "Couldn't read the list of conflicts")
        tell("mend Conflicts")
        tell("conflicts 1 1")
        click(find("emptyButton"))
        tryVerify(() => ofCard(0, "cardTitle") !== null)
    }

    // Only the cards in sight are made, and the end can be reached.
    function test_thousands_of_conflicts() {
        inTwoPlaces("Personal", 3000)
        const view = work().pane.item.view
        keyClick(Qt.Key_Down)
        tryVerify(() => rowWithFocus() === 0)
        until(() => { keyClick(Qt.Key_End)
                      return Number(view.currentItem?.entry.key) <= 2601 },
              () => "at " + view.currentItem?.entry.key)
        verify(view.contentItem.children.length < 100, view.contentItem.children.length)
        verify(view.count < 700, view.count)
    }

    function test_deleted_links_are_decided_with_the_keyboard_alone() {
        reviewing("link_deleted", 3)
        const view = work().pane.item.view
        compare(plain(item("title", find("row1")).text),
                "3 links to Google documents were deleted here")
        fitsEverywhere()
        namesNoOneDrive("deleted links")

        // The buttons of the current row are stops, and no other row's.
        keyClick(Qt.Key_Down)
        tryVerify(() => rowWithFocus() === 1)
        keyClick(Qt.Key_Down)
        tryVerify(() => rowWithFocus() === 2)
        const names = stops()
        for (const name of ["face", "rowButton", "more0", "more1"])
            compare(names.filter(stop => stop === name).length, 1, name + " in " + names)
        const row = find("row2")
        compare(item("rowButton", row).text, "Bring back link")
        compare(item("more0", row).text, "Move document to trash")
        compare(item("more1", row).text, "Open on Google Drive")
        verify(item("rowButtons", row).y >= item("face", row).height, "they stand under the text")

        // One comes back, and the reader stays in the list.
        tryVerify(() => rowWithFocus() === 2)
        keyClick(Qt.Key_Tab)
        focused("rowButton")
        keyClick(Qt.Key_Return)
        tryVerify(() => calls("AnswerDeletedLinks(") === 1)
        tryCompare(view, "count", 4)
        tryVerify(() => work().pane.item.inRows)
        until(() => plain(work().toast.text) === "1 link comes back with the next sync.",
              () => plain(work().toast.text))

        // All others go to the trash only after a question, which an Enter does not answer.
        click(item("more0", find("row1")))
        dialogIs("Move 2 documents to the trash on Google Drive?")
        fitsEverywhere()
        namesNoOneDrive("the question")
        keyClick(Qt.Key_Return)
        noDialog()
        compare(calls("AnswerDeletedLinks("), 1)
        click(item("more0", find("row1")))
        dialogIs("Move 2 documents to the trash on Google Drive?")
        click(find("dialogPrimary"))
        noDialog()
        tryVerify(() => calls("AnswerDeletedLinks(") === 2)
        says("emptyTitle", "Everything syncs")
        focused("heading")
    }

    function test_documents_in_the_trash_are_restored_or_seen() {
        reviewing("link_in_trash", 2)
        compare(item("rowButton", find("row1")).text, "Restore all")
        compare(item("more0", find("row1")).text, "Open Google Drive's trash")
        fitsEverywhere()
        click(item("more0", find("row2")))
        tryVerify(() => TestSupport.calls().split("\n").some(
                      call => call.startsWith("WebPage(") && call.endsWith("made-up-00000000)")))
        click(item("rowButton", find("row1")))
        tryVerify(() => calls("RestoreDocuments(") === 1)
        says("emptyTitle", "Everything syncs")
        // Changes that only come here change nothing there.
        tell("both-ways 1 off")
        tell("issues 1 link_deleted fix 1")
        tryVerify(() => find("row2") !== null)
        compare(item("more0", find("row1")), null)
        compare(item("more0", find("row2")).text, "Open on Google Drive")
    }

    // "Partly removed" leads to the files that stayed, from both places it stands in.
    function test_the_files_that_stayed_have_their_group() {
        syncing()
        tell("issues 1 unreadable fix 1")
        tell("issues 1 stays_here fix 2")
        tell("stayed 1 2")
        tryVerify(() => find("activity0")?.entry?.hint === "Show the files that stayed")
        compare(find("activity0").Accessible.description, "Show the files that stayed")
        find("activity0").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("listTitle", "Files that can't sync")
        tryVerify(() => rowWithFocus() === 2)
        verify(find("row2").entry.opened)
        compare(plain(item("title", find("row2")).text), "2 files stayed in folders you don't sync")
        tryVerify(() => find("row4")?.kind === "file")
        // It is where the page starts, not where it holds the reader.
        keyClick(Qt.Key_Home)
        tryVerify(() => rowWithFocus() === 1)
        tell("issues 1 in_use waiting 1")
        tryCompare(work().pane.item.view, "count", 7)
        compare(rowWithFocus(), 1)
        keyClick(Qt.Key_Escape)
        shows("showAll")

        click(find("showAll"))
        says("listTitle", "Activity")
        tryVerify(() => find("row0") !== null)
        click(item("face", find("row0")))
        says("listTitle", "Files that can't sync")
        tryVerify(() => rowWithFocus() === 2)
        compare(calls("ShowInFolder("), 0)
        keyClick(Qt.Key_Escape)
        says("statusTitle", "Up to date")
    }

    function test_a_list_that_cannot_be_read() {
        syncing()
        tell("activity 1 40")
        tryVerify(() => find("showAll") !== null)
        tell("fail Activity")
        click(find("showAll"))
        says("listTitle", "Activity")
        says("emptyTitle", "Couldn't read the list")
        fitsEverywhere()
        tell("mend Activity")
        click(find("emptyButton"))
        tryVerify(() => find("row0") !== null)
        compare(find("emptyTitle"), null)
        focused("heading")
    }

    function test_all_the_activity() {
        syncing()
        compare(find("showAll"), null, "there is nothing to show")
        tell("activity 1 5000")
        tryVerify(() => find("showAll") !== null)
        find("showAll").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("listTitle", "Activity")
        const view = work().pane.item.view
        tryVerify(() => view.count > 20)
        compare(item("title", find("row0")).text, "Notes 5000.txt")
        fitsEverywhere()
        keyClick(Qt.Key_Down)
        tryVerify(() => rowWithFocus() === 0)
        keyClick(Qt.Key_PageDown)
        tryVerify(() => rowWithFocus() > 2)
        const name = view.currentItem.entry.title
        const place = view.currentIndex
        // Something more was done meanwhile, and stands above.
        tell("activity 1 5001")
        tryCompare(view, "currentIndex", place + 1)
        compare(view.currentItem.entry.title, name)
        verify(rowWithFocus() > 2)
        keyClick(Qt.Key_Escape)
        says("statusTitle", "Up to date")
    }

    function test_the_safety_stop_is_never_answered_by_an_enter_too_many() {
        syncing()
        tell("stop 1 local limit 1204")
        says("statusTitle", "Syncing stopped to keep your files safe")
        find("primary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        keyClick(Qt.Key_Return)
        says("stopTitle", "Syncing stopped to keep your files safe")
        focused("heading")
        keyClick(Qt.Key_Return)
        keyClick(Qt.Key_Space)

        // Both sides are named, each where it is meant.
        until(() => plain(find("stopBody")?.text).startsWith(
                  "1,204 files disappeared on this computer, most of them from Photos/Summer."),
              () => plain(find("stopBody")?.text))
        compare(plain(item("cardTitle", find("card0")).text), "Bring them back")
        compare(plain(item("cardTitle", find("card1")).text), "Delete them on OneDrive too")
        verify(plain(item("cardText", find("card1")).text).includes("30 days"))
        compare(plain(find("filesTitle").text), "Files that would be deleted on OneDrive")
        tryVerify(() => find("stopFile4") !== null)
        compare(find("stopFile5"), null)
        fitsEverywhere()

        // A key right after the question came is none.
        tell("stop 1 remote limit 7")
        until(() => plain(find("stopBody")?.text).startsWith("7 files disappeared from OneDrive"),
              () => plain(find("stopBody")?.text))
        const page = work().pane.item
        verify(page.guarded)
        page.answer("bringBack")
        item("answer", find("card0")).forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        compare(calls("ResolveSafetyStop("), 0)
        compare(plain(item("cardTitle", find("card1")).text), "Delete them on this computer too")

        tryCompare(page, "guarded", false)
        keyClick(Qt.Key_Return)
        tryVerify(() => calls("ResolveSafetyStop(") === 1)
        verify(TestSupport.calls().includes(", BringBack)"))
        says("statusTitle", "Up to date")
        until(() => plain(work().toast.text) === "Uploading 7 files again",
              () => work().toast.text)
    }

    // The answer takes its time: the page says so until it is carried out.
    function test_an_answered_stop_is_carried_out_data() {
        return [{tag: "onedrive", name: "Personal"}, {tag: "google", name: "Google_Drive"}]
    }

    function test_an_answered_stop_is_carried_out(data) {
        tell("accounts " + data.name)
        tell("folder 1 /srv/example/Cloud")
        tell("both-ways 1 on")
        tell("stop-answers last")
        tell("stop 1 local limit 1204")
        open()
        says("statusTitle", "Syncing stopped to keep your files safe")
        click(find("primary"))
        tryVerify(() => find("card1") !== null)
        const page = work().pane.item
        tryCompare(page, "guarded", false)
        const spoken = []
        page.announced.connect(text => spoken.push(plain(text)))
        item("answer", find("card0")).forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        tryVerify(() => page.stop.answered)
        compare(page.stop.title, "Your answer is being carried out")
        compare(find("card0"), null)
        focused("heading")
        tryVerify(() => spoken.some(text => text.startsWith("Your answer is being carried out.")),
                  5000, "it is read out")
        fitsEverywhere()
        if (data.tag === "google")
            namesNoOneDrive("an answered stop")

        // Lost in a restart: the user is asked again, and a click meant for something else is no answer,
        // however slow this computer is.
        page.settling = 1000000
        tell("stop-answered 1 lost")
        tryVerify(() => find("card1") !== null)
        until(() => plain(item("bannerWords", find("note"))?.text).startsWith(
                  "Asya Drive can't tell what became of your answer."),
              () => plain(item("bannerWords", find("note"))?.text))
        verify(page.guarded)
        waitForPolish(app)
        mouseClick(item("answer", find("card0")))
        wait(100)
        compare(calls("ResolveSafetyStop("), 1)
        page.settling = 1
        tryCompare(page, "guarded", false)
        click(item("answer", find("card0")))
        tryVerify(() => page.stop.answered)
        compare(calls("ResolveSafetyStop("), 2)

        tell("stop-answered 1 done")
        says("statusTitle", "Up to date")
    }

    function test_leaving_the_safety_stop_changes_nothing_data() {
        return [
            { tag: "alone", reader: false },
            { tag: "with a screen reader", reader: true }
        ]
    }

    function test_leaving_the_safety_stop_changes_nothing(data) {
        if (data.reader && !TestSupport.setAccessibility(true))
            skip("this version of Qt writes its states only for a screen reader that runs")
        syncing()
        tell("stop 1 local limit 3000")
        says("statusTitle", "Syncing stopped to keep your files safe")
        click(find("primary"))
        tryVerify(() => find("reviewAll") !== null)
        compare(find("reviewAll").text, "Review all 3,000")
        click(find("reviewAll"))
        says("listTitle", "Files that would be deleted")
        tryVerify(() => find("row0") !== null)
        compare(find("sort0").Accessible.checked, true)
        // What a screen reader is told while it runs is the template's own state.
        compare(find("sort0").checked, true)
        verify(find("sort1").checkable && !find("sort1").checked)
        verify(find("sort0").Accessible.checkable && find("sort1").Accessible.checkable)
        verify(!find("sort1").Accessible.checked)
        fitsEverywhere()
        find("sort2").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        tryVerify(() => item("title", find("row0"))?.text === "Photo 02999.jpg")
        verify(find("sort2").activeFocus && find("sort2").Accessible.checked)
        verify(find("sort2").checked && !find("sort0").checked)
        verify(!find("sort0").Accessible.checked)
        // One step back at a time.
        keyClick(Qt.Key_Escape)
        shows("stopTitle")
        focused("heading")
        keyClick(Qt.Key_Escape)
        says("statusTitle", "Syncing stopped to keep your files safe")
        compare(calls("ResolveSafetyStop("), 0)

        // It ended while its files were read.
        click(find("primary"))
        tryVerify(() => find("reviewAll") !== null)
        tell("stop 1 none")
        says("statusTitle", "Up to date")
    }

    function test_a_drive_that_looks_empty() {
        syncing()
        tell("stop 1 remote looks_empty 1204")
        until(() => find("primary")?.text === "Check again" || find("secondary")?.text === "Review"
                    || find("primary")?.text === "Review", () => find("primary")?.text)
        const review = find("primary").text === "Review" ? find("primary") : find("secondary")
        click(review)
        says("stopTitle", "Syncing stopped: OneDrive suddenly looks empty")
        compare(find("check").variant, Button.Primary)
        compare(item("answer", find("card0")).variant, Button.Secondary)
        compare(find("card1"), null, "nothing here can be deleted for it")
        fitsEverywhere()
        click(find("check"))
        tryVerify(() => calls("CheckNow(") > 0)
        compare(calls("ResolveSafetyStop("), 0)
    }

    function test_an_answer_that_was_not_taken() {
        syncing()
        tell("stop 1 local limit 1204")
        says("statusTitle", "Syncing stopped to keep your files safe")
        click(find("primary"))
        tryVerify(() => find("card0") !== null)
        tryCompare(work().pane.item, "guarded", false)
        tell("fail ResolveSafetyStop")
        click(item("answer", find("card0")))
        until(() => plain(item("bannerWords", find("note"))?.text) !== "",
              () => "no note")
        verify(item("answer", find("card0")).enabled)
        tell("mend ResolveSafetyStop")
        tell("busy ResolveSafetyStop")
        click(item("answer", find("card0")))
        tryVerify(() => calls("ResolveSafetyStop(") === 2)
        fitsEverywhere()
    }

    function test_an_account_that_only_downloads_is_asked_first() {
        syncing()
        compare(find("folderNote"), null)
        tell("both-ways 1 off")
        says("folderNote",
             "This account only downloads. What you change here stays on this computer.")
        fitsEverywhere()
        click(find("bothWays"))
        dialogIs("Sync both ways?")
        focused("dialogCancel")
        nothingIsCut()
        keyClick(Qt.Key_Return)
        noDialog()
        compare(calls("SyncBothWays("), 0)
        click(find("bothWays"))
        dialogIs("Sync both ways?")
        click(find("dialogPrimary"))
        noDialog()
        compare(calls("SyncBothWays("), 1)
        tryVerify(() => find("folderNote") === null)
    }

    // The folder is not the one of before, so the new drive needs one that the user names.
    function test_a_new_drive_and_a_folder_that_was_moved() {
        syncing()
        tell("state 1 drive_replaced")
        says("statusTitle", "Your OneDrive was replaced")
        click(find("primary"))
        dialogIs("Sync with the new OneDrive?")
        focused("dialogCancel")
        tell("fail AdoptReplacedDrive")
        click(find("dialogPrimary"))
        dialogIs("Choose the folder to go on with")
        compare(find("dialogPrimary").text, "Choose folder…")
        nothingIsCut()
        keyClick(Qt.Key_Escape)
        noDialog()
        compare(calls("AdoptDriveInFolder("), 0)
    }

    function test_uploads_are_told_from_downloads() {
        syncing()
        tell("uploads 1 2 20")
        tell("state 1 syncing")
        shows("transfers")
        compare(item("direction", find("transfer0")).name, "arrow-up")
        tell("progress 1 2 20")
        tryVerify(() => item("direction", find("transfer0"))?.name === "arrow-down")
    }

    function test_settings_say_what_is_in_the_trash() {
        syncing()
        toCards()
        shows("cardFolder")
        compare(find("cardTrashed"), null, "nothing is not said")
        tell("trashed 1 340")
        says("cardTrashed", "About 340 MB")
        nothingIsCut()
    }

    function test_downloading_again_is_never_an_enter_too_many() {
        syncing()
        tell("state 1 folder_problem missing")
        says("statusTitle", "Your OneDrive folder is missing")
        click(find("secondary"))
        dialogIs("Download again into /srv/example/OneDrive?")
        focused("dialogCancel")
        keyClick(Qt.Key_Return)
        noDialog()
        compare(calls("DownloadAgain("), 0)
        click(find("secondary"))
        dialogIs("Download again into /srv/example/OneDrive?")
        nothingIsCut()
        click(find("dialogPrimary"))
        noDialog()
        compare(calls("DownloadAgain("), 1)
        says("statusTitle", "Up to date")
    }

    function test_the_folder_in_its_place_is_looked_at_before_it_is_used() {
        syncing()
        tell("state 1 folder_problem replaced")
        says("statusTitle", "Another folder is in its place")
        tell("check no_trash")
        click(find("secondary"))
        dialogIs("Asya Drive can't use /srv/example/OneDrive")
        shows("copyCommand")
        nothingIsCut()
        keyClick(Qt.Key_Escape)
        noDialog()
        tell("check holds")
        click(find("secondary"))
        dialogIs("Use this folder instead?")
        focused("dialogPrimary")
        keyClick(Qt.Key_Return)
        noDialog()
        compare(calls("UseSyncRoot("), 1)
        says("statusTitle", "Up to date")
    }

    // What is asked changes under the user's finger: the second half of a double click, or another
    // Enter, is no answer to what nobody has read yet.
    function test_a_question_that_changed_takes_no_answer_for_a_moment() {
        syncing()
        tell("state 1 folder_problem replaced")
        says("statusTitle", "Another folder is in its place")
        tell("check empty")
        click(find("secondary"))
        dialogIs("Use this folder instead?")
        const before = plain(find("dialogBody").text)
        // It holds files by the time the daemon looks once more.
        tell("check holds")
        tell("setup changed")
        click(find("dialogPrimary"))
        until(() => plain(find("dialogBody").text) !== before, () => before)
        verify(work().dialog.guarded)
        mouseClick(find("dialogPrimary"))
        find("dialogPrimary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        keyClick(Qt.Key_Space)
        compare(calls("UseSyncRoot("), 1)
        // **Cancel** changes nothing and is never held.
        verify(!find("dialogCancel").keysHeld)

        tell("setup ok")
        tryCompare(work().dialog, "guarded", false)
        keyClick(Qt.Key_Return)
        noDialog()
        compare(calls("UseSyncRoot("), 2)
    }

    // Names nobody would choose: they end in "…", or wrap, and push nothing out of the window.
    function test_long_paths_stay_inside() {
        const longPath = "/srv/" + "averylongfoldername".repeat(12) + "/OneDrive"
        tell("accounts Personal")
        tell("folder 1 " + longPath)
        open()
        says("statusTitle", "Up to date")
        app.width = 640
        app.height = 480
        nothingLeaves(work(), app.contentItem)
        compare(find("folderPath").text, longPath)
        verify(find("folderPath").truncated)
        tell("shows failed")
        click(find("primary"))
        tryVerify(() => work().toast.open)
        waitForPolish(app)
        verify(work().toast.action.x >= 0)
        verify(work().toast.height <= app.height - Theme.space4)
        nothingLeaves(work().toast, work().toast)
        toCards()
        shows("cardFolder")
        nothingLeaves(work().pane.item, work().pane.item)
    }

    // ---- The account page -------------------------------------------------------------------

    function test_each_state_has_its_header_data() {
        return [
            ["signed_out ended", "You're signed out", "", "Sign in"],
            ["signed_out account_mismatch", "You're signed out", "", "Sign in"],
            ["signed_out missing", "Asya Drive can't find your sign-in", "Try again", "Sign in"],
            ["signed_out admin_consent_required", "Your organisation has to approve Asya Drive",
             "Copy a request for your administrator", "Sign in"],
            ["signed_out blocked_by_policy", "Your organisation blocked the sign-in",
             "Copy details", "Sign in"],
            ["signed_out permissions_not_granted", "Asya Drive lost permissions it needs", "",
             "Sign in"],
            ["signed_out client_refused", "Microsoft refused Asya Drive's sign-in",
             "Use your own client ID…", "Sign in"],
            ["signed_out unknown", "You're signed out", "", "Sign in"],
            ["keyring_locked", "Waiting for your keyring", "", "Unlock"],
            ["secret_store_missing not_running", "Asya Drive can't reach your password store", "",
             "Try again"],
            ["secret_store_missing not_answering", "Asya Drive can't reach your password store", "",
             "Try again"],
            ["secret_store_missing no_encryption", "Asya Drive can't use your password store", "",
             "Try again"],
            ["no_default_keyring", "Asya Drive can't find your keyring", "", "Try again"],
        ].map(row => ({ tag: row[0], title: row[1], secondary: row[2], primary: row[3] }))
    }

    function test_each_state_has_its_header(data) {
        open("Personal")
        says("statusTitle", "Finish setting up")
        compare(find("primary").text, "Continue setup")
        const spoken = []
        work().pane.item.announced.connect(text => spoken.push(text))
        tell("state 1 " + data.tag)
        says("statusTitle", data.title)
        compare(find("primary").text, data.primary)
        compare(find("secondary")?.text ?? "", data.secondary)
        tryVerify(() => spoken.length === 1)
        compare(spoken[0], data.title + ". " + find("statusDetail").words)
        // Everything but a locked keyring comes from an error, and says which.
        if (data.tag === "keyring_locked")
            compare(find("showDetails"), null)
        else
            shows("showDetails")
        compare(find("reportProblem") !== null, data.tag === "signed_out client_refused")
        // The sidebar says it in a few words, and to a screen reader.
        const state = data.tag !== "keyring_locked" ? "Needs attention"
                    : Qt.platform.os === "osx" ? "Waiting for keychain"
                    : Qt.platform.os === "windows" ? "Waiting for sign-in"
                                                   : "Waiting for keyring"
        compare(find("account0").stateText, state)
        verify(find("account0").Accessible.name.startsWith("Personal, OneDrive, "))
        nothingIsCut()
        // F6 goes to the page's first action and back.
        keyClick(Qt.Key_F6)
        focused("primary")
        keyClick(Qt.Key_F6)
        focused("account0")
    }

    // A page without a control still takes F6: its header says how the account is. The same while
    // the account is being read.
    function test_f6_finds_the_header_of_a_page_without_controls() {
        open("Personal Work")
        // Whichever account a test before had open.
        keyClick(Qt.Key_1, Qt.ControlModifier)
        focused("primary")
        // Once more, now surely for the page that shows already. One for an account there is not does
        // nothing.
        keyClick(Qt.Key_1, Qt.ControlModifier)
        focused("primary")
        keyClick(Qt.Key_9, Qt.ControlModifier)
        keyClick(Qt.Key_F6)
        focused("account0")
        // A state that only a newer daemon knows offers nothing to press.
        tell("state 1 unknown")
        tryVerify(() => find("primary") === null)
        keyClick(Qt.Key_F6)
        focused("header")
        const header = find("header")
        verify(item("headerRing", header) !== null)
        compare(header.Accessible.name, "Personal: " + app.accounts.account.title)
        compare(header.Accessible.description, find("statusDetail").words)
        keyClick(Qt.Key_F6)
        focused("account0")
        // Tab does not stop there.
        compare(stops(), ["account0", "sidebarAdd", "sidebarSettings"])

        tell("hang AccountStatus")
        keyClick(Qt.Key_Down)
        tryVerify(() => find("account1").selected)
        verify(!app.accounts.account.ready)
        tryVerify(() => find("header")?.Accessible.name === "Work")
        keyClick(Qt.Key_F6)
        focused("header")
        compare(find("header").Accessible.name, "Work")
        tell("answer AccountStatus")
        says("statusTitle", "Finish setting up")
        focused("header")
        keyClick(Qt.Key_F6)
        focused("account1")
    }

    // The daemon answers, but cannot say how the account is or how full it is: the page says
    // that, and Try again asks for it again.
    function test_what_the_daemon_cannot_say_is_said() {
        tell("accounts Personal")
        tell("fail AccountStatus")
        tell("fail AccountStorage")
        open()
        says("statusTitle", "Asya Drive can't show this account's state")
        compare(plain(item("stateLine", find("account0")).text), "")
        // Nothing is known of it but whose it is.
        compare(find("account0").Accessible.name, "Personal, OneDrive")
        says("storageFigure", "Couldn't read your storage.")
        says("storageFreshness", "The background service couldn't say.")
        shows("showDetails")
        nothingIsCut()
        keyClick(Qt.Key_F6)
        focused("primary")
        compare(find("primary").text, "Try again")
        tell("mend AccountStatus")
        keyClick(Qt.Key_Return)
        says("statusTitle", "Finish setting up")
        says("storageFigure", "Couldn't read your storage.")
        find("storageRetry").forceActiveFocus(Qt.TabFocusReason)
        // It takes no key while the last answer is on its way.
        tryVerify(() => find("storageRetry")?.busy === false)
        compare(plain(item("stateLine", find("account0")).text), "Setup not finished")
        tell("mend AccountStorage")
        keyClick(Qt.Key_Return)
        says("storageFigure", "312 GB of 1 TB used")
        compare(find("storageRetry"), null)
        compare(find("storageFreshness"), null)

        // Settings says it too, with the figure of before.
        tell("fail AccountStorage")
        tell("state 1 setup_not_finished")
        toCards()
        says("storageFreshness", "Last updated just now. The background service couldn't say.")
        tell("mend AccountStorage")
        click(find("storageRetry"))
        tryVerify(() => find("storageRetry") === null)
    }

    function test_the_buttons_of_the_header() {
        open("Personal")
        tell("state 1 keyring_locked")
        says("statusTitle", "Waiting for your keyring")
        click(find("primary"))
        tryVerify(() => calls("UnlockKeyring(") === 1)

        tell("state 1 signed_out admin_consent_required")
        tryVerify(() => find("secondary")?.text === "Copy a request for your administrator")
        click(find("secondary"))
        tryCompare(work().toast, "text", "Request copied")
        clipboard.clear()
        clipboard.paste()
        verify(clipboard.text.startsWith("Please approve the app Asya Drive (client ID "))
        verify(clipboard.text.includes("/adminconsent?client_id="))

        // The control with the focus leaves with its state: the focus is not lost.
        find("secondary").forceActiveFocus()
        tell("state 1 setup_not_finished")
        says("statusTitle", "Finish setting up")
        focused("primary")
        keyClick(Qt.Key_F5)
        tryVerify(() => calls("CheckNow(") === 1)
    }

    // In the smallest window a long page opens at its beginning, although its heading takes more lines
    // there, and what stands under a row takes nothing from it.
    function test_a_long_page_in_the_smallest_window() {
        open("Personal")
        app.width = 640
        app.height = 480
        tell("folder 1 /home/alex/OneDrive")
        tell("both-ways 1 on")
        tell("issues 1 rename_here fix 3")
        tell("issues 1 only_here waiting 2")
        tell("page files 1")
        says("listTitle", "Files that can't sync")
        focused("heading")
        const view = find("rows")
        const top = () => app.activeFocusItem.mapToItem(find("rows"), 0, 0).y
        tryVerify(() => view.count > 3 && view.atYBeginning)
        verify(top() >= 0)
        view.positionViewAtEnd()
        let checked = 0
        for (let i = 0; i < view.count; ++i) {
            const row = view.itemAtIndex(i)
            const button = row ? item("rowButton", row) : null
            if (!button)
                continue
            const face = item("face", row)
            fuzzyCompare(face.width, row.width - 2 * Theme.pagePaddingHorizontal, 1)
            verify(button.mapToItem(row, 0, 0).y >= face.y + face.height)
            checked += 1
        }
        verify(checked > 0, "no row with a button")
        view.positionViewAtBeginning()

        // The button beside the heading comes later, and goes under it.
        tell("page conflicts 1")
        says("listTitle", "Conflicts")
        focused("heading")
        tell("conflicts 1 2")
        tryVerify(() => find("row1") !== null)
        wait(Theme.base)
        verify(find("rows").atYBeginning)
        verify(top() >= 0)

        // Who has scrolled on stays there.
        const conflicts = find("rows")
        mouseWheel(conflicts, conflicts.width / 2, conflicts.height / 2, 0, -240)
        tryVerify(() => !conflicts.moving && !conflicts.atYBeginning)
        const read = conflicts.contentY - conflicts.originY
        tell("conflicts 1 1")
        tell("conflicts 1 2")
        wait(Theme.base)
        verify(!conflicts.atYBeginning, "back at the beginning, from " + read)
    }

    // The boxes and the sizes of the folders stand in line, with and without a caption under the name.
    function test_the_folders_stand_in_line_data() {
        return [{ tag: "smallest", width: 640 }, { tag: "wide", width: 1000 }]
    }
    function test_the_folders_stand_in_line(data) {
        open("Personal")
        app.width = data.width
        app.height = 720
        tell("folder 1 /home/alex/OneDrive")
        tell("page choose_folders 1")
        tryVerify(() => folderRow("Photos") !== null)
        const rows = ["Files outside folders", "Documents", "Photos"].map(folderRow)
        for (const name of ["box", "rowSize"]) {
            const right = row => {
                const part = item(name, row)
                return part.mapToItem(row, part.width, 0).x - row.leftPadding
            }
            for (const row of rows)
                fuzzyCompare(right(row), right(rows[0]), 1, name + " of " + row.entry.title)
        }
    }

    // The heading a page starts on has a ring for who came with the keyboard, not with the mouse.
    function test_the_ring_of_a_heading_is_for_the_keyboard() {
        open("Personal")
        tell("folder 1 /home/alex/OneDrive")
        tell("both-ways 1 on")
        tell("issues 1 rename_here fix 3")
        for (const [stop, button] of [["", "banner0"],
                                            ["stop 1 remote limit 120", "primary"]]) {
            if (stop !== "")
                tell(stop)
            const opens = () => button === "primary" ? find(button) : item("bannerButton", find(button))
            tryVerify(() => opens() !== null && (stop === "" || opens().text === "Review"))
            // On what has the focus already, it is a click all the same.
            opens().forceActiveFocus(Qt.TabFocusReason)
            click(opens())
            focused("heading")
            compare(item("headingRing", app.activeFocusItem), null)
            keyClick(Qt.Key_Escape)
            tryVerify(() => app.accounts.screen === "account" && opens() !== null)
            opens().forceActiveFocus(Qt.TabFocusReason)
            keyClick(Qt.Key_Return)
            focused("heading")
            verify(item("headingRing", app.activeFocusItem) !== null)
            keyClick(Qt.Key_Escape)
            tryVerify(() => app.accounts.screen === "account")
        }
    }

    // After the setup the focus is on the page's button, also when the account takes a moment to be read.
    function test_the_focus_waits_for_the_page_after_the_setup() {
        choosing()
        tryVerify(() => find("continue")?.enabled ?? false)
        find("continue").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("step", "Step 3 of 3")
        tryVerify(() => find("applyFolders").enabled)
        tell("hang AccountStatus")
        keyClick(Qt.Key_Return, Qt.ControlModifier)
        focused("account0")
        verify(!app.accounts.account.ready)
        tell("answer AccountStatus")
        says("statusTitle", "Up to date")
        focused("primary")
    }

    // Every page that belongs to an account shows in the sidebar whose it is.
    function test_the_sidebar_shows_whose_page_it_is_data() {
        return ["account", "files", "activity", "conflicts", "safety_stop", "choose_folders"]
            .map(page => ({ tag: page }))
    }
    function test_the_sidebar_shows_whose_page_it_is(data) {
        open("Personal Work")
        tell("folder 2 /home/alex/Work")
        tell("activity 2 3")
        tell("conflicts 2 1")
        if (data.tag === "safety_stop")
            tell("stop 2 remote limit 120")
        tell("page settings")
        tryVerify(() => find("sidebarSettings").selected)
        tell("page " + data.tag + " 2")
        tryVerify(() => find("account1").selected)
        verify(!find("account0").selected)
        verify(!find("sidebarSettings").selected)
        verify(work().accounts.screen !== "account" || data.tag === "account")
    }

    // Beside each other where the page has the room for both, else along its right edge.
    function test_the_buttons_of_the_header_stand_in_line() {
        open("Personal")
        app.width = Theme.wideLayout + 60
        tell("folder 1 /home/alex/OneDrive")
        tryVerify(() => find("primary")?.text === "Open folder" && find("secondary") !== null)
        const place = item => item.mapToItem(work(), 0, 0)
        const right = item => place(item).x + item.width
        tryVerify(() => place(find("secondary")).y === place(find("primary")).y
                        && right(find("secondary")) < place(find("primary")).x)

        tell("state 1 signed_out admin_consent_required")
        tryVerify(() => find("secondary")?.text === "Copy a request for your administrator")
        tryVerify(() => place(find("secondary")).y + find("secondary").height
                        <= place(find("primary")).y)
        tryVerify(() => Math.abs(right(find("secondary")) - right(find("primary"))) < 1)
    }

    function test_the_storage_card() {
        open("Personal")
        says("storageFigure", "312 GB of 1 TB used")
        const bar = find("storageBar")
        compare(bar.Accessible.name, "Storage used")
        verify(bar.Accessible.description.startsWith("30 percent. 312 GB of 1 TB used"))
        const spoken = []
        work().pane.item.announced.connect(text => spoken.push(text))
        for (const [level, tone, state] of [
            ["nearly_full", Theme.Warning, "Your OneDrive is almost full: 204 MB left."],
            ["full", Theme.Danger, "Your OneDrive is full. Free up space or get more storage "
                                   + "from Microsoft to add files to it."],
            ["over", Theme.Danger, "Your OneDrive is 2 GB over its limit. Free up space or get "
                                   + "more storage from Microsoft to add files to it."],
        ]) {
            tell("storage 1 " + level)
            says("storageState", state)
            compare(find("storageBar").tone, tone)
            tryVerify(() => spoken[spoken.length - 1] === state)
        }
        compare(spoken.length, 3)
        tell("storage 1 no_limit")
        says("storageFigure", "9 GB used")
        says("storageNote", "Microsoft doesn't report a storage limit for this account.")
        compare(find("storageBar"), null)

        tell("storage 1 offline")
        says("storageFreshness", "Last updated 2 hours ago. You're offline.")
        find("storageRetry").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        tryVerify(() => calls("CheckNow(") === 1)
        tell("storage 1 checking")
        tryCompare(find("storageRetry"), "text", "Checking…")

        tell("storage 1 never")
        tell("storage 1 checking")
        says("storageFigure", "Checking storage…")
        compare(find("storageBar"), null)
        tell("storage 1 provider")
        says("storageFigure", "Couldn't check your storage.")
        compare(spoken.length, 3, spoken.join("|"))
    }

    // The page behind a dialog says its new state and leaves the keyboard to the dialog.
    function test_a_state_that_comes_under_a_dialog_leaves_it_the_keyboard_data() {
        return [
            {tag: "Enter", key: Qt.Key_Return},
            {tag: "Esc", key: Qt.Key_Escape},
        ]
    }

    function test_a_state_that_comes_under_a_dialog_leaves_it_the_keyboard(data) {
        open("Personal")
        keyClick(Qt.Key_N, Qt.ControlModifier)
        says("signInTitle", "Sign in to OneDrive")
        tell("sign-in waiting")
        click(shows("signInPrimary"))
        says("signInTitle", "Continue in your browser")
        keyClick(Qt.Key_Question, Qt.ControlModifier)
        dialogIs("Keyboard shortcuts")
        focused("dialogPrimary")
        tell("sign-in offline")
        says("signInTitle", "Can't reach Microsoft")
        const page = work().pane.item
        tryVerify(() => page.said === page.words)
        focused("dialogPrimary")
        keyClick(data.key)
        noDialog()
        compare(calls("BeginSignIn("), 1)
        focused("signInPrimary")
    }

    // An account that has to be signed in again, with the browser open for it.
    function signingInAgain() {
        open("Personal")
        tell("state 1 signed_out ended")
        says("statusTitle", "You're signed out")
        tell("sign-in waiting")
        click(find("primary"))
        dialogIs("Sign in to Personal")
        says("signInTitle", "Continue in your browser")
    }

    // What was said is there to read when the user comes back to the window.
    function test_a_toast_waits_for_someone_to_read_it() {
        signingInAgain()
        other.show()
        other.requestActivate()
        tryVerify(() => !app.active)
        tell("sign-in ok")
        const toast = work().toast
        tryVerify(() => toast.open)
        compare(toast.text, "Signed in")
        verify(!toast.counting)
        app.requestActivate()
        tryVerify(() => app.active)
        tryVerify(() => toast.counting)
        // The dialog before it is still fading out, and takes the keys until then.
        noDialog()
        keyClick(Qt.Key_Question, Qt.ControlModifier)
        dialogIs("Keyboard shortcuts")
        verify(!toast.counting)
        wait(Theme.keyGuard)
        keyClick(Qt.Key_Escape)
        noDialog()
        tryVerify(() => toast.counting)
        verify(toast.open)
        other.hide()
    }

    // Nobody hears what is said while another window is active, so it is said again; under a
    // dialog of this one it was heard.
    function test_a_toast_is_announced_to_who_can_hear_it() {
        signingInAgain()
        const toast = work().toast
        const spoken = []
        toast.announced.connect(text => spoken.push(plain(text)))
        other.show()
        other.requestActivate()
        tryVerify(() => !app.active)
        tell("sign-in ok")
        tryVerify(() => spoken.length === 1)
        app.requestActivate()
        tryVerify(() => toast.counting)
        compare(spoken.length, 2)
        compare(spoken[1], spoken[0])
        noDialog()
        keyClick(Qt.Key_Question, Qt.ControlModifier)
        dialogIs("Keyboard shortcuts")
        wait(Theme.keyGuard)
        keyClick(Qt.Key_Escape)
        noDialog()
        tryVerify(() => toast.counting)
        wait(50)
        compare(spoken.length, 2)
        other.hide()
    }

    // Two things to say while the user was elsewhere, and the daemon gone in between: each is
    // said, in order.
    function test_toasts_wait_for_their_turn_and_outlive_the_page() {
        signingInAgain()
        other.show()
        other.requestActivate()
        tryVerify(() => !app.active)
        app.accounts.act("copySignInAddress")
        tryCompare(work().toast, "text", "Address copied")
        tell("sign-in ok")
        tryVerify(() => work().toast.message.waiting)
        compare(work().toast.text, "Address copied")

        TestSupport.runDaemon(false)
        tryVerify(() => app.page?.title === "Asya Drive stopped")
        compare(TestSupport.runDaemon(true), "")
        tryVerify(() => work() !== null, 10000)
        const toast = work().toast
        tryCompare(toast, "open", true)
        compare(toast.text, "Address copied")
        verify(!toast.counting)
        app.requestActivate()
        tryVerify(() => toast.counting)
        // With another one waiting its turn is short.
        const started = Date.now()
        tryVerify(() => toast.text === "Signed in", Theme.toastTurn + 2000)
        verify(Date.now() - started > Theme.toastTurn - 500)
        verify(toast.open)
        verify(!toast.message.waiting)
        // On screen for its time, it is over.
        toastGone(toast)
        tryVerify(() => app.accounts.toast.serial === 0)
        other.hide()
    }

    function test_signing_in_again() {
        open("Personal")
        tell("state 1 signed_out ended")
        says("statusTitle", "You're signed out")
        find("primary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        dialogIs("Sign in to Personal")
        says("signInTitle", "Continue in your browser")
        focused("dialogCancel")
        compare(find("signInCancel"), null, "one Cancel only")
        // Shortcuts rest while the dialog is open.
        keyClick(Qt.Key_Comma, Qt.ControlModifier)
        verify(!find("sidebarSettings").selected)

        tell("sign-in different_account")
        says("signInTitle", "That's a different account")
        focused("dialogPrimary")
        compare(stops(), ["dialogPrimary", "showDetails", "dialogCancel"])
        // Enter is the action, from anywhere without one of its own.
        tell("sign-in waiting")
        keyClick(Qt.Key_Return)
        says("signInTitle", "Continue in your browser")
        tell("sign-in ok")
        noDialog()
        says("statusTitle", "Finish setting up")
        tryCompare(work().toast, "text", "Signed in")
        focused("primary")

        // Busy elsewhere; Esc closes.
        tell("state 1 signed_out ended")
        tell("sign-in busy")
        says("statusTitle", "You're signed out")
        click(find("primary"))
        says("signInTitle", "Personal is busy")
        focused("dialogPrimary")
        keyClick(Qt.Key_Escape)
        noDialog()
        focused("primary")
    }

    function test_changing_the_client_id_from_the_account_page() {
        open("Personal")
        tell("own-client 1")
        tell("state 1 signed_out client_refused")
        says("statusTitle", "Microsoft refused your client ID")
        compare(find("primary").text, "Sign in with the built-in ID")
        click(find("secondary"))
        dialogIs("Use your own client ID")
        const field = shows("dialogClientId")
        tryVerify(() => field.input.activeFocus)
        shows("useBuiltIn")
        verify(!find("dialogPrimary").enabled, "nothing typed yet")
        for (const letter of "nope")
            keyClick(letter)
        verify(field.error !== "")
        keyClick(Qt.Key_Return)
        compare(calls("SetClientId("), 0)
        field.input.selectAll()
        for (const letter of "1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e60")
            keyClick(letter)
        tell("sign-in timed_out")
        keyClick(Qt.Key_Return)
        tryVerify(() => calls("SetClientId(") === 1)
        says("signInTitle", "Sign-in took too long")
        // Back to the field, which keeps what was typed.
        click(shows("dialogBack"))
        tryVerify(() => find("dialogClientId")?.input.activeFocus ?? false)
        compare(find("dialogClientId").text, "1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e60")
        tell("sign-in waiting")
        click(find("useBuiltIn"))
        says("signInTitle", "Continue in your browser")
        tell("sign-in ok")
        noDialog()
        says("statusTitle", "Finish setting up")
    }

    // ---- The sidebar and the keys -----------------------------------------------------------

    function test_the_sidebar_with_the_keyboard() {
        // Whatever a test before had open, the account remembered is now none of these.
        open("Personal")
        focused("account0")
        app.destroy()
        wait(0)
        open("Personal Work Third")
        focused("account0")
        verify(!find("account0").visualFocus)
        // The list is one stop.
        compare(stops(), ["account0", "sidebarAdd", "sidebarSettings", "primary"])
        verify(find("account0").visualFocus)
        verify(item("focusRing", find("account0")) !== null)
        keyClick(Qt.Key_Down)
        focused("account1")
        tryVerify(() => find("account1").selected && !find("account0").selected)
        tryCompare(work().pane.item.Accessible, "name", "Work: Finish setting up")
        keyClick(Qt.Key_End)
        focused("account2")
        keyClick(Qt.Key_Down)
        focused("account2")
        keyClick(Qt.Key_Home)
        focused("account0")
        keyClick(Qt.Key_3, Qt.ControlModifier)
        tryVerify(() => find("account2").selected)
        keyClick(Qt.Key_9, Qt.ControlModifier)
        wait(50)
        verify(find("account2").selected, "there is no ninth account")
        // The keys that lead to an account lead into its page.
        focused("primary")
        find("account2").forceActiveFocus(Qt.TabFocusReason)
        // Shift+Tab leaves the list backwards.
        focused("account2")
        keyClick(Qt.Key_Backtab, Qt.ShiftModifier)
        focused(barsEnd().pop())
        find("primary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Backtab, Qt.ShiftModifier)
        focused("sidebarSettings")
        keyClick(Qt.Key_Return)
        tryVerify(() => find("tabs") !== null)
        verify(find("sidebarSettings").selected)
        keyClick(Qt.Key_Escape)
        tryVerify(() => find("account2")?.selected ?? false)
        // Alt+Left does the same.
        keyClick(Qt.Key_Comma, Qt.ControlModifier)
        tryVerify(() => find("tabs") !== null)
        keyClick(Qt.Key_Left, Qt.AltModifier)
        tryVerify(() => find("tabs") === null)
    }

    // On a slow computer the page of an account asked for before comes after the keys for the next one.
    function test_a_page_in_between_does_not_take_the_focus_of_the_one_asked_for() {
        open("Personal Work Third")
        focused("account0")
        work().landIn(2)
        work().accounts.showAccount(1)
        tryCompare(work(), "placeBefore", "account/" + work().accounts.account.id)
        tryVerify(() => work().accounts.current === 1 && work().placeBefore === work().place)
        verify(work().landing, "it still waits for the third account's page")
        focused("account1")
        work().accounts.showAccount(2)
        focused("primary")
        verify(!work().landing)
        // Who goes elsewhere in the list meanwhile is not taken away from it.
        find("account2").forceActiveFocus(Qt.TabFocusReason)
        focused("account2")
        work().landIn(0)
        keyClick(Qt.Key_Up)
        focused("account1")
        verify(!work().landing)
        tryVerify(() => find("account1").selected)
        keyClick(Qt.Key_Home)
        tryVerify(() => find("account0").selected && work().placeBefore === work().place)
        focused("account0")
    }

    function test_accounts_come_and_go_from_elsewhere() {
        open("Personal Work")
        keyClick(Qt.Key_Down)
        tryVerify(() => find("account1").selected)
        tell("accounts Other")
        tryVerify(() => find("account1") === null && (find("account0")?.selected ?? false))
        compare(find("account0").name, "Other")
        verify(!work().toast.open)
        tell("accounts")
        focused("addAccount")
    }

    function test_the_shortcuts_dialog() {
        Theme.macKeys = false
        open("Personal")
        keyClick(Qt.Key_Question, Qt.ControlModifier)
        dialogIs("Keyboard shortcuts")
        focused("dialogPrimary")
        const all = texts(work().dialog.contentItem, []).map(label => label.text)
        for (const words of ["General", "Ctrl+,", "Ctrl+?", "F6", "Ctrl+1 … Ctrl+9", "F5",
                             "Ctrl+Page Down, Ctrl+Page Up", "Ctrl+O", "Ctrl+Z", "Choose folders",
                             "Ctrl+Enter"])
            verify(all.includes(words), words)
        compare(all.includes("Minimise the window"), app.systemFrame !== 0)
        // In a small window the list is longer than the dialog: the keyboard scrolls it.
        app.width = 640
        app.height = 480
        const scroller = shows("dialogScroller")
        tryVerify(() => scroller.contentHeight > scroller.height)
        keyClick(Qt.Key_Down)
        verify(scroller.contentY > 0)
        for (let i = 0; i < 12; ++i)
            keyClick(Qt.Key_PageDown)
        compare(scroller.contentY, scroller.contentHeight - scroller.height)
        for (let i = 0; i < 12; ++i)
            keyClick(Qt.Key_PageUp)
        compare(scroller.contentY, 0)
        focused("dialogPrimary")
        keyClick(Qt.Key_Escape)
        noDialog()
        focused("account0")
    }

    // Keys typed for another window do not confirm a dialog as this one is activated (§12.14).
    function test_a_dialog_takes_no_key_right_after_the_window_is_activated() {
        open("Personal")
        keyClick(Qt.Key_Question, Qt.ControlModifier)
        dialogIs("Keyboard shortcuts")
        focused("dialogPrimary")
        work().keysHeld = true
        keyClick(Qt.Key_Return)
        keyClick(Qt.Key_Space)
        keyClick(Qt.Key_Escape)
        wait(50)
        verify(work().dialog.opened)
        work().keysHeld = false
        keyClick(Qt.Key_Space)
        noDialog()
    }

    // ---- Settings ---------------------------------------------------------------------------

    // The Accounts tab.
    function settings(accounts) {
        open(accounts)
        toCards()
    }

    // The same from any page of the window that is open.
    function toCards() {
        toTab(2)
        tryVerify(() => find("name") !== null)
    }

    // Settings, with the focus on the name of tab `index`.
    function toTab(index) {
        keyClick(Qt.Key_Comma, Qt.ControlModifier)
        focused("tab0")
        for (let i = 1; i <= index; ++i) {
            keyClick(Qt.Key_Right)
            tryVerify(() => app.accounts.tab === i)
            focused("tab" + i)
        }
    }

    function card(row) {
        return find("cards").itemAtIndex(row)
    }

    function test_the_tabs() {
        settings("Personal")
        keyClick(Qt.Key_Right)
        focused("tab3")
        // It is the last.
        keyClick(Qt.Key_Right)
        focused("tab3")
        says("version", "Asya Drive " + app.accounts.version)
        compare(find("service"), null, "the same version")
        nothingIsCut()
        compare(find("sourceCode").Accessible.description, "https://github.com/dogusp/asya-drive")
        compare(find("reportProblem").Accessible.role, Accessible.Link)
        compare(stops(), ["tab3", "checkVersion", "sourceCode", "reportProblem", "saveDiagnostics",
                          "account0", "sidebarAdd", "sidebarSettings"])
        keyClick(Qt.Key_PageUp, Qt.ControlModifier)
        tryVerify(() => find("cards") !== null)
        for (const tab of ["sync", "general", "general"]) {
            keyClick(Qt.Key_PageUp, Qt.ControlModifier)
            shows(tab)
        }
        for (const tab of ["sync", "cards", "about", "about"]) {
            keyClick(Qt.Key_PageDown, Qt.ControlModifier)
            shows(tab)
        }
        // From inside a tab, which takes its controls with it, on at the next one's name.
        find("sourceCode").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_PageUp, Qt.ControlModifier)
        shows("cards")
        focused("tab2")
        // Each time they open, on the first one.
        keyClick(Qt.Key_Escape)
        keyClick(Qt.Key_Comma, Qt.ControlModifier)
        shows("general")
    }

    // Settings › About, of a window that was opened with `lines` said before.
    function about(lines) {
        for (const line of lines)
            tell(line)
        open("Personal")
        toTab(3)
        return shows("newVersion")
    }

    // Past the moment in which the card's buttons take no press, as they have just become others.
    function buttonsRest() {
        wait(Theme.keyGuard + 50)
    }

    // What was asked that has to do with GitHub.
    function checks() {
        return [calls("CheckNewVersion("), calls("CancelNewVersion(")]
    }

    // GitHub is asked by the button and by nothing else: not as the window starts, as the tab opens, or
    // while it shows.
    function test_opening_about_asks_nothing() {
        const card = about(["package flatpak 10", "new-version newer 1.2.0 1"])
        says("installed", "Installed as a Flatpak")
        says("newVersionLine", "Asya Drive never looks for a newer version by itself.")
        verify(plain(find("newVersionTitle").text).startsWith("Released on "))
        compare(find("checkVersion").text, "Check for a new version")
        compare(find("checkVersion").variant, Button.Secondary)
        compare(find("openVersion"), null)
        compare(find("newVersionCommand"), null)
        compare(card.Accessible.role, Accessible.Grouping)
        keyClick(Qt.Key_PageUp, Qt.ControlModifier)
        shows("cards")
        keyClick(Qt.Key_PageDown, Qt.ControlModifier)
        shows("newVersion")
        app.width = 640
        app.requestActivate()
        wait(1500)
        compare(checks(), [0, 0])
    }

    // The keyboard alone: the check, its end, the page and back.
    function test_a_newer_version_is_found_with_the_keyboard() {
        const card = about(["package flatpak 10", "new-version newer 1.2.0 1", "hang CheckNewVersion"])
        const spoken = []
        card.announced.connect(text => spoken.push(text))
        keyClick(Qt.Key_Tab)
        focused("checkVersion")
        keyClick(Qt.Key_Return)
        says("newVersionTitle", "Asking GitHub…")
        says("newVersionLine", "It learns your internet address, and nothing about you or your files.")
        focused("cancelVersion")
        compare(find("cancelVersion").text, "Cancel")
        verify(!find("cancelVersion").busy)
        fitsEverywhere()
        tell("answer CheckNewVersion")
        until(() => plain(find("newVersionTitle").text).startsWith("Asya Drive 1.2.0 is out, released on "),
              () => find("newVersionTitle").text)
        // The first button has the focus, with its ring.
        focused("openVersion")
        verify(find("openVersion").visualFocus)
        compare(find("openVersion").text, "Open its page")
        compare(find("openVersion").variant, Button.Primary)
        compare(find("checkVersion").text, "Check again")
        compare(find("command").text, "flatpak install --user ./io.github.dogusp.AsyaDrive-*.flatpak")
        compare(card.color, Theme.accentTint)
        compare(spoken.length, 2)
        verify(spoken[0].startsWith("Asking GitHub… It learns"))
        verify(spoken[1].includes("Your accounts and files stay as they are."))
        fitsEverywhere()
        find("copyCommand").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        tryCompare(work().toast, "text", "Command copied")
        compare(checks(), [1, 0])
        // It stays while the window is open.
        keyClick(Qt.Key_PageUp, Qt.ControlModifier)
        shows("cards")
        keyClick(Qt.Key_PageDown, Qt.ControlModifier)
        verify(shows("newVersion").newer)
        compare(checks(), [1, 0])
    }

    function test_escape_ends_a_check_and_then_leaves() {
        about(["hang CheckNewVersion", "new-version newer 1.2.0"])
        says("newVersionTitle", "A development build")
        find("checkVersion").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        focused("cancelVersion")
        tryVerify(() => checks()[0] === 1)
        keyClick(Qt.Key_Escape)
        // The service has not answered, and what it says later is dropped.
        says("newVersionTitle", "A development build")
        focused("checkVersion")
        tryVerify(() => checks()[1] === 1)
        tell("answer CheckNewVersion")
        wait(300)
        says("newVersionTitle", "A development build")
        verify(find("about") !== null)
        keyClick(Qt.Key_Escape)
        tryVerify(() => find("about") === null)
        compare(checks(), [1, 1])
    }

    function test_cancel_keeps_the_focus_and_a_new_check_counts() {
        about(["hang CheckNewVersion", "new-version newer 1.2.0"])
        click(find("checkVersion"))
        tryVerify(() => checks()[0] === 1)
        shows("cancelVersion")
        buttonsRest()
        click(find("cancelVersion"))
        says("newVersionTitle", "A development build")
        focused("checkVersion")
        buttonsRest()
        // The next one, while the first still runs in the service.
        keyClick(Qt.Key_Space)
        says("newVersionTitle", "Asking GitHub…")
        tryVerify(() => checks()[0] === 2)
        tell("new-version offline")
        tell("answer CheckNewVersion")
        says("newVersionTitle", "You're offline")
        focused("checkVersion")
        compare(find("checkVersion").text, "Check again")
    }

    // **Check for a new version** becomes **Cancel** under the pointer and the key.
    function test_a_double_click_does_not_cancel() {
        about(["hang CheckNewVersion"])
        const button = find("checkVersion")
        waitForPolish(app)
        bringIntoView(button)
        mouseDoubleClickSequence(button)
        says("newVersionTitle", "Asking GitHub…")
        buttonsRest()
        says("newVersionTitle", "Asking GitHub…")
        compare(checks(), [1, 0])
    }

    function test_enter_twice_does_not_cancel() {
        about(["hang CheckNewVersion"])
        find("checkVersion").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        keyClick(Qt.Key_Return)
        focused("cancelVersion")
        keyClick(Qt.Key_Return)
        buttonsRest()
        says("newVersionTitle", "Asking GitHub…")
        compare(checks(), [1, 0])
        // Esc is meant for the check at any time, and so is a later Enter.
        keyClick(Qt.Key_Return)
        says("newVersionTitle", "A development build")
        tryVerify(() => checks()[1] === 1)
    }

    // Held down as the answer comes: it was meant to end the check, not to ask once more.
    function test_a_press_from_before_the_answer_asks_nothing() {
        about(["hang CheckNewVersion", "new-version newest 1.0.0"])
        click(find("checkVersion"))
        const button = shows("cancelVersion")
        buttonsRest()
        bringIntoView(button)
        mousePress(button)
        tell("answer CheckNewVersion")
        says("newVersionTitle", "1.0.0 is the newest version")
        buttonsRest()
        mouseRelease(button)
        wait(300)
        says("newVersionTitle", "1.0.0 is the newest version")
        compare(checks(), [1, 0])
    }

    function test_leaving_the_tab_ends_a_check() {
        const card = about(["hang CheckNewVersion", "new-version newer 1.2.0"])
        const spoken = []
        card.announced.connect(text => spoken.push(text))
        click(find("checkVersion"))
        tryVerify(() => checks()[0] === 1)
        tryCompare(spoken, "length", 1, 2000, "the window says it a moment after the service was asked")
        keyClick(Qt.Key_PageUp, Qt.ControlModifier)
        shows("cards")
        tryVerify(() => checks()[1] === 1)
        compare(spoken.length, 1)
        tell("answer CheckNewVersion")
        keyClick(Qt.Key_PageDown, Qt.ControlModifier)
        shows("newVersion")
        wait(300)
        says("newVersionTitle", "A development build")
        compare(checks(), [1, 1])
    }

    // The focus stays where the user has gone meanwhile.
    function test_an_answer_takes_no_focus_from_elsewhere() {
        about(["hang CheckNewVersion", "new-version newest 1.0.0"])
        find("checkVersion").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        focused("cancelVersion")
        keyClick(Qt.Key_Tab)
        focused("sourceCode")
        tell("answer CheckNewVersion")
        says("newVersionTitle", "1.0.0 is the newest version")
        wait(100)
        focused("sourceCode")
    }

    // Every end of a check, on the smallest window, at every text size, light and dark.
    function test_every_end_of_a_check_fits_data() {
        return [
            { tag: "newest", said: "newest 1.0.0", title: "1.0.0 is the newest version", first: "checkVersion" },
            { tag: "ahead", said: "ahead 1.0.0", first: "checkVersion",
              title: "This version is newer than the newest one, 1.0.0" },
            { tag: "none", said: "none", title: "No version has been released yet", first: "checkVersion" },
            { tag: "offline", said: "offline", title: "You're offline", first: "checkVersion" },
            { tag: "limited", said: "limited 20", title: "GitHub asks you to wait", first: "openVersion" },
            { tag: "limited, no time", said: "limited", title: "GitHub asks you to wait", first: "openVersion" },
            { tag: "failed", said: "failed", title: "GitHub didn't answer", first: "openVersion" },
            { tag: "unknown", said: "unknown", title: "GitHub didn't answer", first: "openVersion" }
        ]
    }

    function test_every_end_of_a_check_fits(data) {
        about(["package deb 100", "new-version " + data.said])
        says("newVersionTitle", "This version is 3 months old")
        compare(find("checkVersion").variant, Button.Primary)
        fitsEverywhere()
        find("checkVersion").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("newVersionTitle", data.title)
        focused(data.first)
        compare(find("checkVersion").text, "Check again")
        compare(find("checkVersion").variant, Button.Secondary)
        fitsEverywhere()
    }

    // They may carry what a foreign certificate says.
    function test_the_details_of_a_check_are_plain_text() {
        about(["new-version failed not valid for <b>evil</b>\u202e"])
        click(find("checkVersion"))
        says("newVersionTitle", "GitHub didn't answer")
        click(shows("showDetails"))
        const details = shows("detailsText")
        compare(details.textFormat, TextEdit.PlainText)
        compare(details.text, "Asya Drive error: new_version\nnot valid for <b>evil</b>\\u{202E}")
        fitsEverywhere()
    }

    // "Save diagnostics", with its button reached by the keyboard.
    function diagnostics() {
        toTab(3)
        const button = shows("saveDiagnostics")
        compare(button.Accessible.name, "Save diagnostics…")
        button.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        dialogIs("Save diagnostics")
    }

    function test_a_report_is_read_before_it_is_saved() {
        tell("log 3000")
        open("Secret_Project")
        diagnostics()
        tryVerify(() => find("file2") !== null)
        says("diagnosticsHeading", "The archive holds:")
        // Enter alone saves nothing.
        focused("dialogCancel")
        compare(stops(), ["dialogCancel", "dialogPrimary", "file0", "file1", "file2",
                          "includeNames"])
        compare(find("file2").Accessible.name, "log.txt")
        compare(find("file2").Accessible.description, find("size2").text)
        verify(!find("includeNames").Accessible.checked)

        // The log is opened and read with the keyboard, and only what shows of it is drawn.
        const log = find("file2")
        log.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        const lines = item("lines", shows("text2"))
        tryCompare(lines, "count", 3000)
        verify(lines.contentItem.children.length < 100)
        focused("file2")
        keyClick(Qt.Key_Tab)
        focused("line0")
        keyClick(Qt.Key_End)
        focused("line2999")
        compare(app.activeFocusItem.Accessible.name, "made-up line 3000 of the log")
        keyClick(Qt.Key_Tab)
        focused("includeNames")

        // Without the tick no name is in it; with it the same files stay open, and so does the focus.
        find("file1").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        const accounts = () => (find("text1")?.lines ?? []).join(" ")
        tryVerify(() => accounts().includes("Account 1"))
        verify(!accounts().includes("Secret Project"))
        find("includeNames").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        tryVerify(() => accounts().includes("Secret Project"))
        verify(find("includeNames").Accessible.checked)
        focused("includeNames")
        verify(find("text2") !== null)
        compare(calls("PrepareDiagnostics(true)"), 1)
        fitsEverywhere()

        // Nothing but the keyboard leads out, back to where it was opened.
        keyClick(Qt.Key_Escape)
        noDialog()
        focused("saveDiagnostics")
        compare(calls("SaveDiagnostics("), 0)

        // Opened again it starts afresh.
        keyClick(Qt.Key_Space)
        dialogIs("Save diagnostics")
        tryVerify(() => find("file2") !== null)
        compare(find("text2"), null)
        verify(!find("includeNames").Accessible.checked)
    }

    function test_a_report_that_cannot_be_prepared_or_saved_says_why() {
        tell("hang PrepareDiagnostics")
        open("Personal")
        diagnostics()
        says("diagnosticsHeading", "Preparing…")
        verify(find("preparing") !== null)
        verify(!find("dialogPrimary").enabled)
        focused("dialogCancel")
        tell("fail PrepareDiagnostics")
        tell("answer PrepareDiagnostics")
        says("dialogTrouble", "Asya Drive couldn't prepare the report.")
        compare(find("dialogPrimary").text, "Try again")
        shows("showDetails")
        fitsEverywhere()
        tell("mend PrepareDiagnostics")
        find("dialogPrimary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        tryVerify(() => find("file0") !== null)
        compare(find("dialogTrouble"), null)
        compare(find("dialogPrimary").text, "Save…")

        // The desktop of these tests has no save dialog.
        click(find("dialogPrimary"))
        says("dialogTrouble", "Asya Drive couldn't open your desktop's save dialog.")
        tryVerify(() => find("dialogPrimary").enabled)
        compare(calls("SaveDiagnostics("), 0)
        // What is said is in view, also where the dialog scrolls.
        app.width = 640
        app.height = 480
        Theme.textScale = 1.5
        fitsEverywhere()
        click(find("dialogCancel"))
        noDialog()
    }

    function test_the_settings_of_the_app_with_the_keyboard_alone() {
        open("Personal")
        toTab(0)
        // The title bar's switch is there where the desktop has one to offer.
        const offered = app.memory.desktopBarOffered ? ["desktopBar"] : []
        compare(stops(), ["tab0", "login", "tray", "appearance", ...offered, "quit", "account0",
                          "sidebarAdd", "sidebarSettings"])
        nothingIsCut()
        const login = find("login")
        compare(login.Accessible.role, Accessible.CheckBox)
        compare(login.Accessible.name, "Start Asya Drive when you log in")
        compare(login.Accessible.description, "Keeps your files in step after you close this window.")
        verify(login.known && !login.on)
        keyClick(Qt.Key_Tab)
        focused("login")
        keyClick(Qt.Key_Space)
        tryVerify(() => login.on && !login.busy)
        verify(login.Accessible.checked)
        compare(calls("SetStartAtLogin(true)"), 1)

        keyClick(Qt.Key_Tab)
        focused("tray")
        keyClick(Qt.Key_Space)
        tryCompare(find("tray"), "on", false)
        tryVerify(() => calls("SetShowTray(false)") === 1)

        // The words are part of the switch.
        const trayWords = () => texts(find("trayRow"), []).map(label => label.text)
        find("general").hasMenuBar = true
        verify(trayWords().includes("Show in the menu bar"), "macOS has no tray")
        verify(!trayWords().some(text => text.includes("tray")))
        find("general").hasMenuBar = false
        click(texts(find("trayRow"), []).find(label => label.text === "Show in the system tray"))
        tryCompare(find("tray"), "on", true)
        tryVerify(() => calls("SetShowTray(true)") === 1)

        toTabFromAnywhere(1)
        const metered = shows("metered")
        verify(metered.on)
        find("tab1").forceActiveFocus(Qt.TabFocusReason)
        compare(stops(), ["tab1", "metered", "account0", "sidebarAdd", "sidebarSettings"])
        nothingIsCut()
        click(metered)
        tryCompare(metered, "on", false)
        tryVerify(() => calls("SetPauseOnMetered(false)") === 1)
    }

    function toTabFromAnywhere(index) {
        app.accounts.showTab(index)
        tryVerify(() => app.accounts.tab === index)
        waitForPolish(app)
    }

    function rowLine(row) {
        return plain(item("line", find(row))?.text)
    }

    // What is not known is neither on nor off, and says so.
    function test_what_is_not_known_is_not_shown_as_off() {
        open("Personal")
        tell("settings login unknown")
        toTab(0)
        const login = shows("login")
        tryCompare(login, "known", false)
        verify(!login.Accessible.checked)
        verify(login.Accessible.checkStateMixed)
        const middle = item("thumb", login)
        tryVerify(() => Math.abs(middle.x + middle.width / 2 - middle.parent.width / 2) < 1)
        const unknown = "Asya Drive can't tell whether it starts when you log in. Turn this on to "
            + "make sure."
        until(() => rowLine("loginRow") === unknown, () => rowLine("loginRow"))
        verify(login.Accessible.description.endsWith(unknown))
        // From there it is turned on, never off.
        click(login)
        tryVerify(() => calls("SetStartAtLogin(true)") === 1)
        tryVerify(() => login.known && login.on)
        compare(item("line", find("loginRow")), null)

        // Settings a newer service has, and none at all.
        tell("settings appearance unknown")
        const box = find("appearance")
        tryCompare(box, "displayText", "Not known")
        tell("fail Settings")
        tell("settings read")
        says("settingsTrouble", "Asya Drive can't read its settings.")
        compare(find("login"), null)
        shows("quit")
        nothingIsCut()
        shows("showDetails").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        verify(shows("detailsBox").text.startsWith("Asya Drive error: settings_unavailable"))
        tell("mend Settings")
        click(find("readSettings"))
        shows("login")
        compare(find("settingsTrouble"), null)
    }

    function test_every_answer_to_starting_at_login_data() {
        return [
            {tag: "denied", held: false, warning: true, retry: false},
            {tag: "unanswered", held: false, warning: false, retry: false},
            {tag: "not_turned_off", held: false, warning: true, retry: false},
            {tag: "on_for_everyone", held: true, warning: false, retry: false},
            {tag: "masked", held: true, warning: false, retry: false},
            {tag: "no_systemd", held: true, warning: false, retry: false},
            {tag: "not_installed", held: true, warning: false, retry: false},
            {tag: "no_effect", held: false, warning: true, retry: true},
            {tag: "failed", held: false, warning: true, retry: true},
        ]
    }

    function test_every_answer_to_starting_at_login(data) {
        open("Personal")
        toTab(0)
        tell("settings login off " + data.tag)
        const row = find("loginRow")
        tryVerify(() => item("line", row) !== null)
        verify(rowLine("loginRow") !== "")
        compare(row.warning, data.warning)
        compare(find("login").enabled, !data.held)
        compare(item("retry", row) !== null, data.retry)
        compare(item("showDetails", row) !== null, data.retry)
        fitsEverywhere()
        if (data.retry) {
            click(item("retry", row))
            tryVerify(() => find("login").on)
            compare(item("retry", row), null)
        }
    }

    function test_the_desktop_is_asked_about_starting_at_login() {
        open("Personal")
        toTab(0)
        tell("login-answer asking")
        const login = find("login")
        click(login)
        tryCompare(login, "busy", true)
        verify(!login.on, "where it was")
        verify(login.Accessible.description.startsWith("Working. "))
        until(() => rowLine("loginRow") === "Waiting for your desktop's answer. It may be asking "
                                            + "you in a window of its own.",
              () => rowLine("loginRow"))
        click(login)
        wait(50)
        compare(calls("SetStartAtLogin("), 1, "it is being asked")
        tell("settings login on")
        tryVerify(() => login.on && !login.busy)
        compare(item("line", find("loginRow")), null)
    }

    function test_a_setting_that_is_not_saved_goes_back() {
        open("Personal")
        toTab(0)
        tell("fail SetShowTray")
        const tray = find("tray")
        click(tray)
        until(() => plain(work().toast.text) === "Asya Drive couldn't save this setting. Try again.",
              () => plain(work().toast.text))
        tryCompare(tray, "on", true)
    }

    function test_light_and_dark_are_chosen_in_settings() {
        open("Personal")
        compare(Theme.choice, Theme.FollowSystem)
        toTab(0)
        const box = find("appearance")
        compare(box.displayText, "Follow system")
        box.forceActiveFocus(Qt.TabFocusReason)
        // Without opening it.
        keyClick(Qt.Key_Down)
        keyClick(Qt.Key_Down)
        tryVerify(() => Theme.choice === Theme.Dark)
        verify(Theme.dark)
        compare(box.displayText, "Dark")
        nothingIsCut()
        tryVerify(() => TestSupport.calls().includes("SetAppearance(Dark)"))

        // With the list: Esc closes it alone, Enter takes the row.
        keyClick(Qt.Key_Space)
        tryVerify(() => box.popup.opened)
        keyClick(Qt.Key_Escape)
        tryVerify(() => !box.popup.visible)
        verify(find("appearance") !== null, "Settings stays")
        keyClick(Qt.Key_Down, Qt.AltModifier)
        tryVerify(() => box.popup.opened)
        keyClick(Qt.Key_Up)
        keyClick(Qt.Key_Return)
        tryVerify(() => Theme.choice === Theme.Light)
        verify(!Theme.dark)
        focused("appearance")

        // From elsewhere.
        tell("settings appearance system")
        tryVerify(() => Theme.choice === Theme.FollowSystem)
        tryCompare(box, "displayText", "Follow system")
    }

    function test_the_settings_fit_the_smallest_window() {
        open("Personal")
        tell("settings login off failed")
        tell("settings has-tray no")
        tell("settings network metered")
        toTab(0)
        tryVerify(() => rowLine("trayRow")
                        === "Your desktop has no tray that shows it at the moment.")
        fitsEverywhere()
        // The last control can be reached and is in view.
        app.width = 640
        app.height = 480
        Theme.textScale = 1.5
        find("quit").forceActiveFocus(Qt.TabFocusReason)
        tryVerify(() => bottomOf(find("quit")) <= app.height)
        nothingLeaves(work().pane.item, work().pane.item)
        toTabFromAnywhere(1)
        tryVerify(() => rowLine("meteredRow") === "This network is metered now.")
        nothingIsCut()
        nothingLeaves(work().pane.item, work().pane.item)
    }

    function test_quitting_closes_the_window_data() {
        return [{tag: "from Settings", own: true}, {tag: "from the tray", own: false}]
    }

    function test_quitting_closes_the_window(data) {
        open("Personal")
        if (data.own) {
            toTab(0)
            const quit = find("quit")
            compare(quit.Accessible.name, "Quit Asya Drive")
            verify(quit.Accessible.description.startsWith("Stops syncing"))
            quit.forceActiveFocus(Qt.TabFocusReason)
            keyClick(Qt.Key_Return)
        } else {
            tell("quitting")
        }
        tryVerify(() => !app.visible)
        compare(calls("Quit("), data.own ? 1 : 0)
    }

    // A notification asks for a page while the window is open.
    function test_a_requested_page_opens() {
        tell("accounts Personal Work")
        tell("folder 2 /srv/example/Work")
        open()
        tell("page activity 2")
        tryVerify(() => app.accounts.screen === "activity")
        verify(find("account1").selected)
        tell("page settings")
        shows("general")
        // While an account is being added, it says what comes first.
        keyClick(Qt.Key_N, Qt.ControlModifier)
        focused("signInPrimary")
        keyClick(Qt.Key_Return)
        says("signInTitle", "Continue in your browser")
        tell("page account 2")
        tryCompare(work().toast, "text", "Finish or cancel adding the account first.")
        says("signInTitle", "Continue in your browser")
    }

    function test_tab_walks_every_card_in_order() {
        settings("One Two Three Four Five")
        const names = []
        for (let i = 0; i < 10; ++i) {
            keyClick(Qt.Key_Tab)
            let owner = app.activeFocusItem
            while (owner && owner.accountId === undefined)
                owner = owner.parent
            if (!owner)
                break
            const what = app.activeFocusItem.objectName
            if (what === "input")
                names.push(owner.name)
            // In view, whatever card it is on.
            const list = find("cards")
            tryVerify(() => {
                const y = app.activeFocusItem.mapToItem(list, 0, 0).y
                return y >= 0 && y + app.activeFocusItem.height <= list.height
            }, 2000, what + " of " + owner.name + " is out of view")
        }
        compare(names, ["One", "Two", "Three", "Four"])
        // And back again.
        for (let i = 0; i < 10; ++i)
            keyClick(Qt.Key_Backtab, Qt.ShiftModifier)
        focused("tab2")
        // Past the last card, on to the sidebar.
        for (let i = 0; i < 16; ++i)
            keyClick(Qt.Key_Tab)
        focused("account0")
    }

    function test_the_cards_stand_inside_the_page() {
        settings("Personal Work")
        tryVerify(() => card(0) !== null && card(1) !== null)
        for (let row = 0; row < 2; ++row) {
            const sheet = item("cardSheet", card(row))
            const left = sheet.mapToItem(find("cards"), 0, 0).x
            compare(left, Theme.pagePaddingHorizontal)
            compare(sheet.width, find("cards").width - 2 * left)
        }
        // The line under a name is never cut at the usual size of text.
        const state = item("stateLine", find("account0"))
        verify(!state.truncated, state.text)
    }

    function test_renaming() {
        settings("Personal Work")
        keyClick(Qt.Key_Tab)
        const field = item("name", card(0))
        verify(field.input.activeFocus)
        tryCompare(field.input, "selectedText", "Personal")
        for (const letter of "Home")
            keyClick(letter)
        keyClick(Qt.Key_Return)
        tryCompare(find("account0"), "name", "Home")
        verify(TestSupport.calls().includes(", Home)"))
        verify(!work().toast.open)

        // Nothing left: said under the field; Esc gives the name back, and only then goes back.
        field.input.selectAll()
        keyClick(Qt.Key_Backspace)
        keyClick(Qt.Key_Return)
        tryCompare(field, "error", "Enter a name.")
        keyClick(Qt.Key_Escape)
        tryCompare(field, "error", "")
        compare(field.text, "Home")
        // The focus leaving applies the name too.
        keyClick("x")
        keyClick(Qt.Key_Tab)
        tryCompare(find("account0"), "name", "x")
        field.input.forceActiveFocus()
        keyClick(Qt.Key_Escape)
        tryVerify(() => find("cards") === null)
    }

    // Another program renames the account while its field has the focus: the field follows, and
    // Tab out of it takes nothing back. What the user has typed stays.
    function test_a_name_changed_elsewhere() {
        settings("Personal Work")
        keyClick(Qt.Key_Tab)
        const field = item("name", card(0))
        tryCompare(field.input, "selectedText", "Personal")
        tell("rename 1 Office")
        tryCompare(field, "text", "Office")
        compare(field.input.selectedText, "Office", "typing still replaces it")
        keyClick(Qt.Key_Tab)
        verify(!field.input.activeFocus)
        tell("rename 1 Study")
        tryCompare(field, "text", "Study")
        compare(calls("RenameAccount("), 0)

        keyClick(Qt.Key_Backtab, Qt.ShiftModifier)
        verify(field.input.activeFocus)
        tryCompare(field.input, "selectedText", "Study")
        keyClick("x")
        tell("rename 1 Attic")
        tryCompare(card(0), "name", "Attic")
        compare(field.text, "x")
        compare(calls("RenameAccount("), 0)
        keyClick(Qt.Key_Tab)
        tryCompare(card(0), "name", "x")
        compare(calls("RenameAccount("), 1)

        // Saved, it is the program's text again.
        tell("rename 1 Cellar")
        tryCompare(field, "text", "Cellar")
        compare(calls("RenameAccount("), 1)
    }

    // The old name entered again before the daemon took the new one counts, and Esc gives back
    // what was entered last, not what the daemon still says.
    function test_renaming_while_a_rename_is_under_way() {
        settings("Personal Work")
        tell("hang RenameAccount")
        keyClick(Qt.Key_Tab)
        const field = item("name", card(0))
        tryCompare(field.input, "selectedText", "Personal")
        for (const letter of "Home")
            keyClick(letter)
        keyClick(Qt.Key_Return)
        tryVerify(() => calls("RenameAccount(") === 1)
        tryCompare(card(0), "givenName", "Home")
        compare(card(0).name, "Personal")
        keyClick("s")
        keyClick(Qt.Key_Escape)
        compare(field.text, "Home")

        field.input.selectAll()
        for (const letter of "Personal")
            keyClick(letter)
        keyClick(Qt.Key_Return)
        tryCompare(card(0), "givenName", "Personal")
        compare(calls("RenameAccount("), 1)
        tell("answer RenameAccount")
        tryVerify(() => calls("RenameAccount(") === 2)
        verify(TestSupport.calls().includes(", Personal)"))
        tryCompare(card(0), "name", "Personal")
        compare(field.text, "Personal")
    }

    // A name still in its field when its page or the window goes is saved all the same.
    function test_a_name_being_typed_is_saved_when_the_page_goes_data() {
        return [
            {tag: "Ctrl+2", key: Qt.Key_2, screen: "account"},
            {tag: "Ctrl+N", key: Qt.Key_N, screen: "addAccount"},
            {tag: "Ctrl+W", key: Qt.Key_W, screen: ""},
        ]
    }

    function test_a_name_being_typed_is_saved_when_the_page_goes(data) {
        settings("Personal Work")
        keyClick(Qt.Key_Tab)
        const field = item("name", card(0))
        tryCompare(field.input, "selectedText", "Personal")
        for (const letter of "Home")
            keyClick(letter)
        compare(calls("RenameAccount("), 0)
        keyClick(data.key, Qt.ControlModifier)
        if (data.screen !== "")
            tryVerify(() => app.accounts.screen === data.screen)
        else
            tryVerify(() => !app.visible)
        tryVerify(() => calls("RenameAccount(") === 1)
        verify(TestSupport.calls().includes(", Home)"))
        wait(100)
        compare(calls("RenameAccount("), 1)
    }

    function test_the_client_id_in_settings() {
        settings("Personal")
        const first = card(0)
        item("cardAdvanced", first).forceActiveFocus()
        keyClick(Qt.Key_Space)
        tryVerify(() => find("cardClientId")?.text === "Built-in")
        keyClick(Qt.Key_Tab)
        focused("changeClientId")
        click(find("changeClientId"))
        dialogIs("Use your own client ID")
        compare(find("useBuiltIn"), null)
        keyClick(Qt.Key_Escape)
        noDialog()
        focused("changeClientId")
    }

    // In a short window the row that Advanced opens is below the edge: the page follows, without
    // Tab, and what opened it stays in view.
    function test_what_advanced_opens_in_settings_comes_into_view() {
        settings("Personal Work")
        app.width = 640
        app.height = 480
        // Tall enough that Advanced can stand at the lower edge.
        Theme.textScale = 1.25
        const first = card(0)
        const list = find("cards")
        const advanced = item("cardAdvanced", first)
        advanced.forceActiveFocus(Qt.TabFocusReason)
        const inList = (target, y) => target.mapToItem(list, 0, y).y
        tryVerify(() => inList(advanced, advanced.height) <= list.height)
        still(list)
        // From the lowest place the button can be pressed at.
        list.contentY += inList(advanced, advanced.height) - list.height
        waitForPolish(app)
        const start = list.contentY
        click(advanced)
        const change = () => item("changeClientId", first)
        tryVerify(() => change() !== null)
        // It stands under what opened it once the layout has placed it.
        tryVerify(() => inList(change(), 0) > inList(advanced, 0)
                        && inList(change(), change().height) <= list.height, 2000,
                  "the row stays below the edge")
        verify(list.contentY > start, "it was in view without moving")
        verify(inList(advanced, 0) >= 0, "Advanced left the view")
        // Moved once: scrolling away afterwards is not undone.
        wait(Theme.slow + 50)
        list.contentY = start
        click(advanced)
        tryVerify(() => change() === null)
        wait(Theme.slow + 50)
        compare(list.contentY, start)
    }

    // The same on a page and for an error's details.
    function test_what_an_expander_opens_on_a_page_comes_into_view() {
        open("")
        app.width = 640
        app.height = 480
        Theme.textScale = 1.5
        keyClick(Qt.Key_N, Qt.ControlModifier)
        focused("signInPrimary")
        const scroller = find("scroller")
        const inView = name => {
            const target = find(name)
            return target !== null
                && target.mapToItem(scroller, 0, 0).y >= 0
                && target.mapToItem(scroller, 0, target.height).y <= scroller.height
        }
        keyClick(Qt.Key_Tab)
        focused("advanced")
        tryVerify(() => inView("advanced"))
        keyClick(Qt.Key_Space)
        tryVerify(() => inView("clientIdHelp"), 2000, "the end of what Advanced opened")
        verify(inView("advanced"))
    }

    // An error's details, on the account's page and in a dialog.
    function test_what_show_details_opens_comes_into_view() {
        open("Personal")
        app.width = 640
        app.height = 480
        Theme.textScale = 1.5
        tell("state 1 signed_out admin_consent_required")
        tryVerify(() => find("secondary")?.text === "Copy a request for your administrator")
        const page = find("scroller")
        shows("showDetails").forceActiveFocus(Qt.TabFocusReason)
        still(page)
        keyClick(Qt.Key_Space)
        shows("detailsBox")
        tryVerify(() => revealedIn(page, find("showDetails"), find("detailsBox")), 2000,
                  "the details stay below the edge of the page")

        toCards()
        tell("sign-out failed")
        askToSignOut(0)
        click(find("dialogPrimary"))
        dialogIs("Couldn't sign out of Personal")
        const sheet = find("dialogScroller")
        shows("showDetails").forceActiveFocus(Qt.TabFocusReason)
        still(sheet)
        keyClick(Qt.Key_Space)
        shows("detailsBox")
        tryVerify(() => revealedIn(sheet, find("showDetails"), find("detailsBox")), 2000,
                  "the details stay below the edge of the dialog")
    }

    // Advanced opens by itself on an error a client ID can fix: the page stays at the error.
    function test_advanced_opened_by_an_error_does_not_scroll() {
        open("")
        app.width = 640
        app.height = 480
        Theme.textScale = 1.5
        tell("sign-in admin_consent_required")
        keyClick(Qt.Key_N, Qt.ControlModifier)
        focused("signInPrimary")
        keyClick(Qt.Key_Return)
        says("signInTitle", "Your organisation has to approve Asya Drive")
        tryVerify(() => find("advanced")?.expanded)
        focused("signInPrimary")
        const scroller = find("scroller")
        wait(Theme.slow + 50)
        still(scroller)
        compare(scroller.opener, null, "it was asked to show what Advanced opened")
        const first = find("signInPrimary")
        verify(first.mapToItem(scroller, 0, 0).y >= 0)
        verify(first.mapToItem(scroller, 0, first.height).y <= scroller.height)
    }

    // Nothing has to stay under a toast (DESIGN §12.10): the control with the focus moves out from
    // under it, and the page scrolls far enough to show its end.
    function test_a_toast_in_the_smallest_window_hides_nothing_for_good() {
        open("Personal")
        app.width = 640
        app.height = 480
        // Tall enough to scroll.
        Theme.textScale = 1.25
        tell("storage 1 offline")
        tell("state 1 signed_out admin_consent_required")
        tryVerify(() => find("secondary")?.text === "Copy a request for your administrator")
        const scroller = find("scroller")
        const retry = shows("storageRetry")
        const toast = work().toast
        const top = () => toast.mapToItem(app.contentItem, 0, 0).y
        retry.forceActiveFocus(Qt.TabFocusReason)
        tryVerify(() => bottomOf(retry) <= app.height)
        still(scroller)
        // Where the toast is about to be.
        scroller.contentY += bottomOf(retry) - app.height + 2
        waitForPolish(app)
        app.accounts.act("copyRequest")
        tryVerify(() => toast.open)
        tryVerify(() => bottomOf(retry) <= top(), 2000, "the focus is under the toast")
        for (let i = 0; i < 5; ++i)
            keyClick(Qt.Key_PageDown)
        tryVerify(() => bottomOf(scroller.column) <= top(), 2000, "the page's end stays covered")
        // Gone, the page ends where it did.
        toastGone(toast)
        fuzzyCompare(scroller.contentHeight,
                     scroller.column.implicitHeight + 2 * Theme.pagePaddingVertical, 1)
        tryVerify(() => scroller.contentY <= scroller.contentHeight - scroller.height + 1)
    }

    // The same for the cards of Settings, which scroll by themselves.
    function test_a_toast_hides_no_card_for_good() {
        settings("Personal Work")
        app.width = 640
        app.height = 480
        // Tall enough that the last button of a card can stand at the lower edge.
        Theme.textScale = 1.25
        const list = find("cards")
        const toast = work().toast
        const top = () => toast.mapToItem(app.contentItem, 0, 0).y
        const usual = list.bottomMargin
        const signOut = item("signOut", card(0))
        signOut.forceActiveFocus(Qt.TabFocusReason)
        tryVerify(() => bottomOf(signOut) <= app.height)
        still(list)
        // Where the toast is about to be.
        list.contentY += bottomOf(signOut) - app.height + 2
        waitForPolish(app)
        app.accounts.act("copyRequest")
        tryVerify(() => toast.open)
        tryVerify(() => bottomOf(signOut) <= top(), 2000, "the focus is under the toast")
        compare(list.bottomMargin, usual + toast.height + Theme.space4)
        for (let i = 0; i < 8; ++i)
            keyClick(Qt.Key_PageDown)
        tryVerify(() => card(1) !== null && bottomOf(item("cardSheet", card(1))) <= top(), 2000,
                  "the last card stays covered")
        // Gone, the list ends where it did.
        toastGone(toast)
        tryCompare(list, "bottomMargin", usual)
        tryVerify(() => list.contentY <= list.originY + list.contentHeight + usual - list.height
                        + 1, 2000, "an empty strip stays under the last card")
    }

    // And for About and the welcome page, whose column stands in the middle.
    function test_a_toast_hides_nothing_of_the_other_pages() {
        settings("Personal")
        app.width = 640
        app.height = 480
        Theme.textScale = 1.5
        const toast = work().toast
        const top = () => toast.mapToItem(app.contentItem, 0, 0).y
        const endShows = page => {
            tryVerify(() => toast.open)
            // How long the page is, is known once the large text is placed.
            tryVerify(() => {
                page.contentY = Math.max(0, page.contentHeight - page.height)
                return bottomOf(page.column) <= top() + 1
            }, 2000, "the end stays covered")
        }
        app.accounts.showTab(3)
        app.accounts.act("copyRequest")
        endShows(shows("about"))

        app.accounts.showTab(2)
        tryVerify(() => find("cards") !== null && card(0) !== null)
        askToSignOut(0)
        click(find("dialogPrimary"))
        focused("addAccount")
        // The one before it ends only without the pointer on it.
        mouseMove(app.contentItem, 1, 1)
        until(() => plain(toast.text) === "Signed out of Personal", () => toast.text)
        const page = find("scroller")
        endShows(page)
        toastGone(toast)
        // From the middle, without a strip that scrolls for nothing.
        tryVerify(() => page.contentHeight
                        <= Math.max(page.height, page.column.implicitHeight
                                                 + page.paddingTop + page.paddingBottom) + 1)
    }

    function askToSignOut(row) {
        const button = item("signOut", card(row))
        button.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        dialogIs("Sign out of " + card(row).name + "?")
        focused("dialogCancel")
    }

    function test_signing_out() {
        settings("Personal Work")
        askToSignOut(0)
        says("dialogBody", "Asya Drive forgets this account and deletes its sign-in from your "
                           + "password store. Nothing on OneDrive changes.")
        // Enter never signs out by itself: it presses Cancel, which has the focus.
        keyClick(Qt.Key_Return)
        noDialog()
        compare(calls("SignOut("), 0)
        askToSignOut(0)
        keyClick(Qt.Key_Tab)
        focused("dialogPrimary")
        verify(find("dialogPrimary").danger)
        keyClick(Qt.Key_Return)
        noDialog()
        until(() => plain(work().toast.text) === "Signed out of Personal", () => work().toast.text)
        // The next card's name has the focus.
        tryVerify(() => find("cards")?.count === 1 && find("name").input.activeFocus)
        compare(card(0).name, "Work")
        askToSignOut(0)
        click(find("dialogPrimary"))
        focused("addAccount")
        // The one before it ends only without the pointer on it.
        mouseMove(app.contentItem, 1, 1)
        until(() => plain(work().toast.text) === "Signed out of Work", () => work().toast.text)
    }

    function test_every_step_of_signing_out() {
        settings("Personal")
        tell("sign-out keyring")
        askToSignOut(0)
        click(find("dialogPrimary"))
        dialogIs("Unlock your keyring")
        focused("dialogCancel")
        says("dialogNote", "If you cancel, your desktop's window stays open; close it there.")
        keyClick(Qt.Key_Escape)
        noDialog()
        compare(find("cards").count, 1)

        for (const [plan, sentence] of [
            ["keyring_still_locked", "Your keyring is still locked."],
            ["no_secret_store not_running", "No password store is running."],
            ["no_secret_store not_answering", "Your password store isn't answering."],
            ["no_default_keyring", "Your password store has no default keyring."],
        ]) {
            tell("sign-out " + plan)
            askToSignOut(0)
            click(find("dialogPrimary"))
            dialogIs("The sign-in couldn't be deleted")
            says("dialogBody", sentence + " Try again, or remove Personal now: Asya Drive deletes "
                               + "its sign-in from the password store the next time it can "
                               + "reach it.")
            focused("dialogPrimary")
            nothingIsCut()
            compare(stops(), ["dialogPrimary", "showDetails", "dialogCancel",
                              "dialogDestructive"])
            keyClick(Qt.Key_Escape)
            noDialog()
        }

        tell("sign-out failed")
        askToSignOut(0)
        click(find("dialogPrimary"))
        dialogIs("Couldn't sign out of Personal")
        shows("reportProblem")
        keyClick(Qt.Key_Escape)
        noDialog()

        tell("sign-out busy")
        askToSignOut(0)
        click(find("dialogPrimary"))
        dialogIs("Personal is busy")
        compare(find("dialogPrimary").text, "Close")
        focused("dialogPrimary")
        keyClick(Qt.Key_Return)
        noDialog()

        tell("sign-out keyring_still_locked")
        askToSignOut(0)
        click(find("dialogPrimary"))
        dialogIs("The sign-in couldn't be deleted")
        click(find("dialogDestructive"))
        focused("addAccount")
        verify(TestSupport.calls().includes(", defer)"))
    }

    // ---- The daemon goes, or cannot say -----------------------------------------------------

    function test_accounts_that_cannot_be_loaded() {
        tell("list-fails")
        app = appComponent.createObject(testCase)
        app.requestActivate()
        const page = () => app.page
        tryVerify(() => page()?.title === "Asya Drive can't load your accounts", 10000)
        const retry = item("tryAgain", app.contentItem)
        tryVerify(() => retry.activeFocus)
        verify(page().detail.startsWith("Details: "), page().detail)
        click(item("copyDetails", app.contentItem))
        clipboard.clear()
        tryVerify(() => {
            clipboard.clear()
            clipboard.paste()
            return clipboard.text.startsWith("Asya Drive error: accounts_unavailable\n")
        })
        tell("accounts Personal")
        tell("list-works")
        click(retry)
        tryVerify(() => work() !== null)
        says("statusTitle", "Finish setting up")
    }

    function test_the_daemon_leaves_in_the_middle() {
        open("Personal Work")
        keyClick(Qt.Key_Down)
        tell("state 2 signed_out ended")
        says("statusTitle", "You're signed out")
        click(find("primary"))
        dialogIs("Sign in to Work")
        TestSupport.runDaemon(false)
        tryVerify(() => app.page?.title === "Asya Drive stopped")
        compare(TestSupport.runDaemon(true), "")
        tell("accounts Personal Work")
        tryVerify(() => work() !== null && (find("account1")?.selected ?? false), 10000)
        noDialog()
        says("statusTitle", "Finish setting up")
    }

    // ---- A Google account (DESIGN §18) --------------------------------------------------------

    readonly property string googleClient: "123456789012-madeup.apps.googleusercontent.com"
    readonly property string madeUpSecret: "GOCSPX-madeupsecret"
    readonly property string clientFile: '{"installed":{"client_id":"' + googleClient
                                         + '","client_secret":"' + madeUpSecret + '"}}'

    // The page of a Google client, in a window where two services can be added.
    function atGoogle() {
        tell("providers two")
        open("")
        focused("addAccount")
        keyClick(Qt.Key_Return)
        says("servicesTitle", "Which drive do you want to add?")
        focused("service0")
        keyClick(Qt.Key_Down)
        focused("service1")
        keyClick(Qt.Key_Return)
        says("signInTitle", "Sign in to Google Drive")
        focused("openNewClient")
    }

    // Pastes `text` over what `input` has.
    function paste(input, text) {
        clipboard.text = text
        clipboard.selectAll()
        clipboard.copy()
        input.forceActiveFocus(Qt.TabFocusReason)
        input.selectAll()
        keyClick(Qt.Key_V, Qt.ControlModifier)
        clipboard.text = "something else"
        clipboard.selectAll()
        clipboard.copy()
    }

    // Opens the two fields and pastes a whole client file into the first.
    function giveTheFile() {
        find("byHand").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        paste(shows("googleClientId").input, clientFile)
        says("clientResultWords", "Client 123456789012… is ready.")
    }

    function test_one_service_is_not_asked_for() {
        open("")
        focused("addAccount")
        keyClick(Qt.Key_Return)
        says("signInTitle", "Sign in to OneDrive")
        compare(find("signInStep").text, "Step 1 of 3")
        compare(find("flowBack"), null)
        verify(!app.accounts.services.several)
    }

    function test_which_service_is_asked_with_the_keyboard_alone() {
        tell("providers three")
        open("")
        verify(plain(everythingSaid(work(), []).join(" ")).includes(
                   "in step with your OneDrive or Google Drive."))
        keyClick(Qt.Key_Return)
        says("servicesTitle", "Which drive do you want to add?")
        compare(work().pane.item.Accessible.name, "Which drive do you want to add?")
        focused("service0")
        // The rows are one stop.
        compare(stops(), ["service0", "cancelSetup"])
        const google = find("service1")
        compare(google.Accessible.name, "Google Drive")
        compare(google.Accessible.description, "Needs a one-time setup on Google's website")
        fitsEverywhere()
        // One this window does not know says so, and is not chosen.
        keyClick(Qt.Key_Down)
        keyClick(Qt.Key_Down)
        focused("service2")
        verify(find("service2").Accessible.description.includes("older than the background service"))
        keyClick(Qt.Key_Return)
        wait(50)
        verify(find("servicesTitle") !== null)
        keyClick(Qt.Key_Up)
        keyClick(Qt.Key_Up)
        focused("service0")
        keyClick(Qt.Key_Return)
        says("signInTitle", "Sign in to OneDrive")
        says("signInStep", "Step 1 of 3")
        // Back leads to the row that was chosen.
        click(shows("flowBack"))
        says("servicesTitle", "Which drive do you want to add?")
        focused("service0")
        keyClick(Qt.Key_Escape)
        focused("addAccount")
    }

    function test_a_google_account_is_added_with_the_keyboard_alone() {
        atGoogle()
        verify(!find("signInPrimary").enabled)
        compare(find("signInPrimary").Accessible.description, "First choose the client file.")
        fitsEverywhere()
        const all = stops()
        for (const name of ["why", "openNewClient", "copyNewClient", "chooseClientFile", "byHand",
                            "openEnableApi", "copyEnableApi", "longerWay", "flowBack",
                            "cancelSetup"])
            verify(all.includes(name), name + " is not among " + all)
        // What the third task opened is marked, and never "Done".
        find("copyEnableApi").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        tryCompare(work().toast, "text", "Address copied")
        verify(copied().startsWith("https://console.cloud.google.com/apis/enableflow;"))
        tryVerify(() => item("opened", find("task3")) !== null)
        compare(item("opened", find("task1")), null)

        giveTheFile()
        // The whole file held the secret: nothing of it stays in the fields.
        compare(find("googleClientId").text, "")
        compare(find("googleSecret").input.text, "")
        keyClick(Qt.Key_Z, Qt.ControlModifier)
        compare(find("googleClientId").text, "", "undo brings it back")
        says("clientNote", "Delete the downloaded file once you're signed in: whoever has it has "
                           + "your secret.")
        tryVerify(() => find("signInPrimary").enabled)
        fitsEverywhere()
        find("signInPrimary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("signInTitle", "Continue in your browser")
        tell("sign-in ok")
        says("folderTitle", "Where should your files go?")
        verify(!TestSupport.calls().includes(madeUpSecret))
    }

    function test_a_secret_is_hidden_and_not_said() {
        atGoogle()
        find("byHand").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        const id = shows("googleClientId")
        const secret = shows("googleSecret")
        // In the wrong field it is taken away, and the field says which it was.
        paste(id.input, madeUpSecret)
        tryVerify(() => id.error.startsWith("This is the client secret."))
        compare(id.text, "")
        keyClick(Qt.Key_Z, Qt.ControlModifier)
        compare(id.text, "", "undo brings it back")
        // So is one of an older form, and an ID with more beside it.
        paste(id.input, "oldsecretwithoutitsprefix")
        tryVerify(() => id.error.startsWith("A client ID ends with"))
        compare(id.text, "")
        paste(id.input, googleClient + " oldsecretwithoutitsprefix")
        tryVerify(() => id.error.startsWith("This has characters no client ID has."))
        compare(id.text, "")
        verify(!TestSupport.calls().includes("oldsecret"))
        // The start of an ID stays: somebody may be typing it.
        paste(id.input, "123456789012-ab")
        tryVerify(() => id.error.startsWith("A client ID ends with"))
        compare(id.text, "123456789012-ab")
        id.input.selectAll()
        keyClick(Qt.Key_Delete)
        // Text there does not start a sign-in.
        keyClick(Qt.Key_Return)
        tryVerify(() => secret.error === "Enter the client secret.")
        compare(calls("BeginSignInWithClient("), 0)

        paste(id.input, googleClient)
        paste(secret.input, madeUpSecret)
        says("clientResultWords", "Client 123456789012… is ready.")
        compare(secret.input.text, madeUpSecret)
        // Deleted, it does not come back with undo; nor does redo bring it.
        secret.input.forceActiveFocus(Qt.TabFocusReason)
        secret.input.selectAll()
        keyClick(Qt.Key_Delete)
        compare(secret.input.text, "")
        verify(!secret.input.canUndo && !secret.input.canRedo)
        keyClick(Qt.Key_Z, Qt.ControlModifier)
        compare(secret.input.text, "", "undo brings the secret back")
        tryVerify(() => !app.accounts.google.ready)
        paste(secret.input, madeUpSecret)
        says("clientResultWords", "Client 123456789012… is ready.")
        verify(secret.input.displayText !== madeUpSecret)
        verify(secret.input.Accessible.passwordEdit)
        // Nothing of it can be copied.
        secret.input.selectAll()
        keyClick(Qt.Key_C, Qt.ControlModifier)
        compare(copied(), "something else")
        compare(secret.input.text, madeUpSecret)
        // Show draws it in a line that is there for the eyes only, and the field stays hidden.
        click(find("showSecret"))
        compare(shows("shownSecret").text, madeUpSecret)
        verify(find("shownSecret").Accessible.ignored)
        compare(find("shownSecret").Accessible.name, "")
        compare(secret.input.echoMode, TextInput.Password)
        compare(find("showSecret").Accessible.name, "Hide the secret")
        fitsEverywhere()
        click(find("showSecret"))
        compare(find("shownSecret"), null)

        // Closed, the fields and what was in them are gone.
        click(find("byHand"))
        tryVerify(() => find("googleSecret") === null)
        click(find("byHand"))
        compare(shows("googleSecret").input.text, "")
        for (const map of [app.accounts.google, app.accounts.signIn, app.accounts.dialog])
            verify(!JSON.stringify(map).includes(madeUpSecret))
        verify(!TestSupport.calls().includes(madeUpSecret))
    }

    function test_what_googles_page_says_is_looked_up() {
        atGoogle()
        giveTheFile()
        find("signInPrimary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("signInTitle", "Continue in your browser")
        // The page has placed the focus: from here on it is ours.
        focused("signInCancel")
        const asking = shows("googleAnswers")
        asking.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        fitsEverywhere()
        // The first row opens a note in its place.
        const first = item("answerButton", shows("answer0"))
        first.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        saysOpen(first, true)
        verify(item("answerNote", find("answer0")) !== null)
        // The second is a code, which has its page.
        const second = item("answerButton", find("answer1"))
        compare(second.text, "access_denied")
        second.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("signInTitle", "Your account isn't on the project's list")
        fitsEverywhere()
        // The way back, and the sign-in still waits.
        focused("signInPrimary")
        compare(find("signInPrimary").text, "Back to waiting")
        keyClick(Qt.Key_Return)
        says("signInTitle", "Continue in your browser")
        compare(calls("CancelSignIn("), 0)
        tell("sign-in client_not_found")
        says("signInTitle", "Google doesn't know this client")
    }

    function test_the_api_that_is_off_has_its_page() {
        tell("providers two")
        tell("accounts Google_Drive")
        tell("api-off 1 asya-drive-made-up")
        open()
        // It stands before the Folder step.
        says("statusTitle", "Finish setting up")
        click(find("primary"))
        says("switchTitle", "Switch on the Google Drive API")
        verify(plain(find("switchBody").text).includes("in your project asya-drive-made-up."))
        focused("switchOpen")
        compare(find("switchOpen").variant, Button.Primary)
        namesNoOneDrive("the switch")
        fitsEverywhere()
        tell("state 1 setup_not_finished")
        says("folderTitle", "Where should your files go?")
        startSyncing()
        says("statusTitle", "Up to date")

        // Later it is switched off.
        tell("api-off 1 asya-drive-made-up")
        says("statusTitle", "The Google Drive API is off")
        verify(plain(find("statusDetail").text).includes("asya-drive-made-up"))
        compare(find("primary").text, "Check again")
        compare(find("secondary").text, "Open Google's page")
        namesNoOneDrive("api off")
        fitsEverywhere()
        tell("state 1 up_to_date")
        says("statusTitle", "Up to date")
    }

    function test_the_client_of_an_account_is_changed() {
        tell("providers two")
        settings("Google_Drive")
        const first = card(0)
        item("cardAdvanced", first).forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        tryVerify(() => find("cardClientId")?.text === googleClient)
        fitsEverywhere()
        // How to make one is there to read, and changes nothing.
        click(find("clientHelp"))
        dialogIs("How to make a Google client")
        focused("dialogPrimary")
        verify(shows("help3") !== null)
        fitsEverywhere()
        keyClick(Qt.Key_Escape)
        noDialog()

        click(find("changeClientId"))
        dialogIs("Change the Google client of Google Drive")
        const secret = shows("googleSecret")
        tryVerify(() => secret.input.activeFocus)
        compare(find("googleClientId").text, googleClient)
        compare(find("dialogPrimary").text, "Save")
        fitsEverywhere()
        tell("sign-in client_secret_wrong")
        paste(secret.input, madeUpSecret)
        keyClick(Qt.Key_Return)
        tryVerify(() => secret.error
                        === "Google doesn't accept this secret. The old one is still saved.")
        compare(find("googleClientId").text, googleClient)
        tell("sign-in saved")
        paste(secret.input, "GOCSPX-another")
        keyClick(Qt.Key_Return)
        noDialog()
        tryCompare(work().toast, "text", "New secret saved")
        compare(calls("SetClient("), 2)
        focused("changeClientId")
    }

    // A daemon without Google has an account from a time with it.
    function test_a_service_this_version_does_not_work_with() {
        tell("accounts Google_Drive")
        tell("folder 1 /srv/example/Google")
        tell("state 1 waiting provider_not_offered")
        open()
        says("statusTitle", "This version of Asya Drive can't sync Google Drive")
        compare(find("primary").text, "Open folder")
        compare(find("secondary"), null)
        namesNoOneDrive("not offered")
        fitsEverywhere()
    }

    function test_the_longer_way() {
        atGoogle()
        click(find("longerWay"))
        dialogIs("For several accounts or an organisation")
        for (let i = 0; i < 6; ++i)
            verify(shows("step" + i) !== null)
        fitsEverywhere()
        click(shows("copyScope"))
        tryVerify(() => copied() === "https://www.googleapis.com/auth/drive")
        keyClick(Qt.Key_Escape)
        noDialog()
        focused("longerWay")
    }

    function test_the_end_of_a_sign_in_and_googles_storage() {
        tell("providers two")
        tell("accounts Google_Drive Personal")
        tell("folder 1 /srv/example/Google")
        tell("ends 1 5 testing_or_time_limit")
        open()
        says("statusTitle", "Up to date")
        const banner = shows("banner0")
        compare(shows("bannerFirst").text, "Open Google's page")
        verify(everythingSaid(banner, []).some(text => text.startsWith("This sign-in ends on ")))
        tell("storage 1 nearly_full")
        tell("counted 1 2048 512")
        until(() => plain(find("storageInBin")?.text)
                    === "512 MB is in the trash on Google Drive. Emptying it there frees the space.",
              () => plain(find("storageInBin")?.text))
        fitsEverywhere()
        // Beside an account of another service each says of which it is.
        keyClick(Qt.Key_Comma, Qt.ControlModifier)
        toTabFromAnywhere(3)
        shows("trademarks")
    }

    // ---- Looks ------------------------------------------------------------------------------

    // At the smallest window and the largest text nothing is wider than the window, and the
    // page scrolls to what has the focus.
    function test_large_text_in_the_smallest_window() {
        open("Personal")
        app.width = 640
        app.height = 480
        Theme.textScale = 2
        tell("state 1 signed_out client_refused")
        says("statusTitle", "Microsoft refused Asya Drive's sign-in")
        waitForRendering(app.contentItem)
        nothingLeaves(work(), app.contentItem)
        nothingIsCut()
        keyClick(Qt.Key_F6)
        focused("primary")
        tryVerify(() => {
            const button = find("primary")
            const top = button.mapToItem(app.contentItem, 0, 0).y
            return top >= 0 && top + button.height <= app.height
        })
        click(find("primary"))
        dialogIs("Sign in to Personal")
        verify(work().dialog.width <= app.width - 2 * Theme.space6)
        verify(work().dialog.height <= app.height - 2 * Theme.space6)
        nothingLeaves(work().dialog.contentItem, work().dialog.contentItem)
        nothingIsCut()
        keyClick(Qt.Key_Escape)
        noDialog()
        click(find("secondary"))
        dialogIs("Use your own client ID")
        nothingLeaves(work().dialog.contentItem, work().dialog.contentItem)
    }

    // ---- The title bar (DESIGN §4.6) --------------------------------------------------------

    function test_the_window_draws_its_title_bar() {
        open("Personal")
        verify(app.ownBar)
        if (app.systemFrame)
            skip("a Mac draws the frame (tst_main.qml has its part)")
        verify(app.flags & Qt.FramelessWindowHint)
        compare(app.pageTop, Theme.titleArea + Theme.lineWidth)
        compare(find("windowTitle").text, "Asya Drive")
        const right = name => {
            const circle = findChild(find(name), "circle")
            return app.width - circle.mapToItem(app.contentItem, circle.width, 0).x
        }
        // The circle of Close stands as far from the right as from the top.
        const top = findChild(find("close"), "circle").mapToItem(app.contentItem, 0, 0).y
        compare(right("close"), Theme.titleCircleInset + Theme.lineWidth)
        compare(top, Theme.titleCircleInset + Theme.lineWidth)
        verify(right("minimise") > right("maximise") && right("maximise") > right("close"))
        // What is pressed there is Close, up to where the window is resized.
        const at = find("close").mapToItem(app.contentItem, find("close").width - 1, 1)
        compare(at.x, app.width - Theme.resizeBand - 1)
        const usual = app.width
        // A double click on the empty space, and Maximise. Qt Test sets the time stamps of two clicks
        // 500 ms apart, more than a double click may take, so only the first of them is a real one: it
        // gives the point with which the handler then reports the double click.
        const taps = app.titleBar.taps
        let point = null
        const tapped = at => point = at
        taps.tapped.connect(tapped)
        const area = find("dragArea")
        mouseClick(area, area.width / 2, area.height / 2)
        taps.tapped.disconnect(tapped)
        verify(point !== null, "a click on the empty space comes to the handler")
        compare(app.visibility, Window.Windowed)
        const seen = []
        const noted = () => seen.push(app.visibility + " " + app.width + "x" + app.height)
        app.visibilityChanged.connect(noted)
        app.widthChanged.connect(noted)
        for (const [how, enlarge] of [["double click", () => taps.doubleTapped(point, Qt.LeftButton)],
                                      ["Maximise", () => click(find("maximise"))]]) {
            seen.push(how)
            enlarge()
            // Qt says so at once; the size comes when the compositor has done it.
            until(() => app.visibility === Window.Maximized && app.width > usual,
                  () => "not maximised: " + seen.join(", "))
            compare(find("maximise").text, "Restore")
            compare(app.frameWidth, 0)
            compare(app.corner, 0)
            compare(Theme.windowBand, 0)
            click(find("maximise"))
            until(() => app.visibility === Window.Windowed && app.width === usual,
                  () => "not restored: " + seen.join(", "))
            compare(app.corner, Theme.radiusWindow)
        }
        app.visibilityChanged.disconnect(noted)
        app.widthChanged.disconnect(noted)
    }

    function test_the_window_closes_while_a_dialog_is_open() {
        open("Personal")
        keyClick("?", Qt.ControlModifier)
        tryVerify(() => work().dialog.opened)
        verify(!find("menuButton").enabled)
        verify(!find("sidebarToggle").enabled)
        // The dialog and what dims the window begin under the title bar.
        verify(work().dialog.y >= app.pageTop)
        if (app.systemFrame)
            keyClick("w", Qt.ControlModifier)
        else
            mouseClick(find("close"))
        tryVerify(() => !app.visible)
    }

    function test_the_main_menu() {
        open("Personal Work")
        const menu = app.titleBar.menu
        // With the mouse nothing is marked, and the button closes it again.
        const button = find("menuButton")
        const tip = Array.from(button.data).find(thing => thing instanceof ToolTip)
        mouseMove(button, button.width / 2, button.height / 2)
        tryVerify(() => tip.visible)
        click(button)
        tryVerify(() => menu.opened)
        // The pointer is still there, and the tip would lie on the menu.
        tryVerify(() => !tip.visible)
        wait(Theme.toolTipDelay + 200)
        verify(!tip.visible)
        compare(menu.currentIndex, -1)
        mouseClick(find("menuButton"))
        tryVerify(() => !menu.visible)
        // With the keyboard the first line has the focus, and what had it before gets it back.
        const before = app.activeFocusItem
        keyClick(Qt.Key_F10)
        focused("menuCheck")
        verify(findChild(app.activeFocusItem, "focusRing").visible)
        keyClick(Qt.Key_Down)
        focused("menuAdd")
        keyClick(Qt.Key_Up)
        keyClick(Qt.Key_Up)
        focused("menuAbout")
        keyClick(Qt.Key_Home)
        focused("menuCheck")
        keyClick(Qt.Key_End)
        focused("menuAbout")
        keyClick("k")
        focused("menuShortcuts")
        keyClick(Qt.Key_Escape)
        tryVerify(() => !menu.visible)
        compare(app.activeFocusItem, before)
        keyClick(Qt.Key_F10)
        focused("menuCheck")
        keyClick(Qt.Key_F10)
        tryVerify(() => !menu.visible)
        // A press elsewhere closes it, too.
        click(find("menuButton"))
        tryVerify(() => menu.opened)
        mouseClick(app.contentItem, app.width / 2, app.height - 40)
        tryVerify(() => !menu.visible)

        keyClick(Qt.Key_F10)
        focused("menuCheck")
        keyClick("a")
        keyClick("a")
        focused("menuAbout")
        keyClick(Qt.Key_Return)
        tryCompare(work().accounts, "screen", "settings")
        compare(work().accounts.tab, 3)
        tryVerify(() => !menu.visible)
        // Nothing to check again there.
        keyClick(Qt.Key_F10)
        focused("menuAdd")
        keyClick(Qt.Key_End)
        keyClick(Qt.Key_Up)
        focused("menuShortcuts")
        keyClick(Qt.Key_Return)
        tryVerify(() => work().dialog.opened)
        keyClick(Qt.Key_Escape)
        tryVerify(() => !work().dialog.visible)
    }

    function test_the_first_run_has_a_menu_and_no_sidebar_to_hide() {
        open("")
        compare(find("sidebarToggle"), null)
        keyClick(Qt.Key_F10)
        focused("menuAdd")
        keyClick(Qt.Key_Down)
        focused("menuShortcuts")
        keyClick(Qt.Key_Escape)
        tryVerify(() => !app.titleBar.menu.visible)
    }

    function test_the_sidebar_is_hidden_and_shown() {
        open("Personal Work")
        const sidebar = find("sidebar")
        const pane = find("pane")
        verify(sidebar.visible)
        keyClick(Qt.Key_F9)
        verify(!sidebar.visible)
        compare(pane.width, app.width - 2 * app.frameWidth)
        compare(find("sidebarToggle").text, "Show the sidebar")
        // The focus was in it, and is on something the user can see.
        tryVerify(() => app.activeFocusItem?.visible && !sidebar.activeFocus)
        // Another account shows all the same.
        keyClick("2", Qt.ControlModifier)
        tryCompare(work().accounts, "current", 1)
        tryVerify(() => app.activeFocusItem?.visible && !sidebar.activeFocus)
        // The next window has it hidden as well.
        app.destroy()
        app = null
        wait(0)
        open()
        verify(find("sidebar"), "only a window that closes writes what is remembered")
        click(find("sidebarToggle"))
        compare(find("sidebar"), null)
        click(find("sidebarToggle"))
        verify(find("sidebar"))
    }

    function test_the_desktops_title_bar() {
        open("Personal")
        const memory = app.memory
        click(find("sidebarSettings"))
        shows("appearance")
        compare(find("titleBarRow") !== null, memory.desktopBarOffered)
        if (!memory.desktopBarOffered) {
            memory.useDesktopBar(true)
            verify(app.ownBar, "a desktop that has none is not asked for it")
            return
        }
        click(find("desktopBar"))
        tryVerify(() => !app.ownBar)
        verify(!(app.flags & Qt.FramelessWindowHint))
        compare(app.frameWidth, 0)
        compare(find("windowTitle"), null)
        compare(find("close"), null)
        // The two buttons stay, the menu's at the edge.
        verify(find("sidebarToggle"))
        const menu = find("menuButton")
        compare(menu.mapToItem(app.contentItem, menu.width, 0).x, app.width - Theme.space2)
        tryVerify(() => app.visible)
        click(find("desktopBar"))
        tryVerify(() => app.ownBar)
        verify(app.flags & Qt.FramelessWindowHint)
        tryVerify(() => find("close"))
    }

    // ---- Files on demand (DESIGN §20) ----------------------------------------------------------

    // An account whose files download when they are opened, on its page.
    function opened(kept) {
        tell("accounts Personal")
        tell("folder 1 /srv/example/OneDrive")
        tell("files-of 1 opened 12 36 1200 3 40")
        tell("kept 1 " + (kept ?? "Music Work/Plan.odt"))
        open()
        says("statusTitle", "Up to date")
        says("filesLine", "12 GB on this computer · 36 GB online only")
    }

    // The same, on "Files on this computer".
    function onFiles(kept) {
        opened(kept)
        find("manageFiles").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        focused("heading")
        tryVerify(() => find("kept0") !== null)
    }

    function keptNames() {
        const names = []
        for (let row = 0; find("kept" + row); ++row)
            names.push(item("keptName", find("kept" + row)).text)
        return names
    }

    function stopButton(row) {
        return item("stopKeeping", find("kept" + row))
    }

    function toastIs(text) {
        until(() => work().toast.open && plain(work().toast.text) === text,
              () => "the toast is: " + plain(work().toast.text) + "\nwanted: " + text)
    }

    function test_a_service_without_files_on_demand_shows_none_of_it() {
        syncing()
        compare(find("filesLine"), null)
        compare(find("manageFiles"), null)
        toCards()
        compare(find("cardFiles"), null)
        toTabFromAnywhere(0)
        compare(find("loginFiles"), null)
        keyClick(Qt.Key_Escape)
        tell("accounts Work")
        says("statusTitle", "Finish setting up")
        click(find("primary"))
        fieldFocused()
        tryVerify(() => app.accounts.setup.canStart)
        compare(find("filesChoice"), null)
    }

    function test_how_files_are_kept_is_chosen_with_the_keyboard_alone() {
        tell("files possible")
        choosing()
        const whenOpened = shows("filesWhenOpened")
        const everything = find("filesEverything")
        says("folderAbout", "Your OneDrive shows up in this folder.")
        verify(whenOpened.on && !everything.on)
        // The group is one stop, on the way that holds.
        compare(stops(), ["folder", "chooseFolder", "filesWhenOpened", "cancelSetup", "anotherAccount",
                          "continue", "account0", "sidebarAdd", "sidebarSettings"])
        compare(find("filesChoice").Accessible.role, Accessible.Grouping)
        compare(find("filesChoice").Accessible.name, "How should files be kept?")
        fitsEverywhere()

        whenOpened.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Down)
        focused("filesEverything")
        tryVerify(() => everything.on && !whenOpened.on)
        says("folderAbout", "Asya Drive keeps a copy of your OneDrive in this folder.")
        keyClick(Qt.Key_Up)
        focused("filesWhenOpened")
        tryVerify(() => whenOpened.on)
        startSyncing()
        says("statusTitle", "Up to date")
        compare(calls("FinishSetup("), 0)
        verify(/FinishSetupAs\(.*, WhenOpened\)/.test(TestSupport.calls()), TestSupport.calls())
        toastIs("Personal is ready. Files in /srv/example/OneDrive download when you open them.")
        shows("manageFiles")
    }

    function test_why_files_cannot_download_when_they_are_opened() {
        tell("files no_fuse")
        choosing()
        const whenOpened = shows("filesWhenOpened")
        const everything = find("filesEverything")
        verify(everything.on && !whenOpened.on)
        says("filesReason", "Needs the package fuse3, which isn't on this computer. Install it with this "
                            + "command, then try again:")
        tryVerify(() => plain(work().pane.item.said).includes("Needs the package fuse3"))
        // The keyboard comes to it and hears why; it can't be chosen.
        everything.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Up)
        focused("filesWhenOpened")
        verify(whenOpened.Accessible.description.startsWith("Not available. "))
        keyClick(Qt.Key_Space)
        wait(50)
        verify(everything.on && !whenOpened.on)
        click(item("copyCommand", find("filesCommand")))
        toastIs("Command copied")
        compare(copied(), "sudo dnf install fuse3")
        fitsEverywhere()

        // Installed meanwhile: the first way is there, and preselected as it would have been.
        tell("files possible")
        find("filesRetry").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        tryVerify(() => find("filesWhenOpened").on)
        compare(find("filesCommand"), null)
        compare(find("filesReason"), null)
        // The button went with its press, and the way that holds has the keyboard.
        focused("filesWhenOpened")
    }

    // As on a Mac: no folder is named, and the keyboard is not lost with its field.
    function test_where_the_system_chooses_the_folder() {
        tell("files by_system")
        open("Personal")
        click(find("primary"))
        says("systemFolder", "macOS keeps this folder. You find it in the sidebar of Finder.")
        compare(find("folder"), null)
        focused("filesWhenOpened")
        keyClick(Qt.Key_Down)
        shows("folder")
        focused("filesEverything")
        keyClick(Qt.Key_Up)
        startSyncing()
        tryVerify(() => /FinishSetupAs\(\w+, -, , WhenOpened\)/.test(TestSupport.calls()))
    }

    function test_files_on_this_computer_with_the_keyboard() {
        onFiles()
        says("filesHere", "12 GB on this computer")
        says("filesOnline", "36 GB is online only. That saves this space on your disk.")
        says("filesFree", "40 GB free on this disk")
        says("freeable", "3 GB can be freed")
        compare(find("filesBar").Accessible.description, "25 percent of 48 GB")
        compare(keptNames(), ["Music", "Plan.odt"])
        // However many rows there are, Tab stops at one of them.
        const mine = ["changeHow", "stopKeeping", "keepFolder", "keepFiles", "freeAll", "freeFolder",
                      "freeFiles"]
        // The heading had the focus as the page opened; Tab goes on from it and never comes back to it.
        keyClick(Qt.Key_Tab)
        focused("changeHow")
        compare(stops().filter(name => mine.includes(name)), mine)
        fitsEverywhere()

        stopButton(0).forceActiveFocus(Qt.TabFocusReason)
        compare(plain(stopButton(0).Accessible.name), "Stop always keeping Music")
        keyClick(Qt.Key_Down)
        verify(stopButton(1).activeFocus)
        keyClick(Qt.Key_Down)
        verify(stopButton(1).activeFocus, "it is the last")
        keyClick(Qt.Key_Home)
        verify(stopButton(0).activeFocus)
        keyClick(Qt.Key_End)
        verify(stopButton(1).activeFocus)
        keyClick(Qt.Key_Up)

        // The row goes, and the next one has the keyboard.
        keyClick(Qt.Key_Space)
        tryVerify(() => keptNames().join() === "Plan.odt")
        verify(stopButton(0).activeFocus)
        toastIs("Music is no longer always kept")
        keyClick(Qt.Key_Z, Qt.ControlModifier)
        tryVerify(() => keptNames().join() === "Music,Plan.odt")
        compare(calls("CancelPendingChange("), 1)
        toastIs("Nothing was changed.")
        verify(stopButton(1).activeFocus, "the row with the keyboard stays the same one")

        keyClick(Qt.Key_Escape)
        says("statusTitle", "Up to date")
    }

    function test_the_last_row_leaves_the_keyboard_beside_the_list() {
        onFiles("Music")
        stopButton(0).forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        focused("keepFolder")
        says("keptEmpty", "Nothing yet. Add what you need without the internet, for a journey for example.")
        tell("change applied")
        wait(50)
        compare(find("kept0"), null)
    }

    function test_a_long_list_of_what_is_kept() {
        tell("accounts Personal")
        tell("folder 1 /srv/example/OneDrive")
        tell("files-of 1 opened 12 36 1200 3 40")
        tell("kept-many 1 150")
        open()
        click(shows("manageFiles"))
        // The page begins there; before that it would take the focus back.
        focused("heading")
        tryVerify(() => find("kept99") !== null)
        compare(find("kept100"), null)
        const first = find("kept0")
        find("moreKept").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        tryVerify(() => find("kept149") !== null)
        compare(find("kept0"), first, "the rows before stay")
        compare(find("moreKept"), null)
        focused("keepFolder")
    }

    function test_freeing_space_says_what_stayed() {
        onFiles()
        tell("frees 2048 600")
        find("freeAll").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        toastIs("Freeing up 2 GB")
        // It is at work, and keeps the keyboard.
        tryVerify(() => find("freeAll").activeFocus)
        verify(!find("freeFolder").enabled || (app.accounts.files.freeFolder.busy ?? false))
        keyClick(Qt.Key_Return)
        compare(calls("FreeUpSpace("), 1)
        tell("change applied")
        toastIs("Freed up 2 GB. 600 files stayed on this computer.")
        compare(work().toast.action.Accessible.name, "Why?")
        click(work().toast.action)
        dialogIs("Files that stayed on this computer")
        says("dialogBody", "These are the first 500 of 600.")
        const list = find("stayedList")
        compare(list.count, 500)
        verify(find("stayed0").Accessible.name.endsWith(", Open in a program"))
        list.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Down)
        compare(list.currentIndex, 1)
        nothingIsCut()
        nothingLeaves(work().dialog.contentItem, work().dialog.contentItem)
        keyClick(Qt.Key_Escape)
        noDialog()
    }

    function test_the_page_when_its_figures_cannot_be_read() {
        onFiles()
        tell("fail ListAlwaysKept")
        tell("files-of 1 opened 20 28 900 3 40")
        says("filesHere", "20 GB on this computer")
        verify(find("account0").selected, "the page is about this account")
        says("keptTrouble", "Couldn't read what is always kept.")
        compare(keptNames(), ["Music", "Plan.odt"], "what was read stays")
        tell("mend ListAlwaysKept")
        find("readKept").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        tryVerify(() => find("keptTrouble") === null)
        // It keeps everything now: the page has nothing to say.
        tell("files-of 1 everything")
        says("statusTitle", "Up to date")
    }

    function test_the_way_from_the_page_to_the_settings_and_back_to_everything() {
        onFiles()
        find("changeHow").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        focused("changeFiles")
        says("cardFilesTitle", "Download when you open them")
        says("cardFilesLine", "12 GB on this computer · 36 GB online only")
        const left = name => item(name, card(0)).mapToItem(card(0), 0, 0).x
        compare(left("cardFilesTitle"), left("cardFolder"), "the values of the rows line up")
        fitsEverywhere()
        find("changeFiles").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        dialogIs("Keep everything on this computer?")
        says("dialogNote", "40 GB is free on this disk.")
        nothingIsCut()
        keyClick(Qt.Key_Escape)
        noDialog()
        focused("changeFiles")

        tell("changes-files in_use Writer")
        keyClick(Qt.Key_Return)
        dialogIs("Keep everything on this computer?")
        find("dialogPrimary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("dialogTrouble", "Close these programs first, they have files of this folder open: Writer. "
                              + "Nothing was changed.")
        compare(find("dialogPrimary").text, "Try again")
        tell("changes-files well")
        find("dialogPrimary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        noDialog()
        says("cardFilesLine", "Downloading everything · 36 GB left")
        shows("stopEverything").forceActiveFocus(Qt.TabFocusReason)
        compare(find("stopEverything").Accessible.name, "Stop downloading everything")
        keyClick(Qt.Key_Return)
        toastIs("Stopped. Files that were downloaded stay here.")
        shows("changeFiles")
    }

    // As on a Mac: the folder with the files is the system's, so where they go is said before.
    function test_where_the_files_go_is_said_before_everything_is_kept() {
        opened()
        tell("files by_system")
        tell("files-of 1 opened 12 36 1200 3 40")
        toCards()
        click(find("changeFiles"))
        dialogIs("Keep everything on this computer?")
        says("dialogPlace", "The files go to /srv/example/OneDrive.")
        compare(find("dialogLink").text, "Choose folder…")
        nothingIsCut()
        tell("changes-files place_refused")
        find("dialogPrimary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        says("dialogPlace", "The files go to /srv/example/Taken/OneDrive.")
        says("dialogTrouble", "The files can't go there any more. Look at the place and try again. "
                              + "Nothing was changed.")
        tell("changes-files well")
        find("dialogPrimary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        noDialog()
        verify(/KeepEverythingIn\(\w+, \/srv\/example\/Taken\/OneDrive\)/.test(TestSupport.calls()),
               TestSupport.calls())
        compare(calls("ChangeFiles("), 0)
        says("cardFilesLine", "Downloading everything · 36 GB left")
    }

    function test_changing_to_download_files_when_they_are_opened() {
        tell("accounts Personal")
        tell("folder 1 /srv/example/OneDrive")
        tell("files-of 1 everything 12 0 0 3 40")
        open()
        toCards()
        says("cardFilesTitle", "Everything on this computer")
        click(find("changeFiles"))
        dialogIs("Download files only when you open them?")
        const tick = find("freeUpNow")
        compare(tick.text, "Free up 3 GB now")
        verify(!tick.on, "nothing leaves this computer unasked")
        tick.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        tryVerify(() => tick.on)
        verify(tick.activeFocus, "the answer of the Rust side leaves the keyboard here")
        find("dialogPrimary").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        noDialog()
        verify(/ChangeFiles\(.*, WhenOpened, true\)/.test(TestSupport.calls()), TestSupport.calls())
        toastIs("Files of Personal now download when you open them")
        says("cardFilesTitle", "Download when you open them")
    }

    function test_everything_that_does_not_fit_leads_to_the_folders() {
        tell("accounts Personal")
        tell("folder 1 /srv/example/OneDrive")
        tell("files-of 1 opened 12 36 1200 3 10")
        open()
        toCards()
        click(find("changeFiles"))
        dialogIs("Keep everything on this computer?")
        says("dialogTrouble", "Not enough space: 36 GB to download, 10 GB free.")
        verify(!find("dialogPrimary").enabled)
        find("dialogLink").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        noDialog()
        says("title", "Choose folders")
        compare(calls("ChangeFiles("), 0)
    }

    function test_signing_out_offers_to_download_everything_first() {
        opened()
        toCards()
        askToSignOut(0)
        verify(plain(find("dialogBody").text).includes("1,200 files (36 GB) are online only."),
               find("dialogBody").text)
        nothingIsCut()
        click(find("downloadFirst"))
        dialogIs("Keep everything on this computer?")
        compare(calls("SignOut("), 0)
    }

    function test_a_file_that_was_opened_can_be_stopped() {
        opened()
        tell("fetch 1 A_plan.odt Writer")
        shows("transfers")
        const row = find("transfer0")
        compare(plain(item("openedBy", row).text), "Opened by Writer")
        const stop = item("stopFetch", row)
        compare(plain(stop.Accessible.name), "Stop downloading A plan.odt")
        fitsEverywhere()
        stop.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Space)
        tryVerify(() => find("transfers") === null)
        compare(calls("StopFetch("), 1)
        focused("primary")
    }

    // The newest stands first: the one below it moves down, and its button takes the keyboard with it.
    function test_the_key_that_stops_a_file_stops_that_file() {
        opened()
        tell("fetch 1 A.odt Writer")
        const stopOf = row => item("stopFetch", find("transfer" + row))
        shows("transfers")
        stopOf(0).forceActiveFocus(Qt.TabFocusReason)
        const other = "Stop downloading B.odt"
        // Pressed for A, and let go when B stands there.
        const pressed = stopOf(0)
        mousePress(pressed)
        tell("fetch 1 B.odt Draw")
        tryVerify(() => plain(stopOf(0).Accessible.name) === other)
        mouseRelease(pressed)
        tryVerify(() => calls("StopFetch(") === 1)
        verify(/StopFetch\(\w+, 1\)/.test(TestSupport.calls()), TestSupport.calls())
        tryVerify(() => find("transfer1") === null)
        compare(plain(stopOf(0).Accessible.name), other)
        focused("primary")
    }

    function test_the_keyboard_goes_with_the_file_it_can_stop() {
        opened()
        tell("fetch 1 A.odt Writer")
        const stopOf = row => item("stopFetch", find("transfer" + row))
        shows("transfers")
        stopOf(0).forceActiveFocus(Qt.TabFocusReason)
        tell("fetch 1 B.odt Draw")
        tryVerify(() => stopOf(1)?.activeFocus ?? false)
        compare(plain(stopOf(1).Accessible.name), "Stop downloading A.odt")
        keyClick(Qt.Key_Return)
        tryVerify(() => calls("StopFetch(") === 1)
        verify(/StopFetch\(\w+, 1\)/.test(TestSupport.calls()), TestSupport.calls())
    }

    // Where some files could not come, the rest can still be ended.
    function test_what_is_still_online_only_is_shown_and_can_be_ended() {
        opened()
        tell("files-still 1 3")
        toCards()
        says("cardFilesLine", "3 files are still online only")
        shows("showStillOnline")
        fitsEverywhere()
        shows("stopBeside").forceActiveFocus(Qt.TabFocusReason)
        compare(find("stopBeside").Accessible.name, "Stop downloading everything")
        keyClick(Qt.Key_Return)
        toastIs("Stopped. Files that were downloaded stay here.")
        // It is gone, and the button beside it has the keyboard.
        focused("changeFiles")
        compare(find("stopBeside"), null)
    }

    // The keyboard is on **Cancel**: no figure that comes brings the action under it.
    function test_figures_that_come_leave_the_question_alone() {
        opened()
        toCards()
        click(find("changeFiles"))
        dialogIs("Keep everything on this computer?")
        focused("dialogPrimary")
        const cancel = find("dialogCancel")
        cancel.forceActiveFocus(Qt.TabFocusReason)
        const spoken = []
        work().dialog.announced.connect(text => spoken.push(text))
        tell("files-of 1 opened 13 35 1100 3 39")
        says("dialogNote", "39 GB is free on this disk.")
        verify(plain(find("dialogBody").text).includes("1,100 files, 35 GB"))
        wait(50)
        verify(cancel.activeFocus)
        compare(spoken.length, 0, spoken.join(" | "))
        // It doesn't fit any more, which is said; and it fits again.
        tell("files-of 1 opened 13 35 1100 3 10")
        says("dialogTrouble", "Not enough space: 35 GB to download, 10 GB free.")
        tryVerify(() => spoken.length === 1)
        compare(plain(spoken[0]), "Not enough space: 35 GB to download, 10 GB free.")
        tell("files-of 1 opened 13 35 1100 3 39")
        tryVerify(() => find("dialogPrimary").enabled)
        wait(50)
        verify(cancel.activeFocus)
        keyClick(Qt.Key_Return)
        noDialog()
        compare(calls("ChangeFiles("), 0)
    }

    function test_the_page_keeps_its_figures_and_the_keyboard_when_a_look_fails() {
        onFiles()
        find("freeFolder").forceActiveFocus(Qt.TabFocusReason)
        tell("fail FilesHere")
        tell("kept 1 Music")
        shows("filesUnavailable")
        verify(find("freeFolder").activeFocus)
        says("filesHere", "12 GB on this computer")
        fitsEverywhere()
        tell("mend FilesHere")
        find("readFiles").forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        tryVerify(() => find("filesUnavailable") === null)
        focused("heading")
    }

    function test_a_file_that_could_not_be_opened_is_told_until_it_is_dismissed() {
        opened()
        tell("not-opened 1 offline 1 Plan.odt")
        until(() => plain(find("bannerWords")?.text) === "Plan.odt needs the internet. It isn't on this "
                        + "computer yet. It opens when you're back online.",
              () => plain(find("bannerWords")?.text))
        fitsEverywhere()
        const dismiss = item("bannerButton", find("banner0"))
        compare(dismiss.text, "Dismiss")
        dismiss.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        tryVerify(() => find("banners") === null)
        compare(calls("DismissFilesNotOpened("), 1)
    }

    function test_a_folder_that_cannot_be_shown_says_what_to_install() {
        opened()
        tell("state 1 files_unavailable no_fuse")
        says("statusTitle", "Your files can't be shown")
        click(item("copyCommand", shows("stateCommand")))
        toastIs("Command copied")
        compare(copied(), "sudo dnf install fuse3")
        fitsEverywhere()
        tell("state 1 moving_files")
        says("statusTitle", "Changing how files are kept")
        compare(find("stateCommand"), null)
        nothingIsCut()
    }

    function test_the_settings_say_what_a_stopped_asya_drive_means_for_the_files() {
        opened()
        tell("settings login off")
        toTab(0)
        says("loginFiles", "The folder of Personal stays empty until you open Asya Drive.")
        verify(everythingSaid(find("general"), []).some(
                   text => text.includes("files that are online only can't be opened")))
        fitsEverywhere()
        tell("settings login on")
        tell("settings read")
        tryVerify(() => find("loginFiles") === null)
    }

    // A name the user did not choose is text, whatever is in it.
    function test_names_of_files_and_programs_are_only_text() {
        onFiles("<i>Music")
        const name = item("keptName", find("kept0"))
        compare(name.textFormat, Text.PlainText)
        compare(name.text, "<i>Music")
        keyClick(Qt.Key_Escape)
        says("statusTitle", "Up to date")
        tell("fetch 1 <b>a</b>.txt <img/src=x>")
        const by = item("openedBy", shows("transfer0"))
        compare(by.textFormat, Text.PlainText)
        compare(plain(by.text), "Opened by <img/src=x>")
    }
}
