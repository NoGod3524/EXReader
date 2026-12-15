// SPDX-License-Identifier: MIT
part of 'main.dart';

final class _PageSpan {
  final int start;
  final int end;
  const _PageSpan(this.start, this.end);
}

/// Memoized TextPainter paginator for reflowable documents.
final class _ReflowPaginator {
  int _version = -1;
  double? _fontSize;
  int _width = -1;
  int _height = -1;
  int _scaleKey = -1;
  List<_PageSpan> _pages = const [_PageSpan(0, 0)];

  List<_PageSpan> paginate({
    required int version,
    required String text,
    required TextStyle style,
    required double maxWidth,
    required double maxHeight,
    required TextScaler textScaler,
    required TextDirection textDirection,
  }) {
    final w = maxWidth.floor();
    final h = maxHeight.floor();
    final scaleKey = textScaler.scale(100).round();
    if (_version == version &&
        _fontSize == style.fontSize &&
        _width == w &&
        _height == h &&
        _scaleKey == scaleKey) {
      return _pages;
    }
    _version = version;
    _fontSize = style.fontSize;
    _width = w;
    _height = h;
    _scaleKey = scaleKey;
    _pages = _compute(
      text,
      style,
      maxWidth,
      maxHeight,
      textScaler,
      textDirection,
    );
    return _pages;
  }

  static bool _isLowSurrogate(int unit) => (unit & 0xFC00) == 0xDC00;

  static List<_PageSpan> _compute(
    String text,
    TextStyle style,
    double maxWidth,
    double maxHeight,
    TextScaler textScaler,
    TextDirection textDirection,
  ) {
    if (text.isEmpty || maxWidth <= 1 || maxHeight <= 1) {
      return const [_PageSpan(0, 0)];
    }
    final fontPx = math.max(8.0, textScaler.scale(style.fontSize ?? 16.0));
    final estCols = math.max(1, (maxWidth / (fontPx * 0.45)).ceil());
    final estRows = math.max(1, (maxHeight / (fontPx * 1.05)).ceil());
    final baseChunk = math.max(512, estCols * estRows * 2);

    final pages = <_PageSpan>[];
    var offset = 0;

    while (offset < text.length) {
      var chunk = baseChunk;
      while (true) {
        var sliceEnd = math.min(text.length, offset + chunk);
        if (sliceEnd < text.length &&
            _isLowSurrogate(text.codeUnitAt(sliceEnd))) {
          sliceEnd++;
        }
        final slice = text.substring(offset, sliceEnd);
        final tp = TextPainter(
          text: TextSpan(text: slice, style: style),
          textDirection: textDirection,
          textScaler: textScaler,
        );
        try {
          tp.layout(maxWidth: maxWidth);
          final metrics = tp.computeLineMetrics();
          var fitLines = 0;
          for (final line in metrics) {
            if (line.baseline + line.descent <= maxHeight + 0.5) {
              fitLines++;
            } else {
              break;
            }
          }
          if (fitLines == metrics.length && sliceEnd < text.length) {
            chunk *= 2;
            continue;
          }

          int pageEnd;
          if (metrics.isEmpty || fitLines == metrics.length) {
            pageEnd = sliceEnd;
          } else {
            final lastLine = metrics[math.max(0, fitLines - 1)];
            final y =
                lastLine.baseline + (lastLine.descent - lastLine.ascent) * 0.5;
            final pos = tp.getPositionForOffset(Offset(lastLine.left + 0.5, y));
            var relEnd = tp.getLineBoundary(pos).end;
            if (lastLine.hardBreak &&
                relEnd < slice.length &&
                slice.codeUnitAt(relEnd) == 0x0A &&
                (relEnd == 0 || slice.codeUnitAt(relEnd - 1) != 0x0A)) {
              relEnd++;
            }
            pageEnd = offset + math.max(1, relEnd);
            if (pageEnd < text.length &&
                _isLowSurrogate(text.codeUnitAt(pageEnd))) {
              pageEnd++;
            }
          }

          if (pageEnd <= offset) pageEnd = math.min(text.length, offset + 1);
          pages.add(_PageSpan(offset, pageEnd));
          offset = pageEnd;
          break;
        } finally {
          tp.dispose();
        }
      }
    }
    return pages;
  }
}
