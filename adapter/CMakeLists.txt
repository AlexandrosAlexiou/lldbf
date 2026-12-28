include(ExternalProject)

add_subdirectory(scripts)

if (CARGO_VERBOSE)
    set(CargoFlags ${CargoFlags} -vv)
endif()

add_custom_target(adapter
    DEPENDS codelldb_exe launcher_exe codelldb_scripts lang_support
)

set(CodelldbExe codelldb)
set(LauncherExe codelldb-launch)

if (${CMAKE_SYSTEM_NAME} STREQUAL "Linux")
    set(RustcFlags
        -Csplit-debuginfo=packed
        -Clink-arg=-fuse-ld=lld
        -Clink-arg=-Wl,-Bstatic,-lc++,-lc++abi,-Bdynamic
    )
elseif (${CMAKE_SYSTEM_NAME} STREQUAL "Darwin")
    set(RustcFlags
        -Csplit-debuginfo=packed
        -Clink-arg=-lc++
    )
endif()

externalproject_add(cargo_build
    DOWNLOAD_COMMAND ""
    CONFIGURE_COMMAND ""
    SOURCE_DIR "${CMAKE_CURRENT_SOURCE_DIR}"
    BINARY_DIR "${CMAKE_CURRENT_BINARY_DIR}"
    BUILD_COMMAND cargo rustc --package=codelldb --bin=codelldb ${CargoFlags} --features=no_link_args -- ${RustcFlags} &&
                  cargo build --package=codelldb-launch ${CargoFlags}
    BUILD_BYPRODUCTS ${CargoOutDir}/${CodelldbExe} ${CargoOutDir}/${LauncherExe}
    BUILD_ALWAYS ON
    USES_TERMINAL_BUILD ON
    INSTALL_COMMAND ""
)

add_dependencies(cargo_build lldb)

# Exe
add_custom_target(codelldb_exe
    COMMAND ${UpdateFile} ${CargoOutDir}/${CodelldbExe} ${CMAKE_CURRENT_BINARY_DIR}
    DEPENDS cargo_build
    USES_TERMINAL
)

add_custom_target(launcher_exe
    COMMAND ${CMAKE_COMMAND} -E make_directory ${CMAKE_BINARY_DIR}/bin
    COMMAND ${UpdateFile} ${CargoOutDir}/${LauncherExe} ${CMAKE_BINARY_DIR}/bin
    DEPENDS cargo_build
    USES_TERMINAL
)

add_test(NAME cargo_test
    COMMAND cargo test --lib -p=lldb -p=adapter-protocol -p=codelldb ${CargoFlags} -vv -- --test-threads=1
    WORKING_DIRECTORY ${CMAKE_BINARY_DIR}
)

# Create dependency check tests
add_test(NAME dependencies:adapter
    COMMAND ${Python} ${CMAKE_SOURCE_DIR}/tools/check_dependencies.py ${CMAKE_CURRENT_BINARY_DIR} ${AllowedDependencies}
)
