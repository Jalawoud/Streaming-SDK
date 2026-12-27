TEMPLATE = lib
CONFIG += shared hide_symbols
TARGET = streaming_launcher_input
SOURCES += launcher_input.cpp
include(gamepad.pri)
!win32:!contains(DEFINES, LAUNCHER_SDL_GAMEPAD):error(SDL3 is required for launcher gamepad input)
