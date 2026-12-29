TEMPLATE = lib
CONFIG += plugin c++17
QT += core qml
TARGET = fixture-policy
INCLUDEPATH += $$quote($$PWD/../..)
SOURCES += scene_helper.cpp
