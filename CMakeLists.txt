cmake_minimum_required(VERSION 3.19)

# Build for this machine unless a toolchain file is given.
if (NOT CMAKE_TOOLCHAIN_FILE)
    cmake_host_system_information(RESULT HostOS QUERY OS_NAME)
    cmake_host_system_information(RESULT HostArch QUERY OS_PLATFORM)
    string(REPLACE "arm64" "aarch64" HostArch ${HostArch})
    if (HostOS STREQUAL "macOS")
        set(HostTriple ${HostArch}-apple-darwin)
    else()
        set(HostTriple ${HostArch}-linux-gnu)
    endif()
    set(CMAKE_TOOLCHAIN_FILE ${CMAKE_CURRENT_SOURCE_DIR}/cmake/toolchain-${HostTriple}.cmake CACHE FILEPATH "Toolchain file")
endif()
if (NOT CMAKE_BUILD_TYPE)
    set(CMAKE_BUILD_TYPE RelWithDebInfo CACHE STRING "Build type")
endif()

project(lldbf)
enable_testing()

include(cmake/CopyFiles.cmake)

set(CMAKE_CXX_STANDARD 11)
set(CMAKE_CTEST_ARGUMENTS "--output-on-failure" CACHE INTERNAL "CTest arguments")
set(TEST_TIMEOUT 15000 CACHE STRING "Adapter test timeout [ms]")
set(WithEnv ${CMAKE_COMMAND} -E env)
set(UpdateFile ${CMAKE_COMMAND} -E copy_if_different)
set(Python python3)

if (CMAKE_SYSTEM_NAME STREQUAL "Linux")
    set(DylibSuffix .so)
    set(AllowedDependencies linux-vdso.so.1 librt.so.1 libdl.so.2 libpthread.so.0 libgcc_s.so.1
                            libm.so.6 libc.so.6 libz.so.1 libutil.so.1
                            /lib64/ld-linux-x86-64.so.2)
elseif (CMAKE_SYSTEM_NAME STREQUAL "Darwin")
    set(DylibSuffix .dylib)
    set(AllowedDependencies Foundation CoreFoundation CoreServices Security SystemConfiguration
                            libcompression.dylib libz.1.dylib libSystem.B.dylib libc...1.dylib
                            libresolv.*.dylib libpmenergy.dylib libpmsample.dylib libobjc.A.dylib libiconv.*.dylib)
else()
    message(FATAL_ERROR "lldbf runs on macOS and Linux; ${CMAKE_SYSTEM_NAME} is not supported.")
endif()
string(JOIN "|" AllowedDependencies ${AllowedDependencies}) # Compose a regex

# LLDB: the build CodeLLDB is developed against, unless a package or a build directory is given.
set(LLDB_PACKAGE "$ENV{LLDB_PACKAGE}" CACHE PATH "Zip archive containing LLDB files (downloaded if empty)")
if (NOT LLDB_PACKAGE)
    include(cmake/FetchLLDB.cmake)
endif()
message(STATUS "Using LLDB_PACKAGE=${LLDB_PACKAGE}")

set(CargoFlags ${CargoFlags} --manifest-path=${CMAKE_SOURCE_DIR}/Cargo.toml --target=${LLVM_TRIPLE})
if (CMAKE_BUILD_TYPE MATCHES Release|RelWithDebInfo)
    set(CargoFlags ${CargoFlags} --release)
    set(CargoBuildType release)
else()
    set(CargoBuildType debug)
endif()
set(CargoOutDir ${CMAKE_BINARY_DIR}/target/${LLVM_TRIPLE}/${CargoBuildType})

add_subdirectory(lldb)
add_subdirectory(adapter)
add_subdirectory(lang_support)
add_subdirectory(tui)
add_subdirectory(tests)

add_dependencies(adapter lldb lang_support)

configure_file(cargo_config.toml ${CMAKE_BINARY_DIR}/.cargo/config.toml)

# Everything needed to debug. The build directory has the same layout as an installation.
add_custom_target(lldbf_all ALL DEPENDS lldb adapter tui)

# Debuggee

file(MAKE_DIRECTORY ${CMAKE_CURRENT_BINARY_DIR}/debuggee)
execute_process(
    COMMAND ${CMAKE_COMMAND} ${CMAKE_SOURCE_DIR}/debuggee -G${CMAKE_GENERATOR} -DCMAKE_BUILD_TYPE=Debug
                             -DCMAKE_TOOLCHAIN_FILE=${CMAKE_TOOLCHAIN_FILE} -DCMAKE_SYSROOT=${CMAKE_SYSROOT}
    WORKING_DIRECTORY ${CMAKE_CURRENT_BINARY_DIR}/debuggee
    COMMAND_ERROR_IS_FATAL ANY
)
add_custom_target(debuggee
    COMMAND ${CMAKE_COMMAND} --build ${CMAKE_CURRENT_BINARY_DIR}/debuggee
)

# Tests

add_custom_target(check
    DEPENDS lldbf_all debuggee adapter_tests
    COMMAND ${CMAKE_CTEST_COMMAND} ${CMAKE_CTEST_ARGUMENTS}
    USES_TERMINAL
)

# Install: everything in lib/lldbf, and a link to the program in bin.

if (CMAKE_INSTALL_PREFIX_INITIALIZED_TO_DEFAULT)
    set(CMAKE_INSTALL_PREFIX $ENV{HOME}/.local CACHE PATH "Install location" FORCE)
endif()
install(CODE "file(REMOVE_RECURSE \"\$ENV{DESTDIR}\${CMAKE_INSTALL_PREFIX}/lib/lldbf\")")
install(PROGRAMS ${CMAKE_BINARY_DIR}/bin/lldbf ${CMAKE_BINARY_DIR}/bin/codelldb-launch DESTINATION lib/lldbf/bin)
install(PROGRAMS ${CMAKE_BINARY_DIR}/adapter/codelldb DESTINATION lib/lldbf/adapter)
install(DIRECTORY ${CMAKE_BINARY_DIR}/adapter/scripts DESTINATION lib/lldbf/adapter FILES_MATCHING PATTERN "*.py" PATTERN CMakeFiles EXCLUDE)
install(DIRECTORY ${CMAKE_BINARY_DIR}/lang_support DESTINATION lib/lldbf FILES_MATCHING PATTERN "*.py" PATTERN CMakeFiles EXCLUDE)
install(DIRECTORY ${CMAKE_BINARY_DIR}/lldb/bin ${CMAKE_BINARY_DIR}/lldb/lib DESTINATION lib/lldbf/lldb USE_SOURCE_PERMISSIONS)
install(FILES LICENSE DESTINATION lib/lldbf)
install(CODE "
    file(MAKE_DIRECTORY \"\$ENV{DESTDIR}\${CMAKE_INSTALL_PREFIX}/bin\")
    file(CREATE_LINK ../lib/lldbf/bin/lldbf \"\$ENV{DESTDIR}\${CMAKE_INSTALL_PREFIX}/bin/lldbf\" SYMBOLIC)
")
