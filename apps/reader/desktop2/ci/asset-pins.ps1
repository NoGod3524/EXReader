# SPDX-License-Identifier: MIT
# Pinned public, redistributable inputs for the Windows portable package.
# Keep this file ASCII and free of local paths.

$ExrPdfjsVersion = '6.5.438'
$ExrPdfjsUrl = 'https://registry.npmjs.org/pdfjs-dist/-/pdfjs-dist-6.5.438.tgz'
$ExrPdfjsSha512 = 'vg8Pw1x+AFKy4AMDvhuWl5cOYV8d698UoEANoFFhc79hqXDnZQqnOXoxw3HG907WHOg1JYOvLhP756boddFxpA=='
$ExrPdfjsSha256 = '7461aefcd27c4ef0dd76f9ca5760f09466eb6b3f934432670c12132e7b3d6faa'
$ExrPdfjsFiles = [ordered]@{
    'FoxitDingbats.pfb'       = '845c752392b6c914fb989c75a08b7792b88f542d2499042ef2889f8c814a16ed'
    'FoxitFixed.pfb'          = 'b6c8fe53f134b8b6d4578cd2d544df4cee9624c4efa8d51a560fb40ea296101b'
    'FoxitFixedBold.pfb'      = 'f1b7159702973f54fc86254ea38bcf3712b2a736eb3a0995751e9f4bb45ad603'
    'FoxitFixedBoldItalic.pfb'= '8a000945843bd31add06aee63bf9fd41b7578b4f3242a4b7cd46349ad9d24d4d'
    'FoxitFixedItalic.pfb'    = '5007faf8320fa1fcc08b8894b356ad976f60b992ba29ee5272578bbdebaf3876'
    'FoxitSerif.pfb'          = '4f57d2b9d884af8f907bf22df6019b52d86cbf6214fdbd02b1ae05472a543f35'
    'FoxitSerifBold.pfb'      = '0bdf4b04e964139818d51eda03d566ba999fc3ba2421b1c6c51f9dc969022e80'
    'FoxitSerifBoldItalic.pfb'= 'a406cac82583bf98175cb62c87ed5e95c45fbb34eece63a10b0a13e793cb2e10'
    'FoxitSerifItalic.pfb'    = '610ae0687198045c4db5d1a6650fd5e92536631706382eb8b72e38df578d0ae9'
    'FoxitSymbol.pfb'         = '47967d055530e7357088a08403115425643ec2cdfd6201ba8af0fbd7116c1539'
    'LiberationSans-Bold.ttf'      = '361c61b82d575c5c35fd9157fda8b0194bcfcd0d88ea8521a4fb5dd53d33dddc'
    'LiberationSans-BoldItalic.ttf'= 'a224075ac17495ad0a3af3bc0a419ac0704a8b3fd1095456201fb9b095fc281d'
    'LiberationSans-Italic.ttf'    = '832b4406dbef23628800d3aaad21048534ac84d7e3ad955be83b8172ed8ef512'
    'LiberationSans-Regular.ttf'   = 'f8ace1f892b2bd9dc1792ba7f097fa7588f84fed48321480e04de5390828221f'
    'LICENSE_FOXIT'           = 'b578cdd2345840ada550bd12519533812320d5f1d21cf4c1c7e1b1b0a31c98b7'
    'LICENSE_LIBERATION'      = 'd2c4d5b3e115a519cb58eb691aa64538397e2611f9ebe801392cf9667997e7dc'
}

$ExrFontAwesomeCommit = '7d3d774145ac38663f6d1effc6def0334b68ab7e'
$ExrFontAwesomeFontUrl = 'https://raw.githubusercontent.com/FortAwesome/Font-Awesome/7d3d774145ac38663f6d1effc6def0334b68ab7e/otfs/Font%20Awesome%205%20Free-Solid-900.otf'
$ExrFontAwesomeLicenseUrl = 'https://raw.githubusercontent.com/FortAwesome/Font-Awesome/7d3d774145ac38663f6d1effc6def0334b68ab7e/LICENSE.txt'
$ExrFontAwesomeFontSha256 = '3fd1f8e855a002e563bff4a88e7be224da1a3543648e742543dcb7c3c94aa8e2'
$ExrFontAwesomeLicenseSha256 = 'e779748dfe75e84f974df3c7bc07f842011a100159158b0f1f49b2f2a5a515cb'
$ExrFontAwesomeLicenseComposedSha256 = '17cf34c958d5505286a596448c902494e59d45b9ac1ce1562e3cc9127b6b9481'

$ExrSpdxOflUrl = 'https://spdx.org/licenses/OFL-1.1.json'
$ExrSpdxOflTextSha256 = '8eea8287e5876b539670cadb82e99f9a7afddec6f6730811be1daf25d2e9bcfd'

$ExrRobotoCommit = 'eaef3058ec9d4f426c013b29fae53345e1c36f67'
$ExrRobotoFontUrl = 'https://raw.githubusercontent.com/googlefonts/roboto-2/eaef3058ec9d4f426c013b29fae53345e1c36f67/src/hinted/Roboto-Regular.ttf'
$ExrRobotoLicenseUrl = 'https://raw.githubusercontent.com/googlefonts/roboto-2/eaef3058ec9d4f426c013b29fae53345e1c36f67/LICENSE'
$ExrRobotoFontSha256 = '56a45233d29f11b4dfb86d248e921939d115778f87325e7ae8cc108383d6664d'
$ExrRobotoLicenseSha256 = 'c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4'
$ExrRobotoLicenseComposedSha256 = '3c8f59d708d6849060d77a8031283c6c93f7a17b90a0023a9ef08807f6c7c85f'

