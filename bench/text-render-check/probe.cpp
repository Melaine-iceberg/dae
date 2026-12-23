// Renders the same text fixture under one Qt Quick text render type so the
// two can be captured in alternating processes at a fixed DPR.
//
// The fixture uses the same application-font stack as `apps/dae`
// (`crates/dae-qt/cpp/window.h`): bundled Google Sans Flex + Google Sans Code
// with the platform CJK faces behind them. `--mode` selects:
//
//   qt            QQuickWindow::QtTextRendering (current shell default)
//   curve         QQuickWindow::CurveTextRendering (Qt 6.7+)
//   native        QQuickWindow::NativeTextRendering +
//                 QFont::PreferVerticalHinting on the application font
//   native-raw    QQuickWindow::NativeTextRendering with the default hinting
//
// `--alpha on|off` matches `apps/dae`'s `QQuickWindow::setDefaultAlphaBuffer(true)`
// + `color: "transparent"` surface (which gives the HWND `WS_EX_LAYERED` on
// Windows). `--theme light|dark` picks the background/ink palette.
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
#include <QTimer>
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
    const bool alpha = arg(args, "--alpha", QStringLiteral("on")) != QLatin1String("off");
    const QString theme = arg(args, "--theme", QStringLiteral("light"));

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
    QStringList han;
    QStringList kana;
    QStringList hangul;
    families << QStringLiteral("Google Sans Flex");
#ifdef Q_OS_WIN
    const LANGID language = GetUserDefaultUILanguage();
    const bool traditional = PRIMARYLANGID(language) == LANG_CHINESE
        && SUBLANGID(language) != SUBLANG_CHINESE_SIMPLIFIED
        && SUBLANGID(language) != SUBLANG_CHINESE_SINGAPORE;
    switch (PRIMARYLANGID(language)) {
    case LANG_CHINESE:
        if (!traditional)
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

    if (PRIMARYLANGID(language) == LANG_JAPANESE) {
        han << QStringLiteral("Yu Gothic UI") << QStringLiteral("Yu Gothic") << QStringLiteral("Microsoft YaHei UI");
    } else if (PRIMARYLANGID(language) == LANG_KOREAN) {
        han << QStringLiteral("Malgun Gothic") << QStringLiteral("Microsoft YaHei UI");
    } else if (traditional) {
        han << QStringLiteral("Microsoft JhengHei UI") << QStringLiteral("Microsoft JhengHei") << QStringLiteral("Microsoft YaHei UI");
    } else {
        han << QStringLiteral("Microsoft YaHei UI") << QStringLiteral("Microsoft YaHei") << QStringLiteral("Microsoft JhengHei UI");
    }
    kana << QStringLiteral("Yu Gothic UI") << QStringLiteral("Yu Gothic") << QStringLiteral("Meiryo UI");
    hangul << QStringLiteral("Malgun Gothic");
#endif
#if QT_VERSION >= QT_VERSION_CHECK(6, 8, 0)
    QFontDatabase::setApplicationFallbackFontFamilies(QChar::Script_Han, han);
    QFontDatabase::setApplicationFallbackFontFamilies(QChar::Script_Hiragana, kana);
    QFontDatabase::setApplicationFallbackFontFamilies(QChar::Script_Katakana, kana);
    QFontDatabase::setApplicationFallbackFontFamilies(QChar::Script_Hangul, hangul);
#endif

    QFont font = QGuiApplication::font();
    font.setFamilies(families);
    if (mode == QLatin1String("native"))
        font.setHintingPreference(QFont::PreferVerticalHinting);
    else
        font.setHintingPreference(QFont::PreferDefaultHinting);
    QGuiApplication::setFont(font);

    QQuickWindow::setDefaultAlphaBuffer(alpha);

    if (mode == QLatin1String("qt")) {
        QQuickWindow::setTextRenderType(QQuickWindow::QtTextRendering);
    } else if (mode == QLatin1String("curve")) {
        QQuickWindow::setTextRenderType(QQuickWindow::CurveTextRendering);
    } else if (mode == QLatin1String("native") || mode == QLatin1String("native-raw")) {
        QQuickWindow::setTextRenderType(QQuickWindow::NativeTextRendering);
    } else {
        std::fprintf(stderr, "text_probe: unknown mode %s\n", qPrintable(mode));
        return 2;
    }

    QQmlApplicationEngine engine;
    engine.rootContext()->setContextProperty(QStringLiteral("probeMode"), mode);
    engine.rootContext()->setContextProperty(QStringLiteral("probeOut"), out);
    engine.rootContext()->setContextProperty(QStringLiteral("probeAlpha"), alpha);
    engine.rootContext()->setContextProperty(QStringLiteral("probeTheme"), theme);
    engine.load(QUrl::fromLocalFile(QFileInfo(qml).absoluteFilePath()));
    if (engine.rootObjects().isEmpty())
        return 1;
#ifdef Q_OS_WIN
    if (auto* window = qobject_cast<QQuickWindow*>(engine.rootObjects().first())) {
        QTimer::singleShot(150, window, [window, mode, alpha] {
            const HWND hwnd = reinterpret_cast<HWND>(window->winId());
            const LONG_PTR exstyle = hwnd ? GetWindowLongPtrW(hwnd, GWL_EXSTYLE) : 0;
            const bool layered = (exstyle & WS_EX_LAYERED) != 0;
            std::fprintf(stderr,
                         "text_probe: mode=%s alpha=%d dpr=%.2f exstyle=0x%llx layered=%d\n",
                         qPrintable(mode), alpha ? 1 : 0, window->devicePixelRatio(),
                         static_cast<unsigned long long>(exstyle), layered ? 1 : 0);
            std::fflush(stderr);
        });
    }
#endif
    return app.exec();
}
