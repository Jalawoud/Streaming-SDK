cmake_minimum_required(VERSION 3.20)

if(CMAKE_CURRENT_SOURCE_DIR STREQUAL CMAKE_SOURCE_DIR)
    project(VibeshineJvm LANGUAGES C)
    include(GNUInstallDirs)
    find_package(VibeshinePortable 1 CONFIG REQUIRED)
    option(VIBESHINE_PORTABLE_INSTALL "Install JVM bindings" ON)
endif()

add_library(vibeshine_jni SHARED src/main/cpp/jni.c)
target_include_directories(vibeshine_jni PUBLIC include)
target_link_libraries(vibeshine_jni PRIVATE Vibeshine::Portable)
set_target_properties(vibeshine_jni PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED YES
                      C_VISIBILITY_PRESET hidden)
if(ANDROID)
    # The NDK supplies JNI headers. The Android module packages both languages.
    return()
endif()

find_package(Java 11 REQUIRED COMPONENTS Development)
if(CMAKE_VERSION VERSION_LESS 3.24)
    find_package(JNI REQUIRED)
else()
    find_package(JNI REQUIRED COMPONENTS JVM)
endif()
target_include_directories(vibeshine_jni PRIVATE ${JNI_INCLUDE_DIRS})
if(WIN32)
    set_property(TARGET vibeshine_jni PROPERTY PREFIX "")
endif()
get_target_property(_kind Vibeshine::Portable TYPE)
if(CMAKE_SYSTEM_NAME STREQUAL "Linux" AND _kind STREQUAL "STATIC_LIBRARY")
    # Export the JNI bridge and the C API, keeping Rust implementation symbols local.
    set(_exports "${CMAKE_CURRENT_SOURCE_DIR}/exports.map")
    set_property(TARGET vibeshine_jni APPEND PROPERTY LINK_DEPENDS "${_exports}")
    target_link_options(vibeshine_jni PRIVATE "LINKER:--version-script=${_exports}" "LINKER:--gc-sections")
endif()
if(WIN32 AND _kind STREQUAL "SHARED_LIBRARY")
    add_custom_command(TARGET vibeshine_jni POST_BUILD COMMAND "${CMAKE_COMMAND}" -E copy_if_different
        "$<TARGET_FILE:Vibeshine::Portable>" "$<TARGET_FILE_DIR:vibeshine_jni>" VERBATIM)
elseif(APPLE)
    set_property(TARGET vibeshine_jni PROPERTY INSTALL_RPATH "@loader_path")
elseif(UNIX)
    set_property(TARGET vibeshine_jni PROPERTY INSTALL_RPATH "$ORIGIN")
endif()

set(_build "${CMAKE_CURRENT_BINARY_DIR}")
set(_src "${CMAKE_CURRENT_SOURCE_DIR}/src")
set(_java "${_build}/vibeshine-sdk.jar")
set(_kotlin "${_build}/vibeshine-sdk-kt.jar")
set(_javac "${Java_JAVAC_EXECUTABLE}" --release 8 -encoding UTF-8 -Xlint:all,-options -Werror)
file(GLOB _sources CONFIGURE_DEPENDS "${_src}/main/java/com/vibeshine/sdk/*.java")
set(_classes "${_build}/vibeshine-jvm-classes")
set(_headers "${_build}/jni-headers")
add_custom_command(OUTPUT "${_java}"
    BYPRODUCTS "${_headers}/com_vibeshine_sdk_Bridge.h"
    COMMAND "${CMAKE_COMMAND}" -E rm -rf "${_classes}"
    COMMAND "${CMAKE_COMMAND}" -E make_directory "${_classes}" "${_headers}"
    COMMAND ${_javac} -d "${_classes}" -h "${_headers}" ${_sources}
    COMMAND "${Java_JAR_EXECUTABLE}" --create --file "${_java}" -C "${_classes}" .
    DEPENDS ${_sources} VERBATIM)
add_custom_target(vibeshine_java ALL DEPENDS "${_java}")
# Check the C entry points against javac's declarations during a native build.
if(NOT CMAKE_CROSSCOMPILING)
    add_dependencies(vibeshine_jni vibeshine_java)
    target_compile_definitions(vibeshine_jni PRIVATE VS_VERIFY_JNI_SIGNATURES)
    target_include_directories(vibeshine_jni PRIVATE "${_headers}")
endif()
find_program(KOTLINC_EXECUTABLE NAMES kotlinc kotlinc.bat)
if(KOTLINC_EXECUTABLE)
    set(_kotlinc "${KOTLINC_EXECUTABLE}" -jvm-target 1.8 -Werror)
    set(_source "${_src}/main/kotlin/com/vibeshine/sdk/Vibeshine.kt")
    add_custom_command(OUTPUT "${_kotlin}"
        COMMAND ${_kotlinc} -cp "${_java}" -d "${_kotlin}" "${_source}"
        DEPENDS "${_source}" "${_java}" vibeshine_java VERBATIM)
    add_custom_target(vibeshine_kotlin ALL DEPENDS "${_kotlin}")
else()
    message(STATUS "kotlinc not found. Set KOTLINC_EXECUTABLE to build the optional Kotlin DSL and tests.")
endif()

