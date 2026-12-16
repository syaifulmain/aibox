#include "test_helpers.h"

#include <QByteArray>
#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFont>
#include <QGuiApplication>
#include <QImage>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonValue>
#include <QKeyEvent>
#include <QMetaMethod>
#include <QMetaObject>
#include <QMetaType>
#include <QMouseEvent>
#include <QMutex>
#include <QQmlApplicationEngine>
#include <QQuickItem>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QString>
#include <QStringList>
#include <QUrl>
#include <QVariant>
#include <qpa/qwindowsysteminterface.h>

#include <algorithm>
#include <cmath>
#include <cstring>
#include <memory>
#include <vector>

#include "aibox-app/src/qt_backend.cxxqt.h"
#include "aibox-app/src/qt_theme.cxxqt.h"
#include "aibox-app/src/qt_translator.cxxqt.h"
#include "qml_helpers.h"
#include "qml_test_scenarios.h"
#include "qml_test_support.h"
#include "translator_shim.h"

namespace {

using namespace qmltest;

std::unique_ptr<QGuiApplication> g_test_app;
int g_argc = 1;
char g_prog_name[] = "aibox_test";
char *g_argv[] = {g_prog_name, nullptr};

QMutex g_msg_mutex;
QStringList g_collected_warnings;

void test_message_handler(QtMsgType type, const QMessageLogContext &ctx, const QString &msg) {
    if (type == QtWarningMsg || type == QtCriticalMsg || type == QtFatalMsg) {
        const QString loc = ctx.file
            ? QStringLiteral("%1:%2: ").arg(QString::fromUtf8(ctx.file)).arg(ctx.line)
            : QString();
        QMutexLocker locker(&g_msg_mutex);
        g_collected_warnings.append(loc + msg);
    }
}

int copy_to_buf(const QString &text, char *buf, int buf_len) {
    const QByteArray utf8 = text.toUtf8();
    if (buf && buf_len > 0) {
        const int n = std::min(static_cast<int>(utf8.size()), buf_len - 1);
        if (n > 0)
            std::memcpy(buf, utf8.constData(), static_cast<size_t>(n));
        buf[n] = '\0';
    }
    return static_cast<int>(utf8.size());
}

QByteArray compact_json(const QJsonObject &object) {
    return QJsonDocument(object).toJson(QJsonDocument::Compact);
}

int write_invoke_error(const QString &error, char *buf, int buf_len) {
    QJsonObject envelope;
    envelope.insert(QStringLiteral("ok"), false);
    envelope.insert(QStringLiteral("error"), error);
    copy_to_buf(QString::fromUtf8(compact_json(envelope)), buf, buf_len);
    return 1;
}

int write_invoke_value(const QJsonValue &value, char *buf, int buf_len) {
    QJsonObject envelope;
    envelope.insert(QStringLiteral("ok"), true);
    envelope.insert(QStringLiteral("value"), value);
    copy_to_buf(QString::fromUtf8(compact_json(envelope)), buf, buf_len);
    return 0;
}

/// Maps one JSON argument onto a `QMetaMethod` parameter type. Only the types
/// the Backend surface declares are supported; anything else fails loudly so a
/// new invokable signature cannot be silently skipped.
bool json_arg_to_variant(const QJsonValue &value, const QByteArray &type, QVariant &out, QString &error) {
    if (type == "QString") {
        if (!value.isString()) {
            error = QStringLiteral("expected a string for parameter type QString");
            return false;
        }
        out = QVariant(value.toString());
    } else if (type == "int" || type == "qint32" || type.endsWith("int32_t")) {
        if (!value.isDouble()) {
            error = QStringLiteral("expected a number for parameter type int");
            return false;
        }
        out = QVariant(value.toInt());
    } else if (type == "bool") {
        if (!value.isBool()) {
            error = QStringLiteral("expected a boolean for parameter type bool");
            return false;
        }
        out = QVariant(value.toBool());
    } else if (type == "QStringList") {
        if (!value.isArray()) {
            error = QStringLiteral("expected an array for parameter type QStringList");
            return false;
        }
        QStringList list;
        for (const QJsonValue &item : value.toArray()) {
            if (!item.isString()) {
                error = QStringLiteral("QStringList entries must be strings");
                return false;
            }
            list.append(item.toString());
        }
        out = QVariant(list);
    } else if (type == "QUrl") {
        if (!value.isString()) {
            error = QStringLiteral("expected a string for parameter type QUrl");
            return false;
        }
        out = QVariant(QUrl(value.toString()));
    } else if (type == "double" || type == "qreal") {
        if (!value.isDouble()) {
            error = QStringLiteral("expected a number for parameter type double");
            return false;
        }
        out = QVariant(value.toDouble());
    } else if (type == "QVariant") {
        out = value.toVariant();
    } else {
        error = QStringLiteral("unsupported parameter type '%1'").arg(QString::fromLatin1(type));
        return false;
    }
    return true;
}

QJsonValue variant_to_json(const QVariant &value) {
    if (value.userType() == QMetaType::QString)
        return QJsonValue(value.toString());
    if (value.userType() == QMetaType::QUrl)
        return QJsonValue(value.toUrl().toString());
    return QJsonValue::fromVariant(value);
}

/// cxx-qt spells `i32` as `::std::int32_t` in the meta-object signature, which
/// `QMetaType` does not know by that name. Map it to the canonical type name
/// that resolves to the same meta type id.
QByteArray canonical_meta_type(const QByteArray &type) {
    if (type == "int" || type == "qint32" || type.endsWith("int32_t"))
        return QByteArrayLiteral("int");
    if (type.endsWith("qreal") || type == "double")
        return QByteArrayLiteral("double");
    return type;
}

QUrl gallery_qml_url() {
    if (QFile::exists(QStringLiteral(":/dev/ComponentGallery.qml")))
        return QUrl(QStringLiteral("qrc:/dev/ComponentGallery.qml"));
#ifdef AIBOX_SOURCE_DIR
    return QUrl::fromLocalFile(QStringLiteral(AIBOX_SOURCE_DIR)
                               + QStringLiteral("/src/qml/dev/ComponentGallery.qml"));
#else
    return QUrl(QStringLiteral("qrc:/dev/ComponentGallery.qml"));
#endif
}

} // namespace

