# Terminal frontend
add_custom_target(tui
    COMMAND cargo build --package=lldbf ${CargoFlags}
    COMMAND ${CMAKE_COMMAND} -E make_directory ${CMAKE_BINARY_DIR}/bin
    COMMAND ${UpdateFile} ${CargoOutDir}/lldbf ${CMAKE_BINARY_DIR}/bin
    WORKING_DIRECTORY ${CMAKE_BINARY_DIR}
    USES_TERMINAL
)

# Unit tests, and debug sessions of real programs under the adapter built here.
add_test(NAME tui
    COMMAND cargo test --package=lldbf ${CargoFlags}
    WORKING_DIRECTORY ${CMAKE_BINARY_DIR}
)
