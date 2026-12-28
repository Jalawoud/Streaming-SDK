# Run the same C and C++ examples from source or from an installed SDK.
enable_testing()
function(_streaming_conformance plugin test plugin_source host_source runtime)
    add_library(${plugin} MODULE "${plugin_source}")
    target_link_libraries(${plugin} PRIVATE Streaming::Headers)
    set_target_properties(${plugin} PROPERTIES C_VISIBILITY_PRESET hidden
        CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN YES)
    add_executable(${test} "${host_source}")
    target_link_libraries(${test} PRIVATE "${runtime}")
    add_dependencies(${test} ${plugin})
    foreach(target IN ITEMS ${plugin} ${test})
        set_target_properties(${target} PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED YES C_EXTENSIONS OFF
                              CXX_STANDARD 17 CXX_STANDARD_REQUIRED YES CXX_EXTENSIONS OFF)
    endforeach()
    get_target_property(linkage Streaming::Portable TYPE)
    if(WIN32 AND linkage STREQUAL "SHARED_LIBRARY")
        add_custom_command(TARGET ${test} POST_BUILD COMMAND "${CMAKE_COMMAND}" -E copy_if_different
            "$<TARGET_FILE:Streaming::Portable>" "$<TARGET_FILE_DIR:${test}>" VERBATIM)
    endif()
    add_test(NAME ${test} COMMAND ${test} "$<TARGET_FILE:${plugin}>")
endfunction()
_streaming_conformance(streaming_c_plugin streaming_c_conformance
    tests/session_plugin.c tests/conformance.c Streaming::Portable)
_streaming_conformance(streaming_cpp_plugin streaming_cpp_conformance
    cpp/session_plugin.cpp cpp/conformance.cpp Streaming::Cpp)
_streaming_conformance(streaming_media_plugin streaming_media_host
    tests/media_plugin.c tests/media_host.c Streaming::Portable)
# Check rejection and rollback separately from the successful examples.
add_library(streaming_rejected_plugin MODULE tests/rejected_plugin.c)
target_link_libraries(streaming_rejected_plugin PRIVATE Streaming::Headers)
set_target_properties(streaming_rejected_plugin PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED YES C_EXTENSIONS OFF)
add_dependencies(streaming_c_conformance streaming_cpp_plugin streaming_rejected_plugin)
add_dependencies(streaming_cpp_conformance streaming_c_plugin streaming_media_plugin streaming_rejected_plugin)
add_test(NAME streaming_c_host_cpp_plugin
    COMMAND streaming_c_conformance "$<TARGET_FILE:streaming_cpp_plugin>"
            "$<TARGET_FILE:streaming_rejected_plugin>")
add_test(NAME streaming_cpp_host_c_plugin
    COMMAND streaming_cpp_conformance "$<TARGET_FILE:streaming_c_plugin>"
            "$<TARGET_FILE:streaming_media_plugin>" "$<TARGET_FILE:streaming_rejected_plugin>")
