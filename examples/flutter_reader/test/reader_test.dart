// SPDX-License-Identifier: MIT
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:exreader_preview/main.dart';
import 'package:file_selector/file_selector.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:shared_preferences/shared_preferences.dart';

void main() {
  testWidgets('cancel ignores late picker completion', (tester) async {
    SharedPreferences.setMockInitialValues({});
    final pending = Completer<XFile?>();
    await tester.pumpWidget(
      MaterialApp(home: Reader(pick: () => pending.future)),
    );
    await tester.tap(find.byTooltip('Open'));
    await tester.pump();
    await tester.tap(find.byTooltip('Cancel'));
    pending.complete(XFile.fromData(Uint8List(0), path: 'late.txt'));
    await tester.pumpAndSettle();
    expect(find.text('late.txt'), findsNothing);
    expect(find.byTooltip('Open'), findsOneWidget);
  });
  testWidgets('native document navigation and progress', (tester) async {
    SharedPreferences.setMockInitialValues({});
    final root = Platform.environment['EXR_TEST_ROOT'] ?? '../..';
    final pdf = XFile(
      File('$root/showcase/samples/interactive/field-notes.pdf').uri
          .toFilePath(),
    );
    final epub = XFile(
      File('$root/tests/fixtures/float-ruby.epub').uri.toFilePath(),
    );
    final txt = XFile.fromData(
      utf8.encode('Sample text. ' * 500 + 'Last word'),
      path: 'book.txt',
    );
    var input = txt;
    await tester.pumpWidget(MaterialApp(home: Reader(pick: () async => input)));
    Future<void> press(String name) async {
      final button = tester.widget<IconButton>(
        find.widgetWithIcon(
          IconButton,
          name == 'Open' ? Icons.folder_open : Icons.chevron_right,
        ),
      );
      await tester.runAsync(() async {
        button.onPressed!();
        await Future<void>.delayed(const Duration(milliseconds: 40));
      });
      await tester.pump();
      for (
        int i = 0;
        i < 200 && find.byType(LinearProgressIndicator).evaluate().isNotEmpty;
        i++
      ) {
        await tester.runAsync(
          () => Future<void>.delayed(const Duration(milliseconds: 40)),
        );
        await tester.pump();
      }
      await tester.pumpAndSettle();
      expect(find.byType(LinearProgressIndicator), findsNothing);
    }

    await press('Open');
    expect(
      find.text('book.txt'),
      findsOneWidget,
      reason: tester
          .widgetList<Text>(find.byType(Text))
          .map((e) => e.data)
          .toString(),
    );
    await tester.tap(find.byTooltip('Larger'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), 'Last word');
    await tester.tap(find.byTooltip('Find next'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Last word', findRichText: true), findsWidgets);
    expect(
      tester
          .widget<IconButton>(
            find.widgetWithIcon(IconButton, Icons.chevron_right),
          )
          .onPressed,
      isNull,
    );
    input = epub;
    await press('Open');
    expect(
      find.text('float-ruby.epub'),
      findsOneWidget,
      reason: tester
          .widgetList<Text>(find.byType(Text))
          .map((e) => e.data)
          .toString(),
    );
    input = pdf;
    await press('Open');
    expect(
      find.text('1 / 2'),
      findsOneWidget,
      reason: tester
          .widgetList<Text>(find.byType(Text))
          .map((e) => e.data)
          .toString(),
    );
    await press('Next');
    expect(find.text('2 / 2'), findsOneWidget);
    await tester.tap(find.byTooltip('Larger'));
    await tester.pumpAndSettle();
    expect(
      tester
          .widget<InteractiveViewer>(find.byType(InteractiveViewer))
          .transformationController!
          .value
          .getMaxScaleOnAxis(),
      greaterThan(1),
    );
    await press('Open');
    expect(find.text('2 / 2'), findsOneWidget);
  });
}
