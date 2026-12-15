// SPDX-License-Identifier: MIT
import 'dart:convert';
import 'dart:ffi';
import 'dart:isolate';
import 'dart:typed_data';
import 'package:ffi/ffi.dart';

part 'pdf.dart';

enum BookFormat {
  txt(1),
  html(2),
  fb2(3),
  epub(4),
  docx(5),
  rtf(6),
  mobi(7);

  final int code;
  const BookFormat(this.code);
}

final class _Error extends Struct {
  @Int32()
  external int code;
  @Array(256)
  external Array<Uint8> message;
}

typedef _Doc = Pointer<Void>;
typedef _Open = Int32 Function(
    Int32, _Doc, Size, Pointer<_Doc>, Pointer<_Error>);
typedef _OpenDart = int Function(
    int, _Doc, int, Pointer<_Doc>, Pointer<_Error>);

/// Owns the document and retains the input allocation until close().
final class Book {
  final DynamicLibrary _lib;
  final Pointer<Uint8> _input;
  final _Doc _doc;
  bool _closed = false;
  Book._(this._lib, this._input, this._doc);

  factory Book.open(String library, BookFormat format, Uint8List bytes) =>
      Book._open(library, format, bytes, false);

  factory Book._open(String library, BookFormat format, Uint8List bytes,
      bool allowTextPreview) {
    if (bytes.isEmpty) throw const FormatException('Empty document');
    final lib = DynamicLibrary.open(library);
    final open =
        lib.lookupFunction<_Open, _OpenDart>('exr_document_open_memory');
    lib.lookup<NativeFunction<Void Function(_Doc)>>('exr_document_free');
    final input = calloc<Uint8>(bytes.length);
    try {
      input.asTypedList(bytes.length).setAll(0, bytes);
      return using((arena) {
        final out = arena<_Doc>();
        final error = arena<_Error>();
        var status =
            open(format.code, input.cast(), bytes.length, out, error);
        // EXR_LIMIT during eager EPUB import. The native preview still
        // validates every chapter, but retains only text and metadata.
        if (allowTextPreview && format == BookFormat.epub && status == 6) {
          const epubText = 12; // EXR_EPUB_TEXT
          status = open(epubText, input.cast(), bytes.length, out, error);
        }
        if (status != 0 || out.value == nullptr) {
          final msg = <int>[];
          for (var i = 0; i < 256 && error.ref.message[i] != 0; i++) {
            msg.add(error.ref.message[i]);
          }
          throw FormatException(
              'EXReader $status ${utf8.decode(msg, allowMalformed: true)}');
        }
        return Book._(lib, input, out.value);
      });
    } catch (_) {
      calloc.free(input);
      rethrow;
    }
  }

  _Doc get _handle {
    if (_closed) throw StateError('Document closed');
    return _doc;
  }

  String get title {
    final ptr = _lib.lookupFunction<Pointer<Utf8> Function(_Doc),
        Pointer<Utf8> Function(_Doc)>('exr_document_title')(_handle);
    return ptr == nullptr ? '' : ptr.toDartString();
  }

  String get text => using((arena) {
        final size = arena<Size>();
        final ptr = _lib.lookupFunction<
            Pointer<Utf8> Function(_Doc, Pointer<Size>),
            Pointer<Utf8> Function(
                _Doc, Pointer<Size>)>('exr_document_text')(_handle, size);
        return size.value == 0 ? '' : ptr.toDartString(length: size.value);
      });

  int get chapters => using((arena) {
        final size = arena<Size>();
        _lib.lookupFunction<
            _Doc Function(_Doc, Pointer<Size>),
            _Doc Function(
                _Doc, Pointer<Size>)>('exr_document_chapters')(_handle, size);
        return size.value;
      });

  void close() {
    if (_closed) return;
    _lib.lookupFunction<Void Function(_Doc), void Function(_Doc)>(
        'exr_document_free')(_doc);
    calloc.free(_input);
    _closed = true;
  }
}

/// Only copied Dart values cross isolates. Keep the existing importer for fallback.
Future<({String title, int chapters, String text})> preview(
        String library, BookFormat format, Uint8List bytes) =>
    Isolate.run(() {
      final doc = Book._open(library, format, bytes, true);
      try {
        return (title: doc.title, chapters: doc.chapters, text: doc.text);
      } finally {
        doc.close();
      }
    });
