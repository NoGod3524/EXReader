vcpkg_from_github(
    OUT_SOURCE_PATH SOURCE_PATH
    REPO NoGod3524/EXReader
    REF 3f8ebda6a073f5181c218307aefaffabbaa642b3
    SHA512 dd0c9b5dfbac79b203b4e336367a8fafff6a385e4dca8ad39cab44b712a0fb498ee44277c6aad8c1206f93a0264c6f326e1ba2e6df2d8b0a236041ed2cce5ded
    HEAD_REF main
    PATCHES msvc-crt.patch
)

# Fetch the same pinned sources as cmake/deps.cmake before configuring CMake.
macro(exreader_source name url sha)
    if("${url}" MATCHES "[.]zip$")
        set(extension zip)
    else()
        set(extension tar.gz)
    endif()
    vcpkg_download_distfile(archive URLS "${url}" FILENAME "exreader-${VERSION}-${name}.${extension}" SHA512 "${sha}")
    vcpkg_extract_source_archive(dependency ARCHIVE "${archive}" SOURCE_BASE "${name}")
    string(TOUPPER "${name}" upper)
    list(APPEND source_options "-DFETCHCONTENT_SOURCE_DIR_${upper}=${dependency}")
endmacro()

exreader_source(expat https://codeload.github.com/libexpat/libexpat/tar.gz/refs/tags/R_2_9_0 b4820866070eb2b6ea910ac7737cdc6bdec36462d4cf056dd1d84615a81cbafa88e4060c3c496207e60adc180086125f4aee5be8da5184867a1b40ae4e182d78)
exreader_source(freetype https://codeload.github.com/freetype/freetype/tar.gz/refs/tags/VER-2-15-0 ee8e234a8cf13b89698480e4805516ace966d94ffa8054825ba3bc3f28069fba51a7939b7ec3e99ec6cbb18519be5b74840f16faefcf58eff24911f777866905)
exreader_source(miniz https://codeload.github.com/richgel999/miniz/tar.gz/refs/tags/3.1.2 5f553990632cb15d996ccfa92641167863807867baa9ff0b9a94ae0e40daf782df1746e75ea228a93892be1f574c9261838c9edb94e40bbf559ab22f21068c41)
exreader_source(sqlite https://www.sqlite.org/2026/sqlite-amalgamation-3540000.zip 49fabc986547b7f83b238e1fe9705a9cefc403bdecba3e82ce879d204919f3f7ca91b5a91f1880c62105ccffa362eb84265b0efc618facd90429fdb0aa38260b)
exreader_source(stb https://codeload.github.com/nothings/stb/tar.gz/2c980bb59875b0d32144a71867fbdebb2f77cd20 93db78589d836b5a8924ed0e980c6fd8d1dbc7e2d0489bc5a0fa4dedd73ed94332e5c814adc2976e89fab3f4cd96b5c46beae7b5dd55bc8374a91390d774b2b0)
exreader_source(libwebp https://codeload.github.com/webmproject/libwebp/tar.gz/refs/tags/v1.5.0 a922cb84e147f1aeaaac9ff4c6000ebad067a9a4b74d94c25d6c9181f487dfd6d8c7966ac1d239f4fad65cc07ad3d5c82ee9ab4adfa4b125d231056781632548)
exreader_source(zlib https://codeload.github.com/madler/zlib/tar.gz/refs/tags/v1.3.1 8c9642495bafd6fad4ab9fb67f09b268c69ff9af0f4f20cf15dfc18852ff1f312bd8ca41de761b3f8d8e90e77d79f2ccacd3d4c5b19e475ecf09d021fdfe9088)
exreader_source(libtiff https://codeload.github.com/libsdl-org/libtiff/tar.gz/refs/tags/v4.7.0 1dce0db7a6ac4cd37595c1c74efe57c5b6264aaa8c574ea55b275f4ecc49e9642fc07c8f88b17cc1d3780378fdd2657bd1888e4ed63a0ce01260d1f920d59123)
exreader_source(openjpeg https://codeload.github.com/uclouvain/openjpeg/tar.gz/refs/tags/v2.5.4 702a10e20caaf8209684ded7c9fcf32f5ba6a972cf2d9fcf2611cdc6a446d2c3bb60324205758e6b6f92278c8cf4ef0fbae511e6ffb45ed6e8df514db0c6ab25)
exreader_source(mbedtls https://codeload.github.com/Mbed-TLS/mbedtls/tar.gz/refs/tags/mbedtls-3.6.7 e99c4b0ab12790902204a1cc446f12c99637831bf1917f5af2ffdaf520fb497a189366412a8196bbc96f91bd8aa56f7b51e509cc18d35884cda5292ac5fa574a)
exreader_source(lcms https://codeload.github.com/mm2/Little-CMS/tar.gz/refs/tags/lcms2.19.1 1b2781ed8898e65f15be17cf0130a1500ec0bf5ca5159f871dff5692e387747be9526feef0bc7c370200656fc0aabe3036746041285a3978e90adec200d685f2)
exreader_source(minimp3 https://codeload.github.com/lieff/minimp3/tar.gz/ea99364f61c14656440e8d77e9c233ccf3124633 f05e513ccc2b4111609800676efe618addf7cbb82a91e69c8a6e5599e5b49cfcb225050b33eec39211eac35e2060b94a48d15af4db72546cacc1dfc916362dbc)

if(VCPKG_LIBRARY_LINKAGE STREQUAL "dynamic")
    set(shared ON)
else()
    set(shared OFF)
endif()
set(runtime_options)
if(VCPKG_TARGET_IS_WINDOWS AND NOT VCPKG_TARGET_IS_MINGW AND VCPKG_CRT_LINKAGE STREQUAL "dynamic")
    list(APPEND runtime_options "-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded$<$<CONFIG:Debug>:Debug>DLL" "-DEXPAT_MSVC_STATIC_CRT=OFF")
endif()

vcpkg_cmake_configure(
    SOURCE_PATH "${SOURCE_PATH}"
    OPTIONS ${source_options} ${runtime_options}
        -DFETCHCONTENT_FULLY_DISCONNECTED=ON
        -DEXR_BUILD_SHARED_COMPAT=${shared}
        -DEXR_ENABLE_IMAGE_AVIF=OFF
        -DEXR_BUILD_TOOLS=OFF
        -DEXR_BUILD_TESTS=OFF
        -DEXR_BUILD_JNI=OFF
        -DEXR_BUILD_MANIFEST=OFF
        -DEXR_INSTALL_EXAMPLES=OFF
        -DEXR_INSTALL_DOCS=OFF
)
vcpkg_cmake_install()
vcpkg_cmake_config_fixup(PACKAGE_NAME exreader CONFIG_PATH lib/cmake/EXReader)

if(NOT VCPKG_BUILD_TYPE)
    set(dependencies "${CURRENT_PACKAGES_DIR}/share/exreader/EXReaderDependencies.cmake")
    file(READ "${dependencies}" content)
    string(REGEX REPLACE
        [=[IMPORTED_LOCATION "([$][{]PACKAGE_PREFIX_DIR[}])/lib/exreader/([^"]+)"]=]
        [=[IMPORTED_CONFIGURATIONS "DEBUG;RELEASE" IMPORTED_LOCATION_DEBUG "\1/debug/lib/exreader/\2" IMPORTED_LOCATION_RELEASE "\1/lib/exreader/\2"]=]
        content "${content}")
    file(WRITE "${dependencies}" "${content}")
endif()

if(shared)
    vcpkg_fixup_pkgconfig()
else()
    # Static consumers link the exported CMake target and its component archives.
    file(REMOVE "${CURRENT_PACKAGES_DIR}/lib/pkgconfig/exreader.pc" "${CURRENT_PACKAGES_DIR}/debug/lib/pkgconfig/exreader.pc")
endif()

foreach(prefix IN ITEMS "${CURRENT_PACKAGES_DIR}" "${CURRENT_PACKAGES_DIR}/debug")
    file(REMOVE "${prefix}/README.md" "${prefix}/CHANGELOG.md" "${prefix}/LICENSE" "${prefix}/THIRD_PARTY_NOTICES.md")
    file(REMOVE_RECURSE "${prefix}/docs" "${prefix}/bindings")
endforeach()
file(REMOVE_RECURSE "${CURRENT_PACKAGES_DIR}/debug/include" "${CURRENT_PACKAGES_DIR}/debug/share")
file(INSTALL "${CMAKE_CURRENT_LIST_DIR}/usage" DESTINATION "${CURRENT_PACKAGES_DIR}/share/${PORT}")
vcpkg_install_copyright(FILE_LIST "${SOURCE_PATH}/LICENSE")
