// SPDX-License-Identifier: GPL-3.0-or-later
#include "asya-drive/cpp/file_chooser.h"

#include "asya-drive/src/bridge/file_chooser.cxx.h"

#include <QtCore/QDir>
#include <QtCore/QHash>
#include <QtCore/QMetaObject>
#include <QtCore/QStandardPaths>
#include <QtCore/QUrl>
#include <QtGui/QGuiApplication>
#include <QtGui/QWindow>

#include <private/qguiapplication_p.h>
#include <qpa/qplatformdialoghelper.h>
#include <qpa/qplatformtheme.h>

#include <memory>
#include <utility>

namespace asya_drive {

namespace {

QString text(const rust::String& from)
{
    return QString::fromUtf8(from.data(), static_cast<qsizetype>(from.size()));
}

// One open chooser. It tells its end once, and goes.
class Chooser final : public QObject {
public:
    explicit Chooser(std::uint32_t id)
        : QObject(qGuiApp)
        , m_id(id)
    {
        open().insert(id, this);
    }

    ~Chooser() override
    {
        open().remove(m_id);
        // The system's dialog goes with its helper.
        if (m_helper)
            m_helper->hide();
    }

    // The choosers that are open, by their number; on the Qt thread only.
    static QHash<std::uint32_t, Chooser*>& open()
    {
        static QHash<std::uint32_t, Chooser*> choosers;
        return choosers;
    }

    void show(const ChooserQuestion& question)
    {
        QPlatformTheme* theme = QGuiApplicationPrivate::platformTheme();
        if (theme == nullptr || !theme->usePlatformNativeDialog(QPlatformTheme::FileDialog))
            return end(ChooserEnd::Failed);
        m_helper.reset(qobject_cast<QPlatformFileDialogHelper*>(
            theme->createPlatformDialogHelper(QPlatformTheme::FileDialog)));
        if (!m_helper)
            return end(ChooserEnd::Failed);
        m_helper->setOptions(options(question));
        connect(m_helper.get(), &QPlatformDialogHelper::accept, this, [this] {
            const QList<QUrl> files = m_helper->selectedFiles();
            if (files.isEmpty())
                return end(ChooserEnd::Failed);
            // One in each line: an encoded address has no line end in it.
            QByteArray addresses;
            for (const QUrl& file : files) {
                if (!addresses.isEmpty())
                    addresses.append('\n');
                addresses.append(file.toEncoded(QUrl::FullyEncoded));
            }
            end(ChooserEnd::Chosen, addresses);
        });
        connect(m_helper.get(), &QPlatformDialogHelper::reject, this,
                [this] { end(ChooserEnd::Closed); });
        QWindow* window = QGuiApplication::focusWindow();
        if (window == nullptr && !QGuiApplication::topLevelWindows().isEmpty())
            window = QGuiApplication::topLevelWindows().first();
        if (!m_helper->show(Qt::Dialog, Qt::WindowModal, window))
            end(ChooserEnd::Failed);
    }

private:
    static QSharedPointer<QFileDialogOptions> options(const ChooserQuestion& question)
    {
        const QString start = text(question.start);
        auto options = QFileDialogOptions::create();
        options->setWindowTitle(text(question.title));
        options->setLabelText(QFileDialogOptions::Accept, text(question.accept));
        switch (question.kind) {
        case ChooserKind::Folder:
            options->setAcceptMode(QFileDialogOptions::AcceptOpen);
            options->setFileMode(QFileDialogOptions::Directory);
            options->setOption(QFileDialogOptions::ShowDirsOnly);
            if (!start.isEmpty())
                options->setInitialDirectory(QUrl::fromLocalFile(start));
            break;
        case ChooserKind::Files:
            options->setAcceptMode(QFileDialogOptions::AcceptOpen);
            options->setFileMode(QFileDialogOptions::ExistingFiles);
            if (!start.isEmpty())
                options->setInitialDirectory(QUrl::fromLocalFile(start));
            break;
        case ChooserKind::File: {
            options->setAcceptMode(QFileDialogOptions::AcceptOpen);
            options->setFileMode(QFileDialogOptions::ExistingFile);
            QStringList filters;
            for (const rust::String& filter : question.filters)
                filters.append(text(filter));
            options->setNameFilters(filters);
            // Where browsers put what they download.
            options->setInitialDirectory(QUrl::fromLocalFile(
                QStandardPaths::writableLocation(QStandardPaths::DownloadLocation)));
            break;
        }
        default: {
            options->setAcceptMode(QFileDialogOptions::AcceptSave);
            options->setFileMode(QFileDialogOptions::AnyFile);
            const QDir documents(
                QStandardPaths::writableLocation(QStandardPaths::DocumentsLocation));
            options->setInitialDirectory(QUrl::fromLocalFile(documents.path()));
            options->setInitiallySelectedFiles({ QUrl::fromLocalFile(documents.filePath(start)) });
            break;
        }
        }
        return options;
    }

    void end(ChooserEnd how, const QByteArray& addresses = {})
    {
        if (std::exchange(m_ended, true))
            return;
        chooser_ended(m_id, how,
                      rust::Str(addresses.constData(), static_cast<std::size_t>(addresses.size())));
        // It may be the helper that called.
        deleteLater();
    }

    std::uint32_t m_id;
    bool m_ended = false;
    std::unique_ptr<QPlatformFileDialogHelper> m_helper;
};

} // namespace

bool post_chooser(ChooserQuestion question)
{
    QCoreApplication* application = QCoreApplication::instance();
    if (qobject_cast<QGuiApplication*>(application) == nullptr)
        return false;
    return QMetaObject::invokeMethod(
        application,
        [question = std::move(question)] { (new Chooser(question.id))->show(question); },
        Qt::QueuedConnection);
}

void post_close_chooser(std::uint32_t id)
{
    QCoreApplication* application = QCoreApplication::instance();
    if (application == nullptr)
        return;
    QMetaObject::invokeMethod(
        application, [id] { delete Chooser::open().value(id); }, Qt::QueuedConnection);
}

} // namespace asya_drive
