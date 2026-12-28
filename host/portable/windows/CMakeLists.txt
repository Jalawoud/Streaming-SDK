add_executable(streaming_d3d11_observer d3d11.cpp)
target_link_libraries(streaming_d3d11_observer PRIVATE Streaming::Cpp d3d11)
get_target_property(_linkage Streaming::Portable TYPE)
if(_linkage STREQUAL "SHARED_LIBRARY")
    add_custom_command(TARGET streaming_d3d11_observer POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different
        "$<TARGET_FILE:Streaming::Portable>" "$<TARGET_FILE_DIR:streaming_d3d11_observer>"
        VERBATIM)
endif()
add_test(NAME streaming_d3d11_observer COMMAND streaming_d3d11_observer)
set_tests_properties(streaming_d3d11_observer PROPERTIES SKIP_RETURN_CODE 77)
