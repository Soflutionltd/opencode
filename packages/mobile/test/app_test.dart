import 'package:arccode_mobile/demo.dart';
import 'package:arccode_mobile/desk.dart';
import 'package:arccode_mobile/form.dart';
import 'package:arccode_mobile/mac.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('the code of a Mac is read, and kept without the code', () {
    const shown =
        '{"arccode":1,"name":"Mac","hosts":["mac.local","10.0.0.2"],"port":30000,"key":"k","code":"c"}';
    final read = Address.read(shown, 'code')!;
    expect(read.hosts, ['mac.local', '10.0.0.2']);
    expect((read.name, read.port, read.key, read.secret), ('Mac', 30000, 'k', 'c'));
    final kept = Address(read.name, read.hosts, read.port, read.key, 'token').write();
    expect(Address.read(kept, 'token')!.secret, 'token');
    expect(Address.read(kept, 'code'), isNull);
  });

  test('another code is not one of a Mac', () {
    for (final text in [
      '',
      'https://example.com',
      '[]',
      '{}',
      '{"arccode":2}',
      '{"arccode":1,"name":"Mac"}',
      '{"arccode":1,"name":"Mac","hosts":[1],"port":1,"key":"k","code":"c"}',
    ]) {
      expect(Address.read(text, 'code'), isNull, reason: text);
    }
  });

  test('the last paragraph of a question is the question', () {
    Json form(String text) => {
      'fields': [
        {'key': 'a', 'description': text},
      ],
    };
    expect(explanation(form('Two ways:\n\n- one\n- two\n\nWhich one?')), 'Two ways:\n\n- one\n- two');
    expect(explanation(form('Which one?')), isNull);
  });

  test('the demonstration has what the app shows', () async {
    final desk = Desk(DemoMac(), () => fail('it never forgets the phone'));
    await desk.refresh();
    expect(desk.loaded, isTrue);
    final waiting = desk.conversations.expand((own) => own.waiting).toList();
    expect(waiting.map((own) => own.permission).toSet(), {true, false});
    for (final own in waiting) {
      expect(await desk.asked(own), isNotEmpty);
    }
    for (final own in desk.conversations) {
      expect(await desk.messages(own.id), isNotEmpty, reason: own.title);
      expect(desk.project(own.project), own.chat ? isNull : isNotNull);
    }
  });
}
