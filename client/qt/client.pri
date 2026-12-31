QT += core network
CONFIG += c++17
INCLUDEPATH += $$quote($$PWD/..)
HEADERS += $$PWD/client.h $$PWD/viewer.h $$PWD/viewercontrols.h $$PWD/launcherscene.h $$PWD/endpoint.h $$PWD/library.h $$PWD/libraryview.h \
           $$PWD/calibrationbridge.h $$PWD/launcherplugins.h $$PWD/launcheractions.h $$PWD/streamsettings.h \
           $$PWD/sceneprotocol.h $$PWD/closingprocesses.h $$PWD/permissionsettings.h $$PWD/drawresources.h
contains(QT, gui):HEADERS += $$PWD/artwork.h
