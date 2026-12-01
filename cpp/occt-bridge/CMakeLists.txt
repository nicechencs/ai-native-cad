cmake_minimum_required(VERSION 3.22)
project(occt_bridge LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

# Locate prebuilt OCCT 7.9+ from scripts/fetch-occt-prebuilt or system OpenCASCADE
set(OCCT_PREBUILT_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../occt-prebuilt" CACHE PATH "Path to prebuilt OCCT")
list(PREPEND CMAKE_PREFIX_PATH "${OCCT_PREBUILT_DIR}" "${OCCT_PREBUILT_DIR}/Library")
option(OCCT_BRIDGE_WITH_OCCT "Build the real OCCT backend" ON)
if(OCCT_BRIDGE_WITH_OCCT)
    # OpenCASCADE's package components are modules, not toolkit names.
    find_package(OpenCASCADE CONFIG REQUIRED COMPONENTS
        FoundationClasses ModelingData ModelingAlgorithms Visualization
        ApplicationFramework DataExchange)
    if(OpenCASCADE_MAJOR_VERSION LESS 7 OR
       (OpenCASCADE_MAJOR_VERSION EQUAL 7 AND OpenCASCADE_MINOR_VERSION LESS 9))
        message(FATAL_ERROR
            "occt_bridge requires OCCT 7.9 or newer (found ${OpenCASCADE_MAJOR_VERSION}.${OpenCASCADE_MINOR_VERSION}; occt_xcaf.cpp requires DESTEP_Parameters.hxx from OCCT 7.9+)")
    endif()
endif()

# LGPL-2.1 compliance: build as a shared library dynamically linked against OCCT
add_library(occt_bridge SHARED
    src/occt_bridge.cpp
    src/occt_construct.cpp
    src/occt_freeform.cpp
    src/occt_repair.cpp
    src/occt_xcaf.cpp
)

# Keep the registry and kernel lock private. The unity group includes these
# sources in target order so the constructor, freeform, repair and XCAF entry
# points can share them.
set_target_properties(occt_bridge PROPERTIES UNITY_BUILD ON UNITY_BUILD_MODE GROUP)
set_source_files_properties(src/occt_bridge.cpp src/occt_construct.cpp src/occt_freeform.cpp
    src/occt_repair.cpp src/occt_xcaf.cpp PROPERTIES UNITY_GROUP bridge_registry)

# Ensure occt_bridge uses portable relative library search paths in installers and portable bundles.
if(APPLE)
    set_target_properties(occt_bridge PROPERTIES
        MACOSX_RPATH ON
        INSTALL_NAME_DIR "@rpath"
        BUILD_WITH_INSTALL_NAME_DIR ON
        BUILD_RPATH "@loader_path;${OCCT_PREBUILT_DIR}/lib"
        INSTALL_RPATH "@loader_path"
    )
elseif(UNIX)
    set_target_properties(occt_bridge PROPERTIES
        BUILD_RPATH "\$ORIGIN;${OCCT_PREBUILT_DIR}/lib"
        INSTALL_RPATH "\$ORIGIN"
    )
endif()

target_compile_definitions(occt_bridge PRIVATE OCCT_BRIDGE_EXPORTS)
if(WIN32)
    target_compile_definitions(occt_bridge PRIVATE NOMINMAX)
endif()

target_include_directories(occt_bridge PUBLIC $<BUILD_INTERFACE:${CMAKE_CURRENT_SOURCE_DIR}/include>)

if(OCCT_BRIDGE_WITH_OCCT)
    target_sources(occt_bridge PRIVATE src/occt_hlr.cpp)
    target_sources(occt_bridge PRIVATE src/occt_topology.cpp)
    target_compile_definitions(occt_bridge PRIVATE AI_NATIVE_CAD_HAS_OCCT)
    if(OpenCASCADE_MAJOR_VERSION GREATER_EQUAL 8)
        # OCCT 8 emits pragma messages for compatibility headers even as SYSTEM includes.
        target_compile_definitions(occt_bridge PRIVATE OCCT_NO_DEPRECATED)
    endif()
    target_include_directories(occt_bridge SYSTEM PRIVATE ${OpenCASCADE_INCLUDE_DIR})
    target_link_libraries(occt_bridge PRIVATE
        TKernel TKMath TKBRep TKGeomBase TKG2d TKG3d TKGeomAlgo TKTopAlgo TKPrim TKBO
        TKFillet TKOffset TKShHealing TKMesh TKHLR TKCDF TKLCAF TKXCAF TKXSBase TKDESTEP TKDEIGES)
else()
    target_compile_definitions(occt_bridge PRIVATE AI_NATIVE_CAD_NO_OCCT)
endif()

option(OCCT_BRIDGE_SYNC_RUNTIME
    "Stage OpenCASCADE runtime libraries beside occt_bridge and sync existing OCCT exe/release dirs on POST_BUILD"
    ON)
set(OCCT_BRIDGE_SYNC_EXTRA_DIRS "" CACHE STRING
    "Semicolon-separated extra exe or release directories to sync OCCT runtime libraries into on POST_BUILD")

if(OCCT_BRIDGE_WITH_OCCT AND OCCT_BRIDGE_SYNC_RUNTIME)
    set(_AICAD_SYNC_SCRIPT "${CMAKE_CURRENT_SOURCE_DIR}/../../scripts/sync-occt-runtime.py")
    find_package(Python3 COMPONENTS Interpreter QUIET)
    if(Python3_FOUND AND EXISTS "${_AICAD_SYNC_SCRIPT}")
        set(_AICAD_SYNC_ARGS
            --bridge-dir "$<TARGET_FILE_DIR:occt_bridge>"
            --occt-dir "${OCCT_PREBUILT_DIR}"
            --dest "$<TARGET_FILE_DIR:occt_bridge>"
            --sync-existing-targets
        )
        if(DEFINED OpenCASCADE_BINARY_DIR AND NOT "${OpenCASCADE_BINARY_DIR}" STREQUAL "")
            list(APPEND _AICAD_SYNC_ARGS --occt-dir "${OpenCASCADE_BINARY_DIR}")
        endif()
        if(DEFINED OCCT_ROOT AND NOT "${OCCT_ROOT}" STREQUAL "")
            list(APPEND _AICAD_SYNC_ARGS --occt-dir "${OCCT_ROOT}")
        endif()
        foreach(_extra_dir IN LISTS OCCT_BRIDGE_SYNC_EXTRA_DIRS)
            if(NOT "${_extra_dir}" STREQUAL "")
                list(APPEND _AICAD_SYNC_ARGS --dest "${_extra_dir}")
            endif()
        endforeach()
        add_custom_command(TARGET occt_bridge POST_BUILD
            COMMAND "${Python3_EXECUTABLE}" "${_AICAD_SYNC_SCRIPT}" ${_AICAD_SYNC_ARGS}
            COMMENT "Syncing OCCT runtime libraries beside occt_bridge and into existing OCCT exe/release directories"
            VERBATIM
        )
    elseif(WIN32)
        add_custom_command(TARGET occt_bridge POST_BUILD
            COMMAND "${CMAKE_COMMAND}" -E copy_if_different
                "$<TARGET_RUNTIME_DLLS:occt_bridge>"
                "$<TARGET_FILE_DIR:occt_bridge>"
            COMMAND_EXPAND_LISTS
            COMMENT "Copying OCCT runtime DLLs beside occt_bridge"
        )
    endif()
endif()

include(CTest)

function(add_occt_bridge_abi_test test_name)
    add_test(NAME ${test_name} COMMAND ${test_name}_test)
    if(WIN32 AND OCCT_BRIDGE_WITH_OCCT)
        # The Windows prebuilt also ships transitive DLLs such as zlib.dll
        # at its root, outside the directory containing the OCCT toolkits.
        if(EXISTS "${OCCT_PREBUILT_DIR}/zlib.dll")
            set_property(TEST ${test_name} APPEND PROPERTY ENVIRONMENT_MODIFICATION
                "PATH=path_list_prepend:${OCCT_PREBUILT_DIR}")
        endif()
        set_property(TEST ${test_name} APPEND PROPERTY ENVIRONMENT_MODIFICATION
            "PATH=path_list_prepend:$<TARGET_FILE_DIR:TKernel>")
    endif()
endfunction()

if(BUILD_TESTING AND EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/tests/last_error_abi.cpp")
    find_package(Threads REQUIRED)
    add_executable(occt_bridge_last_error_abi_test tests/last_error_abi.cpp)
    target_include_directories(occt_bridge_last_error_abi_test PRIVATE src)
    target_link_libraries(occt_bridge_last_error_abi_test PRIVATE occt_bridge Threads::Threads)
    add_occt_bridge_abi_test(occt_bridge_last_error_abi)
    if(OCCT_BRIDGE_WITH_OCCT)
        target_compile_definitions(occt_bridge_last_error_abi_test PRIVATE AI_NATIVE_CAD_HAS_OCCT)
    endif()
endif()

if(BUILD_TESTING AND EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/tests/hlr_abi.cpp")
    add_executable(occt_bridge_hlr_abi_test tests/hlr_abi.cpp)
    target_link_libraries(occt_bridge_hlr_abi_test PRIVATE occt_bridge)
    add_occt_bridge_abi_test(occt_bridge_hlr_abi)
    if(OCCT_BRIDGE_WITH_OCCT)
        target_compile_definitions(occt_bridge_hlr_abi_test PRIVATE AI_NATIVE_CAD_HAS_OCCT)
    endif()
endif()

if(BUILD_TESTING AND EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/tests/freeform_abi.cpp")
    add_executable(occt_bridge_freeform_abi_test tests/freeform_abi.cpp)
    target_link_libraries(occt_bridge_freeform_abi_test PRIVATE occt_bridge)
    add_occt_bridge_abi_test(occt_bridge_freeform_abi)
    if(OCCT_BRIDGE_WITH_OCCT)
        target_compile_definitions(occt_bridge_freeform_abi_test PRIVATE AI_NATIVE_CAD_HAS_OCCT)
    endif()
endif()

if(BUILD_TESTING AND EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/tests/import_abi.cpp")
    add_executable(occt_bridge_import_abi_test tests/import_abi.cpp)
    target_link_libraries(occt_bridge_import_abi_test PRIVATE occt_bridge)
    add_occt_bridge_abi_test(occt_bridge_import_abi)
    if(MSVC)
        target_compile_options(occt_bridge_import_abi_test PRIVATE /utf-8)
    endif()
    if(OCCT_BRIDGE_WITH_OCCT)
        find_package(Threads REQUIRED)
        target_compile_definitions(occt_bridge_import_abi_test PRIVATE AI_NATIVE_CAD_HAS_OCCT)
        if(OpenCASCADE_MAJOR_VERSION GREATER_EQUAL 8)
            target_compile_definitions(occt_bridge_import_abi_test PRIVATE OCCT_NO_DEPRECATED)
        endif()
        target_include_directories(occt_bridge_import_abi_test SYSTEM PRIVATE ${OpenCASCADE_INCLUDE_DIR})
        target_link_libraries(occt_bridge_import_abi_test PRIVATE Threads::Threads
            TKernel TKMath TKBRep TKTopAlgo TKPrim TKCDF TKLCAF TKXCAF TKXSBase TKDESTEP TKDEIGES)
    endif()
endif()

if(BUILD_TESTING AND EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/tests/kernel_ops_abi.cpp")
    # Links every exported modelling/exchange symbol so a missing export fails the build.
    add_executable(occt_bridge_kernel_ops_abi_test tests/kernel_ops_abi.cpp)
    target_link_libraries(occt_bridge_kernel_ops_abi_test PRIVATE occt_bridge)
    add_occt_bridge_abi_test(occt_bridge_kernel_ops_abi)
    if(OCCT_BRIDGE_WITH_OCCT)
        target_compile_definitions(occt_bridge_kernel_ops_abi_test PRIVATE AI_NATIVE_CAD_HAS_OCCT)
    endif()
endif()

if(BUILD_TESTING AND EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/tests/p0_ops_abi.cpp")
    add_executable(occt_bridge_p0_ops_abi_test tests/p0_ops_abi.cpp)
    target_link_libraries(occt_bridge_p0_ops_abi_test PRIVATE occt_bridge)
    add_occt_bridge_abi_test(occt_bridge_p0_ops_abi)
    if(OCCT_BRIDGE_WITH_OCCT)
        target_compile_definitions(occt_bridge_p0_ops_abi_test PRIVATE AI_NATIVE_CAD_HAS_OCCT)
        target_include_directories(occt_bridge_p0_ops_abi_test SYSTEM PRIVATE ${OpenCASCADE_INCLUDE_DIR})
        target_link_libraries(occt_bridge_p0_ops_abi_test PRIVATE TKernel TKMath TKBRep TKTopAlgo TKPrim)
    endif()
endif()

if(BUILD_TESTING AND EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/tests/xcaf_abi.cpp")
    add_executable(occt_bridge_xcaf_abi_test tests/xcaf_abi.cpp)
    target_include_directories(occt_bridge_xcaf_abi_test PRIVATE src)
    target_link_libraries(occt_bridge_xcaf_abi_test PRIVATE occt_bridge)
    add_occt_bridge_abi_test(occt_bridge_xcaf_abi)
    if(OCCT_BRIDGE_WITH_OCCT)
        target_compile_definitions(occt_bridge_xcaf_abi_test PRIVATE AI_NATIVE_CAD_HAS_OCCT)
        target_include_directories(occt_bridge_xcaf_abi_test SYSTEM PRIVATE ${OpenCASCADE_INCLUDE_DIR})
        target_link_libraries(occt_bridge_xcaf_abi_test PRIVATE
            TKernel TKMath TKBRep TKTopAlgo TKPrim TKCDF TKLCAF TKXCAF TKXSBase TKDESTEP)
    endif()
endif()
