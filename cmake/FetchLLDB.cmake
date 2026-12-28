# Downloads the LLDB package this version of the adapter is built against, and points LLDB_PACKAGE at it.
# To upgrade, take the release name and digests from https://api.github.com/repos/vadimcn/lldb-build/releases
set(LLDB_RELEASE codelldb/22.x-74)
set(LLDB_SHA256_aarch64-apple-darwin    a89e6ed97cdc36800bf1601a770a9550da26bcc8192c20168d42a3cf2ee029c8)
set(LLDB_SHA256_x86_64-apple-darwin     70d5c81de38b113b9c6633824cc703283f1054de37451e215ded1cfdf6437dec)
set(LLDB_SHA256_aarch64-linux-gnu       2631c25a7255b4e4867625e42ff70def3f1962a7d439510534fa0eeabd044e5f)
set(LLDB_SHA256_x86_64-linux-gnu        9e5d9f183bbb950a4724441bb13553ec4b47b9b8ec04902258df7d557cd2fb7f)
set(LLDB_SHA256_arm-linux-gnueabihf     b057543682330e1331c0324ec45ff3af73ddfe781e8d2dc5907247026e87837c)

# The packages are named like the toolchain files.
string(REGEX REPLACE ".*/toolchain-(.*)\\.cmake" "\\1" LLDB_TRIPLE "${CMAKE_TOOLCHAIN_FILE}")
if (NOT DEFINED LLDB_SHA256_${LLDB_TRIPLE})
    message(FATAL_ERROR "No LLDB package is known for ${LLDB_TRIPLE}; set LLDB_PACKAGE.")
endif()

string(REPLACE "/" "-" LLDB_FILE "lldb--${LLDB_RELEASE}--${LLDB_TRIPLE}.zip")
set(LLDB_PACKAGE ${CMAKE_BINARY_DIR}/${LLDB_FILE})
message(STATUS "Fetching LLDB ${LLDB_RELEASE} for ${LLDB_TRIPLE}")
# Does nothing if the file is already there with the right hash.
file(DOWNLOAD https://github.com/vadimcn/lldb-build/releases/download/${LLDB_RELEASE}/lldb--${LLDB_TRIPLE}.zip ${LLDB_PACKAGE}
    EXPECTED_HASH SHA256=${LLDB_SHA256_${LLDB_TRIPLE}}
    SHOW_PROGRESS
)
