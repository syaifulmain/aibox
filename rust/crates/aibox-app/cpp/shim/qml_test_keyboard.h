#pragma once

#include <QString>

class Backend;
class QQuickWindow;

/// Keyboard-only offscreen flows for the ten main dialogs (session 32).
/// Each flow Tabs to the primary control, activates it with Enter, then
/// closes the dialog with Escape. No mouse events or direct clicked() calls.
namespace qmlkeyboard {

int run(const QString &name, QQuickWindow *win, Backend &backend, QString &err);

} // namespace qmlkeyboard