extern "C" {

void aibox_test_init_gui_app(void) {
    if (QCoreApplication::instance() != nullptr)
        return;
    if (qEnvironmentVariableIsEmpty("QT_QPA_PLATFORM"))
        qputenv("QT_QPA_PLATFORM", "offscreen");
    // Screenshot baselines must not depend on the developer's desktop theme,
    // scale factor, or fontconfig default family. The visual job runs on a
    // clean container, and these overrides make a local run match it.
    qunsetenv("QT_QPA_PLATFORMTHEME");
    qputenv("QT_SCALE_FACTOR", "1");
    qputenv("QT_FONT_DPI", "96");
    g_test_app = std::make_unique<QGuiApplication>(g_argc, g_argv);
    g_test_app->setApplicationName(QStringLiteral("aibox"));
    QFont defaultFont(QStringLiteral("Adwaita Sans"));
    defaultFont.setPixelSize(12);
    g_test_app->setFont(defaultFont);
    QQuickStyle::setStyle(QStringLiteral("Material"));
}

void aibox_test_shutdown_gui_app(void) {
    g_test_app.reset();
}

void aibox_test_process_events(int max_ms) {
    QCoreApplication::processEvents(QEventLoop::AllEvents, max_ms);
}

void *aibox_test_backend_new(void) {
    return new Backend();
}

void aibox_test_backend_free(void *ptr) {
    delete static_cast<Backend *>(ptr);
}

void aibox_test_backend_configure(void *ptr, const char *path, bool project_mode) {
    auto *b = static_cast<Backend *>(ptr);
    b->configure(QString::fromUtf8(path), project_mode);
}

int aibox_test_backend_count(void *ptr) {
    auto *b = static_cast<Backend *>(ptr);
    return b->getCount();
}

int aibox_test_backend_primary_action_with_spy(void *ptr) {
    auto *b = static_cast<Backend *>(ptr);
    int fired = 0;
    const QMetaObject::Connection conn =
        QObject::connect(b, &Backend::countChanged, b, [&fired]() { ++fired; });
    b->primaryAction();
    QObject::disconnect(conn);
    return fired;
}

int aibox_test_backend_enable_file_access(void *ptr, const char *name, char *buf, int buf_len) {
    auto *b = static_cast<Backend *>(ptr);
    const QString err = b->enableFileAccess(QString::fromUtf8(name));
    return copy_to_buf(err, buf, buf_len);
}

void aibox_test_backend_disable_file_access(void *ptr, const char *name) {
    auto *b = static_cast<Backend *>(ptr);
    b->disableFileAccess(QString::fromUtf8(name));
}

void aibox_test_backend_open_file_access(void *ptr, const char *name) {
    auto *b = static_cast<Backend *>(ptr);
    b->openFileAccess(QString::fromUtf8(name));
}

bool aibox_test_backend_busy(void *ptr) {
    auto *b = static_cast<Backend *>(ptr);
    return b->getBusy();
}

bool aibox_test_backend_selected_env_empty(void *ptr) {
    auto *b = static_cast<Backend *>(ptr);
    return b->selected_environment().isEmpty();
}

int aibox_test_backend_env_count(void *ptr) {
    auto *b = static_cast<Backend *>(ptr);
    return static_cast<int>(b->getEnvironments().size());
}

void aibox_test_backend_enter_environment(void *ptr, const char *name) {
    auto *b = static_cast<Backend *>(ptr);
    b->enterEnvironment(QString::fromUtf8(name));
}

int aibox_test_backend_environments_json(void *ptr, char *buf, int buf_len) {
    auto *b = static_cast<Backend *>(ptr);
    const QJsonArray arr = QJsonArray::fromVariantList(b->getEnvironments());
    const QString json = QString::fromUtf8(QJsonDocument(arr).toJson(QJsonDocument::Compact));
    return copy_to_buf(json, buf, buf_len);
}

int aibox_test_backend_selected_env_json(void *ptr, char *buf, int buf_len) {
    auto *b = static_cast<Backend *>(ptr);
    const QJsonObject obj = QJsonObject::fromVariantMap(b->selected_environment());
    const QString json = QString::fromUtf8(QJsonDocument(obj).toJson(QJsonDocument::Compact));
    return copy_to_buf(json, buf, buf_len);
}

void aibox_test_backend_refresh(void *ptr) {
    auto *b = static_cast<Backend *>(ptr);
    b->refresh();
}

int aibox_test_backend_invoke(void *ptr, const char *method_name, const char *args_json, char *buf, int buf_len) {
    auto *b = static_cast<Backend *>(ptr);
    if (!b || !method_name)
        return write_invoke_error(QStringLiteral("missing backend or method name"), buf, buf_len);

    const QByteArray payload =
        (args_json && args_json[0] != '\0') ? QByteArray(args_json) : QByteArrayLiteral("[]");
    QJsonParseError parse_error{};
    const QJsonDocument document = QJsonDocument::fromJson(payload, &parse_error);
    if (parse_error.error != QJsonParseError::NoError || !document.isArray()) {
        return write_invoke_error(
            QStringLiteral("arguments must be a JSON array: %1").arg(parse_error.errorString()),
            buf,
            buf_len);
    }
    const QJsonArray arguments = document.array();

    const QMetaObject *meta = b->metaObject();
    QMetaMethod method;
    bool found = false;
    for (int index = 0; index < meta->methodCount(); ++index) {
        const QMetaMethod candidate = meta->method(index);
        if (candidate.name() != method_name)
            continue;
        const QMetaMethod::MethodType type = candidate.methodType();
        if (type == QMetaMethod::Signal || type == QMetaMethod::Constructor)
            continue;
        if (candidate.parameterCount() != arguments.size())
            continue;
        method = candidate;
        found = true;
        break;
    }
    if (!found) {
        return write_invoke_error(
            QStringLiteral("no invokable '%1' with %2 argument(s)")
                .arg(QString::fromUtf8(method_name))
                .arg(arguments.size()),
            buf,
            buf_len);
    }

    QVariantList values;
    values.reserve(arguments.size());
    const QList<QByteArray> parameter_types = method.parameterTypes();
    for (int index = 0; index < arguments.size(); ++index) {
        QVariant value;
        QString error;
        if (!json_arg_to_variant(arguments.at(index), parameter_types.at(index), value, error))
            return write_invoke_error(error, buf, buf_len);
        values.append(value);
    }

    const QByteArray return_type = method.typeName();
    const bool returns_value = !return_type.isEmpty() && return_type != "void";
    const QByteArray canonical_return = canonical_meta_type(return_type);
    QVariant return_value;
    if (returns_value) {
        const QMetaType meta_type = QMetaType::fromName(canonical_return);
        if (!meta_type.isValid()) {
            return write_invoke_error(
                QStringLiteral("unsupported return type '%1'").arg(QString::fromLatin1(return_type)),
                buf,
                buf_len);
        }
        return_value = QVariant(meta_type);
    }

    // `QMetaMethod::invoke` is capped at ten arguments and rejects cxx-qt's
    // `::std::int32_t` spelling, so dispatch through `metacall`, which has no
    // argument cap and uses the meta type ids moc already registered. The
    // method and every argument type were matched above, so the call cannot
    // fail for an argument mismatch.
    std::vector<void *> argv;
    argv.reserve(static_cast<size_t>(values.size()) + 1);
    argv.push_back(returns_value ? return_value.data() : nullptr);
    for (QVariant &value : values)
        argv.push_back(value.data());
    QMetaObject::metacall(b, QMetaObject::InvokeMetaMethod, method.methodIndex(), argv.data());

    return write_invoke_value(
        returns_value ? variant_to_json(return_value) : QJsonValue(QJsonValue::Null), buf, buf_len);
}

int aibox_test_backend_property(void *ptr, const char *name, char *buf, int buf_len) {
    auto *b = static_cast<Backend *>(ptr);
    if (!b || !name)
        return write_invoke_error(QStringLiteral("missing backend or property name"), buf, buf_len);
    const QVariant value = b->property(name);
    if (!value.isValid()) {
        return write_invoke_error(
            QStringLiteral("no property '%1'").arg(QString::fromUtf8(name)), buf, buf_len);
    }
    return write_invoke_value(variant_to_json(value), buf, buf_len);
}

struct BackendEnvsChangedSpy {
    int count = 0;
    QMetaObject::Connection conn;
};

void *aibox_test_backend_environments_spy_new(void *ptr) {
    auto *b = static_cast<Backend *>(ptr);
    auto *spy = new BackendEnvsChangedSpy();
    spy->conn = QObject::connect(b, &Backend::environmentsChanged, b, [spy]() { ++spy->count; });
    return spy;
}

int aibox_test_backend_environments_spy_count(void *spy) {
    return static_cast<BackendEnvsChangedSpy *>(spy)->count;
}

void aibox_test_backend_environments_spy_free(void *spy) {
    auto *s = static_cast<BackendEnvsChangedSpy *>(spy);
    QObject::disconnect(s->conn);
    delete s;
}

struct SelectedIndexChangedSpy {
    int count = 0;
    QMetaObject::Connection conn;
};

void *aibox_test_backend_selected_index_spy_new(void *ptr) {
    auto *b = static_cast<Backend *>(ptr);
    auto *spy = new SelectedIndexChangedSpy();
    spy->conn = QObject::connect(b, &Backend::selectedIndexChanged, b, [spy]() { ++spy->count; });
    return spy;
}

int aibox_test_backend_selected_index_spy_count(void *spy) {
    return static_cast<SelectedIndexChangedSpy *>(spy)->count;
}

void aibox_test_backend_selected_index_spy_free(void *spy) {
    auto *s = static_cast<SelectedIndexChangedSpy *>(spy);
    QObject::disconnect(s->conn);
    delete s;
}

void *aibox_test_theme_new(void) {
    return new Theme();
}

void aibox_test_theme_free(void *ptr) {
    delete static_cast<Theme *>(ptr);
}

void aibox_test_theme_configure(void *ptr, const char *dir) {
    auto *t = static_cast<Theme *>(ptr);
    t->configure(QString::fromUtf8(dir ? dir : ""), QString());
}

bool aibox_test_theme_is_dark(void *ptr) {
    auto *t = static_cast<Theme *>(ptr);
    return t->getIsDark();
}

int aibox_test_theme_string_prop(void *ptr, const char *prop_name, char *buf, int buf_len) {
    auto *t = static_cast<Theme *>(ptr);
    const QVariant val = t->property(prop_name);
    return copy_to_buf(val.toString(), buf, buf_len);
}

struct ThemeChangedSpy {
    int count = 0;
    QMetaObject::Connection conn;
};

void *aibox_test_theme_spy_new(void *ptr) {
    auto *t = static_cast<Theme *>(ptr);
    auto *spy = new ThemeChangedSpy();
    spy->conn = QObject::connect(t, &Theme::changed, t, [spy]() { ++spy->count; });
    return spy;
}

int aibox_test_theme_spy_count(void *spy) {
    return static_cast<ThemeChangedSpy *>(spy)->count;
}

void aibox_test_theme_spy_free(void *spy) {
    auto *s = static_cast<ThemeChangedSpy *>(spy);
    QObject::disconnect(s->conn);
    delete s;
}

// Test-only probes: exercise the real TranslatorState catalog without QML.
void *aibox_test_translator_new(void) {
    return new TranslatorState();
}

void aibox_test_translator_free(void *ptr) {
    delete static_cast<TranslatorState *>(ptr);
}

void aibox_test_translator_configure(void *ptr, const char *language_file, const char *catalog_directory) {
    auto *state = static_cast<TranslatorState *>(ptr);
    state->configure(QString::fromUtf8(language_file ? language_file : ""),
                     QString::fromUtf8(catalog_directory ? catalog_directory : ""));
}

int aibox_test_translator_language(void *ptr, char *buf, int buf_len) {
    auto *state = static_cast<TranslatorState *>(ptr);
    return copy_to_buf(state->getLanguage(), buf, buf_len);
}

bool aibox_test_translator_is_empty(void *ptr) {
    TranslatorShim shim(static_cast<TranslatorState *>(ptr));
    return shim.isEmpty();
}

int aibox_test_translator_translate(void *ptr, const char *source_text, int n, char *buf, int buf_len) {
    TranslatorShim shim(static_cast<TranslatorState *>(ptr));
    const QString translated = shim.translate(
        nullptr, source_text ? source_text : "", nullptr, n);
    QJsonObject result;
    result.insert(QStringLiteral("found"), !translated.isNull());
    result.insert(QStringLiteral("text"), translated);
    return copy_to_buf(
        QString::fromUtf8(compact_json(result)), buf, buf_len);
}

int aibox_test_qml_smoke(char *err_buf, int err_buf_len) {
    return aibox_test_qml_smoke_with_theme(nullptr, err_buf, err_buf_len);
}

int aibox_test_qml_smoke_with_theme(const char *theme_dir, char *err_buf, int err_buf_len) {
    aibox_test_init_gui_app();

    {
        QMutexLocker locker(&g_msg_mutex);
        g_collected_warnings.clear();
    }
    qInstallMessageHandler(test_message_handler);

    const QByteArray prev_demo = qgetenv("AIBOX_DEMO_MODE");
    qputenv("AIBOX_DEMO_MODE", "1");

    int rc = 0;
    {
        TranslatorState translatorState;
        TranslatorShim translator(&translatorState);
        QCoreApplication::installTranslator(&translator);

        Theme theme;
        if (theme_dir && theme_dir[0] != '\0')
            theme.configure(QString::fromUtf8(theme_dir), QString());
        Backend backend;
        backend.configure(QString(), true);

        QQmlApplicationEngine engine;
        QObject::connect(&translatorState, &TranslatorState::changed, &engine, &QQmlEngine::retranslate);
        aibox_set_context_property(&engine, QStringLiteral("translator"), &translatorState);
        aibox_set_context_property(&engine, QStringLiteral("theme"), &theme);
        aibox_set_context_property(&engine, QStringLiteral("backend"), &backend);
        engine.load(QUrl(QStringLiteral("qrc:/Main.qml")));

        if (engine.rootObjects().isEmpty()) {
            copy_to_buf(QStringLiteral("Failed to load qrc:/Main.qml"), err_buf, err_buf_len);
            rc = 1;
        } else {
            QCoreApplication::processEvents(QEventLoop::AllEvents, 50);
            auto *win = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
            if (!win) {
                copy_to_buf(QStringLiteral("Root object is not a QQuickWindow"), err_buf, err_buf_len);
                rc = 1;
            } else {
                win->show();
                win->requestActivate();
                QCoreApplication::processEvents(QEventLoop::AllEvents, 20);

                win->setProperty("settingsVisible", true);
                for (int section = 0; section <= 5; ++section) {
                    win->setProperty("settingsSection", section);
                    QCoreApplication::processEvents(QEventLoop::AllEvents, 20);
                }
                win->setProperty("settingsVisible", false);
                QCoreApplication::processEvents(QEventLoop::AllEvents, 10);

                const char *dialogs[] = {
                    "helpVisible",
                    "toolsVisible",
                    "envActionsVisible",
                    "createVisible",
                    "cloneVisible",
                    "wipeVisible",
                    "stopConfirmVisible",
                    "osEditorVisible",
                    "staleReportVisible",
                    "historyVisible",
                    "egressVisible",
                    "portsVisible",
                    "mountsVisible",
                    "editQuotasVisible",
                    "backupsVisible",
                    "restoreDialogVisible",
                    "changeReviewVisible",
                    "readmeVisible",
                    "secretsVisible",
                };
                for (const char *prop : dialogs) {
                    win->setProperty(prop, true);
                    QCoreApplication::processEvents(QEventLoop::AllEvents, 20);
                    win->setProperty(prop, false);
                    QCoreApplication::processEvents(QEventLoop::AllEvents, 10);
                }

                // Verify interactive control heights on the main inspector view.
                QString heightErr;
                if (!verify_control_heights(win->contentItem(), QStringLiteral("inspector"), heightErr)) {
                    copy_to_buf(heightErr, err_buf, err_buf_len);
                    rc = 1;
                }

                // Verify Close button, Esc, and scrim click close every modal dialog,
                // and verify all interactive control heights inside each modal.
                const char *modals[] = {
                    "helpVisible",
                    "toolsVisible",
                    "envActionsVisible",
                    "createVisible",
                    "cloneVisible",
                    "wipeVisible",
                    "stopConfirmVisible",
                    "staleReportVisible",
                    "historyVisible",
                    "egressVisible",
                    "portsVisible",
                    "mountsVisible",
                    "editQuotasVisible",
                    "backupsVisible",
                    "restoreDialogVisible",
                    "changeReviewVisible",
                    "readmeVisible",
                    "secretsVisible",
                };
                for (const char *prop : modals) {
                    if (rc != 0)
                        break;

                    win->setProperty(prop, true);
                    QCoreApplication::processEvents(QEventLoop::AllEvents, 20);

                    if (!verify_control_heights(win->contentItem(), QString::fromLatin1(prop), heightErr)) {
                        copy_to_buf(heightErr, err_buf, err_buf_len);
                        rc = 1;
                        win->setProperty(prop, false);
                        break;
                    }

                    QQuickItem *closeBtn = find_visible_close_button(win->contentItem());
                    if (!closeBtn || !closeBtn->isEnabled()) {
                        copy_to_buf(QStringLiteral("Missing visible enabled Close button in modal: %1").arg(QString::fromLatin1(prop)), err_buf, err_buf_len);
                        rc = 1;
                        win->setProperty(prop, false);
                        break;
                    }
                    QMetaObject::invokeMethod(closeBtn, "clicked");
                    QCoreApplication::processEvents(QEventLoop::AllEvents, 20);
                    if (win->property(prop).toBool()) {
                        copy_to_buf(QStringLiteral("Close button did not close modal: %1").arg(QString::fromLatin1(prop)), err_buf, err_buf_len);
                        rc = 1;
                        win->setProperty(prop, false);
                        break;
                    }

                    win->setProperty(prop, true);
                    QCoreApplication::processEvents(QEventLoop::AllEvents, 20);
                    // Escape needs the application shortcut path: a raw
                    // QKeyEvent sent to an inactive offscreen window is
                    // dropped by QShortcutMap, which made this flaky under
                    // nextest's parallel load.
                    QString esc_err;
                    if (!send_platform_key(win, Qt::Key_Escape, Qt::NoModifier, QString(), esc_err)) {
                        copy_to_buf(esc_err, err_buf, err_buf_len);
                        rc = 1;
                        win->setProperty(prop, false);
                        break;
                    }
                    if (win->property(prop).toBool()) {
                        copy_to_buf(
                            QStringLiteral("Escape did not close modal: %1 (active=%2, firstRun=%3)")
                                .arg(QString::fromLatin1(prop))
                                .arg(win->isActive())
                                .arg(backend.getFirstRun()),
                            err_buf,
                            err_buf_len);
                        rc = 1;
                        win->setProperty(prop, false);
                        break;
                    }

                    win->setProperty(prop, true);
                    QCoreApplication::processEvents(QEventLoop::AllEvents, 20);
                    const QPointF scrimPt(2.0, 2.0);
                    QMouseEvent scrimPress(QEvent::MouseButtonPress, scrimPt, scrimPt, Qt::LeftButton, Qt::LeftButton, Qt::NoModifier);
                    QMouseEvent scrimRelease(QEvent::MouseButtonRelease, scrimPt, scrimPt, Qt::LeftButton, Qt::NoButton, Qt::NoModifier);
                    QCoreApplication::sendEvent(win, &scrimPress);
                    QCoreApplication::sendEvent(win, &scrimRelease);
                    QCoreApplication::processEvents(QEventLoop::AllEvents, 20);
                    if (win->property(prop).toBool()) {
                        copy_to_buf(QStringLiteral("Scrim click did not close modal: %1").arg(QString::fromLatin1(prop)), err_buf, err_buf_len);
                        rc = 1;
                        win->setProperty(prop, false);
                        break;
                    }
                }
            }
        }

        QCoreApplication::removeTranslator(&translator);
    }

    if (prev_demo.isNull())
        qunsetenv("AIBOX_DEMO_MODE");
    else
        qputenv("AIBOX_DEMO_MODE", prev_demo);

    qInstallMessageHandler(nullptr);

    if (rc == 0) {
        QMutexLocker locker(&g_msg_mutex);
        if (!g_collected_warnings.isEmpty()) {
            copy_to_buf(g_collected_warnings.join(QStringLiteral("\n")), err_buf, err_buf_len);
            rc = static_cast<int>(g_collected_warnings.size());
        }
    }
    return rc;
}

int aibox_test_qml_scenario(const char *theme_dir, const char *scenario, char *err_buf, int err_buf_len) {
    aibox_test_init_gui_app();

    {
        QMutexLocker locker(&g_msg_mutex);
        g_collected_warnings.clear();
    }
    qInstallMessageHandler(test_message_handler);

    const QByteArray prev_demo = qgetenv("AIBOX_DEMO_MODE");
    const bool demo_mode = qmlscenarios::uses_demo_mode(QString::fromUtf8(scenario ? scenario : ""));
    // `0` keeps demo fixtures away; only the first-run scenario needs a real
    // (empty) configuration directory.
    qputenv("AIBOX_DEMO_MODE", demo_mode ? "1" : "0");

    int rc = 0;
    {
        const QString scenario_name = QString::fromUtf8(scenario ? scenario : "");
        TranslatorState translatorState;
        TranslatorShim translator(&translatorState);
        QCoreApplication::installTranslator(&translator);

        Theme theme;
        if (theme_dir && theme_dir[0] != '\0')
            theme.configure(QString::fromUtf8(theme_dir), QString());

        const QString base_dir = (theme_dir && theme_dir[0] != '\0')
                                     ? QString::fromUtf8(theme_dir)
                                     : QDir::tempPath() + QStringLiteral("/aibox-qml-scenario");
        // Each scenario gets its own project root so settings saves never touch
        // the repository and scenarios cannot see each other's config changes.
        const QString project_dir = base_dir + QStringLiteral("/project-") + scenario_name;
        QDir().mkpath(project_dir);

        // The first-run scenario must not discover the host Incus daemon and
        // start background workers; hide it only for `configure`.
        const QByteArray prev_path = qgetenv("PATH");
        if (!demo_mode) {
            const QString empty_bin = project_dir + QStringLiteral("/empty-bin");
            QDir().mkpath(empty_bin);
            qputenv("PATH", empty_bin.toUtf8());
        }
        Backend backend;
        backend.configure(project_dir, true);
        if (!demo_mode)
            qputenv("PATH", prev_path);

        QQmlApplicationEngine engine;
        QObject::connect(&translatorState, &TranslatorState::changed, &engine, &QQmlEngine::retranslate);
        aibox_set_context_property(&engine, QStringLiteral("translator"), &translatorState);
        aibox_set_context_property(&engine, QStringLiteral("theme"), &theme);
        aibox_set_context_property(&engine, QStringLiteral("backend"), &backend);
        engine.load(QUrl(QStringLiteral("qrc:/Main.qml")));

        if (engine.rootObjects().isEmpty()) {
            copy_to_buf(QStringLiteral("Failed to load qrc:/Main.qml"), err_buf, err_buf_len);
            rc = 1;
        } else if (auto *win = qobject_cast<QQuickWindow *>(engine.rootObjects().first())) {
            win->show();
            win->requestActivate();
            pump_events(80);

            QString scenario_err;
            rc = qmlscenarios::run(scenario_name, win, backend, project_dir, scenario_err);
            if (rc != 0)
                copy_to_buf(scenario_err, err_buf, err_buf_len);
        } else {
            copy_to_buf(QStringLiteral("Root object is not a QQuickWindow"), err_buf, err_buf_len);
            rc = 1;
        }

        QCoreApplication::removeTranslator(&translator);
    }

    if (prev_demo.isNull())
        qunsetenv("AIBOX_DEMO_MODE");
    else
        qputenv("AIBOX_DEMO_MODE", prev_demo);

    qInstallMessageHandler(nullptr);

    {
        QMutexLocker locker(&g_msg_mutex);
        if (!g_collected_warnings.isEmpty()) {
            const QString warnings = g_collected_warnings.join(QStringLiteral("\n"));
            const QString previous = QString::fromUtf8(err_buf && err_buf[0] != '\0' ? err_buf : "");
            copy_to_buf(previous.isEmpty() ? warnings
                                          : previous + QStringLiteral("\nqt warnings:\n") + warnings,
                        err_buf,
                        err_buf_len);
            if (rc == 0)
                rc = static_cast<int>(g_collected_warnings.size());
        }
    }
    return rc;
}

int aibox_test_render_theme_matrix(const char *theme_dir, const char *out_dir, char *err_buf, int err_buf_len) {
    aibox_test_init_gui_app();

    const QString outPath = QString::fromUtf8(out_dir ? out_dir : "");
    if (outPath.isEmpty() || !QDir().mkpath(outPath)) {
        copy_to_buf(QStringLiteral("Failed to create output directory"), err_buf, err_buf_len);
        return 1;
    }

    const QByteArray prev_demo = qgetenv("AIBOX_DEMO_MODE");
    qputenv("AIBOX_DEMO_MODE", "1");

    int rc = 0;
    {
        TranslatorState translatorState;
        TranslatorShim translator(&translatorState);
        QCoreApplication::installTranslator(&translator);

        Theme theme;
        if (theme_dir && theme_dir[0] != '\0')
            theme.configure(QString::fromUtf8(theme_dir), QString());
        Backend backend;
        backend.configure(QString(), true);

        auto grab_window = [&](QQuickWindow *win, const QString &filename) -> bool {
            win->show();
            QCoreApplication::processEvents(QEventLoop::AllEvents, 120);
            win->requestUpdate();
            QCoreApplication::processEvents(QEventLoop::AllEvents, 120);
            const QImage img = win->grabWindow();
            if (img.isNull()) {
                copy_to_buf(QStringLiteral("grabWindow() returned null for ") + filename, err_buf, err_buf_len);
                return false;
            }
            const QString target = outPath + QLatin1Char('/') + filename;
            if (!img.save(target, "PNG")) {
                copy_to_buf(QStringLiteral("Failed to save ") + target, err_buf, err_buf_len);
                return false;
            }
            return true;
        };

        // 1. Main screen, Settings, CreateDialog, WipeDialog
        {
            QQmlApplicationEngine engine;
            QObject::connect(&translatorState, &TranslatorState::changed, &engine, &QQmlEngine::retranslate);
            aibox_set_context_property(&engine, QStringLiteral("translator"), &translatorState);
            aibox_set_context_property(&engine, QStringLiteral("theme"), &theme);
            aibox_set_context_property(&engine, QStringLiteral("backend"), &backend);
            engine.load(QUrl(QStringLiteral("qrc:/Main.qml")));
            if (engine.rootObjects().isEmpty()) {
                copy_to_buf(QStringLiteral("Failed to load qrc:/Main.qml"), err_buf, err_buf_len);
                rc = 1;
            } else if (auto *win = qobject_cast<QQuickWindow *>(engine.rootObjects().first())) {
                if (!grab_window(win, QStringLiteral("main.png")))
                    rc = 1;
                if (rc == 0) {
                    win->setProperty("settingsVisible", true);
                    if (!grab_window(win, QStringLiteral("settings.png")))
                        rc = 1;
                    win->setProperty("settingsVisible", false);
                }
                if (rc == 0) {
                    win->setProperty("createVisible", true);
                    if (!grab_window(win, QStringLiteral("create.png")))
                        rc = 1;
                    win->setProperty("createVisible", false);
                }
                if (rc == 0) {
                    win->setProperty("wipeVisible", true);
                    if (!grab_window(win, QStringLiteral("wipe.png")))
                        rc = 1;
                    win->setProperty("wipeVisible", false);
                }
            } else {
                copy_to_buf(QStringLiteral("Main root object is not a QQuickWindow"), err_buf, err_buf_len);
                rc = 1;
            }
        }

        // 2. ComponentGallery
        if (rc == 0) {
            QQmlApplicationEngine galleryEngine;
            QObject::connect(&translatorState, &TranslatorState::changed, &galleryEngine, &QQmlEngine::retranslate);
            aibox_set_context_property(&galleryEngine, QStringLiteral("translator"), &translatorState);
            aibox_set_context_property(&galleryEngine, QStringLiteral("theme"), &theme);
            aibox_set_context_property(&galleryEngine, QStringLiteral("backend"), &backend);
            galleryEngine.load(gallery_qml_url());
            if (galleryEngine.rootObjects().isEmpty()) {
                copy_to_buf(QStringLiteral("Failed to load qrc:/dev/ComponentGallery.qml"), err_buf, err_buf_len);
                rc = 1;
            } else if (auto *win = qobject_cast<QQuickWindow *>(galleryEngine.rootObjects().first())) {
                if (!grab_window(win, QStringLiteral("gallery.png")))
                    rc = 1;
            } else {
                copy_to_buf(QStringLiteral("Gallery root object is not a QQuickWindow"), err_buf, err_buf_len);
                rc = 1;
            }
        }

        QCoreApplication::removeTranslator(&translator);
    }

    if (prev_demo.isNull())
        qunsetenv("AIBOX_DEMO_MODE");
    else
        qputenv("AIBOX_DEMO_MODE", prev_demo);

    return rc;
}

int aibox_test_gallery_theme_matrix(const char *theme_dirs_newline_sep, char *err_buf, int err_buf_len) {
    aibox_test_init_gui_app();

    {
        QMutexLocker locker(&g_msg_mutex);
        g_collected_warnings.clear();
    }
    qInstallMessageHandler(test_message_handler);

    const QByteArray prev_demo = qgetenv("AIBOX_DEMO_MODE");
    qputenv("AIBOX_DEMO_MODE", "1");

    int rc = 0;
    {
        TranslatorState translatorState;
        TranslatorShim translator(&translatorState);
        QCoreApplication::installTranslator(&translator);

        Theme theme;
        Backend backend;
        backend.configure(QString(), true);

        QQmlApplicationEngine engine;
        QObject::connect(&translatorState, &TranslatorState::changed, &engine, &QQmlEngine::retranslate);
        aibox_set_context_property(&engine, QStringLiteral("translator"), &translatorState);
        aibox_set_context_property(&engine, QStringLiteral("theme"), &theme);
        aibox_set_context_property(&engine, QStringLiteral("backend"), &backend);
        engine.load(gallery_qml_url());

        if (engine.rootObjects().isEmpty()) {
            copy_to_buf(QStringLiteral("Failed to load qrc:/dev/ComponentGallery.qml"), err_buf, err_buf_len);
            rc = 1;
        } else {
            const QStringList dirs = QString::fromUtf8(theme_dirs_newline_sep ? theme_dirs_newline_sep : "")
                                         .split(QLatin1Char('\n'), Qt::SkipEmptyParts);
            const QString modes[] = {QStringLiteral("light"), QStringLiteral("dark")};
            const bool contrasts[] = {false, true};

            for (const QString &dir : dirs) {
                theme.configure(dir, QString());
                for (const QString &mode : modes) {
                    for (bool hc : contrasts) {
                        theme.setPreferences(mode, hc, true);
                        QCoreApplication::processEvents(QEventLoop::AllEvents, 5);
                    }
                }
            }
        }

        QCoreApplication::removeTranslator(&translator);
    }

    if (prev_demo.isNull())
        qunsetenv("AIBOX_DEMO_MODE");
    else
        qputenv("AIBOX_DEMO_MODE", prev_demo);

    qInstallMessageHandler(nullptr);

    if (rc == 0) {
        QMutexLocker locker(&g_msg_mutex);
        if (!g_collected_warnings.isEmpty()) {
            copy_to_buf(g_collected_warnings.join(QStringLiteral("\n")), err_buf, err_buf_len);
            rc = static_cast<int>(g_collected_warnings.size());
        }
    }
    return rc;
}

} // extern "C"
