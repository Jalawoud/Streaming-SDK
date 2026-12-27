add_executable(vibeshine_d3d11_observer d3d11.cpp)
target_link_libraries(vibeshine_d3d11_observer PRIVATE Vibeshine::Cpp d3d11)
get_target_property(_linkage Vibeshine::Portable TYPE)
if(_linkage STREQUAL "SHARED_LIBRARY")
    add_custom_command(TARGET vibeshine_d3d11_observer POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different
        "$<TARGET_FILE:Vibeshine::Portable>" "$<TARGET_FILE_DIR:vibeshine_d3d11_observer>"
        VERBATIM)
endif()
add_test(NAME vibeshine_d3d11_observer COMMAND vibeshine_d3d11_observer)
set_tests_properties(vibeshine_d3d11_observer PROPERTIES SKIP_RETURN_CODE 77)
