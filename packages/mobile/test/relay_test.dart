import 'dart:io';

import 'package:arccode_mobile/mac.dart';
import 'package:flutter_test/flutter_test.dart';

/// What the phone says to the relay comes back.
Future<HttpServer> echo({required bool there}) async {
  final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
  server.listen((request) async {
    if (!there) {
      request.response.statusCode = 503;
      return request.response.close();
    }
    final phone = await WebSocketTransformer.upgrade(request);
    phone.add('ready');
    await for (final said in phone) {
      phone.add(said);
      if ((said as List<int>).last == 0) await phone.close();
    }
  });
  return server;
}

void main() {
  test('bytes go through the relay, to the last one', () async {
    final server = await echo(there: true);
    final bridge = await Bridge.open('ws://127.0.0.1:${server.port}/phone/a');
    final line = await Socket.connect('127.0.0.1', bridge.port);
    final sent = List.generate(300000, (at) => at % 250 + 1)..add(0);
    line.add(sent);
    final back = await line.expand((piece) => piece).toList();
    expect(back, sent);
    bridge.close();
    await server.close(force: true);
  });

  test('a Mac that is away is unreachable, and quickly', () async {
    final server = await echo(there: false);
    final way = 'ws://127.0.0.1:${server.port}/phone/a';
    final mac = RealMac(Address('Mac', ['127.0.0.1'], 1, 'k', 's', way));
    await expectLater(mac.ask('GET', '/api/info'), throwsA(isA<Unreachable>()));
    mac.close();
    await server.close(force: true);
  }, timeout: const Timeout(Duration(seconds: 10)));

  test('the phone keeps the way the Mac tells it', () {
    final kept = <Address>[];
    final mac = RealMac(Address('Mac', ['a'], 1, 'k', 's'), kept.add);
    mac.learn(null);
    mac.learn('wss://relay/phone/a');
    mac.learn('wss://relay/phone/a');
    expect(kept.map((own) => Address.read(own.write(), 'token')!.relay), ['wss://relay/phone/a']);
    mac.close();
  });
}
