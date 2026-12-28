# Linux CI toolchain for the standalone Windows SDK and DLL fixtures.
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_SYSTEM_PROCESSOR AMD64)
set(CMAKE_C_COMPILER x86_64-w64-mingw32-gcc)
set(CMAKE_CXX_COMPILER x86_64-w64-mingw32-g++)
set(CMAKE_RC_COMPILER x86_64-w64-mingw32-windres)
set(STREAMING_PORTABLE_TARGET x86_64-pc-windows-gnu CACHE STRING "Rust target")

# Keep compiler runtimes in the test images. This avoids needing libstdc++,
# libgcc and winpthreads beside each third-party module loaded by the SDK.
set(CMAKE_EXE_LINKER_FLAGS_INIT "-static")
set(CMAKE_MODULE_LINKER_FLAGS_INIT "-static")
if(NOT CMAKE_CROSSCOMPILING_EMULATOR)
    set(CMAKE_CROSSCOMPILING_EMULATOR "sh;${CMAKE_CURRENT_LIST_DIR}/wine-test.sh")
endif()
