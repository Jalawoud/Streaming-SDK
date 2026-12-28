#pragma once
// SDL's OpenGL renderer uses the 2.1 profile on macOS, even on systems that
// offer 4.1 for standalone core contexts. Keep the profile explicit so a
// desktop 3.3 plugin is never handed a legacy or ES context.
#if defined(__APPLE__) && !defined(STREAMING_GL_CORE) && !defined(STREAMING_GL21)
#define STREAMING_GL21 1
#endif
#if defined(__ANDROID__) || defined(STREAMING_GLES)
#define STREAMING_GL_ES 1
#include <GLES3/gl3.h>
#define STREAMING_GL_SHADER "#version 300 es\nprecision highp float;\n"
#else
#define STREAMING_GL_ES 0
#ifdef __APPLE__
#ifndef GL_SILENCE_DEPRECATION
#define GL_SILENCE_DEPRECATION
#endif
#ifdef STREAMING_GL21
#include <OpenGL/gl.h>
#include <OpenGL/glext.h>
#else
#include <OpenGL/gl3.h>
#endif
#else
#define GL_GLEXT_PROTOTYPES
#include <GL/gl.h>
#endif
#ifdef STREAMING_GL21
#define STREAMING_GL_SHADER "#version 120\n"
#else
#define STREAMING_GL_SHADER "#version 330 core\n"
#endif
#endif

#ifdef STREAMING_GL21
// EXT_framebuffer_object has one binding for drawing and reading. The
// compatibility path never needs different bindings or a framebuffer blit.
#define STREAMING_DRAW_FBO GL_FRAMEBUFFER_EXT
#define STREAMING_READ_FBO GL_FRAMEBUFFER_EXT
#define STREAMING_FBO GL_FRAMEBUFFER_EXT
#define STREAMING_DRAW_BINDING GL_FRAMEBUFFER_BINDING_EXT
#define STREAMING_READ_BINDING GL_FRAMEBUFFER_BINDING_EXT
#define STREAMING_COMPLETE GL_FRAMEBUFFER_COMPLETE_EXT
#define STREAMING_COLOR GL_COLOR_ATTACHMENT0_EXT
#define glBindFramebuffer glBindFramebufferEXT
#define glGenFramebuffers glGenFramebuffersEXT
#define glDeleteFramebuffers glDeleteFramebuffersEXT
#define glCheckFramebufferStatus glCheckFramebufferStatusEXT
#define glFramebufferTexture2D glFramebufferTexture2DEXT
#else
#define STREAMING_DRAW_FBO GL_DRAW_FRAMEBUFFER
#define STREAMING_READ_FBO GL_READ_FRAMEBUFFER
#define STREAMING_FBO GL_FRAMEBUFFER
#define STREAMING_DRAW_BINDING GL_DRAW_FRAMEBUFFER_BINDING
#define STREAMING_READ_BINDING GL_READ_FRAMEBUFFER_BINDING
#define STREAMING_COMPLETE GL_FRAMEBUFFER_COMPLETE
#define STREAMING_COLOR GL_COLOR_ATTACHMENT0
#endif

// No GPU measurements on platforms without core timestamp queries.
#if !STREAMING_GL_ES && defined(GL_TIMESTAMP) && !defined(__APPLE__) && !defined(STREAMING_GL21)
#define STREAMING_GL_TIMERS 1
#else
#define STREAMING_GL_TIMERS 0
#endif
