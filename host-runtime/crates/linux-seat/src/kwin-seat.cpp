// Only loaded into the private KWin instance. The display broker has already
// granted this process one card. Never request the console session or a VT.
#include <core/session.h>
#include <fcntl.h>
#include <unistd.h>
namespace KWin {
class PrivateSession final : public Session {
public:
    bool isActive() const override { return true; }
    Capabilities capabilities() const override { return {}; }
    QString seat() const override { return qEnvironmentVariable("SEAT_NAME"); }
    uint terminal() const override { return 0; }
    std::expected<int, Error> openRestricted(const QString &path) override {
        if (path != qEnvironmentVariable("SEAT_CARD"))
            return std::unexpected(Error::Other);
        int fd = open(path.toLocal8Bit().constData(), O_RDWR | O_NOFOLLOW | O_CLOEXEC);
        if (fd < 0) return std::unexpected(errorFromErrno());
        return fd;
    }
    void closeRestricted(int fd) override { close(fd); }
    void switchTo(uint) override {}
    std::shared_ptr<FileDescriptor> delaySleep(const QString &) override { return {}; }
};
std::unique_ptr<Session> Session::create() { return std::make_unique<PrivateSession>(); }
std::unique_ptr<Session> Session::create(Type) { return std::make_unique<PrivateSession>(); }
}
