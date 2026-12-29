QT += core gui testlib
CONFIG += console testcase c++17
CONFIG -= app_bundle
TARGET = stock-launcher
INCLUDEPATH += $$quote($$PWD/../..)
SOURCES += stock_launcher.cpp
