import 'dart:convert';
import 'dart:io';

import 'package:arccode_mobile/beside.dart';
import 'package:arccode_mobile/demo.dart';
import 'package:arccode_mobile/desk.dart';
import 'package:arccode_mobile/home.dart';
import 'package:arccode_mobile/look.dart';
import 'package:arccode_mobile/new.dart';
import 'package:arccode_mobile/review.dart';
import 'package:arccode_mobile/said.dart';
import 'package:arccode_mobile/voice.dart';
import 'package:arccode_mobile/words.dart';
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

  for (final look in Brightness.values) {
    testWidgets('settings and usage on $look', (tester) async {
      await start(tester, look: look, text: look == Brightness.dark ? 1.4 : 1);
      await tester.tap(icon(CupertinoIcons.line_horizontal_3));
      await rest(tester);
      await tester.tap(find.text(desk.mac.name).hitTestable().first);
      await rest(tester);
      expect(find.text(tr('Computers', 'Ordinateurs')), findsOneWidget);
      await snap(tester, '13-settings-${look.name}');
      await tester.tap(icon(CupertinoIcons.gauge));
      await rest(tester);
      expect(find.text(tr('Activity', 'Activité')), findsOneWidget);
      await snap(tester, '14-usage-${look.name}');
      await end(tester);
    });
  }

  testWidgets('a temporary chat is private and disappears on closing', (tester) async {
    await start(tester);
    final before = desk.conversations.map((own) => own.id).toSet();
    await tester.tap(icon(CupertinoIcons.eye_slash));
    await rest(tester);
    await snap(tester, 'temporary');
    await tester.enterText(find.byType(CupertinoTextField).hitTestable(), 'Temporary text');
    await tester.pump();
    await tester.tap(icon(CupertinoIcons.arrow_up));
    await rest(tester);
    expect(find.textContaining('Temporary text'), findsWidgets);
    expect(desk.conversations.map((own) => own.id).toSet(), before);
    await tester.tap(icon(CupertinoIcons.xmark).first);
    await rest(tester);
    expect(find.textContaining('Temporary text'), findsNothing);
    final home = await desk.mac.ask('GET', '/api/experimental/phone/home') as Map;
    expect((home['data']['sessions'] as List).where((own) => own['passing'] == true), isEmpty);
    await end(tester);
  });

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
    for (final chat in [true, false]) {
      final next = Beginning(desk, chat: chat);
      expect(next.choice?.id, 'sonnet');
      next.dispose();
    }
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
    final edit = find.bySemanticsLabel(RegExp(r'^(Edit|Modifier)$'));
    expect(icon(CupertinoIcons.pencil), findsOneWidget);
    expect(icon(CupertinoIcons.trash), findsOneWidget);
    expect(find.text(tr('Steer', 'Réorienter')), findsOneWidget);
    expect(edit, findsOneWidget);
    await tester.tap(edit);
    await rest(tester);
    expect(edit, findsNothing);
    expect(find.widgetWithText(CupertinoTextField, 'And then'), findsOneWidget);
    await end(tester);
  });

  testWidgets('side questions leave both pending messages intact and only one is steered', (tester) async {
    await start(tester);
    final sid = desk.conversation('trip')!.id;
    final before = await desk.messages(sid);
    expect(await desk.aside(sid, 'Why?'), contains(tr('Demo:', 'Démo :')));
    expect(await desk.messages(sid), before);
    await desk.send(sid, 'msg_start', 'Start', []);
    await desk.send(sid, 'msg_first', 'First', [], queue: true);
    await desk.send(sid, 'msg_second', 'Second', [], queue: true);
    await desk.aside(sid, 'Status?');
    expect((await desk.pending(sid)).map((item) => item['id']), ['msg_first', 'msg_second']);
    await desk.steer(sid, 'msg_second');
    expect((await desk.pending(sid)).single['id'], 'msg_first');
    expect((await desk.messages(sid)).last['id'], 'msg_second');
    await end(tester);
  });

  testWidgets('the menu opens conversations, and what can be done with them', (tester) async {
    await start(tester);
    await tester.tap(icon(CupertinoIcons.line_horizontal_3));
    await rest(tester);
    await snap(tester, '2-menu');
    expect(find.text('Arc'), findsOneWidget);
    expect(find.text('ArcCode'), findsNothing);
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

  testWidgets('the Code menu keeps the ArcCode title', (tester) async {
    await start(tester);
    final parent = desk.conversation('pay')!;
    final tree = Conversation({
      'id': parent.id,
      'missions': [
        <String, dynamic>{'id': 'mission', 'title': 'Verify checkout'},
        <String, dynamic>{'id': 'foreign', 'directory': 'elsewhere'},
      ],
      'descendants': [
        <String, dynamic>{'id': 'leaf', 'parentID': 'branch', 'title': 'Check totals', 'running': true},
        <String, dynamic>{'id': 'branch', 'parentID': 'mission', 'title': 'Review payment'},
        <String, dynamic>{'id': 'other', 'parentID': 'branch', 'projectID': 'other'},
      ],
    });
    parent.missions.addAll(tree.missions);
    expect(desk.conversation('leaf')?.title, 'Check totals');
    expect(desk.conversation('other'), isNull);
    expect(desk.conversation('foreign'), isNull);
    expect(tree.familyRunning, isTrue);
    expect(tree.running, isFalse);
    await tester.tap(icon(CupertinoIcons.chevron_left_slash_chevron_right));
    await rest(tester);
    await tester.tap(icon(CupertinoIcons.line_horizontal_3));
    await rest(tester);
    expect(find.text('ArcCode'), findsOneWidget);
    expect(find.text(desk.conversation('trip')!.title), findsNothing);
    expect(find.text('Verify checkout'), findsNothing);
    await tester.tap(icon(CupertinoIcons.chevron_right).first);
    await rest(tester);
    expect(find.text('Verify checkout'), findsOneWidget);
    expect(find.text('Review payment'), findsNothing);
    await tester.tap(icon(CupertinoIcons.chevron_right).first);
    await rest(tester);
    expect(find.text('Review payment'), findsOneWidget);
    await tester.tap(find.text(parent.title).hitTestable().first);
    await rest(tester);
    expect(find.text('1 mission'), findsOneWidget);
    await tester.tap(find.text('1 mission'));
    await rest(tester);
    expect(find.text('Verify checkout').hitTestable(), findsOneWidget);
    await end(tester);
  });

  testWidgets('what waits is answered from the list', (tester) async {
    await start(tester);
    expect(desk.asks, 4);
    await tester.tap(icon(CupertinoIcons.tray));
    await rest(tester);
    await snap(tester, '9-todo');
    final field = desk.conversation('evening')!.waiting.single.field!;
    final option = ((field['options'] as List).first as Map)['label'] as String;
    await tester.tap(find.text(option));
    await rest(tester);
    expect(desk.conversation('evening')!.waiting, isEmpty);
    final [point, other] = [...desk.points];
    await tester.ensureVisible(find.text(other.question));
    await tester.tap(find.text(other.question));
    await rest(tester);
    await snap(tester, '9-ask');
    // Put aside, it waits under its own line and is no longer counted.
    await tester.tap(icon(CupertinoIcons.ellipsis).last);
    await rest(tester);
    await tester.tap(find.text(tr('Ask me again tomorrow', 'Me le redemander demain')));
    await rest(tester);
    expect(desk.points.where((own) => own.later).single.id, other.id);
    await tester.tap(find.text(point.options.first));
    await rest(tester);
    await tester.tap(find.text(tr('Send my answer', 'Envoyer ma réponse')));
    await rest(tester);
    // Nothing else waits there: one put aside does not hold the sheet open.
    expect(find.byType(Beside), findsNothing);
    await tester.tap(find.textContaining(tr('put aside', 'à revoir plus tard')));
    await rest(tester);
    expect(find.text(other.question), findsOneWidget);
    await snap(tester, '9-aside');
    expect((desk.points.length, desk.asks), (1, 1));
    // What was being written is kept when its sheet is left, and leaves from the list.
    await tester.tap(find.text(other.question));
    await rest(tester);
    await tester.tap(find.text(tr('Another answer…', 'Autre réponse…')));
    await rest(tester);
    await tester.enterText(find.byType(CupertinoTextField).last, 'Only the big ones');
    Navigator.of(tester.element(find.byType(CupertinoTextField).last)).pop();
    await rest(tester);
    expect(desk.prepared[other.id], 'Only the big ones');
    Navigator.of(tester.element(find.byType(Beside))).pop();
    await rest(tester);
    await snap(tester, '9-ready');
    await tester.tap(find.text(tr('Send my answer', 'Envoyer ma réponse')));
    await rest(tester);
    expect((desk.points.length, desk.prepared.length), (0, 0));
    await end(tester);
  });

  testWidgets('a conversation shows what it left to decide and sends the answers together', (tester) async {
    await start(tester);
    await tester.tap(icon(CupertinoIcons.chevron_left_slash_chevron_right));
    await rest(tester);
    await tester.tap(find.text(desk.conversation('cart')!.title).hitTestable().first);
    await rest(tester);
    await snap(tester, '12-count');
    await tester.tap(find.byType(Left));
    await rest(tester);
    final [first, second] = desk.pointsOf('cart');
    final asked = [first.question, second.question];
    await tester.tap(find.text(first.options.first));
    await rest(tester);
    // Kept when the sheet is closed.
    Navigator.of(tester.element(find.byType(Beside))).pop();
    await rest(tester);
    // And when another conversation is read meanwhile.
    await tester.tap(icon(CupertinoIcons.chevron_back));
    await rest(tester);
    await tester.tap(find.text(desk.conversation('cart')!.title).hitTestable().first);
    await rest(tester);
    await tester.tap(find.byType(Left));
    await rest(tester);
    await tester.tap(find.text(second.options.last));
    await rest(tester);
    await snap(tester, '12-points');
    await tester.tap(find.text(tr('Send my 2 answers', 'Envoyer mes 2 réponses')));
    await rest(tester);
    expect(desk.pointsOf('cart'), isEmpty);
    expect(find.byType(Beside), findsNothing);
    final sent = tester.widgetList<EditableText>(find.byType(EditableText)).map((own) => own.controller.text);
    final said = sent.firstWhere((text) => asked.every(text.contains));
    expect(said.indexOf(asked.first), lessThan(said.indexOf(asked.last)));
    expect(find.byType(Left), findsNothing);
    await snap(tester, '12-sent');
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
    await tester.tap(find.text(tr('Files', 'Fichiers')));
    await rest(tester);
    await snap(tester, '11-files');
    await tester.tap(find.text('src'));
    await rest(tester);
    await tester.tap(find.text('images.ts'));
    await rest(tester);
    await snap(tester, '11-file');
    expect(find.textContaining('export function'), findsOneWidget);
    for (var at = 0; at < 2; at++) {
      await tester.tap(icon(CupertinoIcons.chevron_back));
      await rest(tester);
    }
    await tester.ensureVisible(find.text(tr('Instructions', 'Consignes')));
    await rest(tester);
    await tester.tap(find.text(tr('Instructions', 'Consignes')));
    await rest(tester);
    await snap(tester, '11-guide');
    expect(find.textContaining('npm test'), findsOneWidget);
    await tester.tap(icon(CupertinoIcons.square_pencil));
    await rest(tester);
    await tester.tap(find.text(tr('Work in', 'Travailler dans')));
    await rest(tester);
    await snap(tester, '6-where');
    await tester.tap(find.text(tr('A copy', 'Une copie à part')));
    await rest(tester);
    await snap(tester, '6-task');
    expect(find.text(tr('A copy', 'Une copie à part')), findsOneWidget);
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

  testWidgets('changes are read, commented, undone and brought back', (tester) async {
    await start(tester);
    await tester.tap(icon(CupertinoIcons.chevron_left_slash_chevron_right));
    await rest(tester);
    final cart = desk.conversation('cart')!.title;
    await tester.tap(find.text(cart));
    await rest(tester);
    await snap(tester, '7-changed');
    await tester.tap(find.text(tr('Undo', 'Annuler')));
    await rest(tester);
    await tester.tap(find.text(tr('Undo', 'Annuler les modifications')).last);
    await rest(tester);
    await snap(tester, '7-undone');
    expect(desk.conversation('cart')!.revert, isNotNull);
    expect(find.text(tr('Review', 'Relire')), findsNothing);
    await tester.tap(find.text(tr('Bring back', 'Rétablir')));
    await rest(tester);
    await tester.tap(find.text(tr('Review', 'Relire')));
    await rest(tester);
    await tester.tap(find.text('16'));
    await rest(tester);
    await tester.enterText(find.byType(CupertinoTextField), 'Keep its height');
    await tester.pump();
    await snap(tester, '8-review');
    await tester.tap(find.text(tr('Add', 'Ajouter')));
    await rest(tester);
    await tester.tap(find.text(tr('Send my comments (1)', 'Envoyer mes remarques (1)')));
    await rest(tester);
    final asked = (await desk.messages('cart')).lastWhere((own) => own['type'] == 'user');
    expect(asked['text'], endsWith('- `src/Cart.svelte`, ${tr('line', 'ligne')} 16 : Keep its height'));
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

  test('a point put aside comes back at its hour', () {
    final now = DateTime.now().millisecondsSinceEpoch;
    Point own(int? until) =>
        Point({'id': 'a', 'sessionID': 'b', 'question': 'c', 'later': true, 'until': ?until});
    expect([own(null).later, own(now + 60000).later, own(now - 1).later], [true, true, false]);
  });

  test('answers that did not leave outlive the app', () async {
    final shelf = _Shelf();
    final first = Desk(DemoMac(), () {}, shelf);
    await first.refresh();
    final own = first.points.first;
    first.prepare(own.id, 'Yes');
    first.dispose();
    shelf.kept[Desk.answers] = jsonEncode({...jsonDecode(shelf.kept[Desk.answers]!) as Map, 'gone': 'No'});
    final again = Desk(DemoMac(), () {}, shelf);
    await again.refresh();
    await pumpEventQueue();
    expect(again.prepared, {own.id: 'Yes'});
    await again.settleAll({own: 'Yes'});
    expect(jsonDecode(shelf.kept[Desk.answers]!), <String, dynamic>{});
    again.dispose();
  });

  test('a patch is read with the numbers of its lines', () {
    const patch =
        'diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -3,2 +3,2 @@\n a\n-b\n+c\n@@ -9 +9,2 @@\n d\n+- e\n\\ No newline';
    final lines = Change({'file': 'x', 'patch': patch}).lines;
    expect(lines.map((own) => '${own.kind}${own.number} ${own.text}'), [
      ' 3 a',
      '-4 b',
      '+4 c',
      ' null ⋯',
      ' 9 d',
      '+10 - e',
    ]);
  });

  test('what is read aloud has no marks', () {
    const text = '## Done\n\n- **Two** [files](https://a.b)\n```dart\nx\n```\n| a | b |\n|---|---|\n';
    expect(Voice.plain(text), 'Done\n\nTwo files\n\n,  a ,  b ,');
  });

  testWidgets('the links a user writes are blue, and can be tapped', (tester) async {
    const text = 'See https://a.b/c_(d), then (https://e.f/). Not http:// nor https://.';
    List<String> links(String text) => [for (final (from, to) in Typed.links(text)) text.substring(from, to)];
    expect(links(text), ['https://a.b/c_(d)', 'https://e.f/']);
    Future<List<TextSpan>> shown(String text) async {
      await tester.pumpWidget(MaterialApp(home: Material(child: Typed(text))));
      final all = tester.widget<SelectableText>(find.byType(SelectableText)).textSpan!;
      expect(all.toPlainText(), text);
      return [
        for (final own in all.children!.cast<TextSpan>())
          if (own.recognizer != null) own,
      ];
    }

    final blue = await shown(text);
    expect(blue.map((own) => (own.text, own.style?.color)), [
      ('https://a.b/c_(d)', Look.blue),
      ('https://e.f/', Look.blue),
    ]);
    expect((await shown('https://g.h')).single.text, 'https://g.h');
    expect(await shown('No link'), isEmpty);
  });
}

class _Shelf implements Shelf {
  final kept = <String, String>{};
  @override
  Future<String?> read(String name) async => kept[name];
  @override
  Future<void> write(String name, String text) async => kept[name] = text;
}
