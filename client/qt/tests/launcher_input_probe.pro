QT += gui
CONFIG += console c++17
macx:CONFIG -= app_bundle
SOURCES += launcher_input_probe.cpp
include(../gamepad.pri)
