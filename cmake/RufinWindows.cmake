if(NOT DEFINED ENV{MSYSTEM} OR NOT "$ENV{MSYSTEM}" STREQUAL "UCRT64")
  message(FATAL_ERROR "Rufin Windows builds require the MSYS2 UCRT64 environment")
endif()
if(NOT DEFINED ENV{MINGW_PREFIX} OR "$ENV{MINGW_PREFIX}" STREQUAL "")
  message(FATAL_ERROR "MINGW_PREFIX is not set by the MSYS2 UCRT64 environment")
endif()

find_program(RUFIN_MAKENSIS makensis REQUIRED)
find_program(RUFIN_GLIB_COMPILE_SCHEMAS glib-compile-schemas REQUIRED)
find_program(RUFIN_GTK_UPDATE_ICON_CACHE gtk4-update-icon-cache REQUIRED)
find_program(RUFIN_OBJDUMP NAMES llvm-objdump objdump REQUIRED)
find_program(RUFIN_WINDOWS_STRIP strip REQUIRED)
pkg_get_variable(RUFIN_WINDOWS_GLIB_PREFIX glib-2.0 prefix)
pkg_get_variable(RUFIN_WINDOWS_GTK_PREFIX gtk4 prefix)
pkg_get_variable(RUFIN_WINDOWS_GSTREAMER_PREFIX gstreamer-1.0 prefix)
pkg_get_variable(RUFIN_WINDOWS_PIXBUF_PREFIX gdk-pixbuf-2.0 prefix)
pkg_get_variable(RUFIN_WINDOWS_PIXBUF_MODULE_DIR gdk-pixbuf-2.0 gdk_pixbuf_moduledir)
pkg_get_variable(RUFIN_WINDOWS_GIO_MODULE_DIR gio-2.0 giomoduledir)
cmake_path(GET RUFIN_WINDOWS_PIXBUF_MODULE_DIR PARENT_PATH RUFIN_WINDOWS_PIXBUF_ABI_DIR)
cmake_path(GET RUFIN_WINDOWS_PIXBUF_ABI_DIR PARENT_PATH RUFIN_WINDOWS_PIXBUF_ROOT)

set(RUFIN_WINDOWS_GSPAWN_HELPERS
  "${RUFIN_WINDOWS_GLIB_PREFIX}/bin/gspawn-win64-helper.exe"
  "${RUFIN_WINDOWS_GLIB_PREFIX}/bin/gspawn-win64-helper-console.exe"
)
foreach(RUFIN_WINDOWS_REQUIRED_FILE IN LISTS RUFIN_WINDOWS_GSPAWN_HELPERS)
  if(NOT EXISTS "${RUFIN_WINDOWS_REQUIRED_FILE}")
    message(FATAL_ERROR "Required Windows runtime file is missing: ${RUFIN_WINDOWS_REQUIRED_FILE}")
  endif()
endforeach()

if(RUFIN_CARGO_FROZEN)
  set(RUFIN_WINDOWS_CARGO_LOCK_FLAG --frozen)
elseif(NOT RUFIN_BUILD_IDENTITY STREQUAL "development")
  set(RUFIN_WINDOWS_CARGO_LOCK_FLAG --locked)
endif()

# The app is a window program, which a terminal neither waits for nor shows the output of.
# The command on the user's Path is this console program in a folder of its own.
add_custom_target(rufin-cli
  COMMAND "${CMAKE_COMMAND}" -E env
    ${RUFIN_CARGO_ENVIRONMENT}
    "${RUFIN_CARGO}" ${RUFIN_CARGO_ARGUMENTS} --package cli
  WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
  USES_TERMINAL
  COMMAND_EXPAND_LISTS
  VERBATIM
)

install(FILES LICENSE packaging/windows/assets/rufin.ico DESTINATION .)
install(PROGRAMS
  "${RUFIN_CARGO_TARGET_DIR}/${RUFIN_RESOLVED_CARGO_PROFILE}/rufin-cli.exe"
  DESTINATION cli RENAME "${RUFIN_COMMAND_NAME}.exe")
install(FILES ${RUFIN_WINDOWS_GSPAWN_HELPERS} DESTINATION bin)
install(FILES ${RUFIN_GSTREAMER_PLUGIN_FILES} DESTINATION lib/gstreamer-1.0)
install(DIRECTORY
  "${RUFIN_WINDOWS_PIXBUF_ROOT}/"
  DESTINATION lib/gdk-pixbuf-2.0
  PATTERN "*.dll.a" EXCLUDE)
install(DIRECTORY "${RUFIN_WINDOWS_GIO_MODULE_DIR}/" DESTINATION lib/gio/modules)
install(DIRECTORY "${RUFIN_WINDOWS_GSTREAMER_PREFIX}/libexec/gstreamer-1.0/"
  DESTINATION libexec/gstreamer-1.0
  PATTERN "gst-completion-helper.exe" EXCLUDE
  PATTERN "gst-hotdoc-plugins-scanner.exe" EXCLUDE)
install(DIRECTORY "${RUFIN_WINDOWS_GLIB_PREFIX}/share/glib-2.0/schemas/"
  DESTINATION share/glib-2.0/schemas)
install(DIRECTORY "${RUFIN_WINDOWS_GSTREAMER_PREFIX}/share/gstreamer-1.0/"
  DESTINATION share/gstreamer-1.0
  PATTERN "gdb" EXCLUDE
  PATTERN "validate" EXCLUDE)
install(DIRECTORY "${RUFIN_WINDOWS_GTK_PREFIX}/share/gtk-4.0/" DESTINATION share/gtk-4.0
  PATTERN "valgrind" EXCLUDE
  PATTERN "gtk4builder.rng" EXCLUDE)
