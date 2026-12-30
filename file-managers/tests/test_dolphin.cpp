// SPDX-License-Identifier: GPL-3.0-or-later
//
// The add-ons for Dolphin without Dolphin: called as KIO calls them, on files of the test's own whose
// attribute stands on the disk. No window opens. QAction needs a QGuiApplication all the same, which
// follows ASYA_DRIVE_TEST_SCREEN. A bus of the test's own carries the signal.
#include "actions.h"
#include "overlays.h"

#include <KFileItem>
#include <KFileItemListProperties>

#include <QAction>
#include <QApplication>
#include <QDBusConnection>
#include <QDBusMessage>
#include <QDir>
#include <QFile>
#include <QSignalSpy>
#include <QTest>

#include <atomic>
#include <cerrno>
#include <condition_variable>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <mutex>
#include <sys/xattr.h>
#include <unistd.h>

using namespace Qt::StringLiterals;
using namespace std::chrono_literals;

// The add-ons' questions go to test_state_read here (the build gives it that name): a file system
// that can be held up.
#undef ad_state_read
extern "C" AdState ad_state_read(const char *path);

static std::mutex gate;
static std::condition_variable gateOpened;
static bool gateClosed = false;

extern "C" AdState test_state_read(const char *path)
{
    {
        std::unique_lock lock(gate);
        gateOpened.wait(lock, [] {
            return !gateClosed;
        });
    }
    return ad_state_read(path);
}

/// Holds the file system up as long as it lives, also when a check fails.
class HeldUp
{
public:
    HeldUp()
    {
        const std::lock_guard lock(gate);
        gateClosed = true;
    }
    ~HeldUp()
    {
        end();
    }
    HeldUp(const HeldUp &) = delete;
    HeldUp &operator=(const HeldUp &) = delete;

    void end()
    {
        const std::lock_guard lock(gate);
        gateClosed = false;
        gateOpened.notify_all();
    }
};

static std::atomic<int> warnings = 0;
static std::atomic<bool> named = false;

static void countWarning(QtMsgType, const QMessageLogContext &context, const QString &message)
{
    if (context.category != nullptr && strcmp(context.category, "asya-drive.file-manager") == 0) {
        named = named || message.contains(u"not-told"_s) || !message.contains(u"status 2"_s);
        ++warnings;
    }
}

static const QString work = QString::fromUtf8(TEST_WORK);
static const QString drive = work + u"/drive"_s;

class TestDolphin : public QObject
{
    Q_OBJECT

private Q_SLOTS:
    void initTestCase()
    {
        QVERIFY(QDir().mkpath(drive));
        QFile mounts(QString::fromUtf8(ASYA_DRIVE_MOUNTS));
        QVERIFY(mounts.open(QIODevice::WriteOnly | QIODevice::Truncate));
        // It would have to be escaped.
        QVERIFY(!drive.contains(u' ') && !drive.contains(u'\\'));
        mounts.write("90 22 0:70 / " + QFile::encodeName(drive) + " rw - fuse.asya-drive asya-drive rw,user_id="
                     + QByteArray::number(getuid()) + ",group_id=0\n");
        mounts.close();
        qputenv("ASYA_DRIVE_FAKE_OUT", QFile::encodeName(work + u"/ran"_s));
    }

    void namesAsTheyAreOnTheDisk()
    {
        QCOMPARE(diskPath(u"/d/a b\n--ü"_s), QByteArray("/d/a b\n--\xc3\xbc"));
        // Qt lost the bytes: nobody may guess them.
        QCOMPARE(diskPath(QFile::decodeName("/d/\xff")), QByteArray());
        QCOMPARE(diskPath(u"/d/\uFFFD"_s), QByteArray());
        QCOMPARE(diskPath(QString(u"/d/"_s + QChar(0))), QByteArray());
        QCOMPARE(diskPath(QString()), QByteArray());
    }

