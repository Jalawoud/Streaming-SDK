cmake_minimum_required(VERSION 3.20)
project(StreamingAndroid LANGUAGES C)

if(NOT ANDROID)
    message(FATAL_ERROR "Use the Android NDK toolchain or build this AAR with Gradle")
endif()

set(rust_arm64-v8a aarch64-linux-android)
set(rust_armeabi-v7a armv7-linux-androideabi)
set(rust_x86 i686-linux-android)
set(rust_x86_64 x86_64-linux-android)
if(NOT DEFINED rust_${ANDROID_ABI})
    message(FATAL_ERROR "Unsupported Android ABI: ${ANDROID_ABI}")
endif()

# Use the same Cargo integration and optimized static archive as desktop hosts.
set(STREAMING_PORTABLE_TARGET "${rust_${ANDROID_ABI}}" CACHE STRING "Rust target" FORCE)
set(STREAMING_PORTABLE_SHARED OFF)
add_subdirectory(.. portable)

add_library(streaming_portable_jni SHARED ../jvm/src/main/cpp/jni.c src/main/cpp/hardware_buffer.c)
target_compile_features(streaming_portable_jni PRIVATE c_std_11)
target_include_directories(streaming_portable_jni PRIVATE ../jvm/include)
# Export the complete C API through Prefab, even when JNI only calls a subset.
target_link_libraries(streaming_portable_jni PRIVATE
    -Wl,--whole-archive Streaming::Portable -Wl,--no-whole-archive android)
target_link_options(streaming_portable_jni PRIVATE
    "LINKER:--version-script,${CMAKE_CURRENT_SOURCE_DIR}/exports.map"
    "LINKER:-z,max-page-size=16384"
    "$<$<NOT:$<CONFIG:Debug>>:LINKER:--strip-debug>")
set_property(TARGET streaming_portable_jni APPEND PROPERTY LINK_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/exports.map")
