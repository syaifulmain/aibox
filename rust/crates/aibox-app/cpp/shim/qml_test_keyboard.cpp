#include "qml_test_keyboard.h"

#include "qml_test_support.h"

#include <functional>
#include <QString>
#include <QQuickItem>
#include <QQuickWindow>

#include "aibox-app/src/qt_backend.cxxqt.h"

using namespace qmltest;

namespace {

bool expect(bool condition, const QString &message, QString &err) {
    if (condition)
        return true;
    err = message;
    return false;
}

// ---------------------------------------------------------------------------
// Keyboard-only dialog flows (session 32)
//
// Every flow proves the same three things without using a mouse: Tab reaches
// the dialog's primary control, Enter activates it, and Escape closes
// the dialog afterwards. The controls are reachable because the shared
// components declare `activeFocusOnTab` and return/accept key handlers.
// ---------------------------------------------------------------------------

using KeyboardSetup = std::function<void(QQuickWindow *, Backend &)>;
using KeyboardVerify = std::function<bool(QQuickWindow *, Backend &, QString &)>;

int keyboard_dialog_flow(QQuickWindow *win, Backend &backend,
                         const char *open_property,
                         const char *close_property,
                         const char *target_object,
                         bool use_space,
                         const KeyboardSetup &setup,
                         const KeyboardVerify &verify,
                         QString &err) {
    // Form drafts must exist before the Loader creates the dialog: several
    // dialogs snapshot them once in Component.onCompleted.
    if (setup) {
        setup(win, backend);
        pump_events(80);
    }
    win->setProperty(open_property, true);
    pump_events(160);

    QQuickItem *modal = find_modal_card(win);
    if (!require_item(modal, QStringLiteral("modal card"), err))
        return 1;
    if (!activate_modal_focus_scope(win, modal, err))
        return 1;

    const QString target = QString::fromLatin1(target_object);
    if (!require_item(wait_for_visible_item(win, target), target, err))
        return 1;
    if (!tab_to_object(win, target, 40, err))
        return 1;

    const int key = use_space ? static_cast<int>(Qt::Key_Space) : static_cast<int>(Qt::Key_Return);
    const QString text = use_space ? QStringLiteral(" ") : QString();
    if (!send_platform_key(win, key, Qt::NoModifier, text, err))
        return 1;
    if (!verify(win, backend, err))
        return 1;

    // Escape is exercised on whichever dialog owns the screen after the
    // primary action. If the action closed it, reopen once to check Escape.
    if (win->property(close_property).toBool()) {
        if (!send_platform_key(win, Qt::Key_Escape, Qt::NoModifier, QString(), err))
            return 1;
    } else {
        win->setProperty(open_property, true);
        pump_events(160);
        modal = find_modal_card(win);
        if (!require_item(modal, QStringLiteral("reopened modal card"), err))
            return 1;
        if (!activate_modal_focus_scope(win, modal, err))
            return 1;
        if (!send_platform_key(win, Qt::Key_Escape, Qt::NoModifier, QString(), err))
            return 1;
    }
    if (win->property(close_property).toBool()) {
        err = QStringLiteral("Escape did not close '%1' after keyboard activation")
                  .arg(QString::fromLatin1(close_property));
        return 1;
    }
    return 0;
}

int scenario_create_keyboard(QQuickWindow *win, Backend &backend, QString &err) {
    return keyboard_dialog_flow(
        win, backend, "createVisible", "createVisible", "createSubmitButton", false,
        [](QQuickWindow *window, Backend &) {
            // Sanitizes to an empty name: passes the enabled check but is
            // rejected by the backend, so no detached task is started.
            window->setProperty("newEnvName", QStringLiteral("@@@"));
        },
        [](QQuickWindow *, Backend &back, QString &error) {
            if (!expect(!back.getErrorMessage().trimmed().isEmpty(),
                        QStringLiteral("Enter on Create did not reach name validation"), error))
                return false;
            back.clearError();
            return true;
        },
        err);
}

int scenario_clone_keyboard(QQuickWindow *win, Backend &backend, QString &err) {
    return keyboard_dialog_flow(
        win, backend, "cloneVisible", "cloneVisible", "cloneSubmitButton", false,
        [](QQuickWindow *window, Backend &) {
            window->setProperty("cloneSourceName", QStringLiteral("flutter-pos"));
            window->setProperty("cloneNewName", QStringLiteral("flutter-pos-copy"));
        },
        [](QQuickWindow *window, Backend &back, QString &error) {
            if (!expect(!back.getErrorMessage().trimmed().isEmpty()
                            || !window->property("cloneVisible").toBool(),
                        QStringLiteral("Enter on Clone neither reported an error nor closed the dialog"), error))
                return false;
            back.clearError();
            return true;
        },
        err);
}

int scenario_ports_keyboard(QQuickWindow *win, Backend &backend, QString &err) {
    return keyboard_dialog_flow(
        win, backend, "portsVisible", "portsVisible", "portsAddButton", false,
        [](QQuickWindow *, Backend &back) { back.setSelectedIndex(0); },
        [](QQuickWindow *window, Backend &, QString &error) {
            if (!expect(window->property("portForwardError").toString().contains(QStringLiteral("1024")),
                        QStringLiteral("Enter on Add Port did not validate the empty host port"), error))
                return false;
            window->setProperty("portForwardError", QString());
            return true;
        },
        err);
}

int scenario_mounts_keyboard(QQuickWindow *win, Backend &backend, QString &err) {
    return keyboard_dialog_flow(
        win, backend, "mountsVisible", "mountsVisible", "mountsAddButton", false,
        [](QQuickWindow *, Backend &back) { back.setSelectedIndex(0); },
        [](QQuickWindow *window, Backend &, QString &error) {
            if (!expect(window->property("extraMountError").toString().contains(QStringLiteral("mount name")),
                        QStringLiteral("Enter on Add Mount did not validate the empty mount name"), error))
                return false;
            window->setProperty("extraMountError", QString());
            return true;
        },
        err);
}

int scenario_quotas_keyboard(QQuickWindow *win, Backend &backend, QString &err) {
    return keyboard_dialog_flow(
        win, backend, "editQuotasVisible", "editQuotasVisible", "quotaSaveButton", false,
        [](QQuickWindow *window, Backend &back) {
            back.setSelectedIndex(0);
            window->setProperty("editQuotaEnvName", QStringLiteral("flutter-pos"));
            window->setProperty("editQuotaIsVm", false);
            window->setProperty("editQuotaCpu", 0);
            window->setProperty("editQuotaRam", QStringLiteral("8GiB"));
            window->setProperty("editQuotaDisk", QStringLiteral("40GiB"));
            window->setProperty("editQuotaProcessLimit", QStringLiteral("512"));
            window->setProperty("editQuotaIo", QStringLiteral("200MB"));
            window->setProperty("editQuotaSwap", QStringLiteral("Host"));
        },
        [](QQuickWindow *window, Backend &, QString &error) {
            if (!expect(window->property("editQuotaError").toString().contains(QStringLiteral("CPU cores")),
                        QStringLiteral("Enter on Save Quotas did not reject CPU 0"), error))
                return false;
            window->setProperty("editQuotaError", QString());
            return true;
        },
        err);
}

int scenario_backups_keyboard(QQuickWindow *win, Backend &backend, QString &err) {
    return keyboard_dialog_flow(
        win, backend, "backupsVisible", "backupsVisible", "backupsSelectButton", false,
        [](QQuickWindow *, Backend &back) { back.setSelectedIndex(0); },
        [](QQuickWindow *window, Backend &, QString &error) {
            if (!expect(!window->property("importBackupFile").toString().isEmpty(),
                        QStringLiteral("Enter on Select Archive did not fill the import path"), error))
                return false;
            window->setProperty("importBackupFile", QString());
            window->setProperty("importNewName", QString());
            return true;
        },
        err);
}

int scenario_tools_keyboard(QQuickWindow *win, Backend &backend, QString &err) {
    return keyboard_dialog_flow(
        win, backend, "toolsVisible", "backupsVisible", "toolsBackupsRow", false,
        [](QQuickWindow *, Backend &back) { back.setSelectedIndex(0); },
        [](QQuickWindow *window, Backend &, QString &error) {
            if (!expect(!window->property("toolsVisible").toBool()
                            && window->property("backupsVisible").toBool(),
                        QStringLiteral("Enter on the Backups menu row did not open Backups"), error))
                return false;
            return true;
        },
        err);
}

int scenario_settings_keyboard(QQuickWindow *win, Backend &backend, QString &err) {
    const bool before = backend.getAutoSnapshotEnabled();
    return keyboard_dialog_flow(
        win, backend, "settingsVisible", "settingsVisible", "settingsAutoSnapshotToggle", false,
        [](QQuickWindow *window, Backend &) {
            window->setProperty("settingsSection", 4);
        },
        [before](QQuickWindow *window, Backend &back, QString &error) {
            if (!expect(window->property("isAutoSnapshotEnabledDraft").toBool() != before,
                        QStringLiteral("Enter on the auto-snapshot toggle did not change the draft"), error))
                return false;
            // The toggle only edits a draft; saving is a second keyboard action.
            if (!tab_to_object(window, QStringLiteral("settingsSaveSafetyButton"), 20, error))
                return false;
            if (!send_platform_key(window, Qt::Key_Return, Qt::NoModifier, QString(), error))
                return false;
            if (!expect(back.getAutoSnapshotEnabled() != before,
                        QStringLiteral("Enter on Save Safety Settings did not persist the toggle"), error))
                return false;
            return true;
        },
        err);
}

int scenario_help_keyboard(QQuickWindow *win, Backend &backend, QString &err) {
    Q_UNUSED(backend);
    return keyboard_dialog_flow(
        win, backend, "helpVisible", "helpVisible", "modalCloseButton", false,
        nullptr,
        [](QQuickWindow *window, Backend &, QString &error) {
            if (!expect(!window->property("helpVisible").toBool(),
                        QStringLiteral("Enter on the dialog Close button did not close Help"), error))
                return false;
            return true;
        },
        err);
}

int scenario_restore_keyboard(QQuickWindow *win, Backend &backend, QString &err) {
    return keyboard_dialog_flow(
        win, backend, "restoreDialogVisible", "restoreDialogVisible", "restoreConfirmButton", false,
        [](QQuickWindow *window, Backend &back) {
            back.setSelectedIndex(0);
            window->setProperty("restoreSnapshotName", QStringLiteral("clean-sdk"));
            window->setProperty("restoreHasSystem", true);
            window->setProperty("restoreHasWorkspace", true);
            window->setProperty("restoreMode", QStringLiteral("both"));
        },
        [](QQuickWindow *window, Backend &, QString &error) {
            if (!expect(!window->property("restoreDialogVisible").toBool(),
                        QStringLiteral("Enter on Restore Snapshot did not close the dialog"), error))
                return false;
            return true;
        },
        err);
}

} // namespace

