cmake_minimum_required(VERSION 3.25)

project(Rufin LANGUAGES NONE)

find_package(PkgConfig REQUIRED)
set(CMAKE_INSTALL_LIBDIR lib CACHE PATH "Library installation directory")
include(GNUInstallDirs)

set(RUFIN_BUILD_IDENTITY "stable" CACHE STRING "Rufin application identity")
set_property(CACHE RUFIN_BUILD_IDENTITY PROPERTY STRINGS stable development nightly)
set(RUFIN_NIGHTLY_VERSION "" CACHE STRING
  "The version of a Nightly build: the last release and the commits since, as 1.2.3.45")
set(RUFIN_NIGHTLY_CHANGES "" CACHE FILEPATH
  "A file listing what changed since the previous Nightly, one change per line")
set(RUFIN_PACKAGE "" CACHE STRING "How the build is packaged, as the app's log names it")
set(RUFIN_COMMIT "" CACHE STRING "The source's git describe, for a build outside a repository")
set(RUFIN_CARGO_PROFILE "auto" CACHE STRING "Cargo profile selected by CMake")
option(RUFIN_CARGO_FROZEN "Require Cargo's lockfile and cache to remain unchanged" OFF)
option(RUFIN_ENABLE_PACKAGING "Configure native package targets" OFF)
if(DEFINED ENV{RUFIN_ARTIFACT_ROOT} AND NOT "$ENV{RUFIN_ARTIFACT_ROOT}" STREQUAL "")
  set(RUFIN_ARTIFACT_DIR "$ENV{RUFIN_ARTIFACT_ROOT}" CACHE PATH "Package output directory")
else()
  set(RUFIN_ARTIFACT_DIR "${CMAKE_CURRENT_SOURCE_DIR}/.local/artifacts"
    CACHE PATH "Package output directory")
endif()
option(
  RUFIN_VALIDATE_DEVELOPMENT_RUNTIME
  "Require the GStreamer elements needed to run Rufin in this environment"
  OFF
)

# The Windows installer and the macOS disk image are packages this build makes itself. A Nix
# derivation's build, such as nixpkgs', is known by its sandbox; a Nix shell is a source build.
if(RUFIN_PACKAGE STREQUAL "")
  if(RUFIN_ENABLE_PACKAGING AND WIN32)
    set(RUFIN_PACKAGE "Windows installer")
  elseif(RUFIN_ENABLE_PACKAGING AND APPLE)
    set(RUFIN_PACKAGE "macOS disk image")
  elseif(DEFINED ENV{NIX_BUILD_TOP} AND NOT DEFINED ENV{IN_NIX_SHELL})
    set(RUFIN_PACKAGE "Nix")
  endif()
endif()

# Each identity is an app of its own, installed beside the others under its ID and name.
# Windows puts a command on the user's Path, which a Nightly installed beside a release
# cannot share with it.
set(RUFIN_COMMAND_NAME rufin)
if(RUFIN_BUILD_IDENTITY STREQUAL "development")
  set(RUFIN_APP_ID app.rufin.rufin.Devel)
  set(RUFIN_DISPLAY_NAME "Musid (Development)")
  set(RUFIN_PROJECT_NAME Rufin.Devel)
elseif(RUFIN_BUILD_IDENTITY STREQUAL "nightly")
  set(RUFIN_APP_ID app.rufin.rufin.Nightly)
  set(RUFIN_DISPLAY_NAME "Musid (Nightly)")
  set(RUFIN_PROJECT_NAME Rufin.Nightly)
  set(RUFIN_COMMAND_NAME rufin-nightly)
elseif(RUFIN_BUILD_IDENTITY STREQUAL "stable")
  set(RUFIN_APP_ID app.rufin.rufin)
  set(RUFIN_DISPLAY_NAME Musid)
  set(RUFIN_PROJECT_NAME Rufin)
else()
  message(FATAL_ERROR "RUFIN_BUILD_IDENTITY must be stable, development or nightly")
endif()
if(NOT RUFIN_NIGHTLY_VERSION STREQUAL "" AND NOT RUFIN_BUILD_IDENTITY STREQUAL "nightly")
  message(FATAL_ERROR "RUFIN_NIGHTLY_VERSION is for the nightly identity")
