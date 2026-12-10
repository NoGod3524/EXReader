class Exreader < Formula
  desc "Native C11 reader for PDF and EPUB documents"
  homepage "https://github.com/NoGod3524/EXReader"
  url "https://github.com/NoGod3524/EXReader/archive/3f8ebda6a073f5181c218307aefaffabbaa642b3.tar.gz"
  version "3.42.0"
  sha256 "e2a284a6799a12a79463dd87fb1bd0410efa0172e59b16947ccd357486d5559e"
  license "MIT"

  depends_on "cmake" => :build

  {
    "expat"    => ["https://codeload.github.com/libexpat/libexpat/tar.gz/refs/tags/R_2_9_0", "6e8ce7b52ebbaa423c59becc7cf1e6875c42e49228c062ac8123c10e700cec27"],
    "freetype" => ["https://codeload.github.com/freetype/freetype/tar.gz/refs/tags/VER-2-15-0", "87c7f1f8699b91e89f773f7dcfa505b044e1dae67f62a55d4e29c3afdcac4fb8"],
    "miniz"    => ["https://codeload.github.com/richgel999/miniz/tar.gz/refs/tags/3.1.2", "98468f8924934b723276680f85238b6c78bf1f8b49b4459cc9b7214a20e2e9fb"],
    "sqlite"   => ["https://www.sqlite.org/2026/sqlite-amalgamation-3540000.zip", "68e913b0fe8ec6b4e5f391c594a28872884e80d6cd042a1e50c957be46b5aa4d"],
    "stb"      => ["https://codeload.github.com/nothings/stb/tar.gz/2c980bb59875b0d32144a71867fbdebb2f77cd20", "9a955b1b49a4410088a2e0ee2a9c057c3c907d0c1d75454144cb980aca0ba515"],
    "libwebp"  => ["https://codeload.github.com/webmproject/libwebp/tar.gz/refs/tags/v1.5.0", "668c9aba45565e24c27e17f7aaf7060a399f7f31dba6c97a044e1feacb930f37"],
    "zlib"     => ["https://codeload.github.com/madler/zlib/tar.gz/refs/tags/v1.3.1", "17e88863f3600672ab49182f217281b6fc4d3c762bde361935e436a95214d05c"],
    "libtiff"  => ["https://codeload.github.com/libsdl-org/libtiff/tar.gz/refs/tags/v4.7.0", "8f568a0dfac2e514074b04d7368c22e8afc1009af29780762a2536fd4d111e16"],
    "openjpeg" => ["https://codeload.github.com/uclouvain/openjpeg/tar.gz/refs/tags/v2.5.4", "a695fbe19c0165f295a8531b1e4e855cd94d0875d2f88ec4b61080677e27188a"],
    "mbedtls"  => ["https://codeload.github.com/Mbed-TLS/mbedtls/tar.gz/refs/tags/mbedtls-3.6.7", "807f0a1cc7c63b571180e9efeb6236b677e550869eb0442ace33aa9c69055fcc"],
    "lcms"     => ["https://codeload.github.com/mm2/Little-CMS/tar.gz/refs/tags/lcms2.19.1", "267705e278e2f7c2fb886c259dadcbaeb2be52748bcbc71c79f08aacacb7a709"],
    "minimp3"  => ["https://codeload.github.com/lieff/minimp3/tar.gz/ea99364f61c14656440e8d77e9c233ccf3124633", "5628166eb82a9bb581317918a334c317a2c0a30278bb14a20381307976768f34"],
  }.each do |name, (source_url, checksum)|
    resource name do
      url source_url
      sha256 checksum
    end
  end

  def install
    args = %w[
      -DFETCHCONTENT_FULLY_DISCONNECTED=ON
      -DEXR_ENABLE_IMAGE_AVIF=OFF
      -DEXR_BUILD_TOOLS=OFF
      -DEXR_BUILD_TESTS=OFF
      -DEXR_BUILD_JNI=OFF
      -DEXR_BUILD_MANIFEST=OFF
      -DEXR_INSTALL_EXAMPLES=OFF
      -DEXR_INSTALL_DOCS=OFF
    ]
    resources.each do |input|
      path = buildpath/"deps"/input.name
      input.stage path
      args << "-DFETCHCONTENT_SOURCE_DIR_#{input.name.upcase}=#{path}"
    end
    system "cmake", "-S", ".", "-B", "build", *std_cmake_args, *args
    system "cmake", "--build", "build"
    system "cmake", "--install", "build"
  end

  test do
    (testpath/"version.c").write <<~C
      #include <stdio.h>
      #include <exreader.h>
      int main(void) { puts(exr_version()); return exr_abi_version() != 1; }
    C
    system ENV.cc, "-std=c11", "version.c", "-I#{include}", "-L#{lib}", "-Wl,-rpath,#{lib}", "-lexreader", "-o", "version"
    assert_equal "#{version}\n", shell_output("./version")
  end
end
