// SharePoint libraries (DESIGN §22) with made-up values: the rows below an account in the sidebar, the page that adds
// one, the card for the permission, and the card "Shared library". The background service has no calls for them yet;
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
        property var siteRows: null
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
        function pressSite(key) { asked = asked.concat(["press " + key]) }
        function sitesSeen(first, last) {}
    }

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
        stand.siteRows = rows
        stand.sites = find(more)
        const page = createTemporaryObject(pageComponent, testCase, { accounts: stand })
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
                     button: { text: "Show account", action: "showLibraryAccount", busy: false }, details: "" }
        })
        verify(!input(page).enabled)
        const button = findChild(page, "sitesRetry")
        verify(button.activeFocus)
        keyClick(Qt.Key_Return)
        compare(page.accounts.asked, ["showLibraryAccount"])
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