    void marks_data()
    {
        QTest::addColumn<QByteArray>("state");
        QTest::addColumn<QStringList>("icons");
        QTest::newRow("online") << QByteArray("online no") << QStringList(u"emblem-asya-drive-online"_s);
        QTest::newRow("here") << QByteArray("here no") << QStringList(u"emblem-asya-drive-here"_s);
        QTest::newRow("kept") << QByteArray("here kept") << QStringList(u"emblem-asya-drive-kept"_s);
        QTest::newRow("coming") << QByteArray("downloading no") << QStringList(u"emblem-asya-drive-downloading"_s);
    }

    void marks()
    {
        QFETCH(QByteArray, state);
        QFETCH(QStringList, icons);
        const QUrl url = file(QString::fromLatin1(QTest::currentDataTag()), state);
        AsyaDriveOverlays overlays;
        QSignalSpy changed(&overlays, &KOverlayIconPlugin::overlaysChanged);
        // At once, and without the answer: it is called on the drawing thread.
        QCOMPARE(overlays.getOverlays(url), QStringList());
        QTRY_COMPARE(changed.count(), 1);
        QCOMPARE(changed.first().at(0).toUrl(), url);
        QCOMPARE(changed.first().at(1).toStringList(), icons);
        QCOMPARE(overlays.getOverlays(url), icons);
    }

    void noMarks()
    {
        AsyaDriveOverlays overlays;
        QSignalSpy changed(&overlays, &KOverlayIconPlugin::overlaysChanged);
        QCOMPARE(overlays.getOverlays(file(u"nothing"_s, {})), QStringList());
        QCOMPARE(overlays.getOverlays(file(u"own"_s, "not-synced no")), QStringList());
        QCOMPARE(overlays.getOverlays(QUrl::fromLocalFile(drive)), QStringList());
        QCOMPARE(overlays.getOverlays(QUrl::fromLocalFile(work + u"/beside"_s)), QStringList());
        QCOMPARE(overlays.getOverlays(QUrl(u"sftp://host/drive/a"_s)), QStringList());
        QCOMPARE(overlays.getOverlays(QUrl()), QStringList());
        // The one after them is answered, so they have been through.
        overlays.getOverlays(file(u"last"_s, "online no"));
        QTRY_COMPARE(changed.count(), 1);
        QCOMPARE(changed.first().at(0).toUrl().fileName(), u"last"_s);
    }

    void moreFilesThanAreRemembered()
    {
        AsyaDriveOverlays overlays;
        QSignalSpy changed(&overlays, &KOverlayIconPlugin::overlaysChanged);
        const QUrl last = file(u"many"_s, "online no");
        for (int i = 0; i < 12000; ++i) {
            overlays.getOverlays(QUrl::fromLocalFile(drive + u"/missing-%1"_s.arg(i)));
            QVERIFY(overlays.remembered() <= 5000);
        }
        overlays.getOverlays(last);
        QTRY_COMPARE(changed.count(), 1);
        QCOMPARE(changed.first().at(0).toUrl(), last);
    }

    /// The file system stops answering while Dolphin draws thousands of files, and comes back.
    void marksWhileHeldUp()
    {
        const QUrl known = file(u"held-up"_s, "online no");
        const QUrl last = file(u"held-up-last"_s, "online no");
        AsyaDriveOverlays overlays;
        QSignalSpy changed(&overlays, &KOverlayIconPlugin::overlaysChanged);
        overlays.getOverlays(known);
        QTRY_COMPARE(changed.count(), 1);
        HeldUp heldUp;
        QElapsedTimer clock;
        clock.start();
        for (int i = 0; i < 12000; ++i) {
            overlays.getOverlays(QUrl::fromLocalFile(drive + u"/missing-%1"_s.arg(i)));
        }
        // More than the reader takes: this one is refused, and asked for when it answers again.
        QCOMPARE(overlays.getOverlays(last), QStringList());
        QVERIFY(clock.elapsed() < 10000);
        QVERIFY(overlays.remembered() <= 5000);
        QCOMPARE(changed.count(), 1);
        heldUp.end();
        QTRY_COMPARE_WITH_TIMEOUT(changed.count(), 2, 20000);
        QCOMPARE(changed.last().at(0).toUrl(), last);
    }

