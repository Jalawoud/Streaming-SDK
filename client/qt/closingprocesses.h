#pragma once
#include <QDeadlineTimer>
#include <QProcess>

namespace StreamingQt::detail {
// Cancelling a request must not block the UI or deliver late results to
// another request. QProcess::kill() is asynchronous even on Windows.
class ClosingProcesses {
  QObject pending;

public:
  void stop(QProcess *child) {
    if (!child) return;
    child->disconnect(child->parent());
    if (child->state() == QProcess::NotRunning) {
      child->deleteLater();
      return;
    }
    child->setParent(&pending);
    QObject::connect(child, &QProcess::stateChanged, child, [child](QProcess::ProcessState state) {
      if (state == QProcess::Running) child->kill(); // cancelled while starting
      if (state == QProcess::NotRunning) child->deleteLater();
    });
    child->kill();
  }

  ~ClosingProcesses() {
    // One deadline across all cancelled children. If a termination is still
    // pending, let the child's own terminal notification dispose of it instead
    // of entering QProcess's longer synchronous wait during parent destruction.
    QDeadlineTimer deadline(500, Qt::PreciseTimer);
    for (auto *child : pending.findChildren<QProcess *>(Qt::FindDirectChildrenOnly)) {
      if (child->state() != QProcess::NotRunning && !deadline.hasExpired())
        child->waitForFinished(int(deadline.remainingTime()));
      if (child->state() != QProcess::NotRunning) child->setParent(nullptr);
    }
  }
};
} // namespace StreamingQt::detail
