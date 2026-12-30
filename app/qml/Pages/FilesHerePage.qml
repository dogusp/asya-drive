// "Files on this computer" (DESIGN §20.5): for an account whose files download when they are opened, how much is
// here, what always is, and freeing space. The focus starts on the page's heading.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

FocusScope {
    id: page

    required property QtObject accounts
    // `FilesView` in app/src/accounts/view.rs.
    readonly property var files: accounts.files
    // How much of the page's bottom a toast covers.
    property real covered: 0
    // There is something to say of its files.
    readonly property bool known: files.known

    objectName: "filesPage"
    Accessible.role: Accessible.Pane
    Accessible.name: files.caption + ": Files on this computer"

    // Sent with every announcement, as it is made.
    signal announced(string text)

    function say(text) {
        page.Accessible.announce(text)
        page.announced(text)
    }

    property string saidTrouble

    Component.onCompleted: Qt.callLater(page.open)
    onFilesChanged: Qt.callLater(page.follow)

    function open() {
        // A page that was just taken away has no parent.
        if (page.parent)
            page.say(page.Accessible.name)
        page.follow()
    }

    // What went wrong is said once. The figures are not: they change with every file.
    function follow() {
        const trouble = [files.trouble, files.keptTrouble].filter(part => part).join(" ")
        if (page.parent && trouble !== "" && trouble !== saidTrouble)
            page.say(trouble)
        saidTrouble = trouble
    }

    function land(reason) {
        heading.byMouse = reason === Qt.MouseFocusReason
        heading.forceActiveFocus(reason)
        return true
    }

    function enter(reason) {
        land(reason)
    }

    function scrollPage(direction) {
        scroller.scrollPage(direction)
    }

    component Heading: Label {
        Layout.fillWidth: true
        Layout.topMargin: Theme.space2
        textStyle: Theme.Heading
        strong: true
        wrapMode: Text.Wrap
        Accessible.role: Accessible.Heading
    }

    component Description: Label {
        Layout.fillWidth: true
        visible: text !== ""
        textStyle: Theme.Caption
        color: Theme.muted
        wrapMode: Text.Wrap
    }

    component Act: ActionButton {
        onRequested: action => page.accounts.act(action)
    }

    PageHead {
        id: head

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        caption: page.files.caption
        raised: !scroller.atYBeginning
        onBackRequested: page.accounts.act("back")
    }

    ScrollArea {
        id: scroller

        objectName: "scroller"
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: head.bottom
        anchors.bottom: parent.bottom
        paddingTop: Theme.space3
        covered: page.covered

        Item {
            id: heading

            // Who comes with the mouse needs no ring around it.
            property bool byMouse: false
            readonly property bool visualFocus: activeFocus && !byMouse

            objectName: "heading"
            Layout.fillWidth: true
            implicitHeight: headingColumn.implicitHeight
            Accessible.role: Accessible.Heading
            Accessible.name: "Files on this computer"
            Accessible.description: about.words
            Accessible.focusable: true

            // Tab doesn't stop here, and Qt would go on from the start of the window instead of from this place.
            Keys.onTabPressed: heading.nextItemInFocusChain(true).forceActiveFocus(Qt.TabFocusReason)
            Keys.onBacktabPressed: heading.nextItemInFocusChain(false).forceActiveFocus(Qt.BacktabFocusReason)

            FocusRing {
                objectName: "headingRing"
                target: heading
            }

            ColumnLayout {
                id: headingColumn

                width: parent.width
                spacing: Theme.space2

                Label {
                    Layout.fillWidth: true
                    text: "Files on this computer"
                    textStyle: Theme.Title
                    wrapMode: Text.Wrap
                    Accessible.ignored: true
                }

                Label {
                    id: about

                    Layout.fillWidth: true
                    Layout.maximumWidth: Theme.scaled(Theme.paragraphWidth)
                    words: "Files download when you open them. Here you choose which ones are always here, "
                           + "and free up space."
                    color: Theme.textSoft
                    wrapMode: Text.Wrap
                    Accessible.ignored: true
                }
            }
        }

        Spinner {
            objectName: "filesLoading"
            visible: page.files.loading
            Accessible.ignored: false
            Accessible.role: Accessible.Indicator
            Accessible.name: "Reading what is on this computer"
        }

        Card {
            objectName: "filesUnavailable"
            Layout.fillWidth: true
            visible: page.files.trouble !== ""

            Label {
                Layout.fillWidth: true
                words: page.files.trouble
                wrapMode: Text.Wrap
            }

            Act {
                objectName: "readFiles"
                // Read by now: the keyboard goes back to where the page starts.
                onWantedChanged: if (!wanted && activeFocus) page.land(Qt.OtherFocusReason)
                Layout.alignment: Qt.AlignLeft
                spec: page.files.retry
            }
        }

        // ---- Space ----------------------------------------------------------------------

        Heading {
            visible: page.known
            text: "Space"
        }

        Card {
            Layout.fillWidth: true
            visible: page.known

            Label {
                objectName: "filesHere"
                Layout.fillWidth: true
                visible: text !== ""
                text: page.files.here
                textStyle: Theme.Heading
                strong: true
                tabular: true
                wrapMode: Text.Wrap
            }

            ProgressBar {
                objectName: "filesBar"
                Layout.fillWidth: true
                visible: page.files.hasShare
                name: "On this computer"
                description: page.files.shareText
                value: page.files.share
            }

            Label {
                objectName: "filesOnline"
                Layout.fillWidth: true
                visible: text !== ""
                text: page.files.online
                textStyle: Theme.Small
                tabular: true
                color: Theme.muted
                wrapMode: Text.Wrap
            }

            Flow {
                Layout.fillWidth: true
                spacing: Theme.space3

                Label {
                    objectName: "filesFree"
                    width: Math.min(implicitWidth, parent.width)
                    height: Math.max(implicitHeight, Theme.pointerTarget)
                    visible: text !== ""
                    text: page.files.free
                    textStyle: Theme.Small
                    tabular: true
                    color: Theme.muted
                    wrapMode: Text.Wrap
                }

                LinkButton {
                    objectName: "changeHow"
                    width: Math.min(implicitWidth, parent.width)
                    text: "Change how files are kept"
                    onClicked: page.accounts.act("changeHow")
                }
            }
        }

        // ---- Always kept ------------------------------------------------------------------

        Heading {
            visible: page.known
            text: "Always keep on this device"
        }

        Description {
            visible: page.known
            words: "These open without the internet, and new versions download by themselves."
        }

        Card {
            Layout.fillWidth: true
            visible: page.known

            Label {
                objectName: "keptEmpty"
                Layout.fillWidth: true
                visible: page.files.keptKnown && page.files.kept.length === 0
                words: "Nothing yet. Add what you need without the internet, for a journey for example."
                color: Theme.muted
                wrapMode: Text.Wrap
            }

            Spinner {
                visible: !page.files.keptKnown && page.files.keptTrouble === ""
                size: Theme.spinnerSmall
                Accessible.ignored: false
                Accessible.role: Accessible.Indicator
                Accessible.name: "Reading what is always kept"
            }

            Label {
                objectName: "keptTrouble"
                Layout.fillWidth: true
                visible: text !== ""
                words: page.files.keptTrouble
                color: Theme.danger
                wrapMode: Text.Wrap
            }

            Act {
                objectName: "readKept"
                Layout.alignment: Qt.AlignLeft
                visible: wanted && needed
                spec: page.files.retry

                readonly property bool needed: page.files.keptTrouble !== ""

                onNeededChanged: if (!needed && activeFocus) addFolder.forceActiveFocus(Qt.OtherFocusReason)
            }

            KeptList {
                Layout.fillWidth: true
                visible: count > 0
                kept: page.files.kept
                onStopRequested: key => page.accounts.stopKeeping(key)
                onEmptied: reason => addFolder.forceActiveFocus(reason)
            }

            Act {
                objectName: "moreKept"
                onWantedChanged: if (!wanted && activeFocus) addFolder.forceActiveFocus(Qt.OtherFocusReason)
                Layout.alignment: Qt.AlignLeft
                variant: Button.Quiet
                spec: page.files.more
            }

            Flow {
                Layout.fillWidth: true
                Layout.topMargin: Theme.space2
                spacing: Theme.space2

                Act {
                    id: addFolder

                    objectName: "keepFolder"
                    description: "Always keep on this device"
                    spec: page.files.keepFolder
                }

                Act {
                    objectName: "keepFiles"
                    description: "Always keep on this device"
                    spec: page.files.keepFiles
                }
            }
        }

        // ---- Freeing space ------------------------------------------------------------------

        Heading {
            visible: page.known
            text: "Free up space"
        }

        Description {
            objectName: "aboutFreeing"
            visible: page.known
            words: page.files.aboutFreeing
        }

        Card {
            Layout.fillWidth: true
            visible: page.known

            GridLayout {
                readonly property bool narrow: width < Theme.scaled(Theme.flowWidth)

                Layout.fillWidth: true
                columns: narrow ? 1 : 2
                columnSpacing: Theme.space5
                rowSpacing: Theme.space2

                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 0

                    Label {
                        Layout.fillWidth: true
                        text: "Everything that isn't always kept"
                        strong: true
                        wrapMode: Text.Wrap
                    }

                    Description {
                        objectName: "freeable"
                        text: page.files.freeable
                    }
                }

                Act {
                    objectName: "freeAll"
                    // While space is being freed it is busy, not off: the keyboard stays on it.
                    enabled: page.files.canFree || (page.files.freeAll?.busy ?? false)
                    description: "Everything that isn't always kept. " + page.files.freeable
                    spec: page.files.freeAll
                }
            }

            Rectangle {
                Layout.fillWidth: true
                implicitHeight: Theme.lineWidth
                color: Theme.divider
            }

            GridLayout {
                readonly property bool narrow: width < Theme.scaled(Theme.flowWidth)

                Layout.fillWidth: true
                columns: narrow ? 1 : 2
                columnSpacing: Theme.space5
                rowSpacing: Theme.space2

                Label {
                    Layout.fillWidth: true
                    text: "Only some of it"
                    strong: true
                    wrapMode: Text.Wrap
                }

                // Large words wrap, one button under the other.
                Flow {
                    // Both beside each other; a pixel more, as the layout rounds.
                    readonly property real wide: freeFolder.implicitWidth + spacing + freeFiles.implicitWidth

                    Layout.fillWidth: parent.narrow
                    Layout.preferredWidth: Math.ceil(wide) + 1
                    spacing: Theme.space2

                    Act {
                        id: freeFolder

                        objectName: "freeFolder"
                        description: "Free up space"
                        spec: page.files.freeFolder
                    }

                    Act {
                        id: freeFiles

                        objectName: "freeFiles"
                        description: "Free up space"
                        spec: page.files.freeFiles
                    }
                }
            }
        }

        Description {
            objectName: "filesElsewhere"
            visible: page.known && text !== ""
            words: page.files.elsewhere
        }
    }
}
