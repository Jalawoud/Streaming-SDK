#pragma once

#include <cerrno>
#include <climits>
#include <cstdio>
#include <string>

#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <io.h>
#include <fcntl.h>
#else
#include <dlfcn.h>
#include <unistd.h>
#endif

namespace external {
// The worker owns these descriptors for its lifetime. Keep ordinary plugin
// output off the wire, including messages from library constructors. The
// parent still treats every frame from this process as untrusted.
namespace wire {
inline int input = -1, output = -1;
}

inline bool setup_pipes() {
#ifdef _WIN32
  if (_setmode(0, _O_BINARY) == -1 || _setmode(1, _O_BINARY) == -1) return false;
  wire::input = _dup(0);
  wire::output = _dup(1);
  if (wire::input < 0 || wire::output < 0 || _dup2(2, 1) != 0) return false;
  _close(0);
#else
  wire::input = dup(STDIN_FILENO);
  wire::output = dup(STDOUT_FILENO);
  if (wire::input < 0 || wire::output < 0 || dup2(STDERR_FILENO, STDOUT_FILENO) < 0)
    return false;
  close(STDIN_FILENO);
#endif
  return true;
}

inline bool read_exact(void *buf, size_t len) {
  auto *p = static_cast<unsigned char *>(buf);
  while (len) {
#ifdef _WIN32
    const auto n = _read(wire::input, p, static_cast<unsigned>(len > INT_MAX ? INT_MAX : len));
#else
    const auto n = read(wire::input, p, len);
#endif
    if (n < 0 && errno == EINTR) continue;
    if (n <= 0) return false;
    p += n;
    len -= static_cast<size_t>(n);
  }
  return true;
}

inline bool write_all(const void *buf, size_t len) {
  auto *p = static_cast<const unsigned char *>(buf);
  while (len) {
#ifdef _WIN32
    const auto n = _write(wire::output, p, static_cast<unsigned>(len > INT_MAX ? INT_MAX : len));
#else
    const auto n = write(wire::output, p, len);
#endif
    if (n < 0 && errno == EINTR) continue;
    if (n <= 0) return false;
    p += n;
    len -= static_cast<size_t>(n);
  }
  return true;
}

// Only the launcher chooses the staged image. A request never names a file.
enum class Profile { General, GpuEffect, AudioOutput };

inline void *load_library(Profile profile) {
#ifdef _WIN32
  std::wstring path(32768, L'\0');
  const DWORD n = GetModuleFileNameW(nullptr, path.data(), static_cast<DWORD>(path.size()));
  if (!n || n >= path.size()) return nullptr;
  path.resize(n);
  const auto pos = path.find_last_of(L"\\/");
  if (pos == std::wstring::npos) return nullptr;
  path.resize(pos + 1);
  switch (profile) {
    case Profile::General: path += L"core-plugins\\provider.dll"; break;
    case Profile::GpuEffect: path += L"core-plugins\\isolated-gpu-effect.dll"; break;
    case Profile::AudioOutput: path += L"core-plugins\\isolated-audio-output.dll"; break;
  }
  auto lib = LoadLibraryExW(path.c_str(), nullptr,
      LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
  if (!lib) std::fprintf(stderr, "[plugins] cannot load isolated media library (error %lu)\n", GetLastError());
#elif defined(__APPLE__)
  // Apple workers load only their sealed provider. The dedicated playback
  // dispatcher is available on Windows and Linux.
  if (profile == Profile::AudioOutput) return nullptr;
  auto lib = dlopen("@executable_path/../Frameworks/provider.dylib", RTLD_NOW | RTLD_LOCAL);
  if (!lib) std::fprintf(stderr, "[plugins] cannot load sealed library: %s\n", dlerror());
#else
  const char *path = nullptr;
  switch (profile) {
    case Profile::General: path = "/core-plugins/provider.so"; break;
    case Profile::GpuEffect: path = "/core-plugins/isolated-gpu-effect.so"; break;
    case Profile::AudioOutput: path = "/core-plugins/isolated-audio-output.so"; break;
  }
  if (!path) return nullptr;
  auto lib = dlopen(path, RTLD_NOW | RTLD_LOCAL);
  if (!lib) std::fprintf(stderr, "[plugins] cannot load isolated media library: %s\n", dlerror());
#endif
  return lib;
}

inline void *symbol(void *lib, const char *name) {
  if (!lib) return nullptr;
#ifdef _WIN32
  return reinterpret_cast<void *>(GetProcAddress(static_cast<HMODULE>(lib), name));
#else
  return dlsym(lib, name);
#endif
}
} // namespace external
