/* Linux-only isolated test fixture. Announce a provider only after receiving
 * the encoder media socket over the SDK's private diagnostic channel. */
#include <arpa/inet.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

static int send_frame(int fd, const char *json) {
    const size_t len = strlen(json);
    const uint32_t size = htonl((uint32_t)len);
    return write(fd, &size, sizeof(size)) == sizeof(size)
        && write(fd, json, len) == (ssize_t)len;
}

static int receive_frame(int fd, char *buffer, size_t limit) {
    uint32_t size;
    if (recv(fd, &size, sizeof(size), MSG_WAITALL) != sizeof(size)) return 0;
    size = ntohl(size);
    if (size >= limit || recv(fd, buffer, size, MSG_WAITALL) != size) return 0;
    buffer[size] = '\0';
    return 1;
}

static int channel(char expected) {
    char tag;
    struct iovec iov = { .iov_base = &tag, .iov_len = 1 };
    union {
        struct cmsghdr align;
        char data[CMSG_SPACE(sizeof(int))];
    } ancillary;
    struct msghdr msg = {
        .msg_iov = &iov, .msg_iovlen = 1,
        .msg_control = ancillary.data, .msg_controllen = sizeof(ancillary.data)
    };
    if (recvmsg(2, &msg, 0) != 1 || tag != expected) return -1;
    const struct cmsghdr *header = CMSG_FIRSTHDR(&msg);
    if (!header || header->cmsg_level != SOL_SOCKET || header->cmsg_type != SCM_RIGHTS
        || header->cmsg_len != CMSG_LEN(sizeof(int))) return -1;
    int fd;
    memcpy(&fd, CMSG_DATA(header), sizeof(fd));
    return fd;
}

#ifdef LOOPBACK_PORT
static int deliver_packet(void) {
    int network = channel('N');
    if (network < 3) return 0;
    const char tcp[] = "{\"Open\":{\"transport\":\"Tcp\",\"peer\":\"127.0.0.1:" LOOPBACK_PORT
            "\",\"purpose\":\"test packet\"}}";
    const char udp[] = "{\"Open\":{\"transport\":\"Udp\",\"peer\":\"127.0.0.1:" LOOPBACK_PORT
            "\",\"purpose\":\"test packet\"}}";
    char buffer[1024];
    if (write(network, "\1", 1) != 1 || !send_frame(network, tcp) ||
        !receive_frame(network, buffer, sizeof(buffer)) ||
        !strstr(buffer, "\"Denied\"") || !strstr(buffer, "\"audit_id\"")) return 0;
    if (write(network, "\1", 1) != 1 || !send_frame(network, udp) ||
        !receive_frame(network, buffer, sizeof(buffer)) ||
        strcmp(buffer, "{\"Ok\":1}")) return 0;
    const unsigned char packet[] = {2, 0,0,0,0,0,0,0,1, 0,2, 'o','k'};
    int32_t status;
    if (write(network, packet, sizeof(packet)) != sizeof(packet)
        || recv(network, &status, sizeof(status), MSG_WAITALL) != sizeof(status)
        || status != 0) return 0;
    close(network);
    return 1;
}
#endif

int main(void) {
    const char *grant = getenv("VIBESHINE_ENCODER_CHANNEL");
    if (!grant || strcmp(grant, "1")) return 1;
#ifdef LOOPBACK_PORT
    if (!deliver_packet()) return 10;
#endif
    int media = channel('E');
    int files = channel('S');
    if (media < 3 || files < 3 || media == files) return 2;
    const char request[] = "{\"ReadFile\":{\"call\":null,\"name\":\"record\"}}";
    char buffer[1024];
    if (!send_frame(files, request) || !receive_frame(files, buffer, sizeof(buffer))
        || strcmp(buffer, "{\"Err\":\"Unavailable\"}")) return 3;
    if (!send_frame(files, request) || !receive_frame(files, buffer, sizeof(buffer))
        || strcmp(buffer, "{\"Ok\":{\"Value\":[111,107]}}")) return 4;
    close(files);

    if (!send_frame(1, "{\"protocol\":\"vibeshine.interfaces.v3\",\"descriptor\":{"
        "\"id\":\"vibeshine.encoder\",\"major\":1,\"minor\":0,"
        "\"operations\":[\"enumerate\",\"probe\",\"open\",\"submit\",\"poll\",\"control\",\"drain\"]}}"))
        return 5;
    if (!receive_frame(0, buffer, sizeof(buffer))) return 6;
    if (!strstr(buffer, "\"operation\":\"enumerate\"")) return 7;
    if (!send_frame(1, "{\"decision\":{\"disposition\":\"Fulfilled\"},"
        "\"result\":{\"Ok\":\"{\\\"Ok\\\":[]}\"}}")) return 9;
    while (read(0, buffer, sizeof(buffer)) > 0) {}
    return close(media);
}
