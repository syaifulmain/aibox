#pragma once

#include <QString>

class Backend;
class QQuickWindow;

/// Dialog and shared-component scenarios for `aibox_test_qml_scenario`.
///
/// Each scenario keeps the application in demo mode so it is deterministic and
/// never touches real Incus state. `first_run_dialog` is the single exception:
/// the first-run modal only exists before the configuration is completed.
namespace qmlscenarios {

/// Whether the scenario expects `AIBOX_DEMO_MODE=1` while the window loads.
bool uses_demo_mode(const QString &name);

/// Runs one scenario. Returns 0 on success, or 1 with `err` set to the first
/// failed expectation.
int run(const QString &name, QQuickWindow *win, Backend &backend, const QString &project_dir,
        QString &err);

} // namespace qmlscenarios
