# Used by both add_subdirectory and the relocatable installed package.
function(_vibeshine_portable_targets include_dir runtime_dir lib_dir file implib shared)
    add_library(Vibeshine::Headers INTERFACE IMPORTED ${ARGN})
    set_target_properties(Vibeshine::Headers PROPERTIES INTERFACE_INCLUDE_DIRECTORIES "${include_dir}")

    if(shared)
        add_library(Vibeshine::Portable SHARED IMPORTED ${ARGN})
        if(implib)
            set_target_properties(Vibeshine::Portable PROPERTIES IMPORTED_IMPLIB "${lib_dir}/${implib}")
        elseif(APPLE)
            set_target_properties(Vibeshine::Portable PROPERTIES IMPORTED_SONAME "@rpath/${file}")
        else()
            set_target_properties(Vibeshine::Portable PROPERTIES IMPORTED_SONAME "${file}")
        endif()
    else()
        add_library(Vibeshine::Portable STATIC IMPORTED ${ARGN})
        # Native dependencies of Rust's standard library for the final host link.
        # On macOS the compiler already links libSystem (including libc and libm).
        if(WIN32)
            target_link_libraries(Vibeshine::Portable INTERFACE
                kernel32 ntdll userenv ws2_32 dbghelp synchronization)
        elseif(ANDROID)
            target_link_libraries(Vibeshine::Portable INTERFACE
                ${CMAKE_DL_LIBS} log unwind ${CMAKE_DL_LIBS} m)
        elseif(CMAKE_SYSTEM_NAME STREQUAL "Linux")
            target_link_libraries(Vibeshine::Portable INTERFACE util rt pthread m ${CMAKE_DL_LIBS})
        endif()
    endif()
    set_target_properties(Vibeshine::Portable PROPERTIES IMPORTED_LOCATION "${runtime_dir}/${file}")
    target_link_libraries(Vibeshine::Portable INTERFACE Vibeshine::Headers)

    add_library(Vibeshine::Cpp INTERFACE IMPORTED ${ARGN})
    target_compile_features(Vibeshine::Cpp INTERFACE cxx_std_17)
    target_link_libraries(Vibeshine::Cpp INTERFACE Vibeshine::Portable)
endfunction()