namespace qmlkeyboard {

int run(const QString &name, QQuickWindow *win, Backend &backend, QString &err) {
    if (name == QStringLiteral("create_keyboard"))
        return scenario_create_keyboard(win, backend, err);
    if (name == QStringLiteral("clone_keyboard"))
        return scenario_clone_keyboard(win, backend, err);
    if (name == QStringLiteral("ports_keyboard"))
        return scenario_ports_keyboard(win, backend, err);
    if (name == QStringLiteral("mounts_keyboard"))
        return scenario_mounts_keyboard(win, backend, err);
    if (name == QStringLiteral("quotas_keyboard"))
        return scenario_quotas_keyboard(win, backend, err);
    if (name == QStringLiteral("backups_keyboard"))
        return scenario_backups_keyboard(win, backend, err);
    if (name == QStringLiteral("tools_keyboard"))
        return scenario_tools_keyboard(win, backend, err);
    if (name == QStringLiteral("settings_keyboard"))
        return scenario_settings_keyboard(win, backend, err);
    if (name == QStringLiteral("help_keyboard"))
        return scenario_help_keyboard(win, backend, err);
    if (name == QStringLiteral("restore_keyboard"))
        return scenario_restore_keyboard(win, backend, err);
    err = QStringLiteral("Unknown keyboard scenario '%1'").arg(name);
    return 1;
}

} // namespace qmlkeyboard
