#pragma once
#include <QSettings>

namespace StreamingQt {

// An organization default or another profile cannot give this client consent.
class PermissionSettings final : public QSettings {
public:
  PermissionSettings() { setFallbacksEnabled(false); }

  QString text(const QString &key) const {
    const auto stored = value(key);
    if (status() != NoError || stored.userType() != QMetaType::QString) return {};
    const auto result = stored.toString();
    return result.contains(QChar::Null) ? QString{} : result;
  }
};

// INI files lose boolean types on reload. Accept Qt's exact serialized
// spelling too, but never coerce arbitrary strings or integers with toBool().
inline bool permissionMatches(const QSettings &settings, const QString &key, bool expected) {
  const auto stored = settings.value(key);
  if (settings.status() != QSettings::NoError) return false;
  if (stored.userType() == QMetaType::Bool) return stored.toBool() == expected;
  return stored.userType() == QMetaType::QString &&
         stored.toString() == (expected ? QStringLiteral("true") : QStringLiteral("false"));
}

} // namespace StreamingQt
