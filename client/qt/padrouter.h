#pragma once

#include "launcher_input.h"
#include <QCoreApplication>
#include <QHash>
#include <QKeyEvent>
#include <QPointer>
#include <QVariant>
#include <QVector>
#include <QWindow>
#include <utility>

namespace StreamingQt::LauncherInput {
// Positions, not the letters printed by a device or chosen by its driver.
enum Button {
  South = STREAMING_PAD_SOUTH, East = STREAMING_PAD_EAST, West = STREAMING_PAD_WEST,
  North = STREAMING_PAD_NORTH, Up = STREAMING_PAD_UP, Down = STREAMING_PAD_DOWN,
  Left = STREAMING_PAD_LEFT, Right = STREAMING_PAD_RIGHT, L = STREAMING_PAD_L,
  R = STREAMING_PAD_R, Count = STREAMING_PAD_COUNT
};
constexpr unsigned bit(Button button) { return 1u << button; }
struct Sample {
  unsigned id;
  const char *family;
  unsigned buttons;
};

inline uint32_t familyCode(const char *name) {
  if (qstrcmp(name, "xbox") == 0) return STREAMING_PAD_XBOX;
  if (qstrcmp(name, "playstation") == 0) return STREAMING_PAD_PLAYSTATION;
  if (qstrcmp(name, "nintendo") == 0) return STREAMING_PAD_NINTENDO;
  return STREAMING_PAD_STANDARD;
}

inline uint32_t defaultAction(uint32_t, uint32_t pressed) {
  return pressed & (0u - pressed);
}

class PadRouter {
public:
  // Accept only a complete permutation. Qt retains device ownership, focus
  // checks and the fixed set of permitted launcher actions.
  bool setMapping(const QByteArray &table) {
    if (table.size() != Count) return false;
    unsigned seen = 0;
    for (unsigned char value : table) {
      if (value >= Count || (seen & (1u << value))) return false;
      seen |= 1u << value;
    }
    mapping = table;
    return true;
  }

  void update(QWindow *window, const QVector<Sample> &samples, bool enabled,
              StreamingPadAction action = defaultAction) {
    static const char *const names[] = {"south", "east", "west", "north", "up",
                                       "down", "left", "right", "l", "r"};
    unsigned pressed = 0;
    const char *family = nullptr;
    QHash<unsigned, unsigned> next;
    for (const auto &sample : samples) {
      if (enabled && wasEnabled && !pressed && held.contains(sample.id)) {
        pressed = sample.buttons & ~held.value(sample.id);
        family = sample.family;
      }
      next.insert(sample.id, sample.buttons);
    }
    held = std::move(next);
    wasEnabled = enabled;
    if (!window || !pressed)
      return;

    unsigned chosen = action(familyCode(family), pressed);
    if (chosen >= bit(Count) || (chosen & (chosen - 1))) {
      qWarning("Invalid launcher input action, using default mapping");
      chosen = defaultAction(0, pressed);
    }

    // One action per report. Never carry a physical release into a different
    // control (for example, the keyboard opened by a text field's Confirm).
    for (int i = 0; i < Count; ++i) {
      if (!(chosen & (1u << i)))
        continue;
      QVariant key;
      QMetaObject::invokeMethod(window, "routePadButton", Q_RETURN_ARG(QVariant, key),
                                Q_ARG(QVariant, QVariant(QString::fromLatin1(family))),
                                Q_ARG(QVariant, QVariant(QString::fromLatin1(names[mapping.isEmpty() ? i : int(mapping.at(i))]))));
      if (int code = key.toInt()) {
        auto quickFocus = window->property("activeFocusItem").value<QObject *>();
        QPointer<QObject> origin(quickFocus);
        QKeyEvent press(QEvent::KeyPress, code, Qt::NoModifier);
        QCoreApplication::sendEvent(window, &press);
        if (origin && origin == window->property("activeFocusItem").value<QObject *>()) {
          QKeyEvent release(QEvent::KeyRelease, code, Qt::NoModifier);
          QCoreApplication::sendEvent(window, &release);
        }
      }
      break;
    }
  }

private:
  QByteArray mapping;
  QHash<unsigned, unsigned> held;
  bool wasEnabled = false;
};

inline const char *physicalMethod(QEvent *event) {
  switch (event->type()) {
  case QEvent::ShortcutOverride:
  case QEvent::KeyPress:
    return "keyboard";
  case QEvent::MouseMove:
  case QEvent::MouseButtonPress:
  case QEvent::MouseButtonDblClick:
    return static_cast<QMouseEvent *>(event)->source() == Qt::MouseEventNotSynthesized
               ? "mouse" : nullptr;
  case QEvent::Wheel:
    return "mouse";
  case QEvent::TouchBegin:
    return "touch";
  default:
    return nullptr;
  }
}
} // namespace StreamingQt::LauncherInput