    void aReaderTakesOnlySoMany()
    {
        HeldUp heldUp;
        Reader reader;
        QVERIFY(!reader.ask(QList<QByteArray>(Reader::mostAsked + 1, "/x")));
        QVERIFY(reader.ask(QList<QByteArray>(Reader::mostAsked, "/x")));
        // One of them at most is being asked and no longer waits.
        QVERIFY(!reader.ask({"/x", "/x"}));
        // Its end doesn't wait for the file system either.
    }

    void waitingForAnswers()
    {
        const QByteArray path = QFile::encodeName(file(u"waited-for"_s, "here no").toLocalFile());
        Reader reader;
        QSignalSpy answered(&reader, &Reader::answered);
        {
            HeldUp heldUp;
            QVERIFY(reader.ask({path}));
            QElapsedTimer clock;
            clock.start();
            QVERIFY(reader.waitFor(1, 50ms).isEmpty());
            QVERIFY(clock.elapsed() >= 49);
        }
        const QList<Answer> answers = reader.waitFor(1, 20s);
        QCOMPARE(answers.size(), 1);
        QCOMPARE(answers.first().path, path);
        QCOMPARE(answers.first().state.place, AD_PLACE_HERE);
        // Told once, not twice.
        QTest::qWait(100);
        QCOMPARE(answered.count(), 0);
    }

    void theSignal()
    {
        AsyaDriveOverlays overlays;
        const QUrl url = file(u"changing"_s, "online no");
        QSignalSpy changed(&overlays, &KOverlayIconPlugin::overlaysChanged);
        overlays.getOverlays(url);
        QTRY_COMPARE(changed.count(), 1);
        file(u"changing"_s, "here no");
        const auto signal = QDBusMessage::createSignal(QStringLiteral(AD_BUS_PATH), QStringLiteral(AD_BUS_INTERFACE), QStringLiteral(AD_BUS_SIGNAL))
            << u"account"_s;
        QVERIFY(QDBusConnection::sessionBus().send(signal));
        QTRY_COMPARE_WITH_TIMEOUT(changed.count(), 2, 20000);
        QCOMPARE(changed.last().at(1).toStringList(), QStringList(u"emblem-asya-drive-here"_s));
    }

    void endingWhileItAsks()
    {
        const HeldUp heldUp;
        for (int i = 0; i < 100; ++i) {
            AsyaDriveOverlays overlays;
            for (int j = 0; j < 50; ++j) {
                overlays.getOverlays(QUrl::fromLocalFile(drive + u"/missing-%1"_s.arg(j)));
            }
        }
        QCoreApplication::processEvents();
    }

    void menu_data()
    {
        QTest::addColumn<QList<QByteArray>>("states");
        QTest::addColumn<QStringList>("labels");
        const QString download = u"Download now"_s;
        const QString keep = u"Always keep on this device"_s;
        const QString freeUp = u"Free up space"_s;
        QTest::newRow("online") << QList<QByteArray>{"online no"} << QStringList{download, keep};
        QTest::newRow("here") << QList<QByteArray>{"here no"} << QStringList{keep, freeUp};
        QTest::newRow("kept") << QList<QByteArray>{"here kept"} << QStringList{u"Stop always keeping on this device"_s};
        QTest::newRow("within") << QList<QByteArray>{"here kept-by-folder"} << QStringList{u"Always kept with its folder"_s};
        QTest::newRow("both") << QList<QByteArray>{"online no", "here no"} << QStringList{download, keep, freeUp};
        QTest::newRow("nothing") << QList<QByteArray>{QByteArray()} << QStringList{};
    }

    void menu()
    {
        QFETCH(QList<QByteArray>, states);
        QFETCH(QStringList, labels);
        KFileItemList items;
        for (int i = 0; i < states.size(); ++i) {
            items.append(KFileItem(file(u"menu-%1"_s.arg(i), states.at(i))));
        }
        AsyaDriveActions plugin(nullptr);
        const QList<QAction *> actions = plugin.actions(KFileItemListProperties(items), nullptr);
        QTRY_COMPARE(shown(actions), labels);
        for (const QAction *action : actions) {
            QCOMPARE(action->isEnabled(), action->text() != QStringLiteral(AD_KEPT_BY_FOLDER_TEXT));
        }
    }

