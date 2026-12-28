# Used by both add_subdirectory and the relocatable installed package.
function(_streaming_portable_targets include_dir runtime_dir lib_dir file implib shared)
    add_library(Streaming::Headers INTERFACE IMPORTED ${ARGN})
    set_target_properties(Streaming::Headers PROPERTIES INTERFACE_INCLUDE_DIRECTORIES "${include_dir}")

    if(shared)
        add_library(Streaming::Portable SHARED IMPORTED ${ARGN})
        if(implib)
            set_target_properties(Streaming::Portable PROPERTIES IMPORTED_IMPLIB "${lib_dir}/${implib}")
        elseif(APPLE)
            set_target_properties(Streaming::Portable PROPERTIES IMPORTED_SONAME "@rpath/${file}")
        else()
            set_target_properties(Streaming::Portable PROPERTIES IMPORTED_SONAME "${file}")
        endif()
    else()
        add_library(Streaming::Portable STATIC IMPORTED ${ARGN})
        # Native dependencies of Rust's standard library for the final host link.
        # On macOS the compiler already links libSystem (including libc and libm).
        if(WIN32)
            target_link_libraries(Streaming::Portable INTERFACE
                kernel32 ntdll userenv ws2_32 dbghelp synchronization)
        elseif(ANDROID)
            target_link_libraries(Streaming::Portable INTERFACE
                ${CMAKE_DL_LIBS} log unwind ${CMAKE_DL_LIBS} m)
        elseif(CMAKE_SYSTEM_NAME STREQUAL "Linux")
            target_link_libraries(Streaming::Portable INTERFACE util rt pthread m ${CMAKE_DL_LIBS})
        endif()
    endif()
    set_target_properties(Streaming::Portable PROPERTIES IMPORTED_LOCATION "${runtime_dir}/${file}")
    target_link_libraries(Streaming::Portable INTERFACE Streaming::Headers)

    add_library(Streaming::Cpp INTERFACE IMPORTED ${ARGN})
    target_compile_features(Streaming::Cpp INTERFACE cxx_std_17)
    target_link_libraries(Streaming::Cpp INTERFACE Streaming::Portable)
endfunction()
