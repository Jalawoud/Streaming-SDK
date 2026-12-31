#pragma once
#include "draw_wire.h"
#include <unistd.h>
#include <utility>
#include <GL/gl.h>
#include <GL/glext.h>

namespace external::drawing {
struct DrawFd {
  int fd = -1;
  DrawFd() = default;
  DrawFd(const DrawFd &) = delete;
  ~DrawFd() { if (fd >= 0) close(fd); }
};

// Import only dedicated, single-level images. No application allocation,
// pool or device context is ever exported. Both GL contexts must address
// the exact physical device that exported this memory.
struct SharedGL {
  GLuint input = 0, output = 0;
  Share spec{};
  PFNGLCREATEMEMORYOBJECTSEXTPROC create{};
  PFNGLDELETEMEMORYOBJECTSEXTPROC release{};
  PFNGLMEMORYOBJECTPARAMETERIVEXTPROC parameter{};
  PFNGLIMPORTMEMORYFDEXTPROC import_fd{};
  PFNGLTEXSTORAGEMEM2DEXTPROC storage{};

  SharedGL() = default;
  SharedGL(const SharedGL &) = delete;
  void reset() {
    if (input) glDeleteTextures(1, &input);
    if (output) glDeleteTextures(1, &output);
    input = output = 0;
    spec = {};
  }
  template<typename Lookup>
  bool load(Lookup lookup, uint8_t (&device)[16]) {
    GLint count = 0;
    glGetIntegerv(GL_NUM_EXTENSIONS, &count);
    bool memory = false, fd = false;
    for (int i = 0; i < count; ++i) {
      auto ext = reinterpret_cast<const char *>(glGetStringi(GL_EXTENSIONS, i));
      if (!ext) return false;
      memory |= !strcmp(ext, "GL_EXT_memory_object");
      fd |= !strcmp(ext, "GL_EXT_memory_object_fd");
    }
    if (!fd || !memory) return false;
    auto uuid = reinterpret_cast<PFNGLGETUNSIGNEDBYTEI_VEXTPROC>(lookup("glGetUnsignedBytei_vEXT"));
    create = reinterpret_cast<decltype(create)>(lookup("glCreateMemoryObjectsEXT"));
    release = reinterpret_cast<decltype(release)>(lookup("glDeleteMemoryObjectsEXT"));
    parameter = reinterpret_cast<decltype(parameter)>(lookup("glMemoryObjectParameterivEXT"));
    import_fd = reinterpret_cast<decltype(import_fd)>(lookup("glImportMemoryFdEXT"));
    storage = reinterpret_cast<decltype(storage)>(lookup("glTexStorageMem2DEXT"));
    glGetIntegerv(GL_NUM_DEVICE_UUIDS_EXT, &count);
    if (!uuid || !create || !release || !parameter || !import_fd || !storage || count != 1) return false;
    uuid(GL_DEVICE_UUID_EXT, 0, device);
    return glGetError() == GL_NO_ERROR;
  }

  bool attach(GLuint &texture, DrawFd &source) {
    GLuint mem = 0;
    create(1, &mem);
    if (!mem) return false;
    const GLint dedicated = GL_TRUE;
    parameter(mem, GL_DEDICATED_MEMORY_OBJECT_EXT, &dedicated);
    import_fd(mem, spec.allocation, GL_HANDLE_TYPE_OPAQUE_FD_EXT, std::exchange(source.fd, -1));
    if (glGetError() != GL_NO_ERROR) {
      release(1, &mem);
      return false;
    }
    glGenTextures(1, &texture);
    glBindTexture(GL_TEXTURE_2D, texture);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_TILING_EXT, GL_OPTIMAL_TILING_EXT);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    storage(GL_TEXTURE_2D, 1, spec.format ? GL_RGB10_A2 : GL_RGBA8, spec.width, spec.height, mem, 0);
    release(1, &mem);
    return texture && glGetError() == GL_NO_ERROR;
  }
};
}