    /// Dolphin's selection mode makes its buttons at once: what is known by then has to be right.
    void menuFromWhatIsKnown()
    {
        const QUrl url = file(u"menu-known"_s, "here kept");
        const KFileItemListProperties selection(KFileItemList{KFileItem(url)});
        AsyaDriveActions plugin(nullptr);
        const QStringList labels{u"Stop always keeping on this device"_s};
        QTRY_COMPARE(shown(plugin.actions(selection, nullptr)), labels);
        const HeldUp heldUp;
        const QList<QAction *> actions = plugin.actions(selection, nullptr);
        QCOMPARE(actions.size(), 1);
        QCOMPARE(shown(actions), labels);
    }

    void menuWhileHeldUp()
    {
        const QUrl url = file(u"menu-held-up"_s, "online no");
        const KFileItemListProperties selection(KFileItemList{KFileItem(url)});
        HeldUp heldUp;
        AsyaDriveActions plugin(nullptr);
        QElapsedTimer clock;
        clock.start();
        const QList<QAction *> actions = plugin.actions(selection, nullptr);
        // 50 ms, and what a busy machine adds.
        QVERIFY(clock.elapsed() < 1000);
        // Nothing is known, so there is everything; it puts itself right when the answer comes.
        QCOMPARE(shown(actions), (QStringList{u"Download now"_s, u"Always keep on this device"_s, u"Free up space"_s}));
        heldUp.end();
        QTRY_COMPARE(shown(actions), (QStringList{u"Download now"_s, u"Always keep on this device"_s}));
    }

    void whatTheMenuRemembers()
    {
        KnownStates known;
        for (int i = 0; i < 3 * KnownStates::most; ++i) {
            known.remember(QList<Answer>{Answer{QByteArray::number(i), AdState{AD_PLACE_HERE, AD_KEEP_NO}}});
            QVERIFY(known.size() <= KnownStates::most);
        }
        const QByteArray last = QByteArray::number(3 * KnownStates::most - 1);
        QCOMPARE(known.of(last).place, AD_PLACE_HERE);
        known.forget({last});
        QCOMPARE(known.of(last).place, AD_PLACE_UNKNOWN);
        QCOMPARE(known.of("never").place, AD_PLACE_UNKNOWN);
    }

    void aProgramThatDoesNotUnderstand()
    {
        const QUrl url = file(u"not-told"_s, "online no");
        AsyaDriveActions plugin(nullptr);
        const QList<QAction *> actions = plugin.actions(KFileItemListProperties(KFileItemList{KFileItem(url)}), nullptr);
        QVERIFY(!actions.isEmpty());
        const QtMessageHandler before = qInstallMessageHandler(countWarning);
        qputenv("ASYA_DRIVE_FAKE_STATUS", "2");
        actions.first()->trigger();
        const bool came = QTest::qWaitFor([] {
            return warnings > 0;
        }, 10000);
        qunsetenv("ASYA_DRIVE_FAKE_STATUS");
        qInstallMessageHandler(before);
        QVERIFY(came);
        QVERIFY(!named);
    }

    void noMenu()
    {
        const KFileItem ours(file(u"ours"_s, "online no"));
        const KFileItem beside(QUrl::fromLocalFile(work + u"/beside"_s));
        AsyaDriveActions plugin(nullptr);
        QVERIFY(plugin.actions(KFileItemListProperties(KFileItemList{beside}), nullptr).isEmpty());
        QVERIFY(plugin.actions(KFileItemListProperties(KFileItemList{ours, beside}), nullptr).isEmpty());
        QVERIFY(plugin.actions(KFileItemListProperties(KFileItemList{KFileItem(QUrl::fromLocalFile(drive))}), nullptr).isEmpty());
        QVERIFY(plugin.actions(KFileItemListProperties(KFileItemList{KFileItem(QUrl::fromLocalFile(drive + u"/\uFFFD"_s))}), nullptr).isEmpty());
        QVERIFY(plugin.actions(KFileItemListProperties(KFileItemList()), nullptr).isEmpty());
        // The one before is gone with its entries.
        const QList<QAction *> first = plugin.actions(KFileItemListProperties(KFileItemList{ours}), nullptr);
        const QPointer<QAction> kept = first.first();
        plugin.actions(KFileItemListProperties(KFileItemList{ours}), nullptr);
        QVERIFY(kept.isNull());
    }

