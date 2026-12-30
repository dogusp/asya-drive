// SPDX-License-Identifier: GPL-3.0-or-later
#include "asya-drive/cpp/desktop.h"

#include "asya-drive/src/bridge/desktop.cxx.h"

#include <QtCore/QDateTime>
#include <QtCore/QLocale>
#include <QtCore/QMimeData>
#include <QtCore/QTimeZone>
#include <QtGui/QClipboard>
#include <QtGui/QGuiApplication>

namespace asya_drive {

void copy_text(rust::Str text, bool secret)
{
    // `qGuiApp` casts without looking: the unit tests run with a QCoreApplication.
    if (qobject_cast<QGuiApplication*>(QCoreApplication::instance()) == nullptr)
        return;
    auto* data = new QMimeData; // The clipboard takes it.
    data->setText(QString::fromUtf8(text.data(), static_cast<qsizetype>(text.size())));
    if (secret) {
        // What each system's clipboard history and managers leave out.
#if defined(Q_OS_WIN)
        // The format is there or not; what is in it says nothing.
        data->setData(QStringLiteral("application/x-qt-windows-mime;value=\""
                                     "ExcludeClipboardContentFromMonitorProcessing\""),
                      QByteArrayLiteral("1"));
#elif defined(Q_OS_MACOS)
        data->setData(QStringLiteral("application/x-nspasteboard-concealed"), QByteArrayLiteral("1"));
#else
        data->setData(QStringLiteral("x-kde-passwordManagerHint"), QByteArrayLiteral("secret"));
#endif
    }
    QGuiApplication::clipboard()->setMimeData(data);
}

LocalParts local_parts(std::int64_t seconds)
{
    // Not Qt::LocalTime: on Windows that takes today's rules for every year.
    const QDateTime moment = QDateTime::fromSecsSinceEpoch(seconds, QTimeZone::systemTimeZone());
    const QDate date = moment.date();
    const QTime time = moment.time();
    return LocalParts { date.year(), date.month(), date.day(), time.hour(), time.minute() };
}

bool twelve_hour_clock()
{
    // "AP"/"Ap"/"ap"/"a" is the only use of the letter A in Qt's time formats, outside quotes.
    const QString format = QLocale::system().timeFormat(QLocale::ShortFormat);
    bool quoted = false;
    for (const QChar letter : format) {
        if (letter == QLatin1Char('\''))
            quoted = !quoted;
        else if (!quoted && letter.toLower() == QLatin1Char('a'))
            return true;
    }
    return false;
}

} // namespace asya_drive
