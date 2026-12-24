// SPDX-License-Identifier: MIT
// A format's presence here describes an asset, never a file association.
// Keep each extension distinct, even when two share the same decoder.
export const sizes = [16,20,24,28,32,40,48,56,64,96,128,256];
const sections = [
  ['document', [
    ['PDF',  'Portable document', '固定版式文档', 'ff7850', 'e43d32', 'b81931'],
    ['EPUB', 'Electronic publication', '电子书', '2dd6a0', '009975', '006058'],
    ['DOCX', 'Word document', '文字处理文档', '52afff', '2367d9', '1138a5'],
    ['PPT',  'PowerPoint 97–2003', '演示文稿', 'ffa24c', 'dd591a', 'a23a11'],
    ['PPTX', 'PowerPoint presentation', '演示文稿', 'ff9065', 'ef5327', 'bc281b'],
    ['TXT',  'Plain text', '纯文本', '8ca8c9', '506d8b', '2a3f59'],
    ['RTF',  'Rich text', '富文本', 'a594f5', '6f54cf', '4534ab'],
    ['HTML', 'Web document', '网页文档', 'ffab4c', 'e96822', 'a3360c'],
    ['FB2',  'FictionBook', '小说电子书', '43caca', '09899f', '05577a'],
    ['MOBI', 'Mobipocket', '掌上电子书', 'ffca44', 'd08a10', '854705'],
    ['CBZ',  'Comic book', '漫画书', 'cf84ff', '9645d6', '5d219d']
  ]],
  ['variant', [
    ['HTM', 'Web document', '网页文档', 'ff9e55', 'dd6432', 'a73619'],
    ['XHTML', 'XML web document', '可扩展网页文档', '58bfed', '1284b7', '125780'],
    ['AZW', 'Kindle document', 'Kindle 电子书', '859ff5', '4255b3', '253176'],
    ['AZW3', 'Kindle Format 8', 'Kindle 电子书', '7089ff', '5753d8', '362298'],
    ['KF8', 'Kindle Format 8', 'Kindle 电子书', '50b8ef', '226dbd', '1b4180'],
    ['PRC', 'Palm / Mobipocket', '掌上电子书', '72c5b8', '248e86', '154f5a'],
    ['FBZ', 'Compressed FictionBook', '压缩小说电子书', '54cdb7', '008e90', '095764'],
    ['ZIP', 'FictionBook in ZIP', '含 FB2 的压缩包', 'ffc858', 'c37e0c', '764603']
  ]],
  ['container', [
    ['7Z', '7-Zip container', '只读压缩容器', '95a9bd', '495e7f', '233451']
  ]],
  ['image', [
    ['PNG', 'Portable Network Graphics', '透明位图', '4ad2bf', '008d94', '035869'],
    ['JPG', 'JPEG photograph', '照片', 'ffae65', 'e86435', 'a62d28'],
    ['JPEG', 'JPEG image', '照片', 'ff9863', 'e44f52', '9c253c'],
    ['GIF', 'GIF image', '多帧图片', 'd086ff', '9544d8', '5f289c'],
    ['BMP', 'Windows bitmap', '位图', '70b9f2', '427acf', '1e4391'],
    ['WEBP', 'WebP image', '网络图片', '54d3a5', '12997b', '006458'],
    ['TIF', 'Tagged image', '标记图像', 'ba9bed', '7e62be', '4a348d'],
    ['TIFF', 'Tagged image file', '多页图像', '9e94f4', '6656cd', '36349e'],
    ['AVIF', 'AV1 image', '高压缩图像', '65cbe5', '2378c9', '3a419c'],
    ['SVG', 'Embedded vector graphics', '嵌入式矢量资源', 'ffbd40', 'd9870f', '884103']
  ]],
  ['audio', [
    ['WAV', 'Waveform audio', '波形音频', '51c7ec', '1b8dcb', '155198'],
    ['FLAC', 'Lossless audio', '无损音频', '5bd8a4', '139361', '116049'],
    ['MP3', 'MPEG audio', '音乐音频', 'ff8ba7', 'dc3975', 'a01058'],
    ['AAC', 'ADTS audio', '高级音频编码', 'ffb669', 'e36d35', 'a3391d'],
    ['M4A', 'MPEG-4 audio', '音频容器', 'ca88ff', '9751db', '5b2fb3'],
    ['M4B', 'Audiobook', '有声书', '9e9aff', '625ce2', '382c9e']
  ]],
  ['font', [
    ['TTF', 'TrueType font', 'TrueType 字体', '869fbe', '4b668d', '253858'],
    ['OTF', 'OpenType font', 'OpenType 字体', '61c5ce', '168797', '0a5063'],
    ['TTC', 'TrueType collection', 'TrueType 字体集', '8e9be4', '505cae', '343477'],
    ['OTC', 'OpenType collection', 'OpenType 字体集', 'b38bdf', '8155ba', '563784']
  ]]
];

export const formats = sections.flatMap(([group, rows]) =>
  rows.map(([label, name, zh, light, mid, deep]) => ({
    id: label.toLowerCase(), label, group, name, zh,
    light: '#' + light, mid: '#' + mid, deep: '#' + deep
  })));