    void choosing()
    {
        const QUrl first = file(u"--stop\nü"_s, "online no");
        const QUrl second = file(u"second"_s, "online no");
        QFile::remove(work + u"/ran.paths"_s);
        {
            AsyaDriveActions plugin(nullptr);
            const QList<QAction *> actions =
                plugin.actions(KFileItemListProperties(KFileItemList{KFileItem(first), KFileItem(second)}), nullptr);
            QVERIFY(!actions.isEmpty());
            QCOMPARE(actions.first()->text(), u"Download now"_s);
            actions.first()->trigger();
            // What was chosen goes on when the menu is gone.
        }
        QTRY_VERIFY(QFile::exists(work + u"/ran.paths"_s));
        QFile arguments(work + u"/ran.args"_s);
        QVERIFY(arguments.open(QIODevice::ReadOnly));
        QCOMPARE(arguments.readAll(), QByteArray("download\n--from-file-manager\n"));
        QFile paths(work + u"/ran.paths"_s);
        QVERIFY(paths.open(QIODevice::ReadOnly));
        QCOMPARE(paths.readAll(), QFile::encodeName(first.toLocalFile()) + '\0' + QFile::encodeName(second.toLocalFile()) + '\0');
    }

private:
    /// A file on the disk with that attribute; without one when `state` is empty.
    static QUrl file(const QString &name, const QByteArray &state)
    {
        const QString path = drive + u'/' + name;
        QFile made(path);
        if (!made.open(QIODevice::WriteOnly)) {
            qFatal("cannot write in %s", qPrintable(drive));
        }
        made.close();
        const QByteArray bytes = QFile::encodeName(path);
        if (state.isEmpty()) {
            removexattr(bytes.constData(), AD_ATTRIBUTE);
        } else if (setxattr(bytes.constData(), AD_ATTRIBUTE, state.constData(), size_t(state.size()), 0) != 0) {
            qFatal("no user attributes in %s: %s", qPrintable(drive), strerror(errno));
        }
        return QUrl::fromLocalFile(path);
    }

    static QStringList shown(const QList<QAction *> &actions)
    {
        QStringList labels;
        for (const QAction *action : actions) {
            if (action->isVisible()) {
                labels.append(action->text());
            }
        }
        return labels;
    }
};

/// A session bus of the test's own; its process id, or 0.
static pid_t startBus()
{
    FILE *const started = popen("dbus-daemon --session --fork --print-address=1 --print-pid=1", "r");
    char address[512] = {};
    char number[32] = {};
    const bool told = started != nullptr && fgets(address, sizeof address, started) != nullptr
        && fgets(number, sizeof number, started) != nullptr;
    if (started != nullptr) {
        pclose(started);
    }
    if (!told) {
        return 0;
    }
    address[strcspn(address, "\n")] = '\0';
    setenv("DBUS_SESSION_BUS_ADDRESS", address, 1);
    return pid_t(atoi(number));
}

int main(int count, char **arguments)
{
    // The rule of every test here: hidden without the switch, on the desktop with it.
    const char *const screen = getenv("ASYA_DRIVE_TEST_SCREEN");
    if (screen == nullptr) {
        setenv("QT_QPA_PLATFORM", "offscreen", 1);
    } else if (strcmp(screen, "visible") != 0) {
        fputs("ASYA_DRIVE_TEST_SCREEN must be 'visible' or not set\n", stderr);
        return 2;
    }
    const pid_t bus = startBus();
    if (bus <= 0) {
        fputs("dbus-daemon did not start\n", stderr);
        return 2;
    }
    int status = 0;
    {
        QApplication application(count, arguments);
        TestDolphin test;
        status = QTest::qExec(&test, count, arguments);
    }
    kill(bus, SIGTERM);
    return status;
}

#include "test_dolphin.moc"
