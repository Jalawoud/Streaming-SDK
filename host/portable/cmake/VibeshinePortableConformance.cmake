# Run the same C and C++ examples from source or from an installed SDK.
enable_testing()
function(_vibeshine_conformance plugin test plugin_source host_source runtime)
    add_library(${plugin} MODULE "${plugin_source}")
    target_link_libraries(${plugin} PRIVATE Vibeshine::Headers)
    set_target_properties(${plugin} PROPERTIES C_VISIBILITY_PRESET hidden
        CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN YES)
    add_executable(${test} "${host_source}")
    target_link_libraries(${test} PRIVATE "${runtime}")
    add_dependencies(${test} ${plugin})
    foreach(target IN ITEMS ${plugin} ${test})
        set_target_properties(${target} PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED YES C_EXTENSIONS OFF
                              CXX_STANDARD 17 CXX_STANDARD_REQUIRED YES CXX_EXTENSIONS OFF)
    endforeach()
    get_target_property(linkage Vibeshine::Portable TYPE)
    if(WIN32 AND linkage STREQUAL "SHARED_LIBRARY")
        add_custom_command(TARGET ${test} POST_BUILD COMMAND "${CMAKE_COMMAND}" -E copy_if_different
            "$<TARGET_FILE:Vibeshine::Portable>" "$<TARGET_FILE_DIR:${test}>" VERBATIM)
    endif()
    add_test(NAME ${test} COMMAND ${test} "$<TARGET_FILE:${plugin}>")
endfunction()
_vibeshine_conformance(vibeshine_c_plugin vibeshine_c_conformance
    tests/session_plugin.c tests/conformance.c Vibeshine::Portable)
_vibeshine_conformance(vibeshine_cpp_plugin vibeshine_cpp_conformance
    cpp/session_plugin.cpp cpp/conformance.cpp Vibeshine::Cpp)
_vibeshine_conformance(vibeshine_media_plugin vibeshine_media_host
    tests/media_plugin.c tests/media_host.c Vibeshine::Portable)
# Check rejection and rollback separately from the successful examples.
add_library(vibeshine_rejected_plugin MODULE tests/rejected_plugin.c)
target_link_libraries(vibeshine_rejected_plugin PRIVATE Vibeshine::Headers)
set_target_properties(vibeshine_rejected_plugin PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED YES C_EXTENSIONS OFF)
add_dependencies(vibeshine_c_conformance vibeshine_cpp_plugin vibeshine_rejected_plugin)
add_dependencies(vibeshine_cpp_conformance vibeshine_c_plugin vibeshine_media_plugin vibeshine_rejected_plugin)
add_test(NAME vibeshine_c_host_cpp_plugin
    COMMAND vibeshine_c_conformance "$<TARGET_FILE:vibeshine_cpp_plugin>"
            "$<TARGET_FILE:vibeshine_rejected_plugin>")
add_test(NAME vibeshine_cpp_host_c_plugin
    COMMAND vibeshine_cpp_conformance "$<TARGET_FILE:vibeshine_c_plugin>"
            "$<TARGET_FILE:vibeshine_media_plugin>" "$<TARGET_FILE:vibeshine_rejected_plugin>")
