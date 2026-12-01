#include "qml_test_support.h"

#include <QCoreApplication>
#include <QEventLoop>
#include <QGuiApplication>
#include <QMetaObject>
#include <QMetaType>
#include <QMouseEvent>
#include <QMutex>
#include <QQuickItem>
#include <QQuickWindow>
#include <QSize>
#include <QStringList>
#include <QVariant>

#include <qpa/qwindowsysteminterface.h>

#include <cmath>
#include <cstring>

namespace qmltest {

void pump_events(int max_ms) {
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

QQuickItem *find_item(QQuickItem *item, const QString &object_name) {
    if (!item)
        return nullptr;
    if (item->objectName() == object_name)
        return item;
    const auto children = item->childItems();
    for (QQuickItem *child : children) {
        if (QQuickItem *found = find_item(child, object_name))
            return found;
    }
    return nullptr;
}

// Dialogs load through a Loader, so give the scene a bounded window to finish
// instantiating instead of assuming a fixed number of event loop turns.
QQuickItem *wait_for_visible_item(QQuickWindow *win, const QString &object_name, int timeout_ms) {
    constexpr int slice_ms = 20;
    constexpr int nudge_after_ms = 200;
    bool nudged = false;
    for (int elapsed = 0; elapsed <= timeout_ms; elapsed += slice_ms) {
        if (QQuickItem *found = find_visible_item(win->contentItem(), object_name))
            return found;
        pump_events(slice_ms);
        // The first QML engine load in the offscreen harness can finish a
        // dialog's layout with implicit child widths (a lazily loaded dialog
        // never sees a geometry change). A one-pixel resize makes the window
        // run another layout pass, exactly like a real window manager resize.
        if (!nudged && elapsed >= nudge_after_ms) {
            const QSize size = win->size();
            win->resize(size.width() + 1, size.height() + 1);
            pump_events(slice_ms);
            win->resize(size);
            pump_events(slice_ms);
            nudged = true;
        }
    }
    return nullptr;
}

QQuickItem *wait_for_item(QQuickWindow *win, const QString &object_name, int timeout_ms) {
    for (int elapsed = 0; elapsed <= timeout_ms; elapsed += 20) {
        if (QQuickItem *found = find_item(win->contentItem(), object_name))
            return found;
        pump_events(20);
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

QQuickItem *find_modal_card(QQuickWindow *win) {
    QQuickItem *scope = find_visible_item(win->contentItem(), QStringLiteral("modalFocusScope"));
    return scope ? scope->parentItem() : nullptr;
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

QQuickItem *find_first_flickable(QQuickItem *item) {
    if (!item || !item->isVisible())
        return nullptr;
    const char *cls = item->metaObject()->className();
    if (cls && std::strstr(cls, "Flickable") != nullptr && item->property("contentHeight").isValid())
        return item;
    const auto children = item->childItems();
    for (QQuickItem *child : children) {
        if (QQuickItem *found = find_first_flickable(child))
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

bool click_item(QQuickWindow *win, QQuickItem *item, const QString &name, QString &err) {
    if (!require_item(item, name, err))
        return false;
    if (!item->property("enabled").toBool()) {
        err = QStringLiteral("Option '%1' is unexpectedly disabled").arg(name);
        return false;
    }
    const QPointF center = item->mapToScene(QPointF(item->width() / 2.0, item->height() / 2.0));
    QMouseEvent press(QEvent::MouseButtonPress, center, center, Qt::LeftButton, Qt::LeftButton, Qt::NoModifier);
    QMouseEvent release(QEvent::MouseButtonRelease, center, center, Qt::LeftButton, Qt::NoButton, Qt::NoModifier);
    QCoreApplication::sendEvent(win, &press);
    QCoreApplication::sendEvent(win, &release);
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

bool tab_focus_stays_inside(QQuickWindow *win, QQuickItem *root, int steps, bool backward, QString &err) {
    for (int step = 1; step <= steps; ++step) {
        const int key = backward ? static_cast<int>(Qt::Key_Backtab) : static_cast<int>(Qt::Key_Tab);
        const Qt::KeyboardModifiers modifiers = backward ? Qt::ShiftModifier : Qt::NoModifier;
        const QString text = backward ? QString() : QStringLiteral("\t");
        if (!send_platform_key(win, key, modifiers, text, err))
            return false;
        QQuickItem *focused = win->activeFocusItem();
        if (!focused || !focus_inside(win, root)) {
            err = QStringLiteral("Tab step %1 (%2) moved focus outside the dialog (class=%3, name=%4)")
                      .arg(step)
                      .arg(backward ? QStringLiteral("Shift+Tab") : QStringLiteral("Tab"))
                      .arg(focused ? QString::fromLatin1(focused->metaObject()->className())
                                   : QStringLiteral("<none>"))
                      .arg(focused ? focused->objectName() : QString());
            return false;
        }
    }
    return true;
}

QString focused_object_name(QQuickWindow *win) {
    QQuickItem *focused = win->activeFocusItem();
    return focused ? focused->objectName() : QString();
}

bool tab_to_object(QQuickWindow *win, const QString &object_name, int max_steps, QString &err) {
    if (focused_object_name(win) == object_name)
        return true;
    for (int step = 1; step <= max_steps; ++step) {
        QWindowSystemInterface::handleKeyEvent(win, QEvent::KeyPress, Qt::Key_Tab,
                                               Qt::NoModifier, QStringLiteral("\t"));
        QWindowSystemInterface::handleKeyEvent(win, QEvent::KeyRelease, Qt::Key_Tab,
                                               Qt::NoModifier, QStringLiteral("\t"));
        QWindowSystemInterface::flushWindowSystemEvents();
        pump_events(10);
        if (focused_object_name(win) == object_name)
            return true;
    }
    QQuickItem *focused = win->activeFocusItem();
    err = QStringLiteral("Tab did not reach '%1' within %2 steps (active class=%3, name=%4)")
              .arg(object_name)
              .arg(max_steps)
              .arg(focused ? QString::fromLatin1(focused->metaObject()->className())
                           : QStringLiteral("<none>"))
              .arg(focused_object_name(win));
    return false;
}

bool activate_modal_focus_scope(QQuickWindow *win, QQuickItem *modal, QString &err) {
    Q_UNUSED(win);
    QQuickItem *focus_scope = find_visible_item(modal, QStringLiteral("modalFocusScope"));
    if (!focus_scope) {
        err = QStringLiteral("Modal dialog has no focus scope");
        return false;
    }
    // Offscreen windows may never become active, so seed focus explicitly
    // before exercising the Tab chain.
    if (!QMetaObject::invokeMethod(focus_scope, "forceActiveFocus", Qt::DirectConnection)) {
        err = QStringLiteral("Could not focus the modal focus scope");
        return false;
    }
    pump_events();
    return true;
}

QStringList visible_texts(QQuickItem *item) {
    QStringList texts;
    if (!item || !item->isVisible())
        return texts;
    const QVariant text = item->property("text");
    if (text.isValid() && text.userType() == QMetaType::QString && !text.toString().isEmpty())
        texts.append(text.toString());
    const auto children = item->childItems();
    for (QQuickItem *child : children)
        texts.append(visible_texts(child));
    return texts;
}

bool contains_visible_text(QQuickItem *item, const QString &needle) {
    return visible_texts(item).filter(needle).size() > 0;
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

} // namespace qmltest
