// Run as a standalone Mac test. The first helper deliberately answers for
// a different expected PID. No surface may be sent in that case.
#define STREAMING_APPLE_SURFACE_WORKER
#define GL_SILENCE_DEPRECATION
#include "../external/apple_port.h"
#include "../external/apple_surface.h"
#include <cassert>
#include <initializer_list>
#include <cstdio>
#include <spawn.h>
#include <sys/wait.h>
#include <unistd.h>

extern "C" void *streaming_port_prepare();
extern "C" bool streaming_port_restore(void *);
extern "C" mach_port_t streaming_port_finish(void *, int);
extern "C" void streaming_port_close(mach_port_t);
extern "C" bool streaming_port_send(mach_port_t, mach_port_t, uint32_t);

int main(int argc, char **argv) {
  if (argc == 2) {
    assert(apple_port::connect());
    if (*argv[1] == '0') return 0;
    // Wait until both offers have been queued before checking generations.
    char ready;
    assert(read(STDIN_FILENO, &ready, 1) == 1);
    assert(!apple_port::receive(2));
    IOSurfaceRef image = apple_port::receive(2);
    assert(image && IOSurfaceGetWidth(image) == 32 && IOSurfaceGetHeight(image) == 16 &&
           IOSurfaceGetPixelFormat(image) == 'RGhA');
    CFRelease(image);
    return 0;
  }
  AppleSurface output;
  assert(!output.create(8193, 1, false));
  assert(!output.create(8192, 8192, true));
  assert(output.create(32, 16, true));
  auto right = IOSurfaceCreateMachPort(output.surface);
  assert(right);
  for (char mode : {'0', '1'}) {
    void *token = streaming_port_prepare();
    assert(token && !streaming_port_prepare()); // never overwrite a live slot
    pid_t child = 0;
    char arg[] = {mode, 0};
    char *args[] = {argv[0], arg, nullptr};
    char *env[] = {nullptr};
    int pipefd[2];
    assert(pipe(pipefd) == 0);
    posix_spawn_file_actions_t actions;
    assert(!posix_spawn_file_actions_init(&actions));
    assert(!posix_spawn_file_actions_adddup2(&actions, pipefd[0], STDIN_FILENO));
    assert(!posix_spawn_file_actions_addclose(&actions, pipefd[1]));
    assert(!posix_spawn(&child, argv[0], &actions, nullptr, args, env));
    assert(streaming_port_restore(token));
    posix_spawn_file_actions_destroy(&actions);
    close(pipefd[0]);
    auto peer = streaming_port_finish(token, mode == '0' ? getpid() : child);
    if (mode == '0') {
      assert(!peer);
    } else {
      assert(peer && !streaming_port_send(peer, right, 0));
      assert(streaming_port_send(peer, right, 1));
      assert(streaming_port_send(peer, right, 2));
      assert(write(pipefd[1], "1", 1) == 1);
      streaming_port_close(peer);
    }
    close(pipefd[1]);
    int status;
    assert(waitpid(child, &status, 0) == child && WIFEXITED(status) && !WEXITSTATUS(status));
  }
  apple_port::drop(right);
  puts("PASS occupied slot, restore, PID mismatch, size bounds, stale generation, private FP16 transfer");
}