endif()

if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Debug CACHE STRING "Build type" FORCE)
endif()
if(APPLE)
  if(DEFINED ENV{MACOSX_DEPLOYMENT_TARGET}
     AND NOT "$ENV{MACOSX_DEPLOYMENT_TARGET}" STREQUAL "")
    set(RUFIN_MACOS_DEPLOYMENT_TARGET "$ENV{MACOSX_DEPLOYMENT_TARGET}")
  else()
    set(RUFIN_MACOS_DEPLOYMENT_TARGET 15.0)
  endif()
endif()

file(STRINGS "${CMAKE_CURRENT_SOURCE_DIR}/Cargo.toml" RUFIN_VERSION_LINE
  REGEX [=[^version = "[^"]+"$]=] LIMIT_COUNT 1)
if(NOT RUFIN_VERSION_LINE)
  message(FATAL_ERROR "The Rufin workspace version is missing from Cargo.toml")
endif()
string(REGEX REPLACE [=[^version = "([^"]+)".*]=] "\\1" RUFIN_VERSION
  "${RUFIN_VERSION_LINE}")
if(NOT RUFIN_NIGHTLY_VERSION STREQUAL "")
  if(NOT RUFIN_NIGHTLY_VERSION MATCHES [=[^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$]=])
    message(FATAL_ERROR "RUFIN_NIGHTLY_VERSION must look like 1.2.3.45")
  endif()
  set(RUFIN_VERSION "${RUFIN_NIGHTLY_VERSION}")
endif()

find_program(RUFIN_CARGO cargo REQUIRED)
find_program(RUFIN_RUSTC rustc REQUIRED)

execute_process(
  COMMAND "${RUFIN_RUSTC}" --version
  RESULT_VARIABLE RUFIN_RUSTC_STATUS
  OUTPUT_VARIABLE RUFIN_RUSTC_VERSION_OUTPUT
  OUTPUT_STRIP_TRAILING_WHITESPACE
)
if(NOT RUFIN_RUSTC_STATUS EQUAL 0)
  message(FATAL_ERROR "rustc --version failed")
endif()
string(REGEX MATCH "rustc ([0-9]+\\.[0-9]+\\.[0-9]+)" _ "${RUFIN_RUSTC_VERSION_OUTPUT}")
set(RUFIN_RUSTC_VERSION "${CMAKE_MATCH_1}")
if(NOT RUFIN_RUSTC_VERSION OR RUFIN_RUSTC_VERSION VERSION_LESS 1.96)
  message(FATAL_ERROR "Rufin requires Rust 1.96 or newer; found ${RUFIN_RUSTC_VERSION_OUTPUT}")
endif()

pkg_check_modules(RUFIN_GLIB REQUIRED IMPORTED_TARGET glib-2.0)
pkg_check_modules(RUFIN_GTK REQUIRED IMPORTED_TARGET gtk4>=4.20)
pkg_check_modules(RUFIN_ADWAITA REQUIRED IMPORTED_TARGET libadwaita-1>=1.9)
pkg_check_modules(RUFIN_GSTREAMER REQUIRED IMPORTED_TARGET
  gstreamer-1.0>=1.26
  gstreamer-app-1.0>=1.26
  gstreamer-audio-1.0>=1.26
  gstreamer-controller-1.0>=1.26
  gstreamer-pbutils-1.0>=1.26
  gstreamer-video-1.0>=1.26
)
if(UNIX AND NOT APPLE)
  # The video sink shares GTK's GL context and takes DMABufs.
  pkg_check_modules(RUFIN_GSTREAMER_GL REQUIRED IMPORTED_TARGET
    gstreamer-allocators-1.0>=1.26
    gstreamer-gl-1.0>=1.26
    gstreamer-gl-egl-1.0>=1.26
    gstreamer-gl-wayland-1.0>=1.26
  )
endif()

if(APPLE)
  include(cmake/RufinMacOSAudio.cmake)
endif()
# This minimum covers documented formats and the factories Rufin uses directly.
set(RUFIN_REQUIRED_GSTREAMER_PLUGINS
  coreelements playback typefindfunctions
  app audiobuffersplit audioconvert audiomixer audioresample audiofx bs2b equalizer insertbin
  level volume
  lame debugutilsbad
  soup hls mpegtsdemux rtp rtpmanager rtsp srtp udp
  aiff alaw apetag asf audioparsers autodetect fdkaac flac gme id3demux
  isomp4 libav matroska mpg123 musepack mulaw ogg openmpt opus opusparse
  pbtypes replaygain speex vorbis wavpack wavparse
  jpeg pango subparse videoconvertscale videoparsersbad
)
if(APPLE)
  # Homebrew's libav supplies AAC; its package does not include FDK-AAC.
  list(REMOVE_ITEM RUFIN_REQUIRED_GSTREAMER_PLUGINS fdkaac)
  list(APPEND RUFIN_REQUIRED_GSTREAMER_PLUGINS osxaudio)
elseif(WIN32)
  list(APPEND RUFIN_REQUIRED_GSTREAMER_PLUGINS directsound wasapi)
endif()

if((APPLE OR WIN32) AND (RUFIN_ENABLE_PACKAGING OR RUFIN_VALIDATE_DEVELOPMENT_RUNTIME))
  find_program(RUFIN_GST_INSPECT gst-inspect-1.0 REQUIRED)
  # Retain installed audio, video and container providers. Class tokens are unordered.
  foreach(RUFIN_PLUGIN_ROLE Decoder/Audio Parser/Audio Sink/Audio Demuxer Depayloader Decoder/Image Parser/Image
      Decoder/Video Parser/Video)
    execute_process(
      COMMAND "${RUFIN_GST_INSPECT}" --no-colors "--types=${RUFIN_PLUGIN_ROLE}"
      OUTPUT_VARIABLE RUFIN_ROLE_PROVIDERS
      COMMAND_ERROR_IS_FATAL ANY
    )
    string(REGEX MATCHALL "(^|\n)[A-Za-z0-9_-]+:" RUFIN_ROLE_PLUGINS "${RUFIN_ROLE_PROVIDERS}")
    foreach(RUFIN_ROLE_PLUGIN IN LISTS RUFIN_ROLE_PLUGINS)
      string(STRIP "${RUFIN_ROLE_PLUGIN}" RUFIN_ROLE_PLUGIN)
      string(REGEX REPLACE ":$" "" RUFIN_ROLE_PLUGIN "${RUFIN_ROLE_PLUGIN}")
      list(APPEND RUFIN_REQUIRED_GSTREAMER_PLUGINS "${RUFIN_ROLE_PLUGIN}")
    endforeach()
  endforeach()
  list(REMOVE_DUPLICATES RUFIN_REQUIRED_GSTREAMER_PLUGINS)
  list(SORT RUFIN_REQUIRED_GSTREAMER_PLUGINS)
endif()

if(RUFIN_ENABLE_PACKAGING AND (APPLE OR WIN32))
  set(RUFIN_GSTREAMER_PLUGIN_FILES)
  foreach(RUFIN_PLUGIN IN LISTS RUFIN_REQUIRED_GSTREAMER_PLUGINS)
    if(APPLE AND RUFIN_PLUGIN STREQUAL "gme")
      list(APPEND RUFIN_GSTREAMER_PLUGIN_FILES "${RUFIN_GME_PLUGIN}")
    elseif(APPLE AND RUFIN_PLUGIN STREQUAL "openmpt")
      list(APPEND RUFIN_GSTREAMER_PLUGIN_FILES "${RUFIN_OPENMPT_PLUGIN}")
    elseif(APPLE AND RUFIN_PLUGIN STREQUAL "wavpack")
      list(APPEND RUFIN_GSTREAMER_PLUGIN_FILES "${RUFIN_WAVPACK_PLUGIN}")
    elseif(APPLE AND RUFIN_PLUGIN STREQUAL "bs2b")
      list(APPEND RUFIN_GSTREAMER_PLUGIN_FILES "${RUFIN_BS2B_PLUGIN}")
    else()
      execute_process(
        COMMAND "${RUFIN_GST_INSPECT}" --no-colors --plugin "${RUFIN_PLUGIN}"
        OUTPUT_VARIABLE RUFIN_PLUGIN_DETAILS
        COMMAND_ERROR_IS_FATAL ANY
      )
      string(REGEX MATCH "Filename[ \t]+([^\r\n]+)" _ "${RUFIN_PLUGIN_DETAILS}")
      string(STRIP "${CMAKE_MATCH_1}" RUFIN_PLUGIN_FILE)
      # Statically registered factories already reside in a linked library.
      if(RUFIN_PLUGIN_FILE STREQUAL "(null)")
        continue()
      endif()
      if(WIN32)
        file(TO_CMAKE_PATH "${RUFIN_PLUGIN_FILE}" RUFIN_PLUGIN_FILE)
      endif()
      if(NOT EXISTS "${RUFIN_PLUGIN_FILE}")
        message(FATAL_ERROR "Cannot locate GStreamer plugin ${RUFIN_PLUGIN}: ${RUFIN_PLUGIN_FILE}")
      endif()
      list(APPEND RUFIN_GSTREAMER_PLUGIN_FILES "${RUFIN_PLUGIN_FILE}")
    endif()
  endforeach()
endif()

if(RUFIN_VALIDATE_DEVELOPMENT_RUNTIME)
  find_program(RUFIN_GST_INSPECT gst-inspect-1.0 REQUIRED)
  execute_process(
    COMMAND "${RUFIN_GST_INSPECT}" --exists playbin3
    RESULT_VARIABLE RUFIN_PLAYBIN_STATUS
  )
  if(NOT RUFIN_PLAYBIN_STATUS EQUAL 0)
    message(FATAL_ERROR "GStreamer playbin3 is required to run Rufin")
  endif()

  if(APPLE)
    set(RUFIN_AUDIO_SINK osxaudiosink)
  else()
    set(RUFIN_AUDIO_SINK autoaudiosink)
  endif()
  set(RUFIN_REQUIRED_GSTREAMER_ELEMENTS
    audiobuffersplit
    audioconvert
    audiomixer
    audioresample
    "${RUFIN_AUDIO_SINK}"
    equalizer-nbands
    insertbin
    level
    scaletempo
    souphttpsrc
    jpegenc
    textoverlay
    videoconvertscale
  )
  if(APPLE)
    list(APPEND RUFIN_REQUIRED_GSTREAMER_ELEMENTS avdec_aac)
  else()
    list(APPEND RUFIN_REQUIRED_GSTREAMER_ELEMENTS bs2b)
  endif()
  foreach(RUFIN_GSTREAMER_ELEMENT IN LISTS RUFIN_REQUIRED_GSTREAMER_ELEMENTS)
    execute_process(
      COMMAND "${RUFIN_GST_INSPECT}" --exists "${RUFIN_GSTREAMER_ELEMENT}"
      RESULT_VARIABLE RUFIN_GSTREAMER_ELEMENT_STATUS
    )
    if(NOT RUFIN_GSTREAMER_ELEMENT_STATUS EQUAL 0)
      message(FATAL_ERROR
        "GStreamer element ${RUFIN_GSTREAMER_ELEMENT} is required to run Rufin")
    endif()
  endforeach()

  set(RUFIN_RUNTIME_CHECK_COMMANDS)
  if(APPLE OR WIN32)
    set(RUFIN_GST_ENVIRONMENT)
    if(APPLE)
      set(RUFIN_GST_ENVIRONMENT
        "GST_PLUGIN_PATH=${RUFIN_AUDIO_PLUGIN_DIR}:$ENV{GST_PLUGIN_PATH}")
    endif()
    foreach(RUFIN_GSTREAMER_PLUGIN IN LISTS RUFIN_REQUIRED_GSTREAMER_PLUGINS)
      list(APPEND RUFIN_RUNTIME_CHECK_COMMANDS
        COMMAND "${CMAKE_COMMAND}" -E env ${RUFIN_GST_ENVIRONMENT}
          "${RUFIN_GST_INSPECT}" --plugin "${RUFIN_GSTREAMER_PLUGIN}")
    endforeach()
  endif()
  add_custom_target(rufin-runtime-check
    ${RUFIN_RUNTIME_CHECK_COMMANDS}
    VERBATIM
  )
  if(APPLE)
    add_dependencies(rufin-runtime-check rufin-audio-runtime)
  endif()
endif()

include(cmake/RufinCargo.cmake)
foreach(RUFIN_EXECUTABLE_NAME rufin rufin-controller)
  if(APPLE)
    add_dependencies(${RUFIN_EXECUTABLE_NAME} rufin-audio-runtime)
  endif()
  if(RUFIN_VALIDATE_DEVELOPMENT_RUNTIME)
    add_dependencies(${RUFIN_EXECUTABLE_NAME} rufin-runtime-check)
  endif()
endforeach()

if(APPLE)
  # The bundle is the app the Finder shows: Musid's released app is Musid.app, while the Nightly and
  # development apps install beside it under names of their own.
  if(RUFIN_BUILD_IDENTITY STREQUAL "development")
    set(RUFIN_BUNDLE_NAME Rufin.Devel)
  elseif(RUFIN_BUILD_IDENTITY STREQUAL "nightly")
    set(RUFIN_BUNDLE_NAME Musid.Nightly)
  else()
    set(RUFIN_BUNDLE_NAME Musid)
  endif()
  set(RUFIN_INSTALL_BINDIR "${RUFIN_BUNDLE_NAME}.app/Contents/MacOS")
  set(RUFIN_INSTALL_DATADIR "${RUFIN_BUNDLE_NAME}.app/Contents/Resources/share")
  set(RUFIN_INSTALL_LOCALEDIR "${RUFIN_INSTALL_DATADIR}/locale")
else()
  set(RUFIN_INSTALL_BINDIR "${CMAKE_INSTALL_BINDIR}")
  set(RUFIN_INSTALL_DATADIR "${CMAKE_INSTALL_DATADIR}")
  set(RUFIN_INSTALL_LOCALEDIR "${CMAKE_INSTALL_LOCALEDIR}")
endif()

# The locale a catalog is installed under: Weblate names the Chinese catalogs by script, gettext,
# GTK and the system look under the region. crates/localization/src/locale_name.rs keeps this table.
function(rufin_installed_locale RUFIN_CATALOG_NAME RUFIN_OUTPUT)
  if(RUFIN_CATALOG_NAME STREQUAL "zh_Hans")
    set(${RUFIN_OUTPUT} "zh_CN" PARENT_SCOPE)
  elseif(RUFIN_CATALOG_NAME STREQUAL "zh_Hant")
    set(${RUFIN_OUTPUT} "zh_TW" PARENT_SCOPE)
  else()
    set(${RUFIN_OUTPUT} "${RUFIN_CATALOG_NAME}" PARENT_SCOPE)
  endif()
endfunction()

file(GLOB RUFIN_PO_FILES CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/locales/*.po")
set(RUFIN_INSTALLED_LOCALES)
foreach(RUFIN_PO_FILE IN LISTS RUFIN_PO_FILES)
  get_filename_component(RUFIN_LANGUAGE "${RUFIN_PO_FILE}" NAME_WE)
  rufin_installed_locale("${RUFIN_LANGUAGE}" RUFIN_LOCALE)
  list(APPEND RUFIN_INSTALLED_LOCALES "${RUFIN_LOCALE}")
endforeach()
file(GLOB RUFIN_PREVIOUS_LOCALES LIST_DIRECTORIES true "${CMAKE_CURRENT_BINARY_DIR}/locale/*")
foreach(RUFIN_PREVIOUS_LOCALE IN LISTS RUFIN_PREVIOUS_LOCALES)
  get_filename_component(RUFIN_LOCALE "${RUFIN_PREVIOUS_LOCALE}" NAME)
  if(NOT RUFIN_LOCALE IN_LIST RUFIN_INSTALLED_LOCALES)
    file(REMOVE_RECURSE "${RUFIN_PREVIOUS_LOCALE}")
  endif()
endforeach()
find_program(RUFIN_MSGFMT msgfmt HINTS "${RUFIN_GETTEXT_PREFIX}/bin")
set(RUFIN_TRANSLATION_OUTPUTS)
foreach(RUFIN_PO_FILE IN LISTS RUFIN_PO_FILES)
  get_filename_component(RUFIN_LANGUAGE "${RUFIN_PO_FILE}" NAME_WE)
  rufin_installed_locale("${RUFIN_LANGUAGE}" RUFIN_LOCALE)
  set(RUFIN_CATALOG_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/locale/${RUFIN_LOCALE}/LC_MESSAGES")
  set(RUFIN_CATALOG "${RUFIN_CATALOG_DIRECTORY}/rufin.mo")
  if(RUFIN_MSGFMT)
    add_custom_command(OUTPUT "${RUFIN_CATALOG}"
      COMMAND "${CMAKE_COMMAND}" -E make_directory "${RUFIN_CATALOG_DIRECTORY}"
      COMMAND "${RUFIN_MSGFMT}" --check "${RUFIN_PO_FILE}" -o "${RUFIN_CATALOG}"
      DEPENDS "${RUFIN_PO_FILE}"
      VERBATIM)
    list(APPEND RUFIN_TRANSLATION_OUTPUTS "${RUFIN_CATALOG}")
  endif()
endforeach()
add_custom_target(rufin-translations DEPENDS ${RUFIN_TRANSLATION_OUTPUTS})
add_dependencies(rufin rufin-translations)
add_dependencies(rufin-controller rufin-translations)
install(DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/locale/"
  DESTINATION "${RUFIN_INSTALL_LOCALEDIR}")

install(PROGRAMS "${RUFIN_CARGO_EXECUTABLE}"
  DESTINATION "${RUFIN_INSTALL_BINDIR}"
  RENAME "rufin${CMAKE_EXECUTABLE_SUFFIX}")
if(UNIX AND NOT APPLE)
  set(RUFIN_DESKTOP_FILE resources/app.rufin.rufin.desktop)
  set(RUFIN_METAINFO resources/app.rufin.rufin.metainfo.xml)
  if(NOT RUFIN_BUILD_IDENTITY STREQUAL "stable")
    # An app installed next to a released Musid has its own ID and name on its launcher,
    # metadata and icons.
    set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS
      "${RUFIN_DESKTOP_FILE}" "${RUFIN_METAINFO}")
    if(RUFIN_BUILD_IDENTITY STREQUAL "development")
      set(RUFIN_DESKTOP_FILE resources/app.rufin.rufin.Devel.desktop)
    else()
      file(READ "${RUFIN_DESKTOP_FILE}" RUFIN_DESKTOP_TEXT)
      string(REPLACE "Name=Musid\n" "Name=${RUFIN_DISPLAY_NAME}\n"
        RUFIN_DESKTOP_TEXT "${RUFIN_DESKTOP_TEXT}")
      string(REPLACE "Icon=app.rufin.rufin\n" "Icon=${RUFIN_APP_ID}\n"
        RUFIN_DESKTOP_TEXT "${RUFIN_DESKTOP_TEXT}")
      set(RUFIN_DESKTOP_FILE "${CMAKE_CURRENT_BINARY_DIR}/${RUFIN_APP_ID}.desktop")
      file(WRITE "${RUFIN_DESKTOP_FILE}" "${RUFIN_DESKTOP_TEXT}")
    endif()
    file(READ "${RUFIN_METAINFO}" RUFIN_METAINFO_TEXT)
    string(REPLACE "<id>app.rufin.rufin</id>" "<id>${RUFIN_APP_ID}</id>"
      RUFIN_METAINFO_TEXT "${RUFIN_METAINFO_TEXT}")
    string(REPLACE ">app.rufin.rufin.desktop<" ">${RUFIN_APP_ID}.desktop<"
      RUFIN_METAINFO_TEXT "${RUFIN_METAINFO_TEXT}")
    string(REPLACE "<name>Musid</name>" "<name>${RUFIN_DISPLAY_NAME}</name>"
      RUFIN_METAINFO_TEXT "${RUFIN_METAINFO_TEXT}")
    if(NOT RUFIN_NIGHTLY_VERSION STREQUAL "")
      # A Nightly release comes first, with what changed since the previous Nightly.
      string(TIMESTAMP RUFIN_NIGHTLY_DATE "%Y-%m-%d" UTC)
      set(RUFIN_NIGHTLY_RELEASE
        "    <release version=\"${RUFIN_NIGHTLY_VERSION}\" date=\"${RUFIN_NIGHTLY_DATE}\">\n")
      if(NOT RUFIN_NIGHTLY_CHANGES STREQUAL "")
        set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${RUFIN_NIGHTLY_CHANGES}")
        file(READ "${RUFIN_NIGHTLY_CHANGES}" RUFIN_NIGHTLY_CHANGES_TEXT)
        string(REPLACE "&" "&amp;" RUFIN_NIGHTLY_CHANGES_TEXT "${RUFIN_NIGHTLY_CHANGES_TEXT}")
        string(REPLACE "<" "&lt;" RUFIN_NIGHTLY_CHANGES_TEXT "${RUFIN_NIGHTLY_CHANGES_TEXT}")
        string(REPLACE ">" "&gt;" RUFIN_NIGHTLY_CHANGES_TEXT "${RUFIN_NIGHTLY_CHANGES_TEXT}")
        string(REGEX REPLACE "([^\n]+)\n?" "          <li>\\1</li>\n"
          RUFIN_NIGHTLY_CHANGES_TEXT "${RUFIN_NIGHTLY_CHANGES_TEXT}")
        string(APPEND RUFIN_NIGHTLY_RELEASE
          "      <description>\n        <ul>\n${RUFIN_NIGHTLY_CHANGES_TEXT}"
          "        </ul>\n      </description>\n")
      endif()
      string(APPEND RUFIN_NIGHTLY_RELEASE "    </release>\n")
      string(REPLACE "  <releases>\n" "  <releases>\n${RUFIN_NIGHTLY_RELEASE}"
        RUFIN_METAINFO_TEXT "${RUFIN_METAINFO_TEXT}")
    endif()
    set(RUFIN_METAINFO "${CMAKE_CURRENT_BINARY_DIR}/${RUFIN_APP_ID}.metainfo.xml")
    file(WRITE "${RUFIN_METAINFO}" "${RUFIN_METAINFO_TEXT}")
    install(FILES resources/icons/hicolor/scalable/apps/app.rufin.rufin.svg
      DESTINATION "${RUFIN_INSTALL_DATADIR}/icons/hicolor/scalable/apps"
      RENAME "${RUFIN_APP_ID}.svg")
    install(FILES resources/icons/hicolor/symbolic/apps/app.rufin.rufin-symbolic.svg
      DESTINATION "${RUFIN_INSTALL_DATADIR}/icons/hicolor/symbolic/apps"
      RENAME "${RUFIN_APP_ID}-symbolic.svg")
  endif()
  install(FILES
    "${RUFIN_DESKTOP_FILE}"
    DESTINATION "${RUFIN_INSTALL_DATADIR}/applications"
    RENAME "${RUFIN_APP_ID}.desktop")
  install(FILES
    "${RUFIN_METAINFO}"
    DESTINATION "${RUFIN_INSTALL_DATADIR}/metainfo"
    RENAME "${RUFIN_APP_ID}.metainfo.xml")
  install(DIRECTORY resources/icons/hicolor/
    DESTINATION "${RUFIN_INSTALL_DATADIR}/icons/hicolor")
endif()

if(WIN32 AND RUFIN_ENABLE_PACKAGING)
  include(cmake/RufinWindows.cmake)
elseif(APPLE AND RUFIN_ENABLE_PACKAGING)
  include(cmake/RufinMacOS.cmake)
endif()

message(STATUS "Rufin ${RUFIN_VERSION}")
message(STATUS "Application identity: ${RUFIN_BUILD_IDENTITY}")
message(STATUS "Cargo profile: ${RUFIN_RESOLVED_CARGO_PROFILE}")
message(STATUS "Cargo target directory: ${RUFIN_CARGO_TARGET_DIR}")
message(STATUS "Artifact directory: ${RUFIN_ARTIFACT_DIR}")
