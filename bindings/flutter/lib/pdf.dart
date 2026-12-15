// SPDX-License-Identifier: MIT
part of 'exreader_local.dart';

final class _Face extends Struct {
  external Pointer<Uint8> data;
  @Size()
  external int length;
  @Uint32()
  external int index;
}

final class _Options extends Struct {
  @Size()
  external int size;
  external _Doc font;
  external _Doc cancelled;
  external _Doc progress;
  external _Doc context;
  external _Doc password;
  @Size()
  external int passwordSize;
  external _Doc security;
}

final class _Page extends Struct {
  external _Doc id;
  external _Doc label;
  @Array(4)
  external Array<Double> bounds;
  @Double()
  external double unit;
  @Uint32()
  external int rotation;
  @Uint32()
  external int yDown;
}

final class _Bitmap extends Struct {
  @Uint32()
  external int width;
  @Uint32()
  external int height;
  @Uint32()
  external int stride;
  external Pointer<Uint8> pixels;
  @Uint32()
  external int channels;
}

typedef PdfFrame = ({
  int count,
  int width,
  int height,
  Uint8List rgba,
  String text
});

/// Copy one bounded page on a worker isolate. Native handles never leave it.
Future<PdfFrame> readPdf(
    String library, Uint8List bytes, Uint8List font, int page, int width) {
  if (bytes.isEmpty || font.isEmpty)
    throw const FormatException('Empty document or font');
  if (width < 1 || width > 4096) throw RangeError.range(width, 1, 4096);
  return Isolate.run(() => _page(library, bytes, font, page, width));
}

PdfFrame _page(
    String library, Uint8List bytes, Uint8List font, int index, int width) {
  final lib = DynamicLibrary.open(library);
  final freeFont = lib.lookupFunction<Void Function(_Doc), void Function(_Doc)>(
      'exr_font_free');
  final freeDoc = lib.lookupFunction<Void Function(_Doc), void Function(_Doc)>(
      'exr_fixed_free');
  final freeText = lib.lookupFunction<Void Function(_Doc), void Function(_Doc)>(
      'exr_fixed_text_free');
  final freeBitmap = lib.lookupFunction<Void Function(Pointer<_Bitmap>),
      void Function(Pointer<_Bitmap>)>('exr_bitmap_free');
  return using((arena) {
    final err = arena<_Error>();
    void check(int status) {
      if (status == 0) return;
      final m = err.ref.message;
      final raw = <int>[];
      for (var i = 0; i < 256 && m[i] != 0; i++) {
        raw.add(m[i]);
      }
      throw FormatException(
          'EXReader $status ${utf8.decode(raw, allowMalformed: true)}');
    }

    Pointer<Uint8> copy(Uint8List data) {
      final ptr = arena<Uint8>(data.length);
      ptr.asTypedList(data.length).setAll(0, data);
      return ptr;
    }

    final face = arena<_Face>();
    face.ref
      ..data = copy(font)
      ..length = font.length;
    final fonts = arena<_Doc>(), doc = arena<_Doc>(), layer = arena<_Doc>();
    final bitmap = arena<_Bitmap>();
    try {
      check(lib.lookupFunction<
          Int32 Function(Pointer<_Face>, Size, Pointer<_Doc>, Pointer<_Error>),
          int Function(Pointer<_Face>, int, Pointer<_Doc>,
              Pointer<_Error>)>('exr_font_create')(face, 1, fonts, err));
      final opts = arena<_Options>();
      opts.ref
        ..size = sizeOf<_Options>()
        ..font = fonts.value;
      check(lib.lookupFunction<
              Int32 Function(Int32, Pointer<Uint8>, Size, Pointer<_Options>,
                  Pointer<_Doc>, Pointer<_Error>),
              int Function(int, Pointer<Uint8>, int, Pointer<_Options>,
                  Pointer<_Doc>, Pointer<_Error>)>('exr_fixed_open_memory')(
          8, copy(bytes), bytes.length, opts, doc, err));
      final n = arena<Size>();
      final pages = lib.lookupFunction<
          Pointer<_Page> Function(_Doc, Pointer<Size>),
          Pointer<_Page> Function(
              _Doc, Pointer<Size>)>('exr_fixed_pages')(doc.value, n);
      final count = n.value;
      if (count == 0 || pages == nullptr)
        throw const FormatException('No PDF pages');
      if (index < 0 || index >= count)
        throw RangeError.range(index, 0, count - 1);
      final p = pages[index];
      final axis = p.rotation % 180 == 0 ? 0 : 1;
      double length(int i) => (p.bounds[i + 2] - p.bounds[i]) * p.unit;
      final scale = width / length(axis);
      final height = length(1 - axis) * scale;
      if (!scale.isFinite ||
          scale <= 0 ||
          !(height > 0 && height <= 16384 && width * height <= 16000000)) {
        throw const FormatException('Page exceeds preview dimensions');
      }
      check(lib.lookupFunction<
              Int32 Function(
                  _Doc, Size, Double, _Doc, Pointer<_Bitmap>, Pointer<_Error>),
              int Function(
                  _Doc, int, double, _Doc, Pointer<_Bitmap>, Pointer<_Error>)>(
          'exr_fixed_render')(doc.value, index, scale, nullptr, bitmap, err));
      final b = bitmap.ref;
      final row = b.width * 4;
      if (b.pixels == nullptr ||
          b.channels != 4 ||
          b.stride < row ||
          row == 0 ||
          b.width > width + 1 ||
          b.height == 0 ||
          b.height > 16385 ||
          b.width * b.height > 16100000) {
        throw const FormatException('Unexpected bitmap');
      }
      final pixels = Uint8List(row * b.height);
      for (var y = 0; y < b.height; y++) {
        pixels.setRange(
            y * row, (y + 1) * row, (b.pixels + y * b.stride).asTypedList(row));
      }
      final status = lib.lookupFunction<
              Int32 Function(_Doc, Size, _Doc, Pointer<_Doc>, Pointer<_Error>),
              int Function(_Doc, int, _Doc, Pointer<_Doc>, Pointer<_Error>)>(
          'exr_fixed_load_text')(doc.value, index, nullptr, layer, err);
      var text = '';
      if (status == 0 && layer.value != nullptr) {
        final ptr = lib.lookupFunction<
            Pointer<Utf8> Function(_Doc, Pointer<Size>),
            Pointer<Utf8> Function(
                _Doc, Pointer<Size>)>('exr_fixed_text_string')(layer.value, n);
        if (n.value > 0 && ptr != nullptr)
          text = ptr.toDartString(length: n.value);
      }
      return (
        count: count,
        width: b.width,
        height: b.height,
        rgba: pixels,
        text: text
      );
    } finally {
      if (layer.value != nullptr) freeText(layer.value);
      freeBitmap(bitmap);
      if (doc.value != nullptr) freeDoc(doc.value);
      if (fonts.value != nullptr) freeFont(fonts.value);
    }
  });
}
