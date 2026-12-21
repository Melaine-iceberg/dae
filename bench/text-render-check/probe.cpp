// Renders the same text fixture under one Qt Quick text render type so the
// two can be captured in alternating processes at a fixed DPR.
//
// The fixture uses the same application-font stack as `apps/dae`
// (`crates/dae-qt/cpp/window.h`): bundled Google Sans Flex + Google Sans Code
// with the platform CJK faces behind them. `--mode` selects:
//
//   qt            QQuickWindow::QtTextRendering (current shell default)
//   native        QQuickWindow::NativeTextRendering +
//                 QFont::PreferVerticalHinting on the application font
//   native-raw    QQuickWindow::NativeTextRendering with the default hinting
//
// The window is created only after the mode is installed: both switches are
// process-wide and must precede the first QQuickWindow.

#include <QFont>
#include <QFontDatabase>
#include <QGuiApplication>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickWindow>
#include <QDir>
#include <QFileInfo>
#include <QStringList>
#include <QUrl>
#include <cstdio>

#ifdef Q_OS_WIN
#include <windows.h>
#endif

namespace {

QString arg(const QStringList& args, const QString& name, const QString& fallback)
{
    const int index = args.indexOf(name);
    return index >= 0 && index + 1 < args.size() ? args.at(index + 1) : fallback;
}

} // namespace

int main(int argc, char** argv)
{
    QGuiApplication app(argc, argv);
    const QStringList args = QCoreApplication::arguments();
    const QString mode = arg(args, "--mode", QStringLiteral("qt"));
    const QString out = arg(args, "--out", QStringLiteral("out/text.png"));
    const QString qml = arg(args, "--qml", QStringLiteral("qml/main.qml"));

    // Resolve fonts relative to this probe's working directory (bench/…), so
    // `run.ps1` can invoke it from anywhere.
    const QString repoRoot = QDir::current().absoluteFilePath(QStringLiteral("../.."));
    const QString fontDir = QDir(repoRoot).absoluteFilePath(QStringLiteral("Assets/fonts"));
    for (const QString& name : { QStringLiteral("GoogleSansFlex.ttf"),
                                 QStringLiteral("GoogleSansCodeVF.ttf"),
                                 QStringLiteral("SymbolsNerdFontMono-Regular.ttf") }) {
        const QString path = QDir(fontDir).absoluteFilePath(name);
        if (QFontDatabase::addApplicationFont(path) < 0)
            std::fprintf(stderr, "text_probe: failed to load font %s\n", qPrintable(path));
    }

    QStringList families;
    families << QStringLiteral("Google Sans Flex");
    const LANGID language = GetUserDefaultUILanguage();
    switch (PRIMARYLANGID(language)) {
    case LANG_CHINESE:
        if (SUBLANGID(language) == SUBLANG_CHINESE_SIMPLIFIED
            || SUBLANGID(language) == SUBLANG_CHINESE_SINGAPORE)
            families << QStringLiteral("Microsoft YaHei UI") << QStringLiteral("Microsoft YaHei");
        else
            families << QStringLiteral("Microsoft JhengHei UI") << QStringLiteral("Microsoft JhengHei");
        break;
    case LANG_JAPANESE:
        families << QStringLiteral("Yu Gothic UI") << QStringLiteral("Yu Gothic");
        break;
    case LANG_KOREAN:
        families << QStringLiteral("Malgun Gothic");
        break;
    default:
        break;
    }
    families << QStringLiteral("Segoe UI Variable Text") << QStringLiteral("Segoe UI");

    QFont font = QGuiApplication::font();
    font.setFamilies(families);
    if (mode == QLatin1String("native"))
        font.setHintingPreference(QFont::PreferVerticalHinting);
    QGuiApplication::setFont(font);

    if (mode == QLatin1String("qt")) {
        QQuickWindow::setTextRenderType(QQuickWindow::QtTextRendering);
    } else if (mode == QLatin1String("native") || mode == QLatin1String("native-raw")) {
        QQuickWindow::setTextRenderType(QQuickWindow::NativeTextRendering);
    } else {
        std::fprintf(stderr, "text_probe: unknown mode %s\n", qPrintable(mode));
        return 2;
    }

    QQmlApplicationEngine engine;
    engine.rootContext()->setContextProperty(QStringLiteral("probeMode"), mode);
    engine.rootContext()->setContextProperty(QStringLiteral("probeOut"), out);
    engine.load(QUrl::fromLocalFile(QFileInfo(qml).absoluteFilePath()));
    if (engine.rootObjects().isEmpty())
        return 1;
    return app.exec();
}
