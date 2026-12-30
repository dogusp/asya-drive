# SPDX-License-Identifier: GPL-3.0-or-later
#
# The add-ons for Dolphin and GNOME Files (README.md). Each is its own package; they share core/.
cmake_minimum_required(VERSION 3.25)
project(asya-drive-file-managers LANGUAGES C)

option(ASYA_DRIVE_DOLPHIN "Build the add-on for Dolphin" ON)
option(ASYA_DRIVE_NAUTILUS "Build the add-on for GNOME Files" ON)
set(ASYA_DRIVE_CLI "/usr/bin/asya-drive-cli" CACHE FILEPATH "Where asya-drive-cli is installed")

include(CTest)
include(GNUInstallDirs)

set(CMAKE_C_STANDARD 11)
set(CMAKE_C_STANDARD_REQUIRED ON)
set(CMAKE_C_VISIBILITY_PRESET hidden)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
# kcoreaddons_add_plugin makes static plugins without it.
set(BUILD_SHARED_LIBS ON)
# And it asks where to put them.
set(CMAKE_LIBRARY_OUTPUT_DIRECTORY ${CMAKE_BINARY_DIR}/lib)
add_compile_options(-Wall -Wextra)

find_package(Threads REQUIRED)

add_library(asya-drive-files STATIC core/asya_drive_files.c core/asya_drive_files.h)
target_include_directories(asya-drive-files PUBLIC core)

# A reading thread may still wait for the file system when the file manager ends or drops the
# add-on: its code stays where it is.
set(stays_loaded LINKER:-z,nodelete)

set(marks online here kept downloading)

if(ASYA_DRIVE_DOLPHIN)
    enable_language(CXX)
    set(CMAKE_CXX_STANDARD 20)
    set(CMAKE_CXX_STANDARD_REQUIRED ON)
    set(CMAKE_CXX_VISIBILITY_PRESET hidden)
    set(CMAKE_VISIBILITY_INLINES_HIDDEN ON)
    find_package(ECM 6.13 REQUIRED NO_MODULE)
    list(APPEND CMAKE_MODULE_PATH ${ECM_MODULE_PATH})
    include(KDEInstallDirs6)
    find_package(Qt6 6.8 REQUIRED COMPONENTS Core DBus Gui Widgets)
    find_package(KF6CoreAddons 6.13 REQUIRED)
    find_package(KF6KIO 6.13 REQUIRED)

    kcoreaddons_add_plugin(asyadriveoverlays INSTALL_NAMESPACE "kf6/overlayicon"
        SOURCES dolphin/overlays.cpp dolphin/overlays.h dolphin/reader.cpp dolphin/reader.h)
    target_link_libraries(asyadriveoverlays PRIVATE
        asya-drive-files KF6::KIOCore Qt6::DBus Threads::Threads)

    kcoreaddons_add_plugin(asyadriveactions INSTALL_NAMESPACE "kf6/kfileitemaction"
        SOURCES dolphin/actions.cpp dolphin/actions.h dolphin/reader.cpp dolphin/reader.h)
    target_compile_definitions(asyadriveactions PRIVATE ASYA_DRIVE_CLI="${ASYA_DRIVE_CLI}")
    target_link_libraries(asyadriveactions PRIVATE
        asya-drive-files KF6::CoreAddons KF6::KIOWidgets Qt6::Widgets Threads::Threads)

    foreach(plugin asyadriveoverlays asyadriveactions)
        target_compile_definitions(${plugin} PRIVATE QT_NO_CAST_FROM_ASCII QT_NO_CAST_TO_ASCII)
        target_link_options(${plugin} PRIVATE ${stays_loaded})
        set_target_properties(${plugin} PROPERTIES AUTOMOC ON PREFIX "")
    endforeach()
    foreach(mark ${marks})
        install(FILES icons/emblem-asya-drive-${mark}.svg
            DESTINATION ${CMAKE_INSTALL_DATADIR}/icons/hicolor/scalable/emblems)
    endforeach()
endif()

if(ASYA_DRIVE_NAUTILUS)
    find_package(PkgConfig REQUIRED)
    pkg_check_modules(NAUTILUS REQUIRED IMPORTED_TARGET libnautilus-extension-4)
    pkg_check_modules(GIO REQUIRED IMPORTED_TARGET gio-2.0>=2.80 gmodule-2.0)
    pkg_get_variable(nautilus_extensions libnautilus-extension-4 extensiondir)
    if(NOT nautilus_extensions)
        message(FATAL_ERROR "libnautilus-extension-4 doesn't say where its extensions go")
    endif()

    add_library(asya-drive-nautilus MODULE nautilus/asya-drive-nautilus.c)
    set_target_properties(asya-drive-nautilus PROPERTIES PREFIX "")
    # What an interface hands over and nobody needs.
    target_compile_options(asya-drive-nautilus PRIVATE -Wno-unused-parameter)
    target_compile_definitions(asya-drive-nautilus PRIVATE ASYA_DRIVE_CLI="${ASYA_DRIVE_CLI}"
        G_LOG_DOMAIN="AsyaDrive")
    target_link_libraries(asya-drive-nautilus PRIVATE
        asya-drive-files PkgConfig::NAUTILUS PkgConfig::GIO)
    target_link_options(asya-drive-nautilus PRIVATE ${stays_loaded})
    install(TARGETS asya-drive-nautilus LIBRARY DESTINATION ${nautilus_extensions})
    foreach(mark ${marks})
        install(FILES icons/emblem-asya-drive-${mark}-symbolic.svg
            DESTINATION ${CMAKE_INSTALL_DATADIR}/icons/hicolor/scalable/emblems)
    endforeach()
endif()

if(BUILD_TESTING)
    add_subdirectory(tests)
endif()
