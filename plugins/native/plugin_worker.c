// The launcher never calls a native entry point from a local installation.
// This file runs exclusively in a disposable child with a single IPC socket.
#define _GNU_SOURCE
#include "plugin_sandbox.h"
#include "media_provider.h"
#include "sampled_overlay.h"
#include "plugin_api.h"
#include <time.h>
#include <dlfcn.h>
#include <linux/audit.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <sys/resource.h>
#include <stdlib.h>

#define PERMIT(name) BPF_JUMP(BPF_JMP|BPF_JEQ|BPF_K, SYS_##name, 0, 1), BPF_STMT(BPF_RET|BPF_K, SECCOMP_RET_ALLOW)

static int confine(const char *node) {
  StreamingRules r;
  if (streaming_rules_begin(&r)) return -1;
  const char *runtime[] = {"/usr/lib", "/usr/lib64", "/lib", "/lib64", "/etc/ld.so.cache", NULL};
  for (int i = 0; runtime[i]; ++i)
    if (streaming_rules_add(&r, runtime[i], STREAMING_RO, 1)) return -1;
  if (node && streaming_rules_add(&r, node, STREAMING_DEVICE, 0)) return -1;
  if (streaming_rules_apply(&r)) return -1;
  close(r.fd);
  // No process creation, signals to peers, exec, sockets, changes to file
  // metadata or new kernel interfaces. All opens also pass through Landlock.
  struct sock_filter instructions[] = {
    BPF_STMT(BPF_LD|BPF_W|BPF_ABS, offsetof(struct seccomp_data, arch)),
#if defined(__x86_64__)
    BPF_JUMP(BPF_JMP|BPF_JEQ|BPF_K, AUDIT_ARCH_X86_64, 1, 0),
#elif defined(__aarch64__)
    BPF_JUMP(BPF_JMP|BPF_JEQ|BPF_K, AUDIT_ARCH_AARCH64, 1, 0),
#else
    BPF_STMT(BPF_RET|BPF_K, SECCOMP_RET_KILL_PROCESS),
#endif
    BPF_STMT(BPF_RET|BPF_K, SECCOMP_RET_KILL_PROCESS),
    BPF_STMT(BPF_LD|BPF_W|BPF_ABS, offsetof(struct seccomp_data, nr)),
    PERMIT(read), PERMIT(write), PERMIT(readv), PERMIT(writev), PERMIT(close),
    PERMIT(recvfrom), PERMIT(sendto), PERMIT(pread64), PERMIT(lseek),
    PERMIT(openat), PERMIT(newfstatat), PERMIT(fstat), PERMIT(statx),
    PERMIT(mmap), PERMIT(mprotect), PERMIT(munmap), PERMIT(madvise),
    PERMIT(mremap), PERMIT(brk), PERMIT(futex), PERMIT(sched_yield),
    PERMIT(rt_sigaction), PERMIT(rt_sigprocmask), PERMIT(rt_sigreturn),
    PERMIT(getpid), PERMIT(gettid), PERMIT(getuid), PERMIT(geteuid),
    PERMIT(getgid), PERMIT(getegid), PERMIT(clock_gettime), PERMIT(clock_nanosleep),
    PERMIT(getrandom), PERMIT(exit), PERMIT(exit_group),
    BPF_JUMP(BPF_JMP|BPF_JEQ|BPF_K, SYS_ioctl, 0, 1),
    BPF_STMT(BPF_RET|BPF_K, node ? SECCOMP_RET_ALLOW : SECCOMP_RET_ERRNO | EPERM),
    BPF_STMT(BPF_RET|BPF_K, SECCOMP_RET_ERRNO | EPERM)
  };
  struct sock_fprog prog = { sizeof(instructions) / sizeof(instructions[0]), instructions };
  return (int)syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, SECCOMP_FILTER_FLAG_TSYNC, &prog);
}

static int limit(int resource, rlim_t amount) {
  struct rlimit lim = {amount, amount};
  return setrlimit(resource, &lim);
}

// Sample the player's epoch in the parent. Only an integer crosses the
// socket. Use the same unadjusted monotonic source as the common transport.
static uint64_t monotonic_us(void) {
  struct timespec ts;
  if (clock_gettime(CLOCK_MONOTONIC_RAW, &ts)) return 0;
  return (uint64_t)ts.tv_sec * 1000000 + ts.tv_nsec / 1000;
}