$ExrRepoInputSha256 = [ordered]@{
    'bindings/assets/NotoSans-Regular.ttf' = 'b85c38ecea8a7cfb39c24e395a4007474fa5a4fc864f6ee33309eb4948d232d5'
    'bindings/assets/NotoSans-OFL.txt'     = '0dab92d0544f7b233403f14b84a663bdbfa746982eda629e7f4f9ffe1b036feb'
    'LICENSE'                              = '34c6961d28223ca0c421d729913f7ae1fd6d013c005286e7c1707b26986ddb0b'
    'THIRD_PARTY_NOTICES.md'               = 'd586caf29c36785f521722e8688fcee57bac25ac7ebb00a11828d27b1a63c831'
    'showcase/runtime/notices.zip'         = '84a12f6e775ef4d8661a38981bfaff298562f483f3b5f5bbd7b8d6597eee4313'
}

$ExrCjkCommit = 'f8d157532fbfaeda587e826d4cd5b21a49186f7c'
$ExrCjkBase = "https://raw.githubusercontent.com/notofonts/noto-cjk/$ExrCjkCommit/Sans"

$ExrExpectedFontSha256 = [ordered]@{
    'NotoSansCJKsc-Regular.otf'  = '2c76254f6fc379fddfce0a7e84fb5385bb135d3e399294f6eeb6680d0365b74b'
    'NotoSansCJK-OFL.txt'        = '6a73f9541c2de74158c0e7cf6b0a58ef774f5a780bf191f2d7ec9cc53efe2bf2'
    'FontAwesome5Free-Solid.otf' = '3fd1f8e855a002e563bff4a88e7be224da1a3543648e742543dcb7c3c94aa8e2'
    'FoxitDingbats.pfb'          = '845c752392b6c914fb989c75a08b7792b88f542d2499042ef2889f8c814a16ed'
    'FoxitFixed.pfb'             = 'b6c8fe53f134b8b6d4578cd2d544df4cee9624c4efa8d51a560fb40ea296101b'
    'FoxitFixedBold.pfb'         = 'f1b7159702973f54fc86254ea38bcf3712b2a736eb3a0995751e9f4bb45ad603'
    'FoxitFixedBoldItalic.pfb'   = '8a000945843bd31add06aee63bf9fd41b7578b4f3242a4b7cd46349ad9d24d4d'
    'FoxitFixedItalic.pfb'       = '5007faf8320fa1fcc08b8894b356ad976f60b992ba29ee5272578bbdebaf3876'
    'FoxitSerif.pfb'             = '4f57d2b9d884af8f907bf22df6019b52d86cbf6214fdbd02b1ae05472a543f35'
    'FoxitSerifBold.pfb'         = '0bdf4b04e964139818d51eda03d566ba999fc3ba2421b1c6c51f9dc969022e80'
    'FoxitSerifBoldItalic.pfb'   = 'a406cac82583bf98175cb62c87ed5e95c45fbb34eece63a10b0a13e793cb2e10'
    'FoxitSerifItalic.pfb'       = '610ae0687198045c4db5d1a6650fd5e92536631706382eb8b72e38df578d0ae9'
    'FoxitSymbol.pfb'            = '47967d055530e7357088a08403115425643ec2cdfd6201ba8af0fbd7116c1539'
    'LICENSE_FONTAWESOME'        = '17cf34c958d5505286a596448c902494e59d45b9ac1ce1562e3cc9127b6b9481'
    'LICENSE_FOXIT'              = 'b578cdd2345840ada550bd12519533812320d5f1d21cf4c1c7e1b1b0a31c98b7'
    'LICENSE_LIBERATION'         = 'd2c4d5b3e115a519cb58eb691aa64538397e2611f9ebe801392cf9667997e7dc'
    'LICENSE_ROBOTO'             = '3c8f59d708d6849060d77a8031283c6c93f7a17b90a0023a9ef08807f6c7c85f'
    'LiberationSans-Bold.ttf'    = '361c61b82d575c5c35fd9157fda8b0194bcfcd0d88ea8521a4fb5dd53d33dddc'
    'LiberationSans-BoldItalic.ttf' = 'a224075ac17495ad0a3af3bc0a419ac0704a8b3fd1095456201fb9b095fc281d'
    'LiberationSans-Italic.ttf'  = '832b4406dbef23628800d3aaad21048534ac84d7e3ad955be83b8172ed8ef512'
    'LiberationSans-Regular.ttf' = 'f8ace1f892b2bd9dc1792ba7f097fa7588f84fed48321480e04de5390828221f'
    'NotoSans-OFL.txt'           = '0dab92d0544f7b233403f14b84a663bdbfa746982eda629e7f4f9ffe1b036feb'
    'NotoSans-Regular.ttf'       = 'b85c38ecea8a7cfb39c24e395a4007474fa5a4fc864f6ee33309eb4948d232d5'
    'Roboto-Regular.ttf'         = '56a45233d29f11b4dfb86d248e921939d115778f87325e7ae8cc108383d6664d'
}

$ExrExpectedLicenseSha256 = [ordered]@{
    'EXReader.txt'          = '34c6961d28223ca0c421d729913f7ae1fd6d013c005286e7c1707b26986ddb0b'
    'LICENSE'               = '34c6961d28223ca0c421d729913f7ae1fd6d013c005286e7c1707b26986ddb0b'
    'notices.zip'           = '84a12f6e775ef4d8661a38981bfaff298562f483f3b5f5bbd7b8d6597eee4313'
    'THIRD_PARTY_NOTICES.md'= 'd586caf29c36785f521722e8688fcee57bac25ac7ebb00a11828d27b1a63c831'
}
