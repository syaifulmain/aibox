#include "qml_test_scenarios.h"

#include "qml_test_support.h"
#include "qml_test_keyboard.h"

#include <cstdio>
#include <QAbstractItemModel>
#include <QFile>
#include <QJSValue>
#include <QMetaObject>
#include <QQmlContext>
#include <QQmlEngine>
#include <QQmlExpression>
#include <QQuickItem>
#include <QQuickWindow>
#include <QSize>
#include <QString>
#include <QStringList>
#include <QVariant>

#include <algorithm>
#include <memory>

#include "aibox-app/src/qt_backend.cxxqt.h"

using namespace qmltest;

namespace {

/// Reads a `property var` string list from the window: QML arrays arrive as a
/// QJSValue, not a QStringList.
QStringList window_string_list(QQuickWindow *win, const char *name) {
    const QVariant value = win->property(name);
    if (value.canConvert<QStringList>() && value.metaType().id() == QMetaType::QStringList)
        return value.toStringList();
    QStringList out;
    const QJSValue js = value.value<QJSValue>();
    if (!js.isArray())
        return out;
    const int length = js.property(QStringLiteral("length")).toInt();
    for (int i = 0; i < length; ++i)
        out.append(js.property(i).toString());
    return out;
}

bool expect(bool condition, const QString &message, QString &err) {
    if (condition)
        return true;
    err = message;
    return false;
}

// Lazily loaded dialogs can settle with zero-width panes under CPU load; a real
// geometry change forces the layout pass the window manager would normally bring.
void nudge_dialog_layout(QQuickWindow *win) {
    const QSize size = win->size();
    win->resize(size.width() + 1, size.height() + 1);
    pump_events(60);
    win->resize(size);
    pump_events(60);
}

int dismiss_dialog(QQuickWindow *win, const char *property, const QString &name, QString &err) {
    if (!send_platform_key(win, Qt::Key_Escape, Qt::NoModifier, QString(), err))
        return 1;
    if (win->property(property).toBool()) {
        err = QStringLiteral("Escape did not close the %1 dialog").arg(name);
        return 1;
    }
    return 0;
}

int close_with_header(QQuickWindow *win, const char *property, const QString &name, QString &err) {
    QQuickItem *close = find_visible_close_button(win->contentItem());
    if (!require_item(close, QStringLiteral("modalCloseButton"), err))
        return 1;
    if (!QMetaObject::invokeMethod(close, "clicked", Qt::DirectConnection)) {
        err = QStringLiteral("Close button in the %1 dialog does not expose clicked()").arg(name);
        return 1;
    }
    pump_events(120);
    if (win->property(property).toBool()) {
        err = QStringLiteral("Close button did not close the %1 dialog").arg(name);
        return 1;
    }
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

// ---------------------------------------------------------------------------
// Dialog form validation
// ---------------------------------------------------------------------------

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

    // A typed space becomes a dash immediately, so the field and the shared
    // path preview match the name the backend will create.
    if (!set_field_text(name_field, QStringLiteral("createNameField"),
                        QStringLiteral("ini instance baru"), err))
        return 1;
    if (name_field->property("text").toString() != QStringLiteral("ini-instance-baru")
        || win->property("newEnvName").toString() != QStringLiteral("ini-instance-baru")) {
        err = QStringLiteral("A space in the create name was not replaced with a dash");
        return 1;
    }
    if (!set_field_text(name_field, QStringLiteral("createNameField"), QStringLiteral("   "), err))
        return 1;
    if (!win->property("newEnvName").toString().isEmpty() || !control_disabled(submit)) {
        err = QStringLiteral("A whitespace-only create name did not reset to empty");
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

// A template clone inherits the template's resources, so the quota pickers and
// the optional tooling belong to the fresh-OS form only.
int scenario_create_template_mode(QQuickWindow *win, Backend &backend, QString &err) {
    win->setProperty("createVisible", true);
    pump_events(80);

    QQuickItem *scroll = wait_for_visible_item(win, QStringLiteral("createFormScroll"));
    QQuickItem *flickable = scroll ? find_first_flickable(scroll) : nullptr;
    if (!require_item(scroll, QStringLiteral("createFormScroll"), err)
        || !require_item(flickable, QStringLiteral("createFormScroll flickable"), err))
        return 1;

    QQuickItem *fresh = wait_for_visible_item(win, QStringLiteral("createSourceMode_fresh"));
    QQuickItem *from_template = wait_for_visible_item(win, QStringLiteral("createSourceMode_template"));
    const char *group_names[] = {"createOsGroup", "createResourcesGroup", "createUserGroup",
                                 "createToolingGroup"};
    QQuickItem *groups[4] = {nullptr, nullptr, nullptr, nullptr};
    for (int i = 0; i < 4; ++i) {
        groups[i] = wait_for_visible_item(win, QString::fromLatin1(group_names[i]));
        if (!require_item(groups[i], QString::fromLatin1(group_names[i]), err))
            return 1;
    }
    if (!require_item(fresh, QStringLiteral("createSourceMode_fresh"), err)
        || !require_item(from_template, QStringLiteral("createSourceMode_template"), err))
        return 1;

    auto visible_named = [win](const char *name) {
        return find_visible_item(win->contentItem(), QString::fromLatin1(name)) != nullptr;
    };
    // Expanding a group can push its header outside the ScrollView on a short
    // runner screen. Bring the target back into view before clicking so the
    // hit test always lands on the header.
    auto click_form_item = [&](QQuickItem *item, const QString &label) {
        const qreal view_height = flickable->height();
        const qreal header_scene_y = item->mapToScene(QPointF(0, 0)).y();
        const qreal view_scene_y = flickable->mapToScene(QPointF(0, 0)).y();
        const qreal relative_y = header_scene_y - view_scene_y;
        if (relative_y < 0 || relative_y + item->height() > view_height) {
            const qreal max_y = qMax(
                0.0, flickable->property("contentHeight").toReal() - view_height);
            const qreal target = qBound(
                0.0, flickable->property("contentY").toReal() + relative_y - 8.0, max_y);
            flickable->setProperty("contentY", target);
            pump_events(80);
        }
        return click_item(win, item, label, err);
    };

    // Every option group starts collapsed, so the form stays short.
    for (int i = 0; i < 4; ++i) {
        if (groups[i]->property("expanded").toBool()) {
            err = QStringLiteral("%1 must start collapsed").arg(QString::fromLatin1(group_names[i]));
            return 1;
        }
    }
    if (visible_named("createResourceSection")) {
        err = QStringLiteral("A collapsed group still renders its body");
        return 1;
    }

    // Expanding and collapsing flips the body without leaving the dialog.
    // Click the header itself: the section centre moves into the body once it
    // expands, so clicking the section root would miss the toggle.
    QQuickItem *resources_header = find_item(groups[1], QStringLiteral("collapsibleHeader"));
    if (!require_item(resources_header, QStringLiteral("createResourcesGroup header"), err))
        return 1;
    if (!click_form_item(resources_header, QStringLiteral("createResourcesGroup header")))
        return 1;
    pump_events(80);
    if (!groups[1]->property("expanded").toBool() || !visible_named("createResourceSection")) {
        err = QStringLiteral("Clicking the Resources header did not open its body");
        return 1;
    }
    // Close through the documented keyboard path. A synthetic second click is
    // position-dependent: on a short runner the expanded body can move the
    // header under the modal edge even after scrolling it back into view.
    groups[1]->forceActiveFocus();
    pump_events(40);
    if (!send_platform_key(win, Qt::Key_Return, Qt::NoModifier, QStringLiteral("\r"), err))
        return 1;
    pump_events(80);
    if (groups[1]->property("expanded").toBool() || visible_named("createResourceSection")) {
        err = QStringLiteral("Pressing Return on the Resources header did not close its body");
        return 1;
    }

    // The source chips share the row, so neither one shrinks when the selection
    // moves away and back.
    const qreal fresh_width = fresh->width();
    const qreal template_width = from_template->width();
    if (fresh_width < 120.0 || qAbs(fresh_width - template_width) > 1.0) {
        err = QStringLiteral("Source chips must fill the row evenly (fresh=%1, template=%2)")
                  .arg(fresh_width)
                  .arg(template_width);
        return 1;
    }
    if (!click_form_item(from_template, QStringLiteral("createSourceMode_template")))
        return 1;
    pump_events(80);
    if (!win->property("createFromTemplate").toBool()) {
        err = QStringLiteral("Clicking 'From Template' did not switch the create source");
        return 1;
    }
    // A template carries its own resources and user, so those groups go away.
    for (int i = 0; i < 4; ++i) {
        if (visible_named(group_names[i])) {
            err = QStringLiteral("%1 must be hidden when cloning from a template")
                      .arg(QString::fromLatin1(group_names[i]));
            return 1;
        }
    }
    if (!click_form_item(fresh, QStringLiteral("createSourceMode_fresh")))
        return 1;
    pump_events(80);
    // Switching back may add or remove the vertical scrollbar, which changes
    // the available width. The invariant is that both chips still share the
    // row evenly, not that their absolute width is identical to the first pass.
    if (fresh->width() < 120.0 || qAbs(fresh->width() - from_template->width()) > 1.0) {
        err = QStringLiteral("Source chips no longer fill the row evenly (fresh=%1, template=%2)")
                  .arg(fresh->width())
                  .arg(from_template->width());
        return 1;
    }
    if (!visible_named("createToolingGroup")) {
        err = QStringLiteral("Option groups must return for a fresh-OS create");
        return 1;
    }

    // Expand the tooling group and drive its pack rows. The group header itself
    // is covered by the component test; here the pack row is the subject, so
    // set the state directly instead of depending on viewport hit-testing.
    groups[3]->setProperty("expanded", true);
    pump_events(80);
    if (!groups[3]->property("expanded").toBool()) {
        err = QStringLiteral("The tooling group did not expand");
        return 1;
    }

    QQuickItem *pack_row = wait_for_visible_item(win, QStringLiteral("toolPackRow_capture"));
    if (!require_item(pack_row, QStringLiteral("toolPackRow_capture"), err))
        return 1;
    if (window_string_list(win, "newEnvToolPacks").contains(QStringLiteral("capture"))) {
        err = QStringLiteral("Optional tool packs must start unchecked");
        return 1;
    }
    if (!click_form_item(pack_row, QStringLiteral("toolPackRow_capture")))
        return 1;
    pump_events(60);
    if (!window_string_list(win, "newEnvToolPacks").contains(QStringLiteral("capture"))) {
        err = QStringLiteral("Clicking a tool pack did not select it");
        return 1;
    }
    if (groups[3]->property("summary").toString() != QStringLiteral("Screenshot & GUI capture")) {
        err = QStringLiteral("The tooling header summary does not follow the selection (got '%1')")
                  .arg(groups[3]->property("summary").toString());
        return 1;
    }

    // Submitting hands the pack list to the backend: an impossible CPU count
    // must come back as a validation error instead of a binding error.
    QQuickItem *name_field = wait_for_visible_item(win, QStringLiteral("createNameField"));
    QQuickItem *submit = wait_for_visible_item(win, QStringLiteral("createSubmitButton"));
    if (!require_item(name_field, QStringLiteral("createNameField"), err)
        || !require_item(submit, QStringLiteral("createSubmitButton"), err))
        return 1;
    flickable->setProperty("contentY", 0.0);
    pump_events(60);
    if (!set_field_text(name_field, QStringLiteral("createNameField"),
                        QStringLiteral("tooling-check"), err))
        return 1;
    win->setProperty("newEnvCpu", 0);
    if (!click_item(win, submit, QStringLiteral("createSubmitButton"), err))
        return 1;
    pump_events(120);
    if (backend.getErrorMessage().trimmed().isEmpty()) {
        err = QStringLiteral("Submitting with a tool pack selected skipped backend validation");
        return 1;
    }
    backend.clearError();
    win->setProperty("newEnvCpu", 4);
    if (!set_field_text(name_field, QStringLiteral("createNameField"), QString(), err))
        return 1;

    // The pack needs a desktop preset: a headless preset disables every row.
    win->setProperty("newEnvPreset", QStringLiteral("standard"));
    pump_events(60);
    if (!control_disabled(pack_row)) {
        err = QStringLiteral("Tool packs stay clickable without a desktop preset");
        return 1;
    }
    win->setProperty("newEnvPreset", QStringLiteral("full"));
    pump_events(60);
    if (control_disabled(pack_row)) {
        err = QStringLiteral("Tool packs stay disabled with the desktop preset");
        return 1;
    }

    if (!click_form_item(pack_row, QStringLiteral("toolPackRow_capture")))
        return 1;
    pump_events(60);
    if (!window_string_list(win, "newEnvToolPacks").isEmpty()) {
        err = QStringLiteral("Clicking a selected tool pack did not clear it");
        return 1;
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

    // Whitespace typed into the clone name becomes a dash as well.
    if (!set_field_text(name_field, QStringLiteral("cloneNameField"),
                        QStringLiteral("flutter pos copy"), err))
        return 1;
    if (name_field->property("text").toString() != QStringLiteral("flutter-pos-copy")
        || win->property("cloneNewName").toString() != QStringLiteral("flutter-pos-copy")) {
        err = QStringLiteral("A space in the clone name was not replaced with a dash");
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

int scenario_ports_validation(QQuickWindow *win, Backend &backend, QString &err) {
    backend.setSelectedIndex(0);
    win->setProperty("portsVisible", true);
    pump_events(120);

    QQuickItem *host_field = wait_for_visible_item(win, QStringLiteral("portsHostField"));
    QQuickItem *guest_field = wait_for_visible_item(win, QStringLiteral("portsGuestField"));
    QQuickItem *add = wait_for_visible_item(win, QStringLiteral("portsAddButton"));
    if (!require_item(host_field, QStringLiteral("portsHostField"), err)
        || !require_item(guest_field, QStringLiteral("portsGuestField"), err)
        || !require_item(add, QStringLiteral("portsAddButton"), err))
        return 1;

    if (!click_control(add, QStringLiteral("portsAddButton"), err))
        return 1;
    if (!expect(win->property("portForwardError").toString().contains(QStringLiteral("1024")),
                QStringLiteral("An empty host port must report the 1024-65535 range"), err))
        return 1;
    QQuickItem *banner = wait_for_visible_item(win, QStringLiteral("portsErrorBanner"));
    if (!require_item(banner, QStringLiteral("portsErrorBanner"), err))
        return 1;

    if (!set_field_text(host_field, QStringLiteral("portsHostField"), QStringLiteral("abc"), err))
        return 1;
    if (!click_control(add, QStringLiteral("portsAddButton"), err))
        return 1;
    if (!expect(win->property("portForwardError").toString().contains(QStringLiteral("1024")),
                QStringLiteral("A non-numeric host port must report the 1024-65535 range"), err))
        return 1;

    if (!set_field_text(host_field, QStringLiteral("portsHostField"), QStringLiteral("80"), err))
        return 1;
    if (!click_control(add, QStringLiteral("portsAddButton"), err))
        return 1;
    if (!expect(win->property("portForwardError").toString().contains(QStringLiteral("1024")),
                QStringLiteral("A privileged host port must be rejected"), err))
        return 1;

    if (!set_field_text(host_field, QStringLiteral("portsHostField"), QStringLiteral("3000"), err))
        return 1;
    if (!set_field_text(guest_field, QStringLiteral("portsGuestField"), QStringLiteral("3000"), err))
        return 1;
    if (!click_control(add, QStringLiteral("portsAddButton"), err))
        return 1;
    if (!expect(win->property("portForwardError").toString().contains(QStringLiteral("flutter-pos")),
                QStringLiteral("A valid port pair must still report the missing demo engine environment"), err))
        return 1;

    win->setProperty("portForwardError", QString());
    pump_events();
    if (!expect(find_visible_item(win->contentItem(), QStringLiteral("portsErrorBanner")) == nullptr,
                QStringLiteral("Clearing portForwardError must hide the error banner"), err))
        return 1;

    // The template environment has no forwarded ports, so the list empty state applies.
    backend.setSelectedIndex(2);
    pump_events(120);
    if (!require_item(wait_for_visible_item(win, QStringLiteral("portsEmptyText")),
                       QStringLiteral("portsEmptyText"), err))
        return 1;
    win->setProperty("portsVisible", false);
    pump_events(120);
    backend.setSelectedIndex(0);
    pump_events(80);
    return 0;
}

int scenario_mounts_validation(QQuickWindow *win, Backend &backend, const QString &project_dir,
                               QString &err) {
    backend.setSelectedIndex(0);
    win->setProperty("mountsVisible", true);
    pump_events(120);

    QQuickItem *host_field = wait_for_visible_item(win, QStringLiteral("mountsHostField"));
    QQuickItem *name_field = wait_for_visible_item(win, QStringLiteral("mountsNameField"));
    QQuickItem *add = wait_for_visible_item(win, QStringLiteral("mountsAddButton"));
    if (!require_item(host_field, QStringLiteral("mountsHostField"), err)
        || !require_item(name_field, QStringLiteral("mountsNameField"), err)
        || !require_item(add, QStringLiteral("mountsAddButton"), err))
        return 1;

    if (!click_control(add, QStringLiteral("mountsAddButton"), err))
        return 1;
    if (!expect(win->property("extraMountError").toString().contains(QStringLiteral("mount name")),
                QStringLiteral("An empty host path must first report the mount name rule"), err))
        return 1;

    if (!set_field_text(name_field, QStringLiteral("mountsNameField"), QStringLiteral("data"), err))
        return 1;
    if (!set_field_text(host_field, QStringLiteral("mountsHostField"), QStringLiteral("relative/dir"), err))
        return 1;
    if (!click_control(add, QStringLiteral("mountsAddButton"), err))
        return 1;
    if (!expect(win->property("extraMountError").toString().contains(QStringLiteral("absolute path")),
                QStringLiteral("A relative host path must be rejected"), err))
        return 1;

    if (!set_field_text(host_field, QStringLiteral("mountsHostField"), QStringLiteral("/etc"), err))
        return 1;
    if (!click_control(add, QStringLiteral("mountsAddButton"), err))
        return 1;
    if (!expect(win->property("extraMountError").toString().contains(QStringLiteral("Refusing to mount")),
                QStringLiteral("A system path must be refused as an extra mount"), err))
        return 1;

    // Read-write needs the second confirmation before any path work happens.
    win->setProperty("mountReadOnlyDraft", false);
    win->setProperty("mountConfirmRwDraft", false);
    pump_events();
    if (!click_control(add, QStringLiteral("mountsAddButton"), err))
        return 1;
    if (!expect(win->property("extraMountError").toString().contains(QStringLiteral("confirmation")),
                QStringLiteral("Read-write mounts must require explicit confirmation"), err))
        return 1;

    win->setProperty("mountReadOnlyDraft", true);
    pump_events();
    if (!set_field_text(host_field, QStringLiteral("mountsHostField"), project_dir, err))
        return 1;
    if (!click_control(add, QStringLiteral("mountsAddButton"), err))
        return 1;
    if (!expect(win->property("extraMountError").toString().contains(QStringLiteral("flutter-pos")),
                QStringLiteral("A valid read-only mount must report the missing demo engine environment"), err))
        return 1;

    QQuickItem *list = wait_for_visible_item(win, QStringLiteral("mountsList"));
    if (!require_item(list, QStringLiteral("mountsList"), err))
        return 1;
    if (!expect(list->property("count").toInt() == 1,
                QStringLiteral("The demo environment should list its single extra mount"), err))
        return 1;

    win->setProperty("mountsVisible", false);
    pump_events(120);
    return 0;
}

int scenario_quotas_validation(QQuickWindow *win, Backend &backend, QString &err) {
    backend.setSelectedIndex(0);
    win->setProperty("editQuotaEnvName", QStringLiteral("flutter-pos"));
    win->setProperty("editQuotaIsVm", false);
    win->setProperty("editQuotaCpu", 4);
    win->setProperty("editQuotaRam", QStringLiteral("8GiB"));
    win->setProperty("editQuotaDisk", QStringLiteral("40GiB"));
    win->setProperty("editQuotaProcessLimit", QStringLiteral("512"));
    win->setProperty("editQuotaIo", QStringLiteral("200MB"));
    win->setProperty("editQuotaSwap", QStringLiteral("Host"));
    win->setProperty("editQuotasVisible", true);
    pump_events(160);

    QQuickItem *cpu = wait_for_visible_item(win, QStringLiteral("quotaCpuField"));
    QQuickItem *ram = wait_for_visible_item(win, QStringLiteral("quotaRamField"));
    QQuickItem *disk = wait_for_visible_item(win, QStringLiteral("quotaDiskField"));
    QQuickItem *io = wait_for_visible_item(win, QStringLiteral("quotaIoField"));
    QQuickItem *save = wait_for_visible_item(win, QStringLiteral("quotaSaveButton"));
    if (!require_item(cpu, QStringLiteral("quotaCpuField"), err)
        || !require_item(ram, QStringLiteral("quotaRamField"), err)
        || !require_item(disk, QStringLiteral("quotaDiskField"), err)
        || !require_item(io, QStringLiteral("quotaIoField"), err)
        || !require_item(save, QStringLiteral("quotaSaveButton"), err))
        return 1;

    if (!expect(cpu->property("text").toString() == QStringLiteral("4"),
                QStringLiteral("The quota dialog must preload the selected CPU count"), err))
        return 1;
    if (!expect(save->property("disabled").toBool() == false,
                QStringLiteral("The quota Save button must start enabled for a valid form"), err))
        return 1;

    if (!set_field_text(cpu, QStringLiteral("quotaCpuField"), QStringLiteral("0"), err))
        return 1;
    if (!click_control(save, QStringLiteral("quotaSaveButton"), err))
        return 1;
    if (!expect(win->property("editQuotaError").toString().contains(QStringLiteral("CPU cores")),
                QStringLiteral("CPU 0 must be rejected before any task runs"), err))
        return 1;

    if (!set_field_text(cpu, QStringLiteral("quotaCpuField"), QStringLiteral("4"), err))
        return 1;
    if (!set_field_text(ram, QStringLiteral("quotaRamField"), QString(), err))
        return 1;
    if (!click_control(save, QStringLiteral("quotaSaveButton"), err))
        return 1;
    if (!expect(win->property("editQuotaError").toString().contains(QStringLiteral("RAM")),
                QStringLiteral("An empty RAM limit must be rejected"), err))
        return 1;

    if (!set_field_text(ram, QStringLiteral("quotaRamField"), QStringLiteral("8"), err))
        return 1;
    if (!set_field_text(disk, QStringLiteral("quotaDiskField"), QString(), err))
        return 1;
    if (!click_control(save, QStringLiteral("quotaSaveButton"), err))
        return 1;
    if (!expect(win->property("editQuotaError").toString().contains(QStringLiteral("disk quota")),
                QStringLiteral("An empty disk quota must be rejected"), err))
        return 1;

    if (!set_field_text(disk, QStringLiteral("quotaDiskField"), QStringLiteral("40"), err))
        return 1;
    if (!set_field_text(io, QStringLiteral("quotaIoField"), QStringLiteral("abc"), err))
        return 1;
    if (!click_control(save, QStringLiteral("quotaSaveButton"), err))
        return 1;
    if (!expect(win->property("editQuotaError").toString().contains(QStringLiteral("disk I/O")),
                QStringLiteral("A non-numeric I/O limit must be rejected"), err))
        return 1;

    if (!set_field_text(io, QStringLiteral("quotaIoField"), QStringLiteral("200"), err))
        return 1;
    if (!click_control(save, QStringLiteral("quotaSaveButton"), err))
        return 1;
    if (!expect(win->property("editQuotaError").toString().contains(QStringLiteral("flutter-pos")),
                QStringLiteral("A fully valid quota form must only fail on the missing demo engine environment"),
                err))
        return 1;

    win->setProperty("editQuotaError", QString());
    pump_events();
    win->setProperty("editQuotasVisible", false);
    pump_events(120);
    return 0;
}

int scenario_network_allowlist_editor(QQuickWindow *win, Backend &backend, QString &err) {
    backend.setSelectedIndex(1);
    pump_events(120);

    QQuickItem *allowlist_chip = wait_for_visible_item(win, QStringLiteral("networkModeChip-allowlist"));
    QQuickItem *offline_chip = wait_for_visible_item(win, QStringLiteral("networkModeChip-offline"));
    if (!require_item(allowlist_chip, QStringLiteral("networkModeChip-allowlist"), err)
        || !require_item(offline_chip, QStringLiteral("networkModeChip-offline"), err))
        return 1;

    // Selecting the allowlist chip opens the ACL editor without touching Incus.
    if (!click_control(allowlist_chip, QStringLiteral("networkModeChip-allowlist"), err))
        return 1;
    if (!expect(win->property("isEditingNetworkAllowlist").toBool(),
                QStringLiteral("Clicking the Allowlist chip must open the ACL editor"), err))
        return 1;

    QQuickItem *input = wait_for_visible_item(win, QStringLiteral("networkAllowlistInput"));
    QQuickItem *apply = wait_for_visible_item(win, QStringLiteral("networkApplyButton"));
    if (!require_item(input, QStringLiteral("networkAllowlistInput"), err)
        || !require_item(apply, QStringLiteral("networkApplyButton"), err))
        return 1;

    win->setProperty("networkAllowlistDraft", QString());
    pump_events();
    if (!expect(apply->property("disabled").toBool(),
                QStringLiteral("Apply ACL must stay disabled with an empty draft"), err))
        return 1;

    if (!set_field_text(input, QStringLiteral("networkAllowlistInput"),
                        QStringLiteral("999.999.999.999/33"), err))
        return 1;
    if (!expect(apply->property("disabled").toBool() == false,
                QStringLiteral("Apply ACL must enable once the draft has content"), err))
        return 1;

    if (!click_control(apply, QStringLiteral("networkApplyButton"), err))
        return 1;
    if (!expect(!backend.getErrorMessage().trimmed().isEmpty(),
                QStringLiteral("An invalid CIDR must surface a backend validation error"), err))
        return 1;
    if (!expect(!backend.getBusy(),
                QStringLiteral("An invalid CIDR must never start a background task"), err))
        return 1;
    backend.clearError();

    win->setProperty("networkAllowlistDraft", QString());
    win->setProperty("isEditingNetworkAllowlist", false);
    pump_events(80);
    backend.setSelectedIndex(0);
    pump_events(80);
    return 0;
}

int scenario_restore_options(QQuickWindow *win, Backend &backend, QString &err) {
    backend.setSelectedIndex(0);
    win->setProperty("restoreSnapshotName", QStringLiteral("clean-sdk"));
    win->setProperty("restoreHasSystem", true);
    win->setProperty("restoreHasWorkspace", true);
    win->setProperty("restoreMode", QStringLiteral("both"));
    win->setProperty("restoreDialogVisible", true);
    pump_events(140);

    QQuickItem *system_option = wait_for_visible_item(win, QStringLiteral("restoreOption-system"));
    QQuickItem *workspace_option = wait_for_visible_item(win, QStringLiteral("restoreOption-workspace"));
    if (!require_item(system_option, QStringLiteral("restoreOption-system"), err)
        || !require_item(workspace_option, QStringLiteral("restoreOption-workspace"), err))
        return 1;
    if (!require_item(wait_for_visible_item(win, QStringLiteral("restoreConfirmButton")),
                      QStringLiteral("restoreConfirmButton"), err))
        return 1;

    if (!click_item(win, workspace_option, QStringLiteral("restoreOption-workspace"), err))
        return 1;
    if (!expect(win->property("restoreMode").toString() == QStringLiteral("workspace"),
                QStringLiteral("Selecting the workspace option must set restoreMode"), err))
        return 1;
    if (!expect(find_visible_item(win->contentItem(), QStringLiteral("restoreNote")) != nullptr,
                QStringLiteral("The workspace restore must show the safety-snapshot note"), err))
        return 1;

    if (!click_item(win, system_option, QStringLiteral("restoreOption-system"), err))
        return 1;
    if (!expect(win->property("restoreMode").toString() == QStringLiteral("system"),
                QStringLiteral("Selecting the system option must set restoreMode"), err))
        return 1;
    if (!expect(find_visible_item(win->contentItem(), QStringLiteral("restoreNote")) == nullptr,
                QStringLiteral("System-only restore must hide the workspace note"), err))
        return 1;

    if (dismiss_dialog(win, "restoreDialogVisible", QStringLiteral("restore"), err) != 0)
        return 1;

    // A snapshot without a workspace archive must not offer the workspace mode.
    win->setProperty("restoreHasSystem", true);
    win->setProperty("restoreHasWorkspace", false);
    win->setProperty("restoreMode", QStringLiteral("system"));
    win->setProperty("restoreDialogVisible", true);
    pump_events(140);

    workspace_option = wait_for_visible_item(win, QStringLiteral("restoreOption-workspace"));
    if (!require_item(workspace_option, QStringLiteral("restoreOption-workspace"), err))
        return 1;
    if (!expect(!workspace_option->property("enabled").toBool(),
                QStringLiteral("The workspace option must be disabled without a workspace archive"), err))
        return 1;
    if (!expect(win->property("restoreMode").toString() == QStringLiteral("system"),
                QStringLiteral("A disabled restore option must not change the mode"), err))
        return 1;

    return close_with_header(win, "restoreDialogVisible", QStringLiteral("restore"), err);
}

int scenario_first_run_dialog(QQuickWindow *win, Backend &backend, const QString &project_dir,
                             QString &err) {
    if (!expect(backend.getFirstRun(),
                QStringLiteral("The first-run modal must be active before configuration completes"), err))
        return 1;

    QQuickItem *path_field = wait_for_visible_item(win, QStringLiteral("firstRunPathField"), 10000);
    QQuickItem *continue_button = wait_for_visible_item(win, QStringLiteral("firstRunContinueButton"), 10000);
    if (!require_item(path_field, QStringLiteral("firstRunPathField"), err)
        || !require_item(continue_button, QStringLiteral("firstRunContinueButton"), err))
        return 1;
    if (!expect(path_field->property("text").toString().startsWith(QStringLiteral("/")),
                QStringLiteral("The first-run path field must start with the absolute default path"), err))
        return 1;

    // An unwritable target must fail without writing configuration. A regular
    // file in the middle of the path is portable even when the test runs as
    // root, unlike permission bits.
    const QString blocker = project_dir + QStringLiteral("/first-run-blocker");
    QFile blocker_file(blocker);
    if (!blocker_file.open(QIODevice::WriteOnly)) {
        err = QStringLiteral("Could not create the first-run path blocker file");
        return 1;
    }
    blocker_file.write("blocker");
    blocker_file.close();

    if (!set_field_text(path_field, QStringLiteral("firstRunPathField"),
                        blocker + QStringLiteral("/location"), err))
        return 1;
    if (!click_control(continue_button, QStringLiteral("firstRunContinueButton"), err))
        return 1;
    if (!expect(!win->property("firstRunError").toString().isEmpty(),
                QStringLiteral("An unwritable first-run location must surface a validation error"), err))
        return 1;
    if (!require_item(wait_for_visible_item(win, QStringLiteral("firstRunErrorBanner")),
                      QStringLiteral("firstRunErrorBanner"), err))
        return 1;

    // First run is intentionally blocking: Escape must not dismiss it.
    if (!send_platform_key(win, Qt::Key_Escape, Qt::NoModifier, QString(), err))
        return 1;
    if (!expect(backend.getFirstRun(), QStringLiteral("Escape must not dismiss the blocking first-run modal"), err))
        return 1;

    // With no environments the main content shows the onboarding empty state.
    if (!expect(backend.getCount() == 0,
                QStringLiteral("A fresh first-run backend must not contain environments"), err))
        return 1;
    if (!require_item(find_visible_item(win->contentItem(), QStringLiteral("emptyStatePanel")),
                      QStringLiteral("emptyStatePanel"), err))
        return 1;
    if (!expect(contains_visible_text(win->contentItem(), QStringLiteral("No Isolated Environments Yet")),
                QStringLiteral("The empty-state headline must be visible"), err))
        return 1;
    if (!require_item(find_visible_item(win->contentItem(), QStringLiteral("emptyStateCreateButton")),
                      QStringLiteral("emptyStateCreateButton"), err))
        return 1;

    win->setProperty("firstRunError", QString());
    pump_events();
    return 0;
}

// ---------------------------------------------------------------------------
// Dialog flows
// ---------------------------------------------------------------------------

int scenario_backups_import_selection(QQuickWindow *win, Backend &backend, QString &err) {
    backend.setSelectedIndex(0);
    win->setProperty("backupsVisible", true);
    pump_events(160);

    QQuickItem *list = wait_for_visible_item(win, QStringLiteral("backupsArchivesList"));
    QQuickItem *import_button = wait_for_visible_item(win, QStringLiteral("backupsImportButton"));
    QQuickItem *export_button = wait_for_visible_item(win, QStringLiteral("backupsExportButton"));
    if (!require_item(list, QStringLiteral("backupsArchivesList"), err)
        || !require_item(import_button, QStringLiteral("backupsImportButton"), err)
        || !require_item(export_button, QStringLiteral("backupsExportButton"), err))
        return 1;

    if (!expect(list->property("count").toInt() == 1,
                QStringLiteral("The demo backup list should contain exactly one archive"), err))
        return 1;
    if (!expect(import_button->property("disabled").toBool(),
                QStringLiteral("Import must stay disabled without a chosen archive and name"), err))
        return 1;
    if (!expect(export_button->property("disabled").toBool() == false,
                QStringLiteral("Export must be enabled with a selected environment"), err))
        return 1;

    QQuickItem *select = wait_for_visible_item(win, QStringLiteral("backupsSelectButton"));
    if (!click_control(select, QStringLiteral("backupsSelectButton"), err))
        return 1;
    if (!expect(!win->property("importBackupFile").toString().isEmpty(),
                QStringLiteral("Selecting an archive must fill the import path"), err))
        return 1;
    if (!expect(win->property("importNewName").toString() == QStringLiteral("flutter-pos-restored"),
                QStringLiteral("Selecting an archive must suggest a restored environment name"), err))
        return 1;
    if (!expect(import_button->property("disabled").toBool() == false,
                QStringLiteral("Import must enable after choosing an archive"), err))
        return 1;

    win->setProperty("importNewName", QString());
    pump_events();
    if (!expect(import_button->property("disabled").toBool(),
                QStringLiteral("Import must require a new environment name"), err))
        return 1;

    // With no selected environment the export card explains why export is off.
    backend.setSelectedIndex(-1);
    pump_events(160);
    if (!expect(export_button->property("disabled").toBool(),
                QStringLiteral("Export must be disabled without a selected environment"), err))
        return 1;
    if (!expect(contains_visible_text(win->contentItem(), QStringLiteral("No environment selected to export")),
                QStringLiteral("The export card must explain the empty selection"), err))
        return 1;

    win->setProperty("importBackupFile", QString());
    win->setProperty("importNewName", QString());
    if (close_with_header(win, "backupsVisible", QStringLiteral("backups"), err) != 0)
        return 1;
    backend.setSelectedIndex(0);
    pump_events(80);
    return 0;
}

int scenario_history_tabs(QQuickWindow *win, Backend &backend, QString &err) {
    backend.setSelectedIndex(0);
    if (!QMetaObject::invokeMethod(win, "openHistoryDialog", Qt::DirectConnection)) {
        err = QStringLiteral("AppState does not expose openHistoryDialog()");
        return 1;
    }
    pump_events(200);
    if (!expect(win->property("historyVisible").toBool(),
                QStringLiteral("openHistoryDialog must show the history dialog"), err))
        return 1;

    nudge_dialog_layout(win);

    QQuickItem *task_list = wait_for_visible_item(win, QStringLiteral("historyTaskList"));
    QQuickItem *clear = wait_for_visible_item(win, QStringLiteral("historyClearButton"));
    QQuickItem *log = wait_for_item(win, QStringLiteral("historyLogText"));
    if (!require_item(task_list, QStringLiteral("historyTaskList"), err)
        || !require_item(clear, QStringLiteral("historyClearButton"), err)
        || !require_item(log, QStringLiteral("historyLogText"), err))
        return 1;

    if (!expect(task_list->property("count").toInt() == 2,
                QStringLiteral("The demo history should list two completed operations"), err))
        return 1;
    if (!expect(clear->property("disabled").toBool() == false,
                QStringLiteral("Clear must be enabled while history entries exist"), err))
        return 1;
    if (!expect(win->property("selectedHistoryId").toString() == QStringLiteral("demo-1"),
                QStringLiteral("Opening history must select the newest operation"), err))
        return 1;
    if (!expect(contains_visible_text(win->contentItem(), QStringLiteral("OK")),
                QStringLiteral("Successful entries must show an OK badge"), err))
        return 1;

    // A very long log body must stay bound to the read-only pane.
    const QString long_log = QStringLiteral("AIBOX_HISTORY_LONG_LOG_LINE\n").repeated(200);
    win->setProperty("selectedHistoryLog", long_log);
    pump_events(80);
    if (!expect(log->property("text").toString().size() == long_log.size(),
                QStringLiteral("The log pane must render the full selected log"), err))
        return 1;
    win->setProperty("selectedHistoryLog", QString());

    win->setProperty("historyTab", 1);
    pump_events(140);
    QQuickItem *replay = wait_for_visible_item(win, QStringLiteral("historyReplayButton"));
    QQuickItem *session_list = wait_for_visible_item(win, QStringLiteral("historySessionList"));
    if (!require_item(replay, QStringLiteral("historyReplayButton"), err)
        || !require_item(session_list, QStringLiteral("historySessionList"), err))
        return 1;
    if (!expect(session_list->property("count").toInt() == 1,
                QStringLiteral("The demo recorded-session list should contain one entry"), err))
        return 1;
    if (!expect(replay->property("disabled").toBool() == false,
                QStringLiteral("Replay must be enabled for a session with timing data"), err))
        return 1;
    win->setProperty("selectedSessionHasTiming", false);
    pump_events();
    if (!expect(replay->property("disabled").toBool(),
                QStringLiteral("Replay must be disabled for a session without timing data"), err))
        return 1;
    win->setProperty("selectedSessionHasTiming", true);
    win->setProperty("historyTab", 0);
    pump_events(120);

    return dismiss_dialog(win, "historyVisible", QStringLiteral("history"), err);
}

int scenario_stale_confirm_flow(QQuickWindow *win, Backend &backend, QString &err) {
    backend.setSelectedIndex(0);
    if (!QMetaObject::invokeMethod(win, "openStaleReportDialog", Qt::DirectConnection)) {
        err = QStringLiteral("AppState does not expose openStaleReportDialog()");
        return 1;
    }
    pump_events(200);
    if (!expect(win->property("staleReportVisible").toBool(),
                QStringLiteral("openStaleReportDialog must show the stale report"), err))
        return 1;

    QQuickItem *wipe = wait_for_visible_item(win, QStringLiteral("staleWipeButton"));
    if (!require_item(wipe, QStringLiteral("staleWipeButton"), err))
        return 1;
    if (!expect(contains_visible_text(win->contentItem(), QStringLiteral("desktop-studio")),
                QStringLiteral("The demo report must list desktop-studio as stale"), err))
        return 1;

    // Wipe only arms the confirmation bar; nothing is destroyed here.
    if (!click_control(wipe, QStringLiteral("staleWipeButton"), err))
        return 1;
    if (!expect(win->property("staleConfirmAction").toString() == QStringLiteral("wipe"),
                QStringLiteral("Wipe must arm the inline confirmation"), err))
        return 1;
    if (!require_item(wait_for_visible_item(win, QStringLiteral("staleConfirmBar")),
                      QStringLiteral("staleConfirmBar"), err))
        return 1;
    if (!expect(contains_visible_text(win->contentItem(), QStringLiteral("desktop-studio")),
                QStringLiteral("The confirmation bar must name the target environment"), err))
        return 1;

    // First Escape only cancels the pending action.
    if (!send_platform_key(win, Qt::Key_Escape, Qt::NoModifier, QString(), err))
        return 1;
    if (!expect(win->property("staleConfirmAction").toString().isEmpty(),
                QStringLiteral("Escape must cancel the armed stale action"), err))
        return 1;
    if (!expect(win->property("staleReportVisible").toBool(),
                QStringLiteral("Cancelling a stale action must keep the report open"), err))
        return 1;
    if (!expect(find_visible_item(win->contentItem(), QStringLiteral("staleConfirmBar")) == nullptr,
                QStringLiteral("The confirmation bar must hide after cancelling"), err))
        return 1;

    return dismiss_dialog(win, "staleReportVisible", QStringLiteral("stale report"), err);
}

int scenario_egress_empty_state(QQuickWindow *win, Backend &backend, QString &err) {
    backend.setSelectedIndex(0);
    win->setProperty("egressVisible", true);
    pump_events(140);

    // Nothing has been fetched yet, so the dialog must explain the empty state.
    if (!require_item(wait_for_visible_item(win, QStringLiteral("egressEmptyText")),
                      QStringLiteral("egressEmptyText"), err))
        return 1;

    backend.refreshEgressLog(QStringLiteral("flutter-pos"));
    pump_events(200);
    QQuickItem *list = wait_for_visible_item(win, QStringLiteral("egressList"));
    if (!require_item(list, QStringLiteral("egressList"), err))
        return 1;
    if (!expect(list->property("count").toInt() == 3,
                QStringLiteral("The demo egress log should contain three destinations"), err))
        return 1;
    if (!expect(find_visible_item(win->contentItem(), QStringLiteral("egressEmptyText")) == nullptr,
                QStringLiteral("The empty state must hide once entries exist"), err))
        return 1;
    if (!expect(contains_visible_text(win->contentItem(), QStringLiteral("140.82.121.4")),
                QStringLiteral("The egress list must render the captured destination"), err))
        return 1;

    return dismiss_dialog(win, "egressVisible", QStringLiteral("egress"), err);
}

int scenario_tools_flow(QQuickWindow *win, Backend &backend, QString &err) {
    backend.setSelectedIndex(0);
    win->setProperty("toolsVisible", true);
    pump_events(140);

    const char *rows[] = {"toolsSecretsRow", "toolsBackupsRow", "toolsHistoryRow", "toolsStaleRow"};
    for (const char *row : rows) {
        QQuickItem *item = wait_for_visible_item(win, QString::fromLatin1(row));
        if (!require_item(item, QString::fromLatin1(row), err))
            return 1;
        if (!expect(!item->property("disabled").toBool(),
                    QStringLiteral("Tools row '%1' must be enabled after first run").arg(QString::fromLatin1(row)),
                    err))
            return 1;
    }

    QQuickItem *backups_row = wait_for_visible_item(win, QStringLiteral("toolsBackupsRow"));
    if (!click_control(backups_row, QStringLiteral("toolsBackupsRow"), err))
        return 1;
    if (!expect(!win->property("toolsVisible").toBool(),
                QStringLiteral("Choosing a tool must close the Tools dialog"), err))
        return 1;
    if (!expect(win->property("backupsVisible").toBool(),
                QStringLiteral("Choosing Backups must open the backups dialog"), err))
        return 1;

    return dismiss_dialog(win, "backupsVisible", QStringLiteral("backups"), err);
}

int scenario_stop_dialog(QQuickWindow *win, Backend &backend, QString &err) {
    backend.setSelectedIndex(0);
    win->setProperty("stopConfirmVisible", true);
    pump_events(140);

    QQuickItem *stop = wait_for_visible_item(win, QStringLiteral("stopConfirmButton"));
    if (!require_item(stop, QStringLiteral("stopConfirmButton"), err))
        return 1;
    if (!expect(!stop->property("disabled").toBool(),
                QStringLiteral("Stop must be enabled for a running environment"), err))
        return 1;
    if (dismiss_dialog(win, "stopConfirmVisible", QStringLiteral("stop"), err) != 0)
        return 1;

    // A stopped/template environment cannot be stopped again.
    backend.setSelectedIndex(2);
    pump_events(120);
    win->setProperty("stopConfirmVisible", true);
    pump_events(160);
    stop = wait_for_visible_item(win, QStringLiteral("stopConfirmButton"));
    if (!require_item(stop, QStringLiteral("stopConfirmButton"), err))
        return 1;
    if (!expect(stop->property("disabled").toBool(),
                QStringLiteral("Stop must be disabled for a stopped environment"), err))
        return 1;
    if (dismiss_dialog(win, "stopConfirmVisible", QStringLiteral("stop"), err) != 0)
        return 1;

    backend.setSelectedIndex(0);
    pump_events(80);
    return 0;
}

int scenario_readme_editor(QQuickWindow *win, Backend &backend, QString &err) {
    Q_UNUSED(backend);
    win->setProperty("readmeEnvName", "flutter-pos");
    win->setProperty("readmeTab", 0);
    win->setProperty("readmeVisible", true);
    pump_events(150);

    QQuickItem *preview =
        wait_for_visible_item(win, QStringLiteral("readmePreview"));
    if (!require_item(preview, QStringLiteral("readmePreview"), err))
        return 1;
    if (find_visible_item(win->contentItem(), QStringLiteral("readmeEditor"))) {
        err = QStringLiteral("The code editor was visible on the Preview tab");
        return 1;
    }
    QQuickItem *previewText =
        wait_for_visible_item(win, QStringLiteral("readmePreviewText"));
    if (!require_item(previewText, QStringLiteral("readmePreviewText"), err))
        return 1;
    if (!previewText->property("selectByMouse").toBool()
        || !previewText->property("readOnly").toBool()) {
        err = QStringLiteral("The preview must be selectable with the mouse and read-only");
        return 1;
    }
    // Drag across the first preview line: a guard or read-only regression must
    // leave selectedText empty.
    const QPointF dragStart = previewText->mapToScene(QPointF(4.0, 6.0));
    const QPointF dragMiddle = previewText->mapToScene(
        QPointF(previewText->width() / 2.0, 12.0));
    const QPointF dragEnd = previewText->mapToScene(
        QPointF(previewText->width() - 4.0, 18.0));
    QMouseEvent press(QEvent::MouseButtonPress, dragStart, dragStart,
                      Qt::LeftButton, Qt::LeftButton, Qt::NoModifier);
    QMouseEvent drag(QEvent::MouseMove, dragMiddle, dragMiddle,
                     Qt::NoButton, Qt::LeftButton, Qt::NoModifier);
    QMouseEvent release(QEvent::MouseButtonRelease, dragEnd, dragEnd,
                        Qt::LeftButton, Qt::NoButton, Qt::NoModifier);
    QCoreApplication::sendEvent(win, &press);
    QCoreApplication::sendEvent(win, &drag);
    QCoreApplication::sendEvent(win, &release);
    pump_events(120);
    if (previewText->property("selectedText").toString().isEmpty()) {
        err = QStringLiteral("Dragging in the preview did not select any text");
        return 1;
    }
    QQuickItem *copyCode =
        wait_for_visible_item(win, QStringLiteral("readmeCodeCopyButton"));
    if (!require_item(copyCode, QStringLiteral("readmeCodeCopyButton"), err))
        return 1;
    if (!contains_visible_text(win->contentItem(),
                               QStringLiteral("cargo fmt --all --check"))) {
        err = QStringLiteral("The fenced code block did not render in the preview");
        return 1;
    }

    win->setProperty("readmeTab", 1);
    pump_events(120);
    QQuickItem *editor =
        wait_for_visible_item(win, QStringLiteral("readmeEditor"));
    QQuickItem *save =
        wait_for_visible_item(win, QStringLiteral("readmeSaveButton"));
    QQuickItem *paste =
        wait_for_visible_item(win, QStringLiteral("readmePasteImageButton"));
    if (!require_item(editor, QStringLiteral("readmeEditor"), err)
        || !require_item(save, QStringLiteral("readmeSaveButton"), err)
        || !require_item(paste, QStringLiteral("readmePasteImageButton"), err))
        return 1;
    if (!control_disabled(save)) {
        err = QStringLiteral("Save was enabled before the README changed");
        return 1;
    }

    if (!set_field_text(editor, QStringLiteral("readmeEditor"),
                        QStringLiteral("# Edited README\n"), err))
        return 1;
    pump_events(120);
    if (control_disabled(save)) {
        err = QStringLiteral("Save stayed disabled after editing the README");
        return 1;
    }

    // Demo mode returns a relative image path, so the editor can prove that
    // Paste Image inserts Markdown that resolves under README/images.
    if (!click_control(paste, QStringLiteral("readmePasteImageButton"), err))
        return 1;
    pump_events(120);
    if (!editor->property("text").toString().contains(QStringLiteral("images/"))) {
        err = QStringLiteral("Paste Image did not insert a relative image path");
        return 1;
    }

    // The first Escape must guard the unsaved draft instead of discarding it.
    if (!send_platform_key(win, Qt::Key_Escape, Qt::NoModifier, QString(), err))
        return 1;
    if (!win->property("readmeVisible").toBool()
        || !win->property("readmeDiscardArmed").toBool()) {
        err = QStringLiteral("Escape closed the README dialog with unsaved changes");
        return 1;
    }

    if (!click_control(save, QStringLiteral("readmeSaveButton"), err))
        return 1;
    pump_events(120);
    if (!control_disabled(save)) {
        err = QStringLiteral("Save stayed enabled after a successful save");
        return 1;
    }

    return close_with_header(win, "readmeVisible", QStringLiteral("README"), err);
}

int scenario_help_overlay_content(QQuickWindow *win, Backend &backend, QString &err) {
    Q_UNUSED(backend);
    win->setProperty("helpVisible", true);
    pump_events(160);

    QQuickItem *scroll = wait_for_visible_item(win, QStringLiteral("helpShortcutsScroll"));
    if (!require_item(scroll, QStringLiteral("helpShortcutsScroll"), err))
        return 1;

    const char *expected[] = {"Ctrl+Shift+T", "Delete", "Esc", "N", "?"};
    for (const char *needle : expected) {
        if (!expect(contains_visible_text(win->contentItem(), QString::fromLatin1(needle)),
                    QStringLiteral("The shortcuts overlay must list '%1'").arg(QString::fromLatin1(needle)),
                    err))
            return 1;
    }

    QQuickItem *flickable = find_first_flickable(scroll);
    if (!require_item(flickable, QStringLiteral("helpShortcutsScroll flickable"), err))
        return 1;
    const double content_height = flickable->property("contentHeight").toDouble();
    const double view_height = flickable->height();
    if (!expect(content_height > view_height,
                QStringLiteral("The shortcuts overlay must be scrollable (content %1 <= view %2)")
                    .arg(content_height)
                    .arg(view_height),
                err))
        return 1;
    flickable->setProperty("contentY", content_height - view_height);
    pump_events();
    if (!expect(flickable->property("contentY").toDouble() > 0.0,
                QStringLiteral("Scrolling the shortcuts overlay must move its content"), err))
        return 1;

    return close_with_header(win, "helpVisible", QStringLiteral("help"), err);
}

// ---------------------------------------------------------------------------
// Focus, list and inspector behaviour
// ---------------------------------------------------------------------------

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
    if (!activate_modal_focus_scope(win, modal, err))
        return 1;
    if (!tab_focus_stays_inside(win, modal, 8, false, err))
        return 1;

    win->setProperty("createVisible", false);
    pump_events();
    return 0;
}

int scenario_backups_focus_trap(QQuickWindow *win, Backend &backend, QString &err) {
    backend.setSelectedIndex(0);
    win->setProperty("backupsVisible", true);
    if (!wait_for_visible_item(win, QStringLiteral("backupsExportButton"))) {
        err = QStringLiteral("Backups dialog did not become visible");
        return 1;
    }
    nudge_dialog_layout(win);
    pump_events(120);

    QQuickItem *modal = find_modal_card(win);
    if (!require_item(modal, QStringLiteral("backups modal card"), err))
        return 1;
    if (!activate_modal_focus_scope(win, modal, err))
        return 1;
    if (!tab_focus_stays_inside(win, modal, 12, false, err))
        return 1;
    if (!tab_focus_stays_inside(win, modal, 6, true, err))
        return 1;

    win->setProperty("backupsVisible", false);
    pump_events(120);
    return 0;
}

int scenario_focus_return(QQuickWindow *win, Backend &backend, QString &err) {
    Q_UNUSED(backend);
    QQuickItem *trigger = wait_for_visible_item(win, QStringLiteral("headerToolsButton"));
    if (!require_item(trigger, QStringLiteral("headerToolsButton"), err))
        return 1;
    // Seed focus on an active window: an inactive offscreen window can ignore
    // forceActiveFocus, leaving the focus-tracking Connections unset.
    win->requestActivate();
    pump_events(80);
    if (!QMetaObject::invokeMethod(trigger, "forceActiveFocus", Qt::DirectConnection)) {
        err = QStringLiteral("Could not focus the Tools header button");
        return 1;
    }
    pump_events();
    if (!expect(win->activeFocusItem() == trigger,
                QStringLiteral("The Tools header button did not take focus before opening a dialog"), err))
        return 1;

    // Give the focus-tracking Connections in DialogHost a full event turn so
    // the trigger is recorded before the modal takes focus. Under parallel
    // coverage runs the default single pump sometimes missed it.
    pump_events(160);
    if (!QMetaObject::invokeMethod(trigger, "clicked", Qt::DirectConnection)) {
        err = QStringLiteral("The Tools header button does not expose clicked()");
        return 1;
    }
    pump_events(160);
    if (!expect(win->property("toolsVisible").toBool(),
                QStringLiteral("Clicking Tools did not open the Tools dialog"), err))
        return 1;

    QQuickItem *modal = find_modal_card(win);
    if (!require_item(modal, QStringLiteral("tools modal card"), err))
        return 1;
    if (!activate_modal_focus_scope(win, modal, err))
        return 1;
    if (!expect(focus_inside(win, modal),
                QStringLiteral("An open modal must own the active focus"), err))
        return 1;

    if (!send_platform_key(win, Qt::Key_Escape, Qt::NoModifier, QString(), err))
        return 1;
    if (!expect(!win->property("toolsVisible").toBool(),
                QStringLiteral("Escape did not close the Tools dialog"), err))
        return 1;
    pump_events(200);

    if (!expect(win->activeFocusItem() == trigger,
                QStringLiteral("Focus did not return to the trigger after closing the dialog (active=%1, name=%2)")
                    .arg(win->activeFocusItem()
                             ? QString::fromLatin1(win->activeFocusItem()->metaObject()->className())
                             : QStringLiteral("<none>"))
                    .arg(win->activeFocusItem() ? win->activeFocusItem()->objectName() : QString()),
                err))
        return 1;
    return 0;
}

int scenario_environment_grouping(QQuickWindow *win, Backend &backend, QString &err) {
    win->setProperty("activeTab", 0);
    pump_events(120);

    QQuickItem *listRoot = wait_for_visible_item(win, QStringLiteral("environmentListRoot"));
    QQuickItem *addButton = wait_for_visible_item(win, QStringLiteral("environmentAddGroupButton"));
    if (!require_item(listRoot, QStringLiteral("environmentListRoot"), err)
        || !require_item(addButton, QStringLiteral("environmentAddGroupButton"), err))
        return 1;

    QQmlEngine *engine = qmlEngine(listRoot);
    if (!engine) {
        err = QStringLiteral("environmentListRoot has no QML engine");
        return 1;
    }
    std::unique_ptr<QQmlContext> context(new QQmlContext(engine));
    context->setContextProperty(QStringLiteral("aiboxGroupingTestList"), listRoot);

    QString lastEvalError;
    auto eval = [&](const QString &source) -> QString {
        QQmlExpression expression(context.get(), listRoot, source);
        const QVariant value = expression.evaluate();
        if (expression.hasError()) {
            lastEvalError = expression.error().toString();
            return QString();
        }
        return value.toString();
    };
    auto expectValue = [&](const QString &source, const QString &expected,
                           const QString &label) -> bool {
        const QString value = eval(source);
        if (!lastEvalError.isEmpty()) {
            err = QStringLiteral("%1: %2").arg(label, lastEvalError);
            return false;
        }
        return expect(value == expected,
                      QStringLiteral("%1: expected '%2', got '%3'").arg(label, expected, value),
                      err);
    };

    const QString envs =
        QStringLiteral("[{name:'tugas-akhir-1'},{name:'tugas-akhir-2'},"
                       "{name:'searching'},{name:'template-a'}]");
    const QString groups =
        QStringLiteral("[{name:'Tugas Akhir',"
                       "environments:['tugas-akhir-1','tugas-akhir-2']},"
                       "{name:'Empty',environments:[]}]");
    const QString defaultRows =
        QStringLiteral("aiboxGroupingTestList.computeRows(%1, %2, {}, 'Ungrouped')").arg(envs, groups);
    const QString openRows =
        QStringLiteral("aiboxGroupingTestList.computeRows(%1, %2, "
                       "{'g:Tugas Akhir': true, 'g:Empty': true, 'g:': true}, 'Ungrouped')")
            .arg(envs, groups);
    const QString closedRows =
        QStringLiteral("aiboxGroupingTestList.computeRows(%1, %2, "
                       "{'g:Tugas Akhir': false, 'g:Empty': true, 'g:': true}, 'Ungrouped')")
            .arg(envs, groups);

    // Groups render in config order, then the Ungrouped bucket, and start
    // collapsed when no expansion state exists yet.
    if (!expectValue(
            defaultRows + QStringLiteral(
                              ".rows.filter(function(r) { return r.kind === 'group' })"
                              ".map(function(r) { return r.groupTitle + ':' + r.memberCount + ':' + r.expanded })"
                              ".join('|')"),
            QStringLiteral("Tugas Akhir:2:false|Empty:0:false|Ungrouped:2:false"),
            QStringLiteral("default group headers")))
        return 1;
    if (!expectValue(defaultRows + QStringLiteral(".rows.length"), QStringLiteral("3"),
                     QStringLiteral("default collapsed row count")))
        return 1;
    if (!expectValue(defaultRows + QStringLiteral(".rowByEnv.join(',')"),
                     QStringLiteral("-1,-1,-1,-1"),
                     QStringLiteral("default collapsed environment positions")))
        return 1;

    // Expanding every bucket shows members after their own header.
    if (!expectValue(
            openRows + QStringLiteral(
                           ".rows.filter(function(r) { return r.kind === 'group' })"
                           ".map(function(r) { return r.groupTitle + ':' + r.memberCount + ':' + r.expanded })"
                           ".join('|')"),
            QStringLiteral("Tugas Akhir:2:true|Empty:0:true|Ungrouped:2:true"),
            QStringLiteral("expanded group headers")))
        return 1;
    if (!expectValue(openRows + QStringLiteral(".rows.length"), QStringLiteral("7"),
                     QStringLiteral("expanded row count")))
        return 1;
    if (!expectValue(openRows + QStringLiteral(".rowByEnv.join(',')"),
                     QStringLiteral("1,2,5,6"),
                     QStringLiteral("expanded environment positions")))
        return 1;

    // Collapsing a group removes its member rows but keeps its header.
    if (!expectValue(closedRows + QStringLiteral(".rows.length"), QStringLiteral("5"),
                     QStringLiteral("collapsed row count")))
        return 1;
    if (!expectValue(closedRows + QStringLiteral(".rowByEnv.join(',')"),
                     QStringLiteral("-1,-1,3,4"),
                     QStringLiteral("collapsed environment positions")))
        return 1;

    // The title action must open the New Group dialog.
    if (!QMetaObject::invokeMethod(addButton, "clicked", Qt::DirectConnection)) {
        err = QStringLiteral("The add-group button exposes no clicked() signal");
        return 1;
    }
    pump_events(160);
    if (!expect(win->property("groupDialogVisible").toBool(),
                QStringLiteral("The + Group button must open the New Group dialog"), err))
        return 1;
    QQuickItem *nameField = wait_for_visible_item(win, QStringLiteral("groupNameField"));
    if (!require_item(nameField, QStringLiteral("groupNameField"), err))
        return 1;
    if (!send_platform_key(win, Qt::Key_Escape, Qt::NoModifier, QString(), err))
        return 1;
    if (!expect(!win->property("groupDialogVisible").toBool(),
                QStringLiteral("Escape must close the New Group dialog"), err))
        return 1;
    pump_events(120);

    // The demo backend stores a real group in config and the list follows the
    // environmentGroups property; collapsing and deleting it change only rows.
    const QString createError = backend.createEnvironmentGroup(QStringLiteral("Projects"));
    if (!expect(createError.isEmpty(),
                QStringLiteral("createEnvironmentGroup failed: %1").arg(createError), err))
        return 1;
    pump_events(220);
    QQuickItem *envList = wait_for_visible_item(win, QStringLiteral("environmentList"));
    if (!require_item(envList, QStringLiteral("environmentList"), err))
        return 1;
    if (!expect(envList->property("count").toInt() == 2,
                QStringLiteral("Groups must start collapsed when the app opens"), err))
        return 1;
    QAbstractItemModel *rowsModel =
        qobject_cast<QAbstractItemModel *>(envList->property("model").value<QObject *>());
    if (!expect(rowsModel != nullptr, QStringLiteral("environmentList has no row model"), err))
        return 1;
    auto roleFor = [&](const char *name) -> int {
        const QHash<int, QByteArray> roles = rowsModel->roleNames();
        for (auto it = roles.cbegin(); it != roles.cend(); ++it) {
            if (it.value() == name)
                return it.key();
        }
        return -1;
    };
    const int kindRole = roleFor("kind");
    const int titleRole = roleFor("groupTitle");
    const int nameRole = roleFor("name");
    if (!expect(kindRole >= 0 && titleRole >= 0 && nameRole >= 0,
                QStringLiteral("environmentList model is missing grouping roles"), err))
        return 1;
    auto rowValue = [&](int row, int role) {
        return rowsModel->data(rowsModel->index(row, 0), role).toString();
    };
    if (!expect(rowValue(0, kindRole) == QStringLiteral("group")
                    && rowValue(0, titleRole) == QStringLiteral("Projects"),
                QStringLiteral("The created group header is missing from the model"), err))
        return 1;
    if (!expect(rowValue(1, titleRole) == QStringLiteral("Ungrouped"),
                QStringLiteral("The Ungrouped header must follow the real groups"), err))
        return 1;

    // Expand both buckets for the drag target; the drop must not depend on a
    // default-open list.
    eval(QStringLiteral(
        "aiboxGroupingTestList.toggleGroup('Projects');"
        "aiboxGroupingTestList.toggleGroup('');"));
    pump_events(300);
    if (!expect(envList->property("count").toInt() == 5,
                QStringLiteral("Expanding both buckets must reveal every environment"), err))
        return 1;

    QMetaObject::invokeMethod(envList, "positionViewAtBeginning", Qt::DirectConnection);
    QMetaObject::invokeMethod(envList, "forceLayout", Qt::DirectConnection);
    envList->setProperty("contentY", 0.0);
    pump_events(200);
    const double dropX = envList->width() / 2.0;
    double dropY = -1.0;
    QString scanHits;
    for (double y = 4.0; y < envList->height(); y += 8.0) {
        const QString hit = eval(
            QStringLiteral("aiboxGroupingTestList.groupKeyAt(%1, %2)").arg(dropX).arg(y));
        scanHits += QStringLiteral("%1=%2;").arg(y).arg(hit);
        if (hit == QStringLiteral("group:Projects")) {
            dropY = y;
            break;
        }
    }
    if (!expect(dropY >= 0.0,
                QStringLiteral("The Projects header is not visible in the list viewport (%1)")
                    .arg(scanHits),
                err)) {
        QString itemDump;
        itemDump += QStringLiteral("contentY=%1;").arg(envList->property("contentY").toDouble());
        QQuickItem *content = envList->property("contentItem").value<QQuickItem *>();
        if (content) {
            for (QQuickItem *child : content->childItems()) {
                itemDump += QStringLiteral("y=%1 h=%2 title=%3 name=%4;")
                                .arg(child->y())
                                .arg(child->height())
                                .arg(child->property("groupTitle").toString(),
                                     child->property("name").toString());
            }
        }
        err += QStringLiteral(" items: %1").arg(itemDump);
        return 1;
    }
    const QString dropped = eval(
        QStringLiteral("aiboxGroupingTestList.dropEnvironmentAt('flutter-pos', %1, %2)")
            .arg(dropX)
            .arg(dropY));
    if (!expect(dropped == QStringLiteral("group:Projects"),
                QStringLiteral("Drop hit-testing resolved '%1' instead of Projects").arg(dropped),
                err))
        return 1;
    pump_events(220);
    if (!expect(envList->property("count").toInt() == 5,
                QStringLiteral("Moving a member between groups must keep the row count"), err))
        return 1;
    QString rowDump;
    for (int row = 0; row < rowsModel->rowCount(); ++row) {
        rowDump += QStringLiteral("[%1 %2|%3|%4]")
                       .arg(row)
                       .arg(rowValue(row, kindRole), rowValue(row, titleRole),
                            rowValue(row, nameRole));
    }
    rowDump += QStringLiteral(" notice:") + win->property("configNotice").toString();
    rowDump += QStringLiteral(" groups:");
    const QList<QVariant> backendGroups = backend.environment_groups();
    for (const QVariant &groupValue : backendGroups) {
        const QVariantMap group = groupValue.toMap();
        rowDump += group.value(QStringLiteral("name")).toString() + QStringLiteral(",")
                   + group.value(QStringLiteral("environments")).toStringList().join('+')
                   + QStringLiteral(";");
    }
    if (!expect(rowValue(1, nameRole) == QStringLiteral("flutter-pos"),
                QStringLiteral("The dragged environment must appear inside its group: %1")
                    .arg(rowDump),
                err))
        return 1;

    eval(QStringLiteral("aiboxGroupingTestList.toggleGroup('Projects')"));
    pump_events(220);
    if (!expect(envList->property("count").toInt() == 4,
                QStringLiteral("Collapsing one group must hide only its member rows"), err))
        return 1;
    if (!expect(rowValue(0, kindRole) == QStringLiteral("group")
                    && rowValue(1, titleRole) == QStringLiteral("Ungrouped"),
                QStringLiteral("A collapsed group keeps its header above Ungrouped"), err))
        return 1;

    // Deleting a group from the header must ask for confirmation before the
    // list changes; Escape cancels and keeps the group.
    eval(QStringLiteral("aiboxGroupingTestList.requestGroupDelete('Projects')"));
    if (!lastEvalError.isEmpty()) {
        err = QStringLiteral("requestGroupDelete: %1").arg(lastEvalError);
        return 1;
    }
    pump_events(180);
    if (!expect(win->property("groupDeleteVisible").toBool(),
                QStringLiteral("The group × must open the delete confirmation"), err))
        return 1;
    QQuickItem *deleteConfirm =
        wait_for_visible_item(win, QStringLiteral("groupDeleteConfirmButton"));
    if (!require_item(deleteConfirm, QStringLiteral("groupDeleteConfirmButton"), err))
        return 1;
    auto groupExists = [&](const QString &name) {
        const QList<QVariant> groups = backend.environment_groups();
        for (const QVariant &groupValue : groups) {
            if (groupValue.toMap().value(QStringLiteral("name")).toString() == name)
                return true;
        }
        return false;
    };
    if (!expect(groupExists(QStringLiteral("Projects")),
                QStringLiteral("Opening the confirmation must not delete the group yet"), err))
        return 1;
    if (!send_platform_key(win, Qt::Key_Escape, Qt::NoModifier, QString(), err))
        return 1;
    pump_events(180);
    if (!expect(!win->property("groupDeleteVisible").toBool(),
                QStringLiteral("Escape must close the delete confirmation"), err))
        return 1;
    if (!expect(groupExists(QStringLiteral("Projects")),
                QStringLiteral("Cancelling must keep the group"), err))
        return 1;

    eval(QStringLiteral("aiboxGroupingTestList.requestGroupDelete('Projects')"));
    if (!lastEvalError.isEmpty()) {
        err = QStringLiteral("requestGroupDelete: %1").arg(lastEvalError);
        return 1;
    }
    pump_events(180);
    deleteConfirm = wait_for_visible_item(win, QStringLiteral("groupDeleteConfirmButton"));
    if (!require_item(deleteConfirm, QStringLiteral("groupDeleteConfirmButton"), err))
        return 1;
    if (!QMetaObject::invokeMethod(deleteConfirm, "clicked", Qt::DirectConnection)) {
        err = QStringLiteral("The delete confirmation button exposes no clicked() signal");
        return 1;
    }
    pump_events(240);
    if (!expect(!groupExists(QStringLiteral("Projects")),
                QStringLiteral("Confirming must delete the group"), err))
        return 1;
    if (!expect(envList->property("count").toInt() == 3,
                QStringLiteral("Deleting the last group must restore the plain list"), err))
        return 1;
    return 0;
}

int scenario_environment_selection(QQuickWindow *win, Backend &backend, QString &err) {
    win->setProperty("activeTab", 0);
    backend.setSelectedIndex(0);
    pump_events(160);

    QQuickItem *list = wait_for_visible_item(win, QStringLiteral("environmentList"));
    QQuickItem *name_label = wait_for_visible_item(win, QStringLiteral("inspectorEnvName"));
    QQuickItem *start_stop = wait_for_visible_item(win, QStringLiteral("inspectorStartStopButton"));
    QQuickItem *primary = wait_for_visible_item(win, QStringLiteral("inspectorPrimaryButton"));
    if (!require_item(list, QStringLiteral("environmentList"), err)
        || !require_item(name_label, QStringLiteral("inspectorEnvName"), err)
        || !require_item(start_stop, QStringLiteral("inspectorStartStopButton"), err)
        || !require_item(primary, QStringLiteral("inspectorPrimaryButton"), err))
        return 1;

    if (!expect(list->property("count").toInt() == 3,
                QStringLiteral("The demo environment list must show three rows"), err))
        return 1;
    if (!expect(name_label->property("text").toString() == QStringLiteral("flutter-pos"),
                QStringLiteral("The inspector must show the selected environment"), err))
        return 1;
    if (!expect(start_stop->property("label").toString() == QStringLiteral("Stop OS"),
                QStringLiteral("A running environment must offer Stop OS"), err))
        return 1;
    if (!expect(primary->property("label").toString() == QStringLiteral("Enter OS Terminal"),
                QStringLiteral("A container environment must offer Enter OS Terminal"), err))
        return 1;

    // The Down shortcut must move selection through the list and inspector.
    if (!send_platform_key(win, Qt::Key_Down, Qt::NoModifier, QString(), err))
        return 1;
    if (!expect(backend.getSelectedIndex() == 1,
                QStringLiteral("Pressing Down must select the next environment"), err))
        return 1;
    if (!expect(name_label->property("text").toString() == QStringLiteral("desktop-studio"),
                QStringLiteral("The inspector must follow the list selection"), err))
        return 1;

    // A template offers cloning instead of entering.
    backend.setSelectedIndex(2);
    pump_events(160);
    if (!expect(name_label->property("text").toString() == QStringLiteral("saas-backend"),
                QStringLiteral("The template environment must be inspectable"), err))
        return 1;
    if (!expect(start_stop->property("disabled").toBool(),
                QStringLiteral("A template must not offer Start OS"), err))
        return 1;
    if (!expect(primary->property("label").toString() == QStringLiteral("New from Template"),
                QStringLiteral("A template must offer New from Template"), err))
        return 1;
    if (!expect(contains_visible_text(win->contentItem(), QStringLiteral("TEMPLATE")),
                QStringLiteral("The list must badge templates"), err))
        return 1;

    // Status banner reflects backend errors and clears on dismiss. A demo
    // environment now accepts file access, so use a missing one to reject.
    backend.enableFileAccess(QStringLiteral("missing-env"));
    pump_events(140);
    QQuickItem *banner = wait_for_visible_item(win, QStringLiteral("statusBanner"));
    if (!require_item(banner, QStringLiteral("statusBanner"), err))
        return 1;
    if (!expect(!backend.getErrorMessage().trimmed().isEmpty(),
                QStringLiteral("A rejected action must set a backend error"), err))
        return 1;
    backend.clearError();
    pump_events(140);
    if (!expect(find_visible_item(win->contentItem(), QStringLiteral("statusBanner")) == nullptr,
                QStringLiteral("Clearing the backend error must hide the status banner"), err))
        return 1;

    backend.setSelectedIndex(0);
    pump_events(80);
    return 0;
}


} // namespace

namespace {

int checked(const QString &name, int rc, QString &err) {
    if (rc != 0 && err.isEmpty())
        err = QStringLiteral("scenario '%1' failed without a message").arg(name);
    return rc;
}

} // namespace

namespace qmlscenarios {

bool uses_demo_mode(const QString &name) {
    // The first-run modal only exists before a configuration is completed, and
    // demo mode marks first run as done.
    return name != QStringLiteral("first_run_dialog");
}

int run(const QString &name, QQuickWindow *win, Backend &backend, const QString &project_dir,
        QString &err) {
    if (name == QStringLiteral("create_validation"))
        return checked(name, scenario_create_validation(win, backend, err), err);
    if (name == QStringLiteral("create_template_mode"))
        return checked(name, scenario_create_template_mode(win, backend, err), err);
    if (name == QStringLiteral("clone_validation"))
        return checked(name, scenario_clone_validation(win, backend, err), err);
    if (name == QStringLiteral("settings_toggle"))
        return checked(name, scenario_settings_toggle(win, backend, err), err);
    if (name == QStringLiteral("shortcut_n"))
        return checked(name, scenario_shortcut_n(win, backend, err), err);
    if (name == QStringLiteral("shortcut_help"))
        return checked(name, scenario_shortcut_help(win, backend, err), err);
    if (name == QStringLiteral("escape_order"))
        return checked(name, scenario_escape_order(win, backend, err), err);
    if (name == QStringLiteral("secrets_validation"))
        return checked(name, scenario_secrets_validation(win, backend, err), err);
    if (name == QStringLiteral("ports_validation"))
        return checked(name, scenario_ports_validation(win, backend, err), err);
    if (name == QStringLiteral("mounts_validation"))
        return checked(name, scenario_mounts_validation(win, backend, project_dir, err), err);
    if (name == QStringLiteral("quotas_validation"))
        return checked(name, scenario_quotas_validation(win, backend, err), err);
    if (name == QStringLiteral("network_allowlist_editor"))
        return checked(name, scenario_network_allowlist_editor(win, backend, err), err);
    if (name == QStringLiteral("restore_options"))
        return checked(name, scenario_restore_options(win, backend, err), err);
    if (name == QStringLiteral("first_run_dialog"))
        return checked(name, scenario_first_run_dialog(win, backend, project_dir, err), err);
    if (name == QStringLiteral("backups_import_selection"))
        return checked(name, scenario_backups_import_selection(win, backend, err), err);
    if (name == QStringLiteral("history_tabs"))
        return checked(name, scenario_history_tabs(win, backend, err), err);
    if (name == QStringLiteral("stale_confirm_flow"))
        return checked(name, scenario_stale_confirm_flow(win, backend, err), err);
    if (name == QStringLiteral("egress_empty_state"))
        return checked(name, scenario_egress_empty_state(win, backend, err), err);
    if (name == QStringLiteral("tools_flow"))
        return checked(name, scenario_tools_flow(win, backend, err), err);
    if (name == QStringLiteral("stop_dialog"))
        return checked(name, scenario_stop_dialog(win, backend, err), err);
    if (name == QStringLiteral("help_overlay_content"))
        return checked(name, scenario_help_overlay_content(win, backend, err), err);
    if (name == QStringLiteral("readme_editor"))
        return checked(name, scenario_readme_editor(win, backend, err), err);
    if (name == QStringLiteral("focus_trap"))
        return checked(name, scenario_focus_trap(win, backend, err), err);
    if (name == QStringLiteral("backups_focus_trap"))
        return checked(name, scenario_backups_focus_trap(win, backend, err), err);
    if (name == QStringLiteral("focus_return"))
        return checked(name, scenario_focus_return(win, backend, err), err);
    if (name == QStringLiteral("environment_selection"))
        return checked(name, scenario_environment_selection(win, backend, err), err);
    if (name == QStringLiteral("environment_grouping"))
        return checked(name, scenario_environment_grouping(win, backend, err), err);
    if (name.endsWith(QStringLiteral("_keyboard")))
        return checked(name, qmlkeyboard::run(name, win, backend, err), err);
    err = QStringLiteral("Unknown QML scenario '%1'").arg(name);
    return 1;
}

} // namespace qmlscenarios
