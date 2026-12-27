cmake_minimum_required(VERSION 3.24)
project(StreamingJvm LANGUAGES CXX)
if(MSVC)
    # In a Cargo build directory streaming_abi.lib is the static runtime.
    find_library(STREAMING_ABI_LIBRARY NAMES streaming_abi.dll)
endif()
find_library(STREAMING_ABI_LIBRARY NAMES streaming_abi REQUIRED)
add_library(streaming_jni SHARED src/main/cpp/streaming.cpp)
target_compile_features(streaming_jni PRIVATE cxx_std_17)
target_include_directories(streaming_jni PRIVATE ../../include)
target_link_libraries(streaming_jni PRIVATE "${STREAMING_ABI_LIBRARY}")
set_target_properties(streaming_jni PROPERTIES CXX_VISIBILITY_PRESET hidden)
if(ANDROID)
    # The Android Gradle plugin compiles both language source sets.
    return()
endif()

find_package(Java 11 REQUIRED COMPONENTS Development)
find_package(JNI REQUIRED COMPONENTS JVM)
target_include_directories(streaming_jni PRIVATE ${JNI_INCLUDE_DIRS})
if(WIN32)
    set_target_properties(streaming_jni PROPERTIES PREFIX "")
    set(sep "$<SEMICOLON>")
else()
    set(sep ":")
endif()

set(src "${CMAKE_CURRENT_SOURCE_DIR}/src")
set(build "${CMAKE_CURRENT_BINARY_DIR}")
set(java "${build}/streaming.jar")
set(kotlin "${build}/streaming-kt.jar")
set(javac "${Java_JAVAC_EXECUTABLE}" --release 8 -encoding UTF-8 -Xlint:all,-options -Werror)
set(endpoint "${src}/main/java/com/vibeshine/streaming/Endpoint.java")
set(catalog "${src}/main/java/com/vibeshine/streaming/StreamingCatalog.java")
add_custom_command(OUTPUT "${java}" "${build}/jni/com_vibeshine_streaming_Endpoint.h"
    COMMAND ${javac} -d "${build}/classes" -h "${build}/jni" "${endpoint}" "${catalog}"
    COMMAND "${Java_JAR_EXECUTABLE}" --create --file "${java}" -C "${build}/classes" .
    DEPENDS "${endpoint}" "${catalog}" VERBATIM)
add_custom_target(streaming_java ALL DEPENDS "${java}" "${build}/jni/com_vibeshine_streaming_Endpoint.h")
add_dependencies(streaming_jni streaming_java)
target_compile_definitions(streaming_jni PRIVATE STREAMING_CHECK_SIGNATURES)
target_include_directories(streaming_jni PRIVATE "${build}/jni")

find_program(KOTLINC_EXECUTABLE NAMES kotlinc kotlinc.bat)
if(KOTLINC_EXECUTABLE)
    set(kotlinc "${KOTLINC_EXECUTABLE}" -jvm-target 1.8 -Werror)
    set(extensions "${src}/main/kotlin/com/vibeshine/streaming/Streaming.kt")
    add_custom_command(OUTPUT "${kotlin}"
        COMMAND ${kotlinc} -cp "${java}" -d "${kotlin}" "${extensions}"
        DEPENDS streaming_java "${java}" "${extensions}" VERBATIM)
    add_custom_target(streaming_kotlin ALL DEPENDS "${kotlin}")
else()
    message(STATUS "Kotlin extensions and tests disabled. Provide KOTLINC_EXECUTABLE to enable them.")
endif()

include(CTest)
if(BUILD_TESTING)
    set(run "${Java_JAVA_EXECUTABLE}" -Xcheck:jni -ea "-Djava.library.path=$<TARGET_FILE_DIR:streaming_jni>" -cp)
    add_custom_command(OUTPUT "${build}/tests/Conformance.class"
        COMMAND ${javac} -cp "${java}" -d "${build}/tests" "${src}/test/Conformance.java"
        DEPENDS streaming_java "${java}" "${src}/test/Conformance.java" VERBATIM)
    add_custom_target(streaming_java_tests ALL DEPENDS "${build}/tests/Conformance.class")
    foreach(domain IN ITEMS bridge state)
        add_test(NAME java_${domain} COMMAND ${run} "${java}${sep}${build}/tests" Conformance ${domain})
    endforeach()
    if(KOTLINC_EXECUTABLE)
        set(classpath "${java}${sep}${kotlin}")
        add_custom_command(OUTPUT "${build}/tests.jar"
            COMMAND ${kotlinc} -cp "${classpath}" -include-runtime -d "${build}/tests.jar" "${src}/test/Conformance.kt"
            DEPENDS streaming_kotlin "${kotlin}" "${src}/test/Conformance.kt" VERBATIM)
        add_custom_target(streaming_kotlin_tests ALL DEPENDS "${build}/tests.jar")
        foreach(domain IN ITEMS bridge state)
            add_test(NAME kotlin_${domain} COMMAND ${run} "${classpath}${sep}${build}/tests.jar" ConformanceKt ${domain})
        endforeach()
    endif()
endif()
