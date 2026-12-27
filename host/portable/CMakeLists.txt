cmake_minimum_required(VERSION 3.20)
project(VibeshinePortable VERSION 1.0.0 LANGUAGES C)

# A parent project should not acquire SDK tests, an install tree or a JVM dependency.
set(_standalone OFF)
set(_tests OFF)
if(CMAKE_CURRENT_SOURCE_DIR STREQUAL CMAKE_SOURCE_DIR)
    set(_standalone ON)
    include(CTest)
    set(_tests "${BUILD_TESTING}")
endif()
option(VIBESHINE_PORTABLE_TESTS "Build C and C++ plugin conformance tests" "${_tests}")
option(VIBESHINE_PORTABLE_INSTALL "Install the native runtime, headers and CMake package" "${_standalone}")
option(VIBESHINE_PORTABLE_SHARED "Link hosts to a shared runtime instead of embedding it" OFF)
option(VIBESHINE_BUILD_JVM "Build the Java and Kotlin bridge" OFF)
set(VIBESHINE_PORTABLE_TARGET "" CACHE STRING "Rust target triple (defaults to the native toolchain)")

include(GNUInstallDirs)
find_program(VIBESHINE_PORTABLE_CARGO cargo REQUIRED)
set(_target "${VIBESHINE_PORTABLE_TARGET}")
if(NOT _target)
    if(CMAKE_CROSSCOMPILING)
        message(FATAL_ERROR "Set VIBESHINE_PORTABLE_TARGET to the Rust triple for this CMake toolchain")
    endif()
    execute_process(COMMAND "${VIBESHINE_PORTABLE_CARGO}" -vV OUTPUT_VARIABLE _version
                    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}" COMMAND_ERROR_IS_FATAL ANY)
    string(REGEX MATCH "host: ([A-Za-z0-9_.-]+)" _host "${_version}")
    set(_target "${CMAKE_MATCH_1}")
    if(NOT _target)
        message(FATAL_ERROR "Could not determine the Cargo host. Set VIBESHINE_PORTABLE_TARGET")
    endif()
endif()

# Keep Cargo artifacts local to the consuming build. The native ABI is independent
# of the C/C++ configuration, so all configurations use the same optimized library.
set(_cargo_dir "${CMAKE_CURRENT_BINARY_DIR}/cargo")
set(_out "${_cargo_dir}/${_target}/release")
set(_import "")
set(_link_args "")
set(_dest "${CMAKE_INSTALL_LIBDIR}")
if(VIBESHINE_PORTABLE_SHARED)
    set(_kind cdylib)
    if(WIN32)
        set(_dest "${CMAKE_INSTALL_BINDIR}")
        set(_file vibeshine_portable.dll)
        if(MSVC)
            set(_import vibeshine_portable.dll.lib)
        else()
            set(_import libvibeshine_portable.dll.a)
        endif()
    elseif(APPLE)
        set(_file libvibeshine_portable.dylib)
        set(_link_args -- -C "link-arg=-Wl,-install_name,@rpath/${_file}")
    else()
        set(_file libvibeshine_portable.so)
        set(_link_args -- -C "link-arg=-Wl,-soname,${_file}")
    endif()
else()
    set(_kind staticlib)
    set(_file "${CMAKE_STATIC_LIBRARY_PREFIX}vibeshine_portable${CMAKE_STATIC_LIBRARY_SUFFIX}")
endif()

set(_artifacts "${_out}/${_file}")
if(_import)
    list(APPEND _artifacts "${_out}/${_import}")
endif()
# Let Cargo track source files and compiler changes. Restat the byproducts so an
# unchanged archive does not relink its consumers.
add_custom_target(vibeshine_portable_cargo ALL
    COMMAND "${VIBESHINE_PORTABLE_CARGO}" rustc --lib --crate-type "${_kind}"
            --locked --offline --release --target "${_target}" --target-dir "${_cargo_dir}"
            ${_link_args}
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
    BYPRODUCTS ${_artifacts}
    COMMENT "Building the Vibeshine portable runtime (${_target}, ${_kind})"
    VERBATIM)

include(cmake/VibeshinePortableTargets.cmake)
_vibeshine_portable_targets("${CMAKE_CURRENT_SOURCE_DIR}/include" "${_out}" "${_out}"
                            "${_file}" "${_import}" "${VIBESHINE_PORTABLE_SHARED}" GLOBAL)
add_dependencies(Vibeshine::Portable vibeshine_portable_cargo)

if(VIBESHINE_PORTABLE_INSTALL)
    include(CMakePackageConfigHelpers)
    set(_package "${CMAKE_INSTALL_LIBDIR}/cmake/VibeshinePortable")
    configure_package_config_file(cmake/VibeshinePortableConfig.cmake.in
        "${CMAKE_CURRENT_BINARY_DIR}/VibeshinePortableConfig.cmake"
        INSTALL_DESTINATION "${_package}"
        PATH_VARS CMAKE_INSTALL_INCLUDEDIR _dest CMAKE_INSTALL_LIBDIR)
    write_basic_package_version_file("${CMAKE_CURRENT_BINARY_DIR}/VibeshinePortableConfigVersion.cmake"
        COMPATIBILITY SameMajorVersion)
    # Rust artifacts are byproducts of a custom target. Install preparation
    # in CMake 4.5 and newer needs that target as an explicit dependency.
    set(_prepare_runtime "")
    if(CMAKE_VERSION VERSION_GREATER_EQUAL 4.5)
        set(_prepare_runtime BUILD_DEPENDS vibeshine_portable_cargo)
    endif()
    install(FILES "${_out}/${_file}" DESTINATION "${_dest}" ${_prepare_runtime})
    if(_import)
        install(FILES "${_out}/${_import}" DESTINATION "${CMAKE_INSTALL_LIBDIR}" ${_prepare_runtime})
    endif()
    install(FILES include/vibeshine.h include/vibeshine.hpp DESTINATION "${CMAKE_INSTALL_INCLUDEDIR}")
    install(FILES "${CMAKE_CURRENT_BINARY_DIR}/VibeshinePortableConfig.cmake"
                  "${CMAKE_CURRENT_BINARY_DIR}/VibeshinePortableConfigVersion.cmake"
                  cmake/VibeshinePortableTargets.cmake DESTINATION "${_package}")

    # Let consumers exercise the installed headers and runtime with their own
    # compiler, including builds without a Rust toolchain or SDK checkout.
    set(_examples "${CMAKE_INSTALL_DOCDIR}/examples")
    install(FILES cmake/Examples.cmake DESTINATION "${_examples}" RENAME CMakeLists.txt)
    install(FILES cmake/Examples.md DESTINATION "${_examples}" RENAME README.md)
    install(FILES cmake/VibeshinePortableConformance.cmake DESTINATION "${_examples}")
    install(FILES tests/session_plugin.c tests/conformance.c tests/media_plugin.c tests/media_host.c
                  tests/rejected_plugin.c
            DESTINATION "${_examples}/tests")
    install(FILES cpp/session_plugin.cpp cpp/conformance.cpp DESTINATION "${_examples}/cpp")
endif()

if(VIBESHINE_PORTABLE_TESTS)
    enable_language(CXX)
    include(cmake/VibeshinePortableConformance.cmake)
    if(WIN32)
        add_subdirectory(windows)
    endif()
endif()

if(VIBESHINE_BUILD_JVM)
    add_subdirectory(jvm)
endif()
