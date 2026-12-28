# Tests that drive the adapter over the debug adapter protocol, using the programs in debuggee/
add_custom_command(
    OUTPUT ${CMAKE_CURRENT_SOURCE_DIR}/node_modules/.package-lock.json
    DEPENDS package.json package-lock.json
    COMMAND npm ci
    WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}
)
add_custom_target(adapter_tests
    DEPENDS ${CMAKE_CURRENT_SOURCE_DIR}/node_modules/.package-lock.json
)

add_test(NAME adapter
    COMMAND ${WithEnv} TARGET_TRIPLE=${LLVM_TRIPLE} BUILD_DIR=${CMAKE_BINARY_DIR} SOURCE_DIR=${CMAKE_SOURCE_DIR}
            npm test -- --timeout ${TEST_TIMEOUT}
    WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}
)
