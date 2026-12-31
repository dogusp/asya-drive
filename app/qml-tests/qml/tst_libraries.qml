// SharePoint libraries (DESIGN §22) with made-up values: the rows below an account in the sidebar, the page that adds
// one, the card for the permission, and the card "Shared library", its card in Settings and the first page of its setup;
// what the pages read has the shape of the records in app/src/accounts/libraries.rs.
import QtQuick
import QtTest
import io.github.dogusp.AsyaDrive

TestCase {
    id: testCase

    name: "Libraries"
    width: Theme.windowWidth
    height: Theme.windowHeight
    visible: true
    when: windowShown

    // ---- What stands in for the Rust side ---------------------------------------------------

    // The accounts, as `Accounts` gives them, and what was asked of it.
    component Stand: ListModel {
        property string screen: "account"
        property int current: 0
        property var libraries: null
        property var sites: null
        property var dialog: ({ kind: "" })
        property string issuesAddress: "https://example.com/issues"
        property var asked: []

        function act(name) { asked = asked.concat([name]) }
        function showAccount(row) {
            asked = asked.concat(["account " + row])
            current = row
            screen = "account"
            libraries = Object.assign({}, libraries, { shown: "", adding: "" })
        }
        function showLibrary(id) {
            asked = asked.concat(["library " + id])
            current = libraries.of.findIndex(one => one.rows.some(row => row.id === id))
            screen = "account"
            libraries = Object.assign({}, libraries, { shown: id, adding: "" })
        }
        function addLibrary(account) {
            asked = asked.concat(["add " + account])
            for (let row = 0; row < count; ++row) {
                if (get(row).accountId === account)
                    current = row
            }
            screen = "addLibrary"
            libraries = Object.assign({}, libraries, { shown: "", adding: account })
        }
        function foldLibraries(account, away) {
            asked = asked.concat([(away ? "fold " : "unfold ") + account])
            libraries = Object.assign({}, libraries, {
                of: libraries.of.map(one => one.account === account
                    ? Object.assign({}, one, { folded: away }) : one)
            })
        }
        function typeSite(text, sure) { asked = asked.concat([(sure ? "sure " : "type ") + text]) }
        function isSiteAddress(text) { return text.includes("://") }
        function pressRow(key) { asked = asked.concat(["press " + key]) }
        function seen(first, last) {}
        function cardShown(id) { asked = asked.concat(["shown " + id]) }
        function openFolder(id) { asked = asked.concat(["open " + id]) }
        function chooseFolders(id) { asked = asked.concat(["choose " + id]) }
        function actOnAccount(id, action) { asked = asked.concat([action + " " + id]) }
        function typeName(id, text) {}
        function clientIdProblem(text) { return "" }
        function answerFolder(question) { asked = asked.concat(["answer " + question]) }

        // What the dialogs and the page of the folders read besides.
        readonly property var none: ({ text: "", action: "", busy: false })
        property var signIn: ({ stage: "", clientId: "", step: "", title: "", body: "", icon: "", tone: "",
                                spinner: "", address: false, addressFirst: false, note: "", cancel: false,
                                primary: none, secondary: none, waits: none,
                                answers: [], details: "", report: false })
        property var google: ({ result: { look: "", text: "" }, note: "", choose: none, details: "",
                                clientId: "" })
        property var choose: null

        signal rowsChanged()

        function openRow(key) { asked = asked.concat(["toggle " + key]) }
        function turnRow(key) { asked = asked.concat(["turn " + key]) }
        function openBeside(key) {}
    }

    readonly property var none: ({ text: "", action: "", busy: false })

    Component {
        id: standComponent

        Stand {}
    }

    Component {
        id: sidebarComponent

        Sidebar {
            height: testCase.height
        }
    }

    Component {
        id: pageComponent

        AddLibraryPage {
            anchors.fill: parent
        }
    }

    Component {
        id: sharedComponent

        SharedCard {
            width: Theme.dialogWidth
        }
    }

    Component {
        id: markComponent

        StatusMark {}
    }

    Component {
        id: rowsComponent

        // Its role `entry` is a whole record, as the model of the Rust side gives it.
        ListModel {
            dynamicRoles: true
        }
    }

    Component {
        id: dialogComponent

        AccountDialog {}
    }

    Component {
        id: accountCardComponent

        AccountCard {
            width: testCase.width
        }
    }

    Component {
        id: choosePageComponent

        ChoosePage {
            anchors.fill: parent
        }
    }

    Component {
        id: folderRowsComponent

        // The part of app/src/bridge/row_list.rs the page needs.
        ListModel {
            dynamicRoles: true

            function refresh() {}
            function parentOf(row) { return -1 }
            function jump(row, letters, stays) { return -1 }
            function find(key) {
                for (let row = 0; row < count; ++row) {
                    if (get(row).entry.key === key)
                        return row
                }
                return -1
            }
        }
    }

    Component {
        id: folderRowComponent

        FolderRow {
            width: 700
        }
    }

    Component {
        id: libraryCardComponent

        LibraryCard {
            width: 600
        }
    }

    Component {
        id: folderPageComponent

        FolderPage {
            width: testCase.width
            height: testCase.height
        }
    }

    // The accounts with a setup on its first page.
    component SettingUp: QtObject {
        property var setup: null
        property var dialog: ({ kind: "" })
        property string issuesAddress: "https://example.com/issues"
        property var asked: []

        function act(name) { asked = asked.concat([name]) }
        function typeFolder(text) {}
        function chooseFolder() {}
    }

    Component {
        id: settingUpComponent

        SettingUp {}
    }

    Component {
        id: spyComponent

        SignalSpy {}
    }

    function cleanup() {
        Theme.textScale = 1
        Theme.choice = Theme.FollowSystem
    }

    function account(id, name) {
        return { accountId: id, name: name, initial: name[0], stateText: "Up to date", dot: "success",
                 mark: "done", spoken: name + ", OneDrive, Up to date" }
    }

    function library(id, site, line, mark) {
        return { id: id, site: site, line: line, mark: mark, dot: mark === "done" ? "success" : "warning",
                 tip: site + " - Documents", spoken: site + ", Documents, SharePoint library of Contoso" }
    }

    // Contoso with these libraries, and a personal account that has none.
    function sidebarWith(rows, more) {
        const stand = createTemporaryObject(standComponent, testCase)
        stand.append(account("one", "Contoso"))
        stand.append(account("two", "Private"))
        stand.libraries = {
            shown: "", adding: "", menu: "one",
            of: [Object.assign({
                account: "one", first: 0, rows: rows, add: "Add a library",
                addSpoken: "Add a library to Contoso", folds: rows.length >= 4, folded: false,
                foldText: "Hide the libraries of Contoso", state: "", mark: "", dot: "",
                spoken: rows.length + " libraries"
            }, more)]
        }
        const sidebar = createTemporaryObject(sidebarComponent, testCase, { accounts: stand })
        verify(sidebar)
        waitForRendering(sidebar)
        return sidebar
    }

    function two() {
        return [library("a", "Marketing", "Documents", "done"),
                library("b", "Project X", "Needs attention · Documents", "attention")]
    }

    // The keyboard is on the control of this name, inside `root`.
    function focused(root, name) {
        const control = findChild(root, name)
        verify(control, "no " + name)
        tryVerify(() => control.activeFocus, 2000, name + " has no focus")
        return control
    }

    // ---- The sidebar ------------------------------------------------------------------------

    function test_libraries_stand_below_their_account() {
        const sidebar = sidebarWith(two())
        const account = findChild(sidebar, "account0")
        const first = findChild(sidebar, "library0")
        const second = findChild(sidebar, "library1")
        const add = findChild(sidebar, "addLibrary0")
        const top = item => item.mapToItem(sidebar, 0, 0)
        verify(top(account).y < top(first).y && top(first).y < top(second).y)
        verify(top(second).y < top(add).y && top(add).y < top(findChild(sidebar, "account1")).y)
        compare(top(first).x - top(account).x, Theme.libraryIndent)
        compare(findChild(second, "libraryLine").text, "Needs attention · Documents")
        verify(first.Accessible.name.includes("SharePoint library of Contoso"))
        compare(add.Accessible.name, "Add a library to Contoso")
        compare(account.Accessible.name, "Contoso, OneDrive, Up to date, 2 libraries")
        // An account without sites says nothing about them.
        verify(!(findChild(sidebar, "addLibrary1")?.visible ?? false))
    }

    function test_an_app_without_libraries_has_only_accounts() {
        const stand = createTemporaryObject(standComponent, testCase)
        stand.append(account("one", "Contoso"))
        const sidebar = createTemporaryObject(sidebarComponent, testCase, { accounts: stand })
        waitForRendering(sidebar)
        verify(!findChild(sidebar, "addLibrary0").visible)
        compare(findChild(sidebar, "library0"), null)
        compare(findChild(sidebar, "account0").Accessible.name, "Contoso, OneDrive, Up to date")
    }

    function test_the_arrow_keys_walk_through_everything() {
        const sidebar = sidebarWith(two())
        const stand = sidebar.accounts
        sidebar.focusAccount(Qt.TabFocusReason)
        focused(sidebar, "account0")
        keyClick(Qt.Key_Down)
        verify(focused(sidebar, "library0").selected)
        compare(stand.libraries.shown, "a")
        verify(!findChild(sidebar, "account0").selected)
        keyClick(Qt.Key_Down)
        focused(sidebar, "library1")
        // The button only waits: the page stays the library's until it is pressed.
        keyClick(Qt.Key_Down)
        focused(sidebar, "addLibrary0")
        compare(stand.screen, "account")
        compare(stand.libraries.shown, "b")
        keyClick(Qt.Key_Down)
        focused(sidebar, "account1")
        compare(stand.current, 1)
        keyClick(Qt.Key_Up)
        focused(sidebar, "addLibrary0")
        keyClick(Qt.Key_Return)
        compare(stand.asked[stand.asked.length - 1], "add one")
        verify(focused(sidebar, "addLibrary0").selected)
        keyClick(Qt.Key_Home)
        focused(sidebar, "account0")
        keyClick(Qt.Key_End)
        focused(sidebar, "account1")
    }

    function test_left_and_right_go_out_and_in() {
        const sidebar = sidebarWith(two())
        const stand = sidebar.accounts
        sidebar.focusAccount(Qt.TabFocusReason)
        keyClick(Qt.Key_Right)
        focused(sidebar, "library0")
        keyClick(Qt.Key_Left)
        focused(sidebar, "account0")
        // Two libraries are few: there is nothing to hide, and no chevron that would.
        verify(!stand.asked.some(call => call.startsWith("fold")))
        verify(!findChild(sidebar, "toggleLibraries0").visible)
    }

    function test_many_libraries_can_be_hidden() {
        const rows = two().concat([library("c", "Sales", "Documents", "done"),
                                   library("d", "Travel", "Documents", "done")])
        const sidebar = sidebarWith(rows, { state: "1 library needs attention", mark: "attention",
                                            dot: "warning" })
        const stand = sidebar.accounts
        const chevron = findChild(sidebar, "toggleLibraries0")
        verify(chevron.visible)
        compare(chevron.Accessible.name, "Hide the libraries of Contoso")
        sidebar.focusAccount(Qt.TabFocusReason)
        keyClick(Qt.Key_Right)
        focused(sidebar, "library0")
        keyClick(Qt.Key_Left)
        focused(sidebar, "account0")
        compare(stand.asked[stand.asked.length - 1], "fold one")
        tryVerify(() => findChild(sidebar, "library0") === null)
        verify(!findChild(sidebar, "addLibrary0").visible)
        compare(findChild(findChild(sidebar, "account0"), "stateLine").text, "1 library needs attention")
        // Down goes to the next account, not into what nobody sees.
        keyClick(Qt.Key_Down)
        focused(sidebar, "account1")
        keyClick(Qt.Key_Up)
        focused(sidebar, "account0")
        keyClick(Qt.Key_Right)
        compare(stand.asked[stand.asked.length - 1], "unfold one")
        tryVerify(() => findChild(sidebar, "library3") !== null)
        focused(sidebar, "account0")
        // The new rows stand over the account until the next frame puts them below it.
        waitForRendering(sidebar)
        mouseClick(chevron)
        compare(stand.asked[stand.asked.length - 1], "fold one")
    }

    function test_the_selected_library_is_in_view_and_a_lost_one_leaves_the_account() {
        const rows = []
        for (let i = 0; i < 20; ++i)
            rows.push(library("l" + i, "Site " + i, "Documents", "done"))
        const sidebar = sidebarWith(rows)
        const stand = sidebar.accounts
        sidebar.focusAccount(Qt.TabFocusReason)
        for (let i = 0; i < 20; ++i)
            keyClick(Qt.Key_Down)
        const last = focused(sidebar, "library19")
        const list = findChild(sidebar, "accountList")
        const top = last.mapToItem(list, 0, 0).y
        verify(top >= 0 && top + last.height <= list.height + 1, top)
        // It no longer syncs: the page and the keyboard are the account's.
        stand.libraries = Object.assign({}, stand.libraries, {
            shown: "", of: [Object.assign({}, stand.libraries.of[0], { rows: rows.slice(0, 19) })]
        })
        focused(sidebar, "account0")
    }

    function test_no_state_is_told_by_colour_alone() {
        const looks = []
        for (const shape of ["done", "working", "paused", "attention", "waits", "something new"]) {
            const mark = createTemporaryObject(markComponent, testCase, { shape: shape, dot: "muted" })
            const round = findChild(mark, "round")
            looks.push([round.visible, round.visible ? round.width : 0,
                        round.visible && round.color.a > 0, findChild(mark, "bars").visible,
                        findChild(mark, "exclamation").visible].join())
        }
        compare(new Set(looks.slice(0, 5)).size, 5, looks.join("  "))
        // One this window does not know claims nothing.
        compare(looks[5], looks[4])
    }

    // ---- Adding a library -------------------------------------------------------------------

    function noPermission() {
        return { title: "", text: "", primary: null, other: null, details: "" }
    }

    function find(more) {
        return Object.assign({
            title: "Add a SharePoint library", body: "It becomes a folder on this computer.",
            typed: "", usable: true, searching: false, line: "", permission: noPermission(),
            state: { title: "", text: "", spinner: false, button: null, details: "" },
            dimmed: false, news: "", newsSerial: 0
        }, more)
    }

    function heading(title) {
        return { key: "h" + title, kind: "heading", title: title }
    }

    function site(key, title, text, button, more) {
        return Object.assign({
            key: key, kind: "site", title: title, text: text, tip: "contoso.sharepoint.com/sites/" + key,
            description: text, button: { text: button, action: "", busy: false },
            buttonSpoken: button + " " + title, added: false, opens: false, opened: false, child: false
        }, more)
    }

    function some() {
        return [heading("Sites you follow"),
                site("m", "Marketing", "Documents", "Add"),
                site("p", "Project X", "3 libraries", "Choose…", { opens: true }),
                site("t", "Travel", "Documents", "", { added: true, description: "Added, in ~/x" })]
    }

    function openPage(entries, more) {
        const stand = createTemporaryObject(standComponent, testCase)
        const rows = createTemporaryObject(rowsComponent, testCase)
        for (const entry of entries)
            rows.append({ entry: entry })
        stand.screen = "addLibrary"
        stand.sites = find(more)
        const page = createTemporaryObject(pageComponent, testCase, { accounts: stand, rows: rows })
        verify(page)
        waitForRendering(page)
        page.land(Qt.OtherFocusReason)
        return page
    }

    function input(page) {
        return findChild(page, "librarySearch").input
    }

    function test_the_page_begins_in_its_field() {
        const page = openPage(some())
        verify(input(page).activeFocus)
        compare(page.Accessible.name, "Add a SharePoint library")
        compare(input(page).Accessible.name, "Find a site")
        compare(findChild(findChild(page, "site0"), "siteHeading").text, "Sites you follow")
        compare(findChild(page, "cancelSetup").text, "Cancel")
        verify(!findChild(page, "sitesPermission").visible)
    }

    function test_words_wait_for_a_rest_and_an_address_does_not() {
        const page = openPage([])
        const stand = page.accounts
        keyClick(Qt.Key_M)
        keyClick(Qt.Key_A)
        compare(stand.asked, [])
        tryCompare(stand, "asked", ["type ma"], Theme.searchDelay + 1000)
        // Enter doesn't wait, and what was typed before it is not sent again.
        keyClick(Qt.Key_R)
        keyClick(Qt.Key_Return)
        compare(stand.asked, ["type ma", "sure mar"])
        wait(Theme.searchDelay + 100)
        compare(stand.asked.length, 2)
        input(page).clear()
        input(page).insert(0, "https:/")
        keyClick(Qt.Key_Slash)
        compare(stand.asked[2], "type https://")
    }

    function test_escape_empties_the_field_first() {
        const page = openPage([], { typed: "plans" })
        const stand = page.accounts
        compare(input(page).text, "plans")
        const clear = findChild(page, "librarySearchClear")
        verify(clear.visible)
        compare(clear.Accessible.name, "Clear")
        keyClick(Qt.Key_Escape)
        compare(input(page).text, "")
        compare(stand.asked, ["type "])
        verify(!clear.visible)
        // The button does the same, and gives the keyboard back.
        keyClick(Qt.Key_X)
        tryVerify(() => clear.visible)
        mouseClick(clear)
        compare(input(page).text, "")
        verify(input(page).activeFocus)
        compare(stand.asked[stand.asked.length - 1], "type ")
    }

    function test_the_list_is_walked_with_the_arrow_keys() {
        const page = openPage(some())
        const stand = page.accounts
        // The heading is no stop.
        keyClick(Qt.Key_Down)
        verify(findChild(page, "site1").activeFocus)
        keyClick(Qt.Key_Return)
        compare(stand.asked, ["press m"])
        keyClick(Qt.Key_Tab)
        verify(findChild(page, "siteAdd1").activeFocus)
        compare(findChild(page, "siteAdd1").Accessible.name, "Add Marketing")
        keyClick(Qt.Key_Down)
        verify(findChild(page, "site2").activeFocus)
        keyClick(Qt.Key_Right)
        compare(stand.asked[stand.asked.length - 1], "press p")
        // One that is here already does nothing.
        keyClick(Qt.Key_End)
        const added = findChild(page, "site3")
        verify(added.activeFocus)
        verify(findChild(added, "added").visible)
        const calls = stand.asked.length
        keyClick(Qt.Key_Return)
        compare(stand.asked.length, calls)
        keyClick(Qt.Key_Home)
        verify(findChild(page, "site1").activeFocus)
        keyClick(Qt.Key_Up)
        verify(input(page).activeFocus)
    }

    function test_the_libraries_of_a_site_open_below_it() {
        const entries = some()
        entries[2].opened = true
        entries.splice(3, 0, site("p1", "Documents", "", "Add", { child: true }),
                       site("p2", "Plans", "", "Add", { child: true }))
        const page = openPage(entries)
        const stand = page.accounts
        const child = findChild(page, "siteLibrary4")
        compare(findChild(child, "siteName").text, "Plans")
        verify(findChild(child, "siteName").mapToItem(page, 0, 0).x
               >= findChild(findChild(page, "site2"), "siteName").mapToItem(page, 0, 0).x)
        for (let i = 0; i < 4; ++i)
            keyClick(Qt.Key_Down)
        verify(child.activeFocus)
        // Left goes to the site and closes it.
        keyClick(Qt.Key_Left)
        verify(findChild(page, "site2").activeFocus)
        compare(stand.asked, ["press p"])
    }

    function test_a_click_on_a_row_adds_nothing() {
        const page = openPage(some())
        const stand = page.accounts
        mouseClick(findChild(findChild(page, "site1"), "siteName"))
        verify(findChild(page, "site1").activeFocus)
        compare(stand.asked, [])
        mouseClick(findChild(page, "siteAdd1"))
        compare(stand.asked, ["press m"])
    }

    function test_older_rows_cannot_be_pressed() {
        const page = openPage(some(), { dimmed: true, searching: true })
        const stand = page.accounts
        verify(!findChild(page, "siteAdd1").visible)
        keyClick(Qt.Key_Down)
        keyClick(Qt.Key_Return)
        compare(stand.asked, [])
    }

    function test_the_buttons_are_back_with_the_rows_and_with_the_page() {
        const page = openPage(some())
        const stand = page.accounts
        verify(findChild(page, "siteAdd1").visible)
        // Another question was asked, and its answer came.
        stand.sites = find({ dimmed: true, searching: true })
        verify(!findChild(page, "siteAdd1").visible)
        stand.sites = find()
        verify(findChild(page, "siteAdd1").visible)
        verify(findChild(page, "siteChoose2").visible)
        // The page made room for the setup of a library, and shows again.
        page.visible = false
        page.visible = true
        verify(findChild(page, "siteAdd1").visible)
        waitForRendering(page)
        mouseClick(findChild(page, "siteAdd1"))
        compare(stand.asked, ["press m"])
        // Its work begins and ends.
        page.rows.setProperty(1, "entry", site("m", "Marketing", "Documents", "", { added: true }))
        verify(!findChild(page, "siteAdd1").visible)
        page.rows.setProperty(1, "entry", site("m", "Marketing", "Documents", "Add"))
        verify(findChild(page, "siteAdd1").visible)
    }

    function test_the_rows_keep_the_place_when_more_come() {
        const page = openPage(some())
        keyClick(Qt.Key_Down)
        keyClick(Qt.Key_Down)
        verify(findChild(page, "site2").activeFocus)
        for (let i = 0; i < 200; ++i)
            page.rows.append({ entry: site("n" + i, "Site " + i, "Documents", "Add") })
        waitForRendering(page)
        verify(findChild(page, "site2").activeFocus)
        keyClick(Qt.Key_End)
        tryVerify(() => findChild(page, "site203")?.activeFocus ?? false)
        // Only the rows around the reader are made.
        compare(findChild(page, "site100"), null)
        // The list never pushes the way out from the page.
        const bar = findChild(page, "cancelSetup")
        verify(bar.mapToItem(page, 0, bar.height).y <= page.height)
    }

    function test_what_an_address_leads_to_is_said_at_the_field() {
        const page = openPage([], { typed: "https://example.com" })
        const spy = createTemporaryObject(spyComponent, testCase, { target: page, signalName: "announced" })
        const line = "This isn't the address of a SharePoint site."
        page.accounts.sites = find({ line: line, news: line, newsSerial: 1 })
        compare(findChild(page, "libraryAddressLine").text, line)
        compare(input(page).Accessible.description, line)
        tryVerify(() => spy.count === 1)
        compare(spy.signalArguments[0][0], line)
        // The same news is not said again.
        page.accounts.sites = find({ line: line, news: line, newsSerial: 1, searching: true })
        wait(50)
        compare(spy.count, 1)
    }

    function test_without_the_permission_an_address_still_works() {
        const page = openPage([], {
            permission: {
                title: "Your organisation has to approve looking for sites",
                text: "Your files go on syncing.",
                primary: { text: "Copy a request for your administrator", action: "copySitesRequest",
                           busy: false },
                other: { text: "Check again", action: "checkSitesAgain", busy: false }, details: ""
            }
        })
        const stand = page.accounts
        const card = findChild(page, "sitesPermission")
        verify(card.visible)
        compare(card.Accessible.name, "Your organisation has to approve looking for sites")
        verify(input(page).enabled && input(page).activeFocus)
        keyClick(Qt.Key_Tab)
        verify(findChild(page, "sitesCheckAgain").activeFocus)
        keyClick(Qt.Key_Tab)
        verify(findChild(page, "sitesRequest").activeFocus)
        keyClick(Qt.Key_Return)
        compare(stand.asked, ["copySitesRequest"])
        keyClick(Qt.Key_Tab)
        verify(findChild(page, "cancelSetup").activeFocus)
        // Agreed to: the card goes, and the sites take its place.
        stand.sites = find({ state: { title: "", text: "Loading your sites…", spinner: true, button: null,
                                      details: "" } })
        verify(!card.visible)
        verify(findChild(page, "sitesState").visible)
    }

    function test_a_signed_out_account_leads_to_it() {
        const page = openPage([], {
            usable: false,
            state: { title: "", text: "Asya Drive isn't signed in to Contoso.", spinner: false,
                     button: { text: "Show account", action: "showOwner", busy: false }, details: "" }
        })
        verify(!input(page).enabled)
        const button = findChild(page, "sitesRetry")
        verify(button.activeFocus)
        keyClick(Qt.Key_Return)
        compare(page.accounts.asked, ["showOwner"])
    }

    function test_everything_fits_the_smallest_window_with_large_text() {
        Theme.textScale = 2
        const page = openPage(some())
        page.anchors.fill = undefined
        page.width = Theme.windowMinWidth - Theme.sidebarWidth
        page.height = Theme.windowMinHeight
        waitForRendering(page)
        const row = findChild(page, "site1")
        const button = findChild(page, "siteAdd1")
        verify(page.compact)
        // Under the text, and inside the row.
        const name = findChild(row, "siteName")
        verify(button.mapToItem(row, 0, 0).y >= name.mapToItem(row, 0, name.height).y)
        verify(button.mapToItem(row, button.width, button.height).x <= row.width)
        verify(button.mapToItem(row, 0, button.height).y <= row.height)
    }

    // ---- Its card in Settings ---------------------------------------------------------------

    function cardOf(more) {
        const nothing = { text: "", action: "", busy: false }
        const stand = createTemporaryObject(standComponent, testCase)
        const card = createTemporaryObject(libraryCardComponent, testCase, {
            accounts: stand,
            library: Object.assign({
                id: "m", name: "Marketing - Documents", identity: "SharePoint · Contoso",
                folder: "~/Contoso/Marketing - Documents", trashed: "", trash: "the trash",
                files: { title: "Download when you open them", line: "", stop: nothing,
                         button: { text: "Change…", action: "changeFiles", busy: false } }
            }, more)
        })
        verify(card)
        waitForRendering(card)
        return card
    }

    function test_the_card_of_a_library_does_what_belongs_to_it() {
        const card = cardOf({})
        compare(card.Accessible.name, "Marketing - Documents")
        for (const name of ["libraryOpenFolder", "libraryChooseFolders", "changeFiles", "stopLibrary"]) {
            const button = findChild(card, name)
            verify(button, name)
            mouseClick(button)
        }
        compare(card.accounts.asked, ["shown m", "open m", "choose m", "changeFiles m", "stopLibrary m"])
        // Several cards have the same buttons: each says whose it is.
        for (const name of ["libraryOpenFolder", "libraryChooseFolders", "stopLibrary"])
            verify(findChild(card, name).Accessible.name.includes("Marketing"), name)
    }

    function test_the_card_of_an_unfinished_library_can_only_be_stopped() {
        const nothing = { text: "", action: "", busy: false }
        const card = cardOf({ folder: "", files: { title: "", line: "", stop: nothing, button: nothing } })
        verify(!findChild(card, "libraryOpenFolder").visible)
        verify(!findChild(card, "libraryFiles").visible)
        verify(findChild(card, "stopLibrary").visible)
        card.focusLast(Qt.BacktabFocusReason)
        verify(findChild(card, "stopLibrary").activeFocus)
    }

    function test_a_card_outlives_its_library_for_a_moment() {
        const card = cardOf({})
        card.library = null
        compare(card.Accessible.name, "")
        verify(!findChild(card, "libraryOpenFolder").visible)
        compare(card.accounts.asked, ["shown m"])
    }

    // An account's card with the cards of these libraries below it.
    function accountCardOf(libraries) {
        const stand = createTemporaryObject(standComponent, testCase)
        const card = createTemporaryObject(accountCardComponent, testCase, {
            accounts: stand, accountId: "one", name: "Contoso", initial: "C", identity: "alex@contoso.com",
            storage: { figure: "", known: false, firstCheck: false, bar: false, filled: 0, tone: "muted",
                       valueText: "", state: "", note: "", inBin: "", freshness: "", retry: none, level: "" },
            clientId: "", givenName: "Contoso", nameError: "", folderPath: "~/OneDrive", trashed: "",
            trashName: "the trash", changesClient: false, googleClient: false,
            files: { title: "", line: "", stop: none, button: none }, libraries: libraries
        })
        verify(card)
        waitForRendering(card)
        return card
    }

    function belowIt(id, folder) {
        return { id: id, name: id + " - Documents", identity: "SharePoint · Contoso", folder: folder, trashed: "",
                 trash: "the trash", files: { title: "", line: "", stop: none, button: none } }
    }

    function test_the_cards_of_libraries_keep_the_keyboard_when_something_changes() {
        const card = accountCardOf([belowIt("a", "~/a"), belowIt("b", "~/b")])
        const second = findChild(card, "cardLibrary1")
        const stop = findChild(second, "stopLibrary")
        stop.forceActiveFocus(Qt.TabFocusReason)
        verify(stop.activeFocus)
        const asked = card.accounts.asked.length
        card.libraries = [belowIt("a", "~/a"), belowIt("b", "~/elsewhere")]
        compare(findChild(card, "cardLibrary1"), second)
        compare(findChild(second, "libraryFolder").text, "~/elsewhere")
        verify(stop.activeFocus)
        compare(card.accounts.asked.length, asked, "nothing is asked for again")
        // Another library in the same place asks for what it needs.
        card.libraries = [belowIt("a", "~/a"), belowIt("c", "~/c")]
        verify(card.accounts.asked.includes("shown c"))
        // The last one left, and the way back begins at the account.
        card.libraries = []
        tryVerify(() => findChild(card, "cardLibrary0") === null)
        card.focusLast(Qt.BacktabFocusReason)
        verify(findChild(card, "signOut").activeFocus)
    }

    // ---- The dialogs ------------------------------------------------------------------------

    // `DialogView::record` in app/src/accounts/view.rs.
    function asks(more) {
        return Object.assign({
            kind: "", question: 0, title: "", body: "", note: "", trouble: "", connections: false,
            redirectUri: "", command: "", builtIn: false, spinner: "",
            cancel: { text: "Cancel", action: "closeDialog", busy: false }, back: none, destructive: none,
            primary: none, danger: false, careful: false, report: false, details: "", diagnostics: null,
            place: "", tick: "", tickText: "", ticked: false, blocked: false, link: none, other: none,
            stayed: []
        }, more)
    }

    function deletes(question) {
        return asks({
            kind: "deleteForEveryone", question: question, title: "Delete 250 files for everyone?",
            body: "Everyone who uses Marketing loses them.", danger: true,
            primary: { text: "Delete for everyone", action: "confirmDeleteForEveryone", busy: false }
        })
    }

    function openDialog(record) {
        const stand = createTemporaryObject(standComponent, testCase)
        const dialog = createTemporaryObject(dialogComponent, testCase, { accounts: stand })
        verify(dialog)
        stand.dialog = record
        tryVerify(() => dialog.opened)
        return dialog
    }

    function test_deleting_for_everyone_begins_on_cancel() {
        const dialog = openDialog(deletes(1))
        const stand = dialog.accounts
        const cancel = findChild(dialog.contentItem, "dialogCancel")
        const primary = findChild(dialog.contentItem, "dialogPrimary")
        tryVerify(() => cancel.activeFocus)
        tryVerify(() => !dialog.guarded)
        compare(findChild(dialog.contentItem, "dialogTitle").text, "Delete 250 files for everyone?")
        // Enter is an answer only on the button that says it.
        keyClick(Qt.Key_Return)
        dialog.accepting()
        verify(!stand.asked.includes("confirmDeleteForEveryone"))
        primary.forceActiveFocus(Qt.TabFocusReason)
        keyClick(Qt.Key_Return)
        compare(stand.asked[stand.asked.length - 1], "confirmDeleteForEveryone")
    }

    function test_a_question_that_just_came_is_not_answered_by_an_older_press() {
        const dialog = openDialog(deletes(1))
        const stand = dialog.accounts
        const primary = findChild(dialog.contentItem, "dialogPrimary")
        tryVerify(() => !dialog.guarded)
        primary.forceActiveFocus(Qt.TabFocusReason)
        // Another stop is asked about in the same place.
        stand.dialog = deletes(2)
        verify(dialog.guarded)
        keyClick(Qt.Key_Return)
        mouseClick(primary)
        verify(!stand.asked.includes("confirmDeleteForEveryone"))
        tryVerify(() => !dialog.guarded)
        mouseClick(primary)
        verify(stand.asked.includes("confirmDeleteForEveryone"))
    }

    function test_stopping_a_library_begins_on_cancel() {
        const dialog = openDialog(asks({
            kind: "stopLibrary", question: 1, title: "Stop syncing Marketing - Documents?", careful: true,
            body: "Files that are online only leave this computer and stay in the library.",
            other: { text: "Download everything first…", action: "downloadFirst", busy: false },
            primary: { text: "Stop syncing", action: "confirmStopLibrary", busy: false }
        }))
        const stand = dialog.accounts
        const button = name => findChild(dialog.contentItem, name)
        tryVerify(() => button("dialogCancel").activeFocus)
        tryVerify(() => !dialog.guarded)
        dialog.accepting()
        verify(!stand.asked.includes("confirmStopLibrary"))
        // Nothing is deleted by it: it isn't red.
        verify(!button("dialogPrimary").danger)
        mouseClick(button("downloadFirst"))
        mouseClick(button("dialogPrimary"))
        compare(stand.asked, ["downloadFirst", "confirmStopLibrary"])
    }

    function test_why_a_library_is_only_read_leads_to_the_site() {
        const dialog = openDialog(asks({
            kind: "whyReadOnly", title: "Why Marketing - Documents is only read here",
            body: "This library wants files to be checked out before they are changed.",
            cancel: { text: "Close", action: "closeDialog", busy: false },
            other: { text: "Try again", action: "tryWriting", busy: false },
            primary: { text: "Open in the browser", action: "openSite", busy: false }
        }))
        const stand = dialog.accounts
        const primary = findChild(dialog.contentItem, "dialogPrimary")
        tryVerify(() => primary.activeFocus)
        keyClick(Qt.Key_Return)
        mouseClick(findChild(dialog.contentItem, "downloadFirst"))
        keyClick(Qt.Key_Escape)
        compare(stand.asked, ["openSite", "tryWriting", "closeDialog"])
    }

    function test_a_permission_is_waited_for_like_a_sign_in() {
        const dialog = openDialog(asks({ kind: "permission", title: "Allow uploads over 250 MB" }))
        const stand = dialog.accounts
        stand.signIn = Object.assign({}, stand.signIn, {
            stage: "waiting", title: "Continue in your browser", body: "Agree there, then come back."
        })
        verify(dialog.signingIn && !dialog.form)
        verify(findChild(dialog.contentItem, "dialogSignIn").visible)
        verify(!findChild(dialog.contentItem, "dialogBody").visible)
        tryVerify(() => findChild(dialog.contentItem, "dialogCancel").activeFocus)
        keyClick(Qt.Key_Escape)
        compare(stand.asked, ["closeDialog"])
    }

    // ---- A shortcut in the tree -------------------------------------------------------------

    function folderRecord(key, title, more) {
        return Object.assign({
            key: key, kind: "folder", title: title, text: "", spoken: "", figure: "", icon: "", mark: "checked",
            level: 0, opens: false, opened: false, busy: false, reason: "", button: none
        }, more)
    }

    function shortcutRecord(busy) {
        return folderRecord("folder short", "Plans", {
            kind: "other", mark: "", text: "In a SharePoint library",
            button: { text: "Sync this library…", action: "chooseFolders", busy: busy }
        })
    }

    function test_the_row_of_a_shortcut_waits_while_its_library_is_added() {
        const row = createTemporaryObject(folderRowComponent, testCase, { index: 0, entry: shortcutRecord(false) })
        const spy = createTemporaryObject(spyComponent, testCase, { target: row, signalName: "pressed" })
        waitForRendering(row)
        verify(findChild(row, "rowButton").visible && !findChild(row, "rowAdding").visible)
        mouseClick(findChild(row, "rowButton"))
        compare(spy.count, 1)
        row.entry = shortcutRecord(true)
        verify(!findChild(row, "rowButton").visible && findChild(row, "rowAdding").visible)
        row.press()
        compare(spy.count, 1)
        row.entry = shortcutRecord(false)
        row.press()
        compare(spy.count, 2)
    }

    // `ChooseView::record` in app/src/accounts/view.rs.
    function choosing(more) {
        const line = { text: "", look: "plain" }
        return Object.assign({
            caption: "Marketing - Documents", step: "", title: "Choose folders", body: "", progress: line,
            placeTitle: "", placeText: "", placeButton: none, placeWaits: false, loading: false,
            canSelect: true, canClear: true, foot: "", summary: line, more: [], note: line, noteButton: none,
            details: "", cancel: none, back: none, primary: { text: "Apply", action: "applyFolders", busy: false },
            canApply: false, held: false, newsSerial: 0, news: "", reachedSerial: 0, reached: ""
        }, more)
    }

    function test_the_folder_a_shortcut_leads_to_gets_the_keyboard_once() {
        const stand = createTemporaryObject(standComponent, testCase)
        stand.choose = choosing({})
        const rows = createTemporaryObject(folderRowsComponent, testCase)
        for (let i = 0; i < 60; ++i)
            rows.append({ entry: folderRecord("folder " + i, "Folder " + i) })
        const page = createTemporaryObject(choosePageComponent, testCase, { accounts: stand, rows: rows })
        verify(page)
        waitForRendering(page)
        page.land(Qt.OtherFocusReason)
        tryVerify(() => findChild(page, "row0").activeFocus)
        // It is said before its row is there.
        stand.choose = choosing({ reachedSerial: 1, reached: "folder deep" })
        wait(50)
        verify(findChild(page, "row0").activeFocus)
        rows.append({ entry: folderRecord("folder deep", "Deep", { level: 1 }) })
        stand.rowsChanged()
        tryVerify(() => findChild(page, "row60")?.activeFocus ?? false)
        // Who goes on from there stays where they are.
        keyClick(Qt.Key_Up)
        tryVerify(() => findChild(page, "row59").activeFocus)
        stand.choose = choosing({ reachedSerial: 1, reached: "folder deep", canApply: true })
        stand.rowsChanged()
        wait(50)
        verify(findChild(page, "row59").activeFocus)
    }

    // ---- The first page of its setup --------------------------------------------------------

    function setupOf(more) {
        const nothing = { text: "", action: "", busy: false }
        const line = { text: "", look: "plain" }
        return Object.assign({
            step: "Step 1 of 2", title: "Where should the files of this library go?",
            library: "Marketing - Documents", initial: "M", who: "With alex@contoso.com", kind: "",
            pathSerial: 1, path: "~/Contoso/Marketing - Documents", notice: "", result: line, space: line,
            command: "", retry: nothing, trouble: line, details: "", about: "About", note: "Note",
            files: null, choosing: false, held: false,
            cancel: { text: "Cancel setup", action: "cancelSetup", busy: false },
            another: { text: "Back", action: "useAnotherAccount", busy: false },
            start: { text: "Continue", action: "toFolders", busy: false }, canStart: true
        }, more)
    }

    function test_the_setup_names_the_library() {
        const stand = createTemporaryObject(settingUpComponent, testCase, { setup: setupOf({}) })
        const page = createTemporaryObject(folderPageComponent, testCase, { accounts: stand })
        verify(page)
        waitForRendering(page)
        compare(findChild(page, "library").text, "Marketing - Documents")
        compare(findChild(page, "folderTitle").text, "Where should the files of this library go?")
        compare(page.Accessible.name, "Step 1 of 2: Where should the files of this library go?")
        mouseClick(findChild(page, "anotherAccount"))
        compare(stand.asked, ["useAnotherAccount"])
        // An account has its letter, and no name of a library.
        stand.setup = setupOf({ library: "", title: "Where should your files go?" })
        verify(!findChild(page, "library").visible)
    }

    // ---- The card on a library's page -------------------------------------------------------

    function test_the_shared_card_says_who_is_concerned() {
        const card = createTemporaryObject(sharedComponent, testCase, { shared: null })
        verify(!card.visible)
        card.shared = {
            title: "For everyone on this site",
            text: "What you change or delete here changes for all of them.",
            open: { text: "Open in the browser", action: "openSite", busy: false },
            address: "https://contoso.sharepoint.com/sites/m",
            why: { text: "", action: "", busy: false }
        }
        verify(card.visible)
        compare(card.Accessible.name, "Shared library")
        const spy = createTemporaryObject(spyComponent, testCase, { target: card, signalName: "requested" })
        const open = findChild(card, "openSite")
        compare(open.Accessible.description, "https://contoso.sharepoint.com/sites/m")
        verify(!findChild(card, "whyReadOnly").visible)
        waitForRendering(card)
        mouseClick(open)
        compare(spy.signalArguments[0][0], "openSite")
        // Read-only, and without an address.
        card.shared = {
            title: "Files are only read here", text: "What you change stays on this computer.",
            open: { text: "", action: "", busy: false }, address: "",
            why: { text: "Why?", action: "whyReadOnly", busy: false }
        }
        verify(!open.visible)
        const why = findChild(card, "whyReadOnly")
        compare(why.Accessible.name, "Why files are only read here")
        waitForRendering(card)
        mouseClick(why)
        compare(spy.signalArguments[1][0], "whyReadOnly")
    }
}
