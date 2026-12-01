#pragma once

#include <QString>
#include <QStringList>
#include <Qt>

class QQuickItem;
class QQuickWindow;

/// Shared helpers for the offscreen QML scenario and smoke harnesses. These
/// live in their own translation unit so dialogs/panels scenarios can stay in
/// focused files without duplicating tree walking or event pumping.
namespace qmltest {

void pump_events(int max_ms = 40);

QQuickItem *find_visible_item(QQuickItem *item, const QString &object_name);
QQuickItem *wait_for_visible_item(QQuickWindow *win, const QString &object_name, int timeout_ms = 5000);
/// Finds an item by name even before layout gives it a non-zero size. Used by
/// offscreen scenarios that assert a text binding while a lazily loaded pane is
/// still settling under CPU load.
QQuickItem *find_item(QQuickItem *item, const QString &object_name);
QQuickItem *wait_for_item(QQuickWindow *win, const QString &object_name, int timeout_ms = 5000);
QQuickItem *find_visible_modal(QQuickItem *item);
/// Card item that owns the active modal's focus scope. `ModalDialog` roots are
/// QML-defined rectangles whose meta-object class name is not stable, so the
/// focus scope is the reliable anchor.
QQuickItem *find_modal_card(QQuickWindow *win);
QQuickItem *find_visible_close_button(QQuickItem *item);
QQuickItem *find_first_flickable(QQuickItem *item);

bool control_disabled(QQuickItem *item);
bool require_item(QQuickItem *item, const QString &name, QString &err);
bool set_field_text(QQuickItem *field, const QString &name, const QString &text, QString &err);
bool click_control(QQuickItem *control, const QString &name, QString &err);
/// Sends a real left press/release to the item's centre. Needed for plain
/// `MouseArea` option rows, whose `clicked` signal carries a mouse event and so
/// cannot be invoked without arguments.
bool click_item(QQuickWindow *win, QQuickItem *item, const QString &name, QString &err);

/// Behaviour checks used by multiple scenarios.
bool send_platform_key(QQuickWindow *win, int key, Qt::KeyboardModifiers modifiers, const QString &text, QString &err);
bool focus_inside(QQuickWindow *win, QQuickItem *root);
/// Presses Tab (or Shift+Tab when `backward`) `steps` times and fails as soon
/// as the window's active focus leaves `root`.
bool tab_focus_stays_inside(QQuickWindow *win, QQuickItem *root, int steps, bool backward, QString &err);
/// Presses Tab until the named control owns active focus. Used by the
/// keyboard-only scenarios to prove a control is in the modal Tab chain.
bool tab_to_object(QQuickWindow *win, const QString &object_name, int max_steps, QString &err);
QString focused_object_name(QQuickWindow *win);
bool activate_modal_focus_scope(QQuickWindow *win, QQuickItem *modal, QString &err);

QStringList visible_texts(QQuickItem *item);
bool contains_visible_text(QQuickItem *item, const QString &needle);

bool verify_control_heights(QQuickItem *item, const QString &ctx, QString &err_out);


} // namespace qmltest
