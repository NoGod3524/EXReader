// SPDX-License-Identifier: MIT
import 'dart:async';
import 'dart:io';
import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:crypto/crypto.dart';
import 'package:exreader_local/exreader_local.dart';
import 'package:file_selector/file_selector.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:shared_preferences/shared_preferences.dart';
part 'pagination.dart';

void main() => runApp(const MaterialApp(home: Reader()));

class Reader extends StatefulWidget {
  const Reader({super.key, this.pick});
  final Future<XFile?> Function()? pick;
  @override
  State<Reader> createState() => _ReaderState();
}

class _ReaderState extends State<Reader> {
  final pages = _ReflowPaginator();
  final search = TextEditingController();
  final transform = TransformationController();
  final prefs = SharedPreferences.getInstance();
  final library = const String.fromEnvironment('EXREADER_LIB').isNotEmpty
      ? const String.fromEnvironment('EXREADER_LIB')
      : Platform.isWindows
      ? 'exreader.dll'
      : Platform.isIOS || Platform.isMacOS
      ? 'libexreader.dylib'
      : 'libexreader.so';
  int request = 0, version = 0, position = 0, total = 0;
  double size = 18;
  String title = 'EXReader', key = '', text = '', message = '';
  Uint8List? pdf;
  ui.Image? image;
  bool busy = false;
  int match = -1;

  @override
  void dispose() {
    request++;
    image?.dispose();
    transform.dispose();
    search.dispose();
    super.dispose();
  }

  Future<void> run(Future<void> Function(int) job) async {
    if (busy) return;
    final token = ++request;
    setState(() {
      busy = true;
      message = '';
    });
    try {
      await job(token);
    } catch (e) {
      if (mounted && token == request) setState(() => message = e.toString());
    } finally {
      if (mounted && token == request) setState(() => busy = false);
    }
  }

  Future<void> open(int token) async {
    final file =
        await (widget.pick?.call() ??
            openFile(
              acceptedTypeGroups: const [
                XTypeGroup(
                  label: 'Documents',
                  extensions: ['pdf', 'epub', 'txt'],
                  uniformTypeIdentifiers: [
                    'com.adobe.pdf',
                    'org.idpf.epub-container',
                    'public.plain-text',
                  ],
                ),
              ],
            ));
    if (file == null || token != request) return;
    if (await file.length() > 32 * 1024 * 1024)
      throw const FormatException('Preview limit is 32 MiB');
    final data = await file.readAsBytes();
    final id = 'exr.v1.${sha256.convert(data)}';
    final at = (await prefs).getInt(id) ?? 0;
    final ext = file.name.split('.').last.toLowerCase();
    if (token != request) return;
    if (ext == 'pdf') {
      await draw(token, data, at);
    } else {
      final format = switch (ext) {
        'epub' => BookFormat.epub,
        'txt' => BookFormat.txt,
        _ => throw const FormatException('Choose PDF, EPUB or TXT'),
      };
      final doc = await preview(library, format, data);
      if (token != request) return;
      if (doc.text.isEmpty) throw const FormatException('No readable text');
      if (doc.text.length > 500000)
        throw const FormatException('Text too large for this preview');
      image?.dispose();
      image = null;
      pdf = null;
      text = doc.text;
      position = at.clamp(0, text.length - 1);
      version++;
    }
    if (token != request) return;
    setState(() {
      key = id;
      title = file.name;
      match = -1;
      search.clear();
    });
  }

  Future<void> draw(int token, Uint8List data, int page) async {
    final font = await rootBundle.load('assets/NotoSans-Regular.ttf');
    if (token != request) return;
    final frame = await readPdf(
      library,
      data,
      font.buffer.asUint8List(font.offsetInBytes, font.lengthInBytes),
      page,
      1200,
    );
    if (token != request) return;
    final ready = Completer<ui.Image>();
    ui.decodeImageFromPixels(
      frame.rgba,
      frame.width,
      frame.height,
      ui.PixelFormat.rgba8888,
      ready.complete,
    );
    final next = await ready.future;
    if (token != request) {
      next.dispose();
      return;
    }
    image?.dispose();
    image = next;
    transform.value = Matrix4.identity();
    pdf = data;
    position = page;
    total = frame.count;
    text = frame.text;
    match = -1;
  }

  void save() {
    final id = key, at = position;
    unawaited(prefs.then((p) => p.setInt(id, at)));
  }

  void go(int index, List<_PageSpan> ranges) {
    if (pdf != null) {
      run((token) async {
        await draw(token, pdf!, index);
        if (token == request) save();
      });
    } else {
      setState(() {
        position = ranges[index].start;
        match = -1;
        message = '';
      });
      save();
    }
  }

  void find() {
    final query = search.text;
    if (query.isEmpty) return;
    var hit = text.indexOf(query, match < 0 ? 0 : match + 1);
    if (hit < 0) hit = text.indexOf(query);
    setState(() {
      match = hit;
      message = hit < 0
          ? 'No match'
          : pdf == null
          ? ''
          : 'Found on this page';
      if (hit >= 0 && pdf == null) position = hit;
    });
    save();
  }

