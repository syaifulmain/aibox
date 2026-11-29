#include "test_helpers.h"

#include <QByteArray>
#include <QCoreApplication>
#include <QDir>
#include <QFile>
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
#include "translator_shim.h"

namespace {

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

bool verify_control_heights(QQuickItem *item, const QString &ctx, QString &err_out) {
    if (!item || !item->isVisible())
        return true;

    const char *cls = item->metaObject()->className();
    if (cls && (std::strncmp(cls, "ActionButton_QMLTYPE", 20) == 0
                || std::strncmp(cls, "FlatInput_QMLTYPE", 17) == 0
                || std::strncmp(cls, "ToggleChip_QMLTYPE", 18) == 0)) {
        if (item->width() > 0 && item->height() > 0) {
            const bool compact = item->property("compact").toBool();
            const double expected = compact ? 28.0 : 34.0;
            if (std::abs(item->height() - expected) > 0.5) {
                err_out = QStringLiteral("Control height mismatch in %1 (%2, label='%3'): got %4, expected %5")
                              .arg(ctx, QString::fromLatin1(cls), item->property("label").toString())
                              .arg(item->height())
                              .arg(expected);
                return false;
            }
        }
    }

    const auto children = item->childItems();
    for (QQuickItem *child : children) {
        if (!verify_control_heights(child, ctx, err_out))
            return false;
    }
    return true;
}

QQuickItem *find_visible_close_button(QQuickItem *item) {
    if (!item || !item->isVisible())
        return nullptr;
    if (item->objectName() == QStringLiteral("modalCloseButton") && item->width() > 0 && item->height() > 0)
        return item;
    const auto children = item->childItems();
    for (QQuickItem *child : children) {
        if (QQuickItem *found = find_visible_close_button(child))
            return found;
    }
    return nullptr;
}

void pump_events(int max_ms = 40) {
    QCoreApplication::processEvents(QEventLoop::AllEvents, max_ms);
}

QQuickItem *find_visible_item(QQuickItem *item, const QString &object_name) {
    if (!item || !item->isVisible())
        return nullptr;
    if (item->objectName() == object_name && item->width() > 0 && item->height() > 0)
        return item;
    const auto children = item->childItems();
    for (QQuickItem *child : children) {
        if (QQuickItem *found = find_visible_item(child, object_name))
            return found;
    }
    return nullptr;
}

// Dialogs load through a Loader, so give the scene a bounded window to finish
// instantiating instead of assuming a fixed number of event loop turns.
QQuickItem *wait_for_visible_item(QQuickWindow *win, const QString &object_name, int timeout_ms = 2000) {
    constexpr int slice_ms = 20;
    for (int elapsed = 0; elapsed <= timeout_ms; elapsed += slice_ms) {
        if (QQuickItem *found = find_visible_item(win->contentItem(), object_name))
            return found;
        pump_events(slice_ms);
    }
    return nullptr;
}

QQuickItem *find_visible_modal(QQuickItem *item) {
    if (!item || !item->isVisible())
        return nullptr;
    const char *cls = item->metaObject()->className();
    if (cls && std::strncmp(cls, "ModalDialog_QMLTYPE", 19) == 0 && item->width() > 0 && item->height() > 0)
        return item;
    const auto children = item->childItems();
    for (QQuickItem *child : children) {
        if (QQuickItem *found = find_visible_modal(child))
            return found;
    }
    return nullptr;
}

bool control_disabled(QQuickItem *item) {
    return item && item->property("disabled").toBool();
}

bool require_item(QQuickItem *item, const QString &name, QString &err) {
    if (item)
        return true;
    err = QStringLiteral("Missing or invisible QML control '%1'").arg(name);
    return false;
}

bool set_field_text(QQuickItem *field, const QString &name, const QString &text, QString &err) {
    if (!require_item(field, name, err))
        return false;
    field->setProperty("text", text);
    pump_events();
    return true;
}

bool click_control(QQuickItem *control, const QString &name, QString &err) {
    if (!require_item(control, name, err))
        return false;
    if (control_disabled(control)) {
        err = QStringLiteral("Control '%1' is unexpectedly disabled").arg(name);
        return false;
    }
    if (!QMetaObject::invokeMethod(control, "clicked", Qt::DirectConnection)) {
        err = QStringLiteral("Control '%1' does not expose a clicked() signal").arg(name);
        return false;
    }
    pump_events();
    return true;
}

// ApplicationShortcut is matched by the platform event path, not by sending
// QKeyEvent straight to the window, so shortcut scenarios go through QPA.
bool send_platform_key(QQuickWindow *win, int key, Qt::KeyboardModifiers modifiers, const QString &text, QString &err) {
    if (QGuiApplication::focusWindow() != win) {
        win->requestActivate();
        pump_events(80);
    }
    const bool press_ok =
        QWindowSystemInterface::handleKeyEvent(win, QEvent::KeyPress, key, modifiers, text);
    const bool release_ok =
        QWindowSystemInterface::handleKeyEvent(win, QEvent::KeyRelease, key, modifiers, text);
    QWindowSystemInterface::flushWindowSystemEvents();
    pump_events(80);
    if (!press_ok || !release_ok) {
        err = QStringLiteral("Could not deliver synthetic key event %1").arg(key);
        return false;
    }
    return true;
}

bool focus_inside(QQuickWindow *win, QQuickItem *root) {
    QQuickItem *item = win->activeFocusItem();
    for (; item != nullptr; item = item->parentItem()) {
        if (item == root)
            return true;
    }
    return false;
}

int scenario_create_validation(QQuickWindow *win, Backend &backend, QString &err) {
    win->setProperty("createVisible", true);
    pump_events(80);

    QQuickItem *name_field = wait_for_visible_item(win, QStringLiteral("createNameField"));
    QQuickItem *submit = wait_for_visible_item(win, QStringLiteral("createSubmitButton"));
    if (!require_item(name_field, QStringLiteral("createNameField"), err)
        || !require_item(submit, QStringLiteral("createSubmitButton"), err))
        return 1;

    if (!set_field_text(name_field, QStringLiteral("createNameField"), QString(), err))
        return 1;
    if (!control_disabled(submit)) {
        err = QStringLiteral("Create submit is enabled with an empty environment name");
        return 1;
    }

    if (!set_field_text(name_field, QStringLiteral("createNameField"), QStringLiteral("session-08-create"), err))
        return 1;
    if (control_disabled(submit)) {
        err = QStringLiteral("Create submit stays disabled for a valid unique environment name");
        return 1;
    }

    if (!set_field_text(name_field, QStringLiteral("createNameField"), QStringLiteral("flutter-pos"), err))
        return 1;
    if (!control_disabled(submit)) {
        if (!click_control(submit, QStringLiteral("createSubmitButton"), err))
            return 1;
        pump_events(80);
        if (backend.getErrorMessage().trimmed().isEmpty()) {
            err = QStringLiteral("Duplicate environment name was accepted without a validation error");
            return 1;
        }
        backend.clearError();
    }

    win->setProperty("createVisible", false);
    pump_events();
    return 0;
}

int scenario_clone_validation(QQuickWindow *win, Backend &backend, QString &err) {
    Q_UNUSED(backend);
    win->setProperty("cloneSourceName", QStringLiteral("flutter-pos"));
    win->setProperty("cloneNewName", QStringLiteral("flutter-pos"));
    win->setProperty("cloneVisible", true);
    pump_events(80);

    QQuickItem *name_field = wait_for_visible_item(win, QStringLiteral("cloneNameField"));
    QQuickItem *submit = wait_for_visible_item(win, QStringLiteral("cloneSubmitButton"));
    if (!require_item(name_field, QStringLiteral("cloneNameField"), err)
        || !require_item(submit, QStringLiteral("cloneSubmitButton"), err))
        return 1;

    if (!set_field_text(name_field, QStringLiteral("cloneNameField"), QStringLiteral("flutter-pos"), err))
        return 1;
    if (!control_disabled(submit)) {
        err = QStringLiteral("Clone submit is enabled when the new name equals the source name");
        return 1;
    }

    if (!set_field_text(name_field, QStringLiteral("cloneNameField"), QString(), err))
        return 1;
    if (!control_disabled(submit)) {
        err = QStringLiteral("Clone submit is enabled with an empty name");
        return 1;
    }

    if (!set_field_text(name_field, QStringLiteral("cloneNameField"), QStringLiteral("flutter-pos-copy"), err))
        return 1;
    if (control_disabled(submit)) {
        err = QStringLiteral("Clone submit stays disabled for a valid unique name");
        return 1;
    }

    win->setProperty("cloneVisible", false);
    pump_events();
    return 0;
}

int scenario_settings_toggle(QQuickWindow *win, Backend &backend, QString &err) {
    win->setProperty("settingsVisible", true);
    win->setProperty("settingsSection", 4);
    pump_events(120);

    QQuickItem *toggle =
        wait_for_visible_item(win, QStringLiteral("settingsAutoSnapshotToggle"));
    QQuickItem *save =
        wait_for_visible_item(win, QStringLiteral("settingsSaveSafetyButton"));
    if (!require_item(toggle, QStringLiteral("settingsAutoSnapshotToggle"), err)
        || !require_item(save, QStringLiteral("settingsSaveSafetyButton"), err))
        return 1;

    const bool before = backend.getAutoSnapshotEnabled();
    if (!QMetaObject::invokeMethod(toggle, "toggled", Qt::DirectConnection)) {
        err = QStringLiteral("settingsAutoSnapshotToggle does not expose toggled()");
        return 1;
    }
    pump_events();
    if (!click_control(save, QStringLiteral("settingsSaveSafetyButton"), err))
        return 1;
    pump_events(120);

    if (backend.getAutoSnapshotEnabled() == before) {
        err = QStringLiteral("Saving the auto-snapshot toggle did not change the backend property");
        return 1;
    }

    win->setProperty("settingsVisible", false);
    pump_events();
    return 0;
}

int scenario_secrets_validation(QQuickWindow *win, Backend &backend, QString &err) {
    Q_UNUSED(backend);
    win->setProperty("secretsScope", QStringLiteral("global"));
    win->setProperty("secretsEnvName", QString());
    win->setProperty("secretNameDraft", QString());
    win->setProperty("secretValueDraft", QString());
    win->setProperty("secretsVisible", true);
    pump_events(80);

    QQuickItem *name_field = wait_for_visible_item(win, QStringLiteral("secretNameField"));
    QQuickItem *value_field = wait_for_visible_item(win, QStringLiteral("secretValueField"));
    QQuickItem *save = wait_for_visible_item(win, QStringLiteral("secretSaveButton"));
    if (!require_item(name_field, QStringLiteral("secretNameField"), err)
        || !require_item(value_field, QStringLiteral("secretValueField"), err)
        || !require_item(save, QStringLiteral("secretSaveButton"), err))
        return 1;

    if (!set_field_text(name_field, QStringLiteral("secretNameField"), QStringLiteral("not-a-valid-name"), err))
        return 1;
    if (!set_field_text(value_field, QStringLiteral("secretValueField"), QStringLiteral("placeholder-value"), err))
        return 1;
    if (!control_disabled(save)) {
        err = QStringLiteral("Secret save is enabled for an invalid secret name");
        return 1;
    }

    if (!set_field_text(name_field, QStringLiteral("secretNameField"), QStringLiteral("AIBOX_TEST_SECRET"), err))
        return 1;
    if (!set_field_text(value_field, QStringLiteral("secretValueField"), QString(), err))
        return 1;
    if (!control_disabled(save)) {
        err = QStringLiteral("Secret save is enabled with an empty value");
        return 1;
    }

    if (!set_field_text(value_field, QStringLiteral("secretValueField"), QStringLiteral("placeholder-value"), err))
        return 1;
    if (control_disabled(save)) {
        err = QStringLiteral("Secret save stays disabled for a valid name and value");
        return 1;
    }

    win->setProperty("secretNameDraft", QString());
    win->setProperty("secretValueDraft", QString());
    win->setProperty("secretsVisible", false);
    pump_events();
    return 0;
}

int scenario_shortcut_n(QQuickWindow *win, Backend &backend, QString &err) {
    Q_UNUSED(backend);
    if (win->property("createVisible").toBool()) {
        err = QStringLiteral("Create dialog was already open before pressing N");
        return 1;
    }
    if (!send_platform_key(win, Qt::Key_N, Qt::NoModifier, QStringLiteral("n"), err))
        return 1;
    if (!win->property("createVisible").toBool()) {
        err = QStringLiteral("Pressing N did not open the create dialog");
        return 1;
    }
    win->setProperty("createVisible", false);
    pump_events();
    return 0;
}

int scenario_shortcut_help(QQuickWindow *win, Backend &backend, QString &err) {
    Q_UNUSED(backend);
    if (!send_platform_key(win, Qt::Key_Question, Qt::NoModifier, QStringLiteral("?"), err))
        return 1;
    if (!win->property("helpVisible").toBool()) {
        err = QStringLiteral("Pressing ? did not open the shortcuts overlay");
        return 1;
    }
    if (!send_platform_key(win, Qt::Key_Question, Qt::NoModifier, QStringLiteral("?"), err))
        return 1;
    if (win->property("helpVisible").toBool()) {
        err = QStringLiteral("Pressing ? twice did not close the shortcuts overlay");
        return 1;
    }
    return 0;
}

int scenario_escape_order(QQuickWindow *win, Backend &backend, QString &err) {
    Q_UNUSED(backend);
    win->setProperty("settingsVisible", true);
    win->setProperty("settingsSection", 2);
    pump_events(120);
    win->setProperty("osEditorVisible", true);
    pump_events(60);
    if (!win->property("osEditorVisible").toBool()) {
        err = QStringLiteral("OS editor did not open inside the settings dialog");
        return 1;
    }

    if (!send_platform_key(win, Qt::Key_Escape, Qt::NoModifier, QString(), err))
        return 1;
    if (win->property("osEditorVisible").toBool()) {
        err = QStringLiteral("First Escape did not close the inline OS editor");
        return 1;
    }
    if (!win->property("settingsVisible").toBool()) {
        err = QStringLiteral("First Escape closed the whole settings dialog instead of the editor");
        return 1;
    }

    if (!send_platform_key(win, Qt::Key_Escape, Qt::NoModifier, QString(), err))
        return 1;
    if (win->property("settingsVisible").toBool()) {
        err = QStringLiteral("Second Escape did not close the settings dialog");
        return 1;
    }
    return 0;
}

int scenario_focus_trap(QQuickWindow *win, Backend &backend, QString &err) {
    Q_UNUSED(backend);
    win->setProperty("createVisible", true);
    pump_events(120);

    QQuickItem *modal = find_visible_modal(win->contentItem());
    if (!modal)
        modal = wait_for_visible_item(win, QStringLiteral("createDialog"));
    if (!modal) {
        err = QStringLiteral("No visible modal dialog while the create dialog is open");
        return 1;
    }

    QQuickItem *focus_scope = find_visible_item(modal, QStringLiteral("modalFocusScope"));
    if (!focus_scope) {
        err = QStringLiteral("Modal dialog has no focus scope");
        return 1;
    }
    // Offscreen windows may never become active, so seed focus explicitly
    // before exercising the Tab chain.
    if (!QMetaObject::invokeMethod(focus_scope, "forceActiveFocus", Qt::DirectConnection)) {
        err = QStringLiteral("Could not focus the modal focus scope");
        return 1;
    }
    pump_events();

    for (int step = 1; step <= 8; ++step) {
        if (!send_platform_key(win, Qt::Key_Tab, Qt::NoModifier, QStringLiteral("\t"), err))
            return 1;
        QQuickItem *focused = win->activeFocusItem();
        if (!focused || !focus_inside(win, modal)) {
            err = QStringLiteral("Tab %1 moved focus outside the modal dialog (class=%2, name=%3)")
                      .arg(step)
                      .arg(focused ? QString::fromLatin1(focused->metaObject()->className())
                                   : QStringLiteral("<none>"))
                      .arg(focused ? focused->objectName() : QString());
            return 1;
        }
    }

    win->setProperty("createVisible", false);
    pump_events();
    return 0;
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
    g_test_app = std::make_unique<QGuiApplication>(g_argc, g_argv);
    g_test_app->setApplicationName(QStringLiteral("aibox"));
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
    qputenv("AIBOX_DEMO_MODE", "1");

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

        Backend backend;
        backend.configure(project_dir, true);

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
            if (scenario_name == QStringLiteral("create_validation")) {
                rc = scenario_create_validation(win, backend, scenario_err);
            } else if (scenario_name == QStringLiteral("clone_validation")) {
                rc = scenario_clone_validation(win, backend, scenario_err);
            } else if (scenario_name == QStringLiteral("settings_toggle")) {
                rc = scenario_settings_toggle(win, backend, scenario_err);
            } else if (scenario_name == QStringLiteral("secrets_validation")) {
                rc = scenario_secrets_validation(win, backend, scenario_err);
            } else if (scenario_name == QStringLiteral("shortcut_n")) {
                rc = scenario_shortcut_n(win, backend, scenario_err);
            } else if (scenario_name == QStringLiteral("shortcut_help")) {
                rc = scenario_shortcut_help(win, backend, scenario_err);
            } else if (scenario_name == QStringLiteral("escape_order")) {
                rc = scenario_escape_order(win, backend, scenario_err);
            } else if (scenario_name == QStringLiteral("focus_trap")) {
                rc = scenario_focus_trap(win, backend, scenario_err);
            } else {
                scenario_err = QStringLiteral("Unknown QML scenario '%1'").arg(scenario_name);
                rc = 1;
            }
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

    if (rc == 0) {
        QMutexLocker locker(&g_msg_mutex);
        if (!g_collected_warnings.isEmpty()) {
            copy_to_buf(g_collected_warnings.join(QStringLiteral("\n")), err_buf, err_buf_len);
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