if(VIBESHINE_PORTABLE_INSTALL)
    install(TARGETS vibeshine_jni)
    install(FILES include/vibeshine_jni.h DESTINATION "${CMAKE_INSTALL_INCLUDEDIR}")
    set(_prepare_java "")
    set(_prepare_kotlin "")
    if(CMAKE_VERSION VERSION_GREATER_EQUAL 4.5)
        set(_prepare_java BUILD_DEPENDS vibeshine_java)
        set(_prepare_kotlin BUILD_DEPENDS vibeshine_kotlin)
    endif()
    install(FILES "${_java}" DESTINATION "${CMAKE_INSTALL_DATADIR}/java" ${_prepare_java})
    if(KOTLINC_EXECUTABLE)
        install(FILES "${_kotlin}" DESTINATION "${CMAKE_INSTALL_DATADIR}/java" ${_prepare_kotlin})
    endif()
endif()

if(VIBESHINE_PORTABLE_TESTS AND TARGET vibeshine_c_plugin AND NOT CMAKE_CROSSCOMPILING)
    if(WIN32)
        set(_sep "$<SEMICOLON>")
    else()
        set(_sep ":")
    endif()
    set(_tests "${_build}/test-classes")
    set(_java_cp "${_java}${_sep}${_tests}")
    set(_library "-Djava.library.path=$<TARGET_FILE_DIR:vibeshine_jni>")
    set(_plugin "$<TARGET_FILE:vibeshine_c_plugin>")
    file(GLOB _test_sources CONFIGURE_DEPENDS "${_src}/test/java/com/vibeshine/sdk/*.java")
    add_custom_command(OUTPUT "${_tests}/com/vibeshine/sdk/Conformance.class"
        BYPRODUCTS "${_tests}/com/vibeshine/sdk/EmbeddedPlugin.class"
        COMMAND "${CMAKE_COMMAND}" -E make_directory "${_tests}"
        COMMAND ${_javac} -cp "${_java}" -d "${_tests}" ${_test_sources}
        DEPENDS ${_test_sources} "${_java}" vibeshine_java VERBATIM)
    add_custom_target(vibeshine_java_tests ALL
        DEPENDS "${_tests}/com/vibeshine/sdk/Conformance.class")
    add_test(NAME vibeshine_java_conformance
        COMMAND "${Java_JAVA_EXECUTABLE}" -Xcheck:jni -ea "${_library}" -cp "${_java_cp}"
            com.vibeshine.sdk.Conformance "${_plugin}" "$<TARGET_FILE:vibeshine_media_plugin>"
            "$<TARGET_FILE:vibeshine_rejected_plugin>")

    find_package(Threads REQUIRED)
    add_executable(vibeshine_jvm_native_host src/test/c/native_host.c)
    set_target_properties(vibeshine_jvm_native_host PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED YES)
    target_include_directories(vibeshine_jvm_native_host PRIVATE ${JNI_INCLUDE_DIRS})
    target_link_libraries(vibeshine_jvm_native_host PRIVATE vibeshine_jni Vibeshine::Portable
                          "${JAVA_JVM_LIBRARY}" Threads::Threads)
    add_dependencies(vibeshine_jvm_native_host vibeshine_java_tests)
    add_test(NAME vibeshine_jvm_native_host COMMAND vibeshine_jvm_native_host
        "-Djava.class.path=${_java_cp}" "${_library}")
    if(KOTLINC_EXECUTABLE)
        set(_kt_cp "${_java}${_sep}${_kotlin}")
        set(_test_jar "${_build}/kotlin-tests.jar")
        set(_kt_test "${_src}/test/kotlin/com/vibeshine/sdk/KotlinConformance.kt")
        add_custom_command(OUTPUT "${_test_jar}"
            COMMAND ${_kotlinc} -cp "${_kt_cp}" -include-runtime -d "${_test_jar}" "${_kt_test}"
            DEPENDS "${_kt_test}" "${_kotlin}" vibeshine_kotlin VERBATIM)
        add_custom_target(vibeshine_kotlin_tests ALL DEPENDS "${_test_jar}")
        add_test(NAME vibeshine_kotlin_conformance
            COMMAND "${Java_JAVA_EXECUTABLE}" -Xcheck:jni -ea "${_library}"
                -cp "${_kt_cp}${_sep}${_test_jar}" com.vibeshine.sdk.KotlinConformanceKt "${_plugin}"
                "$<TARGET_FILE:vibeshine_rejected_plugin>")
    endif()
    if(WIN32)
        get_filename_component(_java_bin "${Java_JAVA_EXECUTABLE}" DIRECTORY)
        set(_tests_with_jni vibeshine_java_conformance vibeshine_jvm_native_host)
        if(KOTLINC_EXECUTABLE)
            list(APPEND _tests_with_jni vibeshine_kotlin_conformance)
        endif()
        # java.library.path locates JNI itself. The OS resolves dependent DLLs.
        string(REPLACE ";" "\;" _path "$ENV{PATH}")
        set_property(TEST ${_tests_with_jni} PROPERTY ENVIRONMENT
            "PATH=$<TARGET_FILE_DIR:vibeshine_jni>\;${_java_bin}/server\;${_java_bin}\;${_path}")
    endif()
endif()