  @override
  Widget build(BuildContext context) => Scaffold(
    appBar: AppBar(
      title: Text(title),
      actions: [
        if (busy)
          IconButton(
            tooltip: 'Cancel',
            onPressed: () => setState(() {
              request++;
              busy = false;
            }),
            icon: const Icon(Icons.close),
          )
        else
          IconButton(
            tooltip: 'Open',
            onPressed: () => run(open),
            icon: const Icon(Icons.folder_open),
          ),
      ],
    ),
    body: SafeArea(
      child: Column(
        children: [
          if (busy) const LinearProgressIndicator(),
          if (key.isNotEmpty)
            Row(
              children: [
                Expanded(
                  child: TextField(
                    controller: search,
                    enabled: !busy,
                    onSubmitted: (_) => find(),
                    onChanged: (_) => setState(() {
                      match = -1;
                      message = '';
                    }),
                    decoration: InputDecoration(
                      hintText: pdf == null
                          ? 'Search book'
                          : 'Search this page',
                      prefixIcon: const Icon(Icons.search),
                    ),
                  ),
                ),
                IconButton(
                  tooltip: 'Find next',
                  onPressed: busy ? null : find,
                  icon: const Icon(Icons.arrow_forward),
                ),
              ],
            ),
          if (message.isNotEmpty)
            Text(message, maxLines: 2, overflow: TextOverflow.ellipsis),
          Expanded(
            child: key.isEmpty
                ? const Center(child: Text('Open a PDF, EPUB or TXT file'))
                : LayoutBuilder(
                    builder: (context, box) {
                      final style = TextStyle(
                        fontSize: size,
                        height: 1.5,
                        color: Theme.of(context).colorScheme.onSurface,
                      );
                      final ranges = pdf != null
                          ? <_PageSpan>[]
                          : pages.paginate(
                              version: version,
                              text: text,
                              style: style,
                              maxWidth: box.maxWidth - 32,
                              maxHeight: box.maxHeight - 88,
                              textScaler: MediaQuery.textScalerOf(context),
                              textDirection: Directionality.of(context),
                            );
                      final count = pdf != null ? total : ranges.length;
                      final current = pdf != null
                          ? position
                          : ranges
                                .indexWhere((s) => position < s.end)
                                .clamp(0, count - 1);
                      final span = pdf == null ? ranges[current] : null;
                      final hit =
                          span != null &&
                          match >= span.start &&
                          match < span.end;
                      final stop = span == null
                          ? 0
                          : math.min(match + search.text.length, span.end);
                      return Column(
                        children: [
                          Expanded(
                            child: Padding(
                              padding: const EdgeInsets.all(16),
                              child: span == null
                                  ? InteractiveViewer(
                                      transformationController: transform,
                                      maxScale: 5,
                                      child: RawImage(
                                        image: image,
                                        fit: BoxFit.contain,
                                      ),
                                    )
                                  : Align(
                                      alignment: Alignment.topLeft,
                                      child: Text.rich(
                                        TextSpan(
                                          style: style,
                                          children: [
                                            if (!hit)
                                              TextSpan(
                                                text: text.substring(
                                                  span.start,
                                                  span.end,
                                                ),
                                              )
                                            else ...[
                                              TextSpan(
                                                text: text.substring(
                                                  span.start,
                                                  match,
                                                ),
                                              ),
                                              TextSpan(
                                                text: text.substring(
                                                  match,
                                                  stop,
                                                ),
                                                style: const TextStyle(
                                                  backgroundColor: Colors.amber,
                                                  color: Colors.black,
                                                ),
                                              ),
                                              TextSpan(
                                                text: text.substring(
                                                  stop,
                                                  span.end,
                                                ),
                                              ),
                                            ],
                                          ],
                                        ),
                                      ),
                                    ),
                            ),
                          ),
                          Row(
                            mainAxisAlignment: MainAxisAlignment.spaceEvenly,
                            children: [
                              IconButton(
                                tooltip: 'Previous',
                                onPressed: busy || current == 0
                                    ? null
                                    : () => go(current - 1, ranges),
                                icon: const Icon(Icons.chevron_left),
                              ),
                              Text('${current + 1} / $count'),
                              IconButton(
                                tooltip: 'Next',
                                onPressed: busy || current + 1 >= count
                                    ? null
                                    : () => go(current + 1, ranges),
                                icon: const Icon(Icons.chevron_right),
                              ),
                              for (final delta in [-1, 1])
                                IconButton(
                                  tooltip: delta > 0 ? 'Larger' : 'Smaller',
                                  onPressed: busy
                                      ? null
                                      : () {
                                          if (pdf == null) {
                                            setState(
                                              () => size = (size + delta * 2)
                                                  .clamp(12, 36),
                                            );
                                          } else {
                                            final scale =
                                                (transform.value
                                                            .getMaxScaleOnAxis() +
                                                        delta * .5)
                                                    .clamp(1.0, 5.0);
                                            transform.value =
                                                Matrix4.diagonal3Values(
                                                  scale,
                                                  scale,
                                                  1,
                                                );
                                          }
                                        },
                                  icon: Icon(
                                    delta > 0 ? Icons.add : Icons.remove,
                                  ),
                                ),
                            ],
                          ),
                        ],
                      );
                    },
                  ),
          ),
        ],
      ),
    ),
  );
}