install(DIRECTORY "${RUFIN_WINDOWS_GTK_PREFIX}/share/icons/hicolor/"
  DESTINATION share/icons/hicolor)
install(DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/resources/icons/hicolor/"
  DESTINATION share/icons/hicolor)
install(DIRECTORY "${RUFIN_WINDOWS_GTK_PREFIX}/share/mime/" DESTINATION share/mime)
install(DIRECTORY "${RUFIN_WINDOWS_GTK_PREFIX}/share/licenses/" DESTINATION share/licenses)
foreach(RUFIN_PO_FILE IN LISTS RUFIN_PO_FILES)
  get_filename_component(RUFIN_LOCALE "${RUFIN_PO_FILE}" NAME_WE)
  if(EXISTS "${RUFIN_WINDOWS_GLIB_PREFIX}/share/locale/${RUFIN_LOCALE}")
    install(DIRECTORY "${RUFIN_WINDOWS_GLIB_PREFIX}/share/locale/${RUFIN_LOCALE}/"
      DESTINATION "share/locale/${RUFIN_LOCALE}"
      PATTERN "gas.mo" EXCLUDE
      PATTERN "binutils.mo" EXCLUDE
      PATTERN "bfd.mo" EXCLUDE
      PATTERN "gettext-tools.mo" EXCLUDE
      PATTERN "ld.mo" EXCLUDE
      PATTERN "opcodes.mo" EXCLUDE
      PATTERN "gprof.mo" EXCLUDE)
  endif()
endforeach()
file(GENERATE OUTPUT "${CMAKE_CURRENT_BINARY_DIR}/windows-settings.ini"
  CONTENT "[Settings]\ngtk-font-name=Segoe UI 9\n")
install(FILES "${CMAKE_CURRENT_BINARY_DIR}/windows-settings.ini"
  DESTINATION etc/gtk-4.0 RENAME settings.ini)

set(RUFIN_WINDOWS_RUNTIME_DIRS
  "${RUFIN_WINDOWS_GLIB_PREFIX}/bin"
  "${RUFIN_WINDOWS_GTK_PREFIX}/bin"
  "${RUFIN_WINDOWS_GSTREAMER_PREFIX}/bin"
  "${RUFIN_WINDOWS_PIXBUF_PREFIX}/bin"
)
list(REMOVE_DUPLICATES RUFIN_WINDOWS_RUNTIME_DIRS)
set(RUFIN_WINDOWS_OBJDUMP "${RUFIN_OBJDUMP}")
set(RUFIN_WINDOWS_SCHEMA_COMMAND "${RUFIN_GLIB_COMPILE_SCHEMAS}")
set(RUFIN_WINDOWS_ICON_COMMAND "${RUFIN_GTK_UPDATE_ICON_CACHE}")
configure_file(
  "${CMAKE_CURRENT_LIST_DIR}/RufinWindowsInstall.cmake.in"
  "${CMAKE_CURRENT_BINARY_DIR}/RufinWindowsInstall.cmake"
  @ONLY
)
install(SCRIPT "${CMAKE_CURRENT_BINARY_DIR}/RufinWindowsInstall.cmake")

set(RUFIN_WINDOWS_STAGE_DIR
  "${CMAKE_CURRENT_BINARY_DIR}/${RUFIN_PROJECT_NAME}")
set(RUFIN_WINDOWS_GENERATE
  "${CMAKE_COMMAND}" -E env ${RUFIN_CARGO_ENVIRONMENT}
  "${RUFIN_CARGO}" run ${RUFIN_WINDOWS_CARGO_LOCK_FLAG} -p xtask -- generate)
set(RUFIN_WINDOWS_INSTALLER_IDENTITY
  "${RUFIN_VERSION}" "${RUFIN_PROJECT_NAME}" "${RUFIN_DISPLAY_NAME}" "${RUFIN_APP_ID}"
  "${RUFIN_COMMAND_NAME}")
add_custom_target(rufin-stage
  COMMAND "${CMAKE_COMMAND}" -E rm -rf "${RUFIN_WINDOWS_STAGE_DIR}"
  COMMAND "${CMAKE_COMMAND}" --install "${CMAKE_BINARY_DIR}"
    --prefix "${RUFIN_WINDOWS_STAGE_DIR}"
  COMMAND ${RUFIN_WINDOWS_GENERATE} windows-uninstaller "${RUFIN_WINDOWS_STAGE_DIR}"
    "${CMAKE_CURRENT_BINARY_DIR}/locale" "${RUFIN_MAKENSIS}" ${RUFIN_WINDOWS_INSTALLER_IDENTITY}
  DEPENDS rufin rufin-cli
  WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
  USES_TERMINAL
  VERBATIM
)
# Release builds sign the staged programs before rufin-installer packs the stage as it is.
set(RUFIN_WINDOWS_INSTALLER_COMMAND
  COMMAND ${RUFIN_WINDOWS_GENERATE} windows-installer "${RUFIN_WINDOWS_STAGE_DIR}"
    "${CMAKE_CURRENT_BINARY_DIR}/locale" "${RUFIN_MAKENSIS}" "${RUFIN_ARTIFACT_DIR}"
    ${RUFIN_WINDOWS_INSTALLER_IDENTITY}
  WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
  USES_TERMINAL
  VERBATIM)
add_custom_target(rufin-installer ${RUFIN_WINDOWS_INSTALLER_COMMAND}
  BYPRODUCTS "${RUFIN_ARTIFACT_DIR}/${RUFIN_PROJECT_NAME}-${RUFIN_VERSION}-setup.exe")
add_custom_target(rufin-native-package ${RUFIN_WINDOWS_INSTALLER_COMMAND} DEPENDS rufin-stage)
