#ifndef PEER_BUFFER_ACCESS_H
#define PEER_BUFFER_ACCESS_H

#include <errno.h>
#include <linux/dma-buf.h>
#include <sys/ioctl.h>

int sync_access(int fd, int write_access, int end) {
    struct dma_buf_sync sync = {
        .flags = (write_access ? DMA_BUF_SYNC_WRITE : DMA_BUF_SYNC_READ) |
                 (end ? DMA_BUF_SYNC_END : DMA_BUF_SYNC_START)
    };
    int rc;
    do {
        rc = ioctl(fd, DMA_BUF_IOCTL_SYNC, &sync);
    } while (rc < 0 && (errno == EINTR || errno == EAGAIN));
    return rc;
}

int export_fence(int fd) {
    struct dma_buf_export_sync_file fence = {.flags = DMA_BUF_SYNC_RW, .fd = -1};
    if (ioctl(fd, DMA_BUF_IOCTL_EXPORT_SYNC_FILE, &fence)) return -1;
    return fence.fd;
}

#endif
