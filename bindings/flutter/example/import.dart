// SPDX-License-Identifier: MIT
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'package:exreader_local/exreader_local.dart';

Future<String> optionalText(
    String library, Uint8List input, Future<String> Function() original) async {
  try {
    final result = await preview(library, BookFormat.txt, input);
    // Reflow normalizes line endings. Do not silently change import offsets.
    if (result.text.isNotEmpty && result.text == utf8.decode(input)) {
      return result.text;
    }
  } on FormatException {
    // Unsupported encoding.
  } on ArgumentError {
    // Unsupported host or missing library.
  }
  return original();
}

Future<void> main(List<String> args) async {
  final library = args.first;
  final data = utf8.encode('第一章\n春と秋の物語。\n' * 4000);
  final before = ProcessInfo.currentRss;
  final original = utf8.decode(data);
  var fallbacks = 0;
  Future<String> fallback() async {
    fallbacks++;
    return original;
  }

  for (var i = 0; i < 6; i++) {
    final results = <String, int>{};
    for (final sdk in (i.isEven ? [true, false] : [false, true])) {
      final timer = Stopwatch()..start();
      final result =
          sdk ? await optionalText(library, data, fallback) : utf8.decode(data);
      results[sdk ? 'adapter_us' : 'utf8_us'] = timer.elapsedMicroseconds;
      if (result != original) throw StateError('Text changed');
    }
    print(jsonEncode({
      ...results,
      'bytes': data.length,
      'rss': ProcessInfo.currentRss,
      'peak': ProcessInfo.maxRss,
      'start': before,
      'fallbacks': fallbacks
    }));
  }
  final exact = utf8.encode('第一章\n春と秋の物語。');
  final prior = fallbacks;
  if (await optionalText(library, exact, fallback) != utf8.decode(exact) ||
      fallbacks != prior) throw StateError('Exact preview failed');
  await optionalText('$library.missing', data, fallback);
  if (fallbacks != prior + 1) throw StateError('Missing fallback');
  final doc = Book.open(library, BookFormat.txt, data);
  doc.close();
  doc.close();
  try {
    doc.text;
    throw Exception('Read closed document');
  } on StateError {}
  for (final name in args.skip(1)) {
    final file = File(name);
    final bytes = await file.readAsBytes();
    final timer = Stopwatch()..start();
    try {
      final book = await preview(library, BookFormat.epub, bytes);
      print(jsonEncode({
        'file': file.uri.pathSegments.last,
        'bytes': bytes.length,
        'us': timer.elapsedMicroseconds,
        'chapters': book.chapters,
        'characters': book.text.runes.length,
        'replacement': '\uFFFD'.allMatches(book.text).length,
        'peak': ProcessInfo.maxRss
      }));
    } on FormatException catch (e) {
      print(jsonEncode(
          {'file': file.uri.pathSegments.last, 'failure': e.message}));
    }
  }
}
