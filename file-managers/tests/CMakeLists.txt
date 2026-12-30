# SPDX-License-Identifier: GPL-3.0-or-later
#
# None of them opens a window or needs a file manager. They write in a folder of their own below the
# build folder, whose file system has to take user attributes (ext4, btrfs, xfs and overlayfs do).
set(work "${CMAKE_CURRENT_BINARY_DIR}/work")
set(fake_cli "${CMAKE_CURRENT_SOURCE_DIR}/fake-cli.sh")

add_executable(test-core test_core.c)
target_link_libraries(test-core PRIVATE asya-drive-files Threads::Threads)
target_compile_definitions(test-core PRIVATE TEST_WORK="${work}/core" TEST_CLI="${fake_cli}")
add_test(NAME core COMMAND test-core)

find_package(Python3 COMPONENTS Interpreter REQUIRED)
add_test(NAME files COMMAND Python3::Interpreter -I "${CMAKE_CURRENT_SOURCE_DIR}/test_files.py")

if(ASYA_DRIVE_DOLPHIN)
    find_package(Qt6 REQUIRED COMPONENTS Test)
    add_executable(test-dolphin test_dolphin.cpp
        ../dolphin/actions.cpp ../dolphin/actions.h ../dolphin/overlays.cpp ../dolphin/overlays.h
        ../dolphin/reader.cpp ../dolphin/reader.h)
    set_target_properties(test-dolphin PROPERTIES AUTOMOC ON)
    target_include_directories(test-dolphin PRIVATE ../dolphin)
    # Both plug-ins are in this one program: as static ones each has an entry of its own name.
    # Their questions go through a function of the test, which can hold them up.
    target_compile_definitions(test-dolphin PRIVATE
        TEST_WORK="${work}/dolphin"
        ASYA_DRIVE_CLI="${fake_cli}"
        ASYA_DRIVE_MOUNTS="${work}/dolphin/mountinfo"
        QT_STATICPLUGIN ad_state_read=test_state_read
        QT_NO_CAST_FROM_ASCII QT_NO_CAST_TO_ASCII)
    target_link_libraries(test-dolphin PRIVATE asya-drive-files KF6::CoreAddons KF6::KIOCore
        KF6::KIOWidgets Qt6::DBus Qt6::Test Qt6::Widgets Threads::Threads)
    add_test(NAME dolphin COMMAND test-dolphin)
endif()

if(ASYA_DRIVE_NAUTILUS)
    add_executable(test-nautilus test_nautilus.c ../nautilus/asya-drive-nautilus.c)
    target_compile_options(test-nautilus PRIVATE -Wno-unused-parameter)
    target_compile_definitions(test-nautilus PRIVATE
        TEST_WORK="${work}/nautilus"
        ASYA_DRIVE_CLI="${fake_cli}"
        ASYA_DRIVE_MOUNTS="${work}/nautilus/mountinfo"
        ad_state_read=test_state_read
        G_LOG_DOMAIN="AsyaDriveTest")
    target_link_libraries(test-nautilus PRIVATE
        asya-drive-files PkgConfig::NAUTILUS PkgConfig::GIO)
    add_test(NAME nautilus COMMAND test-nautilus)
endif()
