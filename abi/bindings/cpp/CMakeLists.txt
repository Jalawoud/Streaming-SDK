cmake_minimum_required(VERSION 3.18)
project(StreamingCpp LANGUAGES CXX)

find_package(Threads REQUIRED)
if(MSVC)
    # In a Cargo build directory streaming_abi.lib is the static runtime.
    find_library(STREAMING_ABI_LIBRARY NAMES streaming_abi.dll)
endif()
find_library(STREAMING_ABI_LIBRARY NAMES streaming_abi REQUIRED)

add_library(streaming_cpp INTERFACE)
add_library(Streaming::Cpp ALIAS streaming_cpp)
target_include_directories(streaming_cpp INTERFACE
    "${CMAKE_CURRENT_SOURCE_DIR}" "${CMAKE_CURRENT_SOURCE_DIR}/../../include")
target_compile_features(streaming_cpp INTERFACE cxx_std_17)
target_link_libraries(streaming_cpp INTERFACE "${STREAMING_ABI_LIBRARY}" Threads::Threads)

if(CMAKE_SOURCE_DIR STREQUAL CMAKE_CURRENT_SOURCE_DIR)
    include(CTest)
    if(BUILD_TESTING)
        add_executable(cpp_conformance conformance.cpp)
        target_link_libraries(cpp_conformance PRIVATE Streaming::Cpp)
        add_test(NAME cpp_bridge COMMAND cpp_conformance bridge)
        add_test(NAME cpp_state COMMAND cpp_conformance state)
    endif()
endif()
