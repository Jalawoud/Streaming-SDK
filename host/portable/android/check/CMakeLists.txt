cmake_minimum_required(VERSION 3.20)
project(CheckVibeshine LANGUAGES C CXX)
find_package(vibeshine REQUIRED CONFIG)
add_library(check_sdk SHARED check.cpp)
target_compile_features(check_sdk PRIVATE cxx_std_17)
target_link_libraries(check_sdk PRIVATE vibeshine::vibeshine_jni)

# Build the same plain C fixture used by both desktop host integrations.
# Plugin authors only need the ABI header. They need no runtime link.
add_library(check_plugin SHARED ../../tests/session_plugin.c)
target_include_directories(check_plugin PRIVATE
    "$<TARGET_PROPERTY:vibeshine::vibeshine_jni,INTERFACE_INCLUDE_DIRECTORIES>")
