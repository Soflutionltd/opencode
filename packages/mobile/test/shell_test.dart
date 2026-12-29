import 'dart:io';

import 'package:arccode_mobile/demo.dart';
import 'package:arccode_mobile/desk.dart';
import 'package:arccode_mobile/home.dart';
import 'package:arccode_mobile/look.dart';
import 'package:arccode_mobile/voice.dart';
import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

/// Where to draw what is on the screen, to look at it. Nothing is drawn without it.
final _album = Platform.environment['ALBUM'];

Future<void> _fonts() async {
  if (_album == null) return;
  final icons = Platform.environment['ICONS']!;
  for (final (name, path) in [
    ('CupertinoSystemText', '/System/Library/Fonts/SFNS.ttf'),
    ('CupertinoSystemDisplay', '/System/Library/Fonts/SFNS.ttf'),
    ('Menlo', '/System/Library/Fonts/Menlo.ttc'),
    ('packages/cupertino_icons/CupertinoIcons', icons),
  ]) {
    final bytes = File(path).readAsBytesSync();
    await (FontLoader(name)..addFont(Future.value(ByteData.sublistView(bytes)))).load();
  }
}

void main() {
  late Desk desk;

  Future<void> snap(WidgetTester tester, String name) async {
    if (_album != null) await expectLater(find.byType(MaterialApp), matchesGoldenFile('$_album/$name.png'));
  }

  Future<void> rest(WidgetTester tester) async {
    for (var at = 0; at < 12; at++) {
      await tester.pump(const Duration(milliseconds: 100));
    }
  }

  Future<void> start(WidgetTester tester, {Brightness look = Brightness.light, double text = 1}) async {
    await tester.runAsync(_fonts);
    tester.view
      ..physicalSize = const Size(1206, 2622)
      ..devicePixelRatio = 3
      ..padding = const FakeViewPadding(top: 186, bottom: 102);
    tester.platformDispatcher.textScaleFactorTestValue = text;
    if (_album != null) tester.platformDispatcher.localeTestValue = const Locale('fr');
    addTearDown(tester.view.reset);
    addTearDown(tester.platformDispatcher.clearAllTestValues);
    desk = Desk(DemoMac(), () => fail('it never forgets the phone'))..show();
    await tester.pumpWidget(
      MaterialApp(
        debugShowCheckedModeBanner: false,
        theme: Look.theme(look),
        home: HomePage(desk: desk, onLeave: () {}),
      ),
    );
    await rest(tester);
  }

  Future<void> end(WidgetTester tester) async {
    await tester.pumpWidget(const SizedBox());
    desk.dispose();
    await tester.pump(const Duration(seconds: 1));
  }

  Finder icon(IconData own) => find.byIcon(own).hitTestable();

  testWidgets('a chat starts without a project, with the model that was chosen', (tester) async {
    await start(tester);
    await snap(tester, '1-chat');
    await tester.tap(icon(CupertinoIcons.chevron_down).first);
    await rest(tester);
    await snap(tester, '4-model');
    expect(find.text('Opus 5.6'), findsOneWidget);
    await tester.tap(find.text('Sonnet 5.6'));
    await tester.pump();
    await tester.tap(icon(CupertinoIcons.xmark));
    await rest(tester);
    await tester.enterText(find.byType(CupertinoTextField), 'Hello');
    await tester.pump();
    await tester.tap(icon(CupertinoIcons.arrow_up));
    await rest(tester);
    final made = desk.conversations.first;
    expect((made.chat, made.title, made.model!['id']), (true, 'Hello', 'sonnet'));
    expect(find.text('Hello'), findsWidgets);

    // It still answers: what is sent now waits, and can be written again.
    await tester.enterText(find.byType(CupertinoTextField), 'And then');
    await tester.pump();
    await tester.tap(icon(CupertinoIcons.arrow_up));
    await rest(tester);
    await snap(tester, '7-waiting');
    final edit = find.textContaining(RegExp(r'^(Edit|Modifier)$'));
    expect(edit, findsOneWidget);
    await tester.tap(edit);
    await rest(tester);
    expect(edit, findsNothing);
    expect(find.widgetWithText(CupertinoTextField, 'And then'), findsOneWidget);
    await end(tester);
  });

  testWidgets('the menu opens conversations, and what can be done with them', (tester) async {
    await start(tester);
    await tester.tap(icon(CupertinoIcons.line_horizontal_3));
    await rest(tester);
    await snap(tester, '2-menu');
    final trip = desk.conversation('trip')!.title;
    await tester.longPress(find.text(trip));
    await rest(tester);
    await snap(tester, '12-acts');
    await tester.tap(icon(CupertinoIcons.pin));
    await rest(tester);
    expect(desk.pins, ['trip']);
    expect(find.text(trip), findsNWidgets(2));
    await tester.tap(find.text(trip).last);
    await rest(tester);
    await snap(tester, '3-trip');
    expect(icon(CupertinoIcons.speaker_2), findsOneWidget);
    await tester.tap(icon(CupertinoIcons.ellipsis));
    await rest(tester);
    await tester.tap(icon(CupertinoIcons.archivebox));
    await rest(tester);
    expect(desk.conversation('trip'), isNull);
    await end(tester);
  });

  testWidgets('what waits is answered from the list', (tester) async {
    await start(tester);
    expect(desk.asks, 3);
    await tester.tap(icon(CupertinoIcons.tray));
    await rest(tester);
    await snap(tester, '9-todo');
    final field = desk.conversation('evening')!.waiting.single.field!;
    final option = ((field['options'] as List).first as Map)['label'] as String;
    await tester.tap(find.text(option));
    await rest(tester);
    expect(desk.conversation('evening')!.waiting, isEmpty);
    final point = desk.points.single;
    await tester.ensureVisible(find.text(point.options.first));
    await tester.tap(find.text(point.options.first));
    await rest(tester);
    expect((desk.points.length, desk.asks), (0, 1));
    await end(tester);
  });

  testWidgets('projects and code have their pages', (tester) async {
    await start(tester);
    await tester.tap(icon(CupertinoIcons.folder));
    await rest(tester);
    await snap(tester, '10-projects');
    await tester.tap(find.text(desk.project('shop')!.name));
    await rest(tester);
    await snap(tester, '11-project');
    expect(find.text(desk.conversation('cart')!.title), findsOneWidget);
    expect(find.text(desk.conversation('welcome')!.title), findsNothing);
    await tester.tap(icon(CupertinoIcons.plus));
    await rest(tester);
    await snap(tester, '6-task');
    await tester.tap(icon(CupertinoIcons.xmark));
    await rest(tester);
    await tester.tap(icon(CupertinoIcons.chevron_back));
    await rest(tester);
    await tester.tap(icon(CupertinoIcons.chevron_left_slash_chevron_right));
    await rest(tester);
    await snap(tester, '5-code');
    expect(find.text(desk.conversation('trip')!.title), findsNothing);
    await end(tester);
  });

  testWidgets('large text and the dark fit too', (tester) async {
    await start(tester, look: Brightness.dark, text: 1.6);
    await snap(tester, 'dark-chat');
    for (final (name, own) in [
      ('dark-projects', CupertinoIcons.folder),
      ('dark-code', CupertinoIcons.chevron_left_slash_chevron_right),
      ('dark-todo', CupertinoIcons.tray),
    ]) {
      await tester.tap(icon(own).last);
      await rest(tester);
      await snap(tester, name);
    }
    await tester.tap(icon(CupertinoIcons.line_horizontal_3));
    await rest(tester);
    await snap(tester, 'dark-menu');
    await end(tester);
  });

  test('what is read aloud has no marks', () {
    const text = '## Done\n\n- **Two** [files](https://a.b)\n```dart\nx\n```\n| a | b |\n|---|---|\n';
    expect(Voice.plain(text), 'Done\n\nTwo files\n\n,  a ,  b ,');
  });
}