uint64_t streaming_worker_clock_origin(uint64_t (*clock_us)(void)) {
  uint64_t before = monotonic_us();
  uint64_t elapsed = clock_us();
  uint64_t after = monotonic_us();
  if (!before || after < before) return 0;
  uint64_t sample = before + (after - before) / 2;
  return sample > elapsed ? sample - elapsed : 0;
}

static uint64_t clock_origin;
static uint64_t frame_clock_us(void) {
  uint64_t now = monotonic_us();
  return now > clock_origin ? now - clock_origin : 1;
}

// Child owns precisely one instance. Cache nothing in the parent.
static const StreamingMediaV1 *table;
static void *instance;
static StreamingYuvOverlayV1 yuv;
static StreamingLumaOverlayV2 luma;
static StreamingLumaOverlayV1 badge;
static StreamingFilterDataV1 update;
int streaming_worker_accepts_data(void) { return update != NULL; }
int streaming_worker_data(const uint8_t *src, size_t n) {
  return update ? update(instance, src, n) : -1;
}
int streaming_worker_open(const char *image, const char *id, const StreamingSettingV1 *settings,
                   const uint32_t *mode, const char *node, uint64_t origin) {
  if (prctl(PR_SET_DUMPABLE, 0) || limit(RLIMIT_CORE, 0) ||
      limit(RLIMIT_FSIZE, 0) || limit(RLIMIT_NOFILE, 64) ||
      limit(RLIMIT_AS, 1024ull * 1024 * 1024) || confine(node)) return -1;
  // ELF constructors and dependencies run after isolation, including during
  // ABI validation. The file is a sealed anonymous snapshot.
  void *lib = dlopen(image, RTLD_LOCAL | RTLD_NOW);
  if (!lib) return -2;
  StreamingGetProviderV1 shared = (StreamingGetProviderV1)dlsym(lib, "streaming_get_provider_v1");
  const StreamingMediaV1 *(*get)(void) = dlsym(lib, "streaming_get_media_v1");
  table = shared ? shared("video-filter/1") : get ? get() : NULL;
  if (!table || table->version != STREAMING_MEDIA_ABI || table->size < sizeof(*table)
      || !table->id || strcmp(table->id, id) || !table->contract
      || strcmp(table->contract, "video-filter/1") || !table->open || !table->close
      || !table->filter || table->capabilities) return -3;
  // Local filters have no dependency manifest. Honor the core-only bind
  // contract after confinement and validation, before the first open.
  StreamingBindApisV1 bind = (StreamingBindApisV1)dlsym(lib, "streaming_bind_apis_v1");
  if (bind) {
    if (!origin || monotonic_us() < origin) return -5;
    clock_origin = origin;
    const StreamingCoreV1 core = {1, sizeof(core), frame_clock_us};
    if (bind("video-filter/1", &core, NULL, 0)) return -5;
  }
  StreamingOpenV1 info = {.size=sizeof(info), .width=mode[0], .height=mode[1],
                   .fps=mode[2], .format=mode[3], .flags=mode[4], .settings=settings};
  // Optional exports are discovered only here, under the same restrictions
  // as the provider factory. They never replace the required filter ABI.
  yuv = dlsym(lib, "streaming_yuv_overlay_v1");
  luma = dlsym(lib, "streaming_luma_overlay_v2");
  badge = dlsym(lib, "streaming_luma_overlay_v1");
  update = dlsym(lib, "streaming_filter_data_v1");
  instance = table->open(&info);
  return instance ? 0 : -4;
}

// Private negotiation byte, shared with sandbox/worker/overlay.rs.
uint8_t streaming_worker_overlay_kind(void) {
  return yuv ? 3 : luma ? 2 : badge ? 1 : 0;
}
int streaming_worker_overlay(const uint8_t *src, size_t bytes, uint32_t flags,
                             uint32_t *out, size_t words) {
  if (yuv) return yuv(instance, src, bytes, flags, out, words);
  if (luma) return luma(instance, src, bytes, out, words);
  return badge ? badge(instance, src, bytes, out, words) : -1;
}

int streaming_worker_filter(uint8_t *data, size_t length, const StreamingFrameMeta *meta) {
  return table->filter(instance, data, length, meta);
}
void streaming_worker_close(void) { table->close(instance); }
