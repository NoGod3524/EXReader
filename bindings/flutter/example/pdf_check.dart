// SPDX-License-Identifier: MIT
import 'dart:io';
import 'dart:typed_data';
import 'package:exreader_local/exreader_local.dart';

Future<void> main(List<String> args) async {
  final library = args.single;
  final font = File('../assets/NotoSans-Regular.ttf').readAsBytesSync();
  final file = File('../../showcase/samples/interactive/field-notes.pdf')
      .readAsBytesSync();
  for (final i in [0, 1, 0]) {
    final frame = await readPdf(library, file, font, i, 640);
    if (frame.width != 640 ||
        frame.height != 440 ||
        frame.count != 2 ||
        frame.rgba.length != 640 * 440 * 4 ||
        frame.rgba.every((v) => v == 255) ||
        frame.text.trim().isEmpty) {
      throw StateError('Invalid PDF result on page $i');
    }
    print(
        'Page $i: ${frame.width}x${frame.height}, ${frame.text.length} text units');
  }
  try {
    await readPdf(library, file, font, 2, 640);
    throw StateError('Past last page');
  } on RangeError {}
  try {
    await readPdf(library, Uint8List.fromList([1, 2, 3]), font, 0, 640);
    throw StateError('Invalid input accepted');
  } on FormatException {}
}
